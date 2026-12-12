use crate::ui::theme;
use eframe::egui::{
    self, Align, CornerRadius, CursorIcon, Frame, Layout, Margin, RichText, Stroke, Ui, Vec2,
};
use winhawk_rust::CompileResult;

#[derive(Debug, Clone, Default)]
pub struct SourceEditorState {
    pub source: String,
    pub original_source: String,
    pub dirty: bool,
    pub loading_source: bool,
    pub compiling: bool,
    pub last_compile: Option<CompileResult>,
    pub show_output: bool,
}

impl SourceEditorState {
    pub fn set_source(&mut self, src: String) {
        self.original_source = src.clone();
        self.source = src;
        self.dirty = false;
        self.loading_source = false;
    }

    pub fn mark_saved(&mut self) {
        self.original_source = self.source.clone();
        self.dirty = false;
    }
}

pub enum SourceAction {
    None,
    SaveSource,
    Compile { dry_run: bool },
    ReloadSource,
}

#[allow(clippy::too_many_arguments)]
pub fn render_source_editor(
    ui: &mut Ui,
    state: &mut SourceEditorState,
    mod_id: &str,
    is_installed: bool,
    is_custom: bool,
    origin_protected: bool,
    is_admin: bool,
) -> SourceAction {
    let p = theme::palette(ui.ctx());
    let mut action = SourceAction::None;

    // Developer shortcuts: Ctrl+S (Save) & Ctrl+B (Test Compile)
    if is_installed && !state.compiling && !state.loading_source {
        let save_sc = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
        if ui.input_mut(|i| i.consume_shortcut(&save_sc)) {
            action = SourceAction::SaveSource;
        }
    }
    if !state.compiling && !state.loading_source && !state.source.is_empty() {
        let build_sc = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::B);
        if ui.input_mut(|i| i.consume_shortcut(&build_sc)) {
            action = SourceAction::Compile { dry_run: true };
        }
    }

    // Top Code & Build Studio Toolbar
    theme::card_frame_for(&p)
        .inner_margin(Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                // 1. Save Source (with dirty dot)
                if is_installed {
                    ui.add_enabled_ui(!state.compiling && !state.loading_source, |ui| {
                        let resp = save_source_button(ui, state.dirty)
                            .on_hover_text(
                                "Save .wh.cpp to disk (Ctrl+S). Saving official mods auto-enables Origin Protection.",
                            );
                        if resp.clicked() {
                            action = SourceAction::SaveSource;
                        }
                    });
                }

                // 2. Test Compile (Temp)
                ui.add_enabled_ui(
                    !state.compiling && !state.loading_source && !state.source.is_empty(),
                    |ui| {
                        if theme::secondary_button(ui, "Test Compile (Temp)")
                            .on_hover_text(
                                "Compile into %TEMP% to verify syntax without replacing live DLLs (Ctrl+B)",
                            )
                            .clicked()
                        {
                            action = SourceAction::Compile { dry_run: true };
                        }

                        // 3. Primary CTA: Compile & Deploy Live
                        if is_installed {
                            let deploy_label = if state.compiling {
                                "Compiling..."
                            } else {
                                "Compile & Deploy Live"
                            };
                            if theme::primary_button(ui, deploy_label)
                                .on_hover_text(
                                    "Compile and deploy DLLs to Windhawk Engine\\Mods & reload live",
                                )
                                .clicked()
                            {
                                action = SourceAction::Compile { dry_run: false };
                            }
                        }
                    },
                );

                // 4. Reload
                ui.add_enabled_ui(!state.loading_source && !state.compiling, |ui| {
                    if theme::ghost_button(ui, "Reload")
                        .on_hover_text("Reload .wh.cpp source from disk")
                        .clicked()
                    {
                        action = SourceAction::ReloadSource;
                    }
                });

                if state.compiling || state.loading_source {
                    ui.spinner();
                }

                // Right-aligned live status & metrics
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let line_count = state.source.lines().count();
                    let char_count = state.source.chars().count();
                    theme::chip(
                        ui,
                        &format!(
                            "{} lines • {}",
                            theme::format_number_commas(line_count),
                            format_char_size(char_count)
                        ),
                    );

                    if state.dirty {
                        theme::status_badge(
                            ui,
                            "Modified",
                            p.warning,
                            p.warning_soft,
                            p.warning,
                        );
                    }
                });
            });

            // Auto-protect & permission transparency strip
            if is_installed && (!is_custom || !is_admin) {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if !is_custom {
                        if origin_protected {
                            theme::badge(ui, "Origin Protected", p.accent_soft, p.accent);
                            ui.label(
                                RichText::new(
                                    "Local edits are protected — Realtime Origin Sync will not overwrite this source.",
                                )
                                .color(p.text_secondary)
                                .size(12.0),
                            );
                        } else {
                            ui.label(
                                RichText::new(
                                    "Tip: Saving edits automatically enables Origin Protection so auto-updates never overwrite your code.",
                                )
                                .color(p.text_muted)
                                .size(12.0),
                            );
                        }
                    }

                    if !is_admin {
                        theme::badge(ui, "Standard User", p.warning_soft, p.warning);
                        ui.label(
                            RichText::new(
                                "Test Compile works without elevation; Compile & Deploy Live requires Administrator.",
                            )
                            .color(p.text_muted)
                            .size(12.0),
                        );
                    }
                });
            }
        });

    ui.add_space(10.0);

    if state.loading_source {
        theme::section_frame_for(&p)
            .inner_margin(Margin::symmetric(20, 28))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("Loading {}.wh.cpp source code...", mod_id))
                            .color(p.text_secondary)
                            .size(13.5),
                    );
                });
            });
        return action;
    }

    // Compute heights cleanly so the collapsible Build Output drawer never crushes the canvas
    let drawer_reserve = if state.last_compile.is_some() {
        if state.show_output {
            245.0
        } else {
            52.0
        }
    } else {
        0.0
    };
    let editor_height = (ui.available_height() - drawer_reserve - 14.0).max(260.0);

    // Clean Monospace Code Canvas
    Frame::NONE
        .fill(p.bg_code)
        .stroke(Stroke::new(1.0_f32, p.border_strong))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Subtle file header bar inside the code frame
            Frame::NONE
                .fill(p.bg_surface)
                .corner_radius(CornerRadius {
                    nw: 10,
                    ne: 10,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{}.wh.cpp", mod_id))
                                .color(p.text_primary)
                                .monospace()
                                .size(12.0),
                        );
                        theme::badge(ui, "C++23", p.bg_card, p.text_muted);

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("Test").color(p.text_muted).size(11.0));
                            theme::kbd_chip(ui, "Ctrl+B");
                            if is_installed {
                                ui.add_space(6.0);
                                ui.label(RichText::new("Save").color(p.text_muted).size(11.0));
                                theme::kbd_chip(ui, "Ctrl+S");
                            }
                        });
                    });
                });

            // Hairline separator between header bar and code body
            let sep_rect = ui.available_rect_before_wrap();
            ui.painter().line_segment(
                [
                    egui::pos2(sep_rect.left(), sep_rect.top()),
                    egui::pos2(sep_rect.right(), sep_rect.top()),
                ],
                Stroke::new(1.0_f32, p.border_subtle),
            );

            Frame::NONE
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    egui::ScrollArea::both()
                        .id_salt(("wh_cpp_source_scroll", mod_id))
                        .max_height(editor_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let resp = ui.add(
                                egui::TextEdit::multiline(&mut state.source)
                                    .code_editor()
                                    .frame(false)
                                    .lock_focus(true)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(20),
                            );
                            if resp.changed() {
                                state.dirty = state.source != state.original_source;
                            }
                        });
                });
        });

    // Sharp Collapsible Build Output Drawer
    if let Some(res) = state.last_compile.clone() {
        ui.add_space(10.0);
        render_build_output_drawer(ui, &res, &mut state.show_output);
    }

    action
}

fn save_source_button(ui: &mut Ui, dirty: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let stroke = if dirty {
        Stroke::new(1.0_f32, p.warning)
    } else {
        Stroke::new(1.0_f32, p.border_strong)
    };
    let fill = if dirty { p.warning_soft } else { p.bg_card };
    let fg = if dirty { p.warning } else { p.text_primary };

    let text = if dirty {
        "●  Save Source"
    } else {
        "Save Source"
    };

    let btn = egui::Button::new(theme::heading_text(text, 13.0, fg))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

fn render_build_output_drawer(ui: &mut Ui, res: &CompileResult, show_output: &mut bool) {
    let p = theme::palette(ui.ctx());
    let border_color = if res.success {
        p.border_strong
    } else {
        p.danger
    };
    let combined_log = build_combined_log(res);

    Frame::NONE
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0_f32, border_color))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Drawer Header Strip
            ui.horizontal_wrapped(|ui| {
                if res.success {
                    theme::status_badge(
                        ui,
                        "Build Succeeded",
                        p.success,
                        p.success_soft,
                        p.success,
                    );
                } else {
                    theme::status_badge(ui, "Build Failed", p.danger, p.danger_soft, p.danger);
                }

                if res.dry_run {
                    theme::badge(ui, "Dry Run (Temp)", p.accent_soft, p.accent);
                }

                let arch_str = if res.architectures.is_empty() {
                    "—".to_string()
                } else {
                    res.architectures.join(", ")
                };
                ui.label(
                    RichText::new(format!("{} ms  •  {}", res.duration_ms, arch_str))
                        .color(p.text_secondary)
                        .size(12.0)
                        .monospace(),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let toggle_label = if *show_output {
                        "Hide Output ▾"
                    } else {
                        "Show Output ▸"
                    };
                    if theme::secondary_button(ui, toggle_label).clicked() {
                        *show_output = !*show_output;
                    }

                    if theme::ghost_button(ui, "Copy Log")
                        .on_hover_text("Copy compiler output & commands to clipboard")
                        .clicked()
                    {
                        ui.ctx().copy_text(combined_log.clone());
                    }
                });
            });

            if !*show_output {
                return;
            }

            if !res.output_files.is_empty() {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Artifacts:")
                            .color(p.text_muted)
                            .size(11.5),
                    );
                    for path in &res.output_files {
                        let short = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("mod.dll");
                        let resp = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(short)
                                        .color(p.accent)
                                        .size(11.5)
                                        .monospace(),
                                )
                                .fill(p.bg_surface)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(0.0, 22.0)),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(format!("Click to copy path:\n{}", path.display()));
                        if resp.clicked() {
                            ui.ctx().copy_text(path.display().to_string());
                        }
                    }
                });
            }

            ui.add_space(8.0);

            Frame::NONE
                .fill(p.bg_code)
                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("compile_log_scroll")
                        .max_height(155.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let mut readonly_log = combined_log.as_str();
                            ui.add(
                                egui::TextEdit::multiline(&mut readonly_log)
                                    .code_editor()
                                    .frame(false)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                });
        });
}

fn build_combined_log(res: &CompileResult) -> String {
    let mut out = String::new();
    // On failure, surface stderr right at the top so compiler errors are immediately visible.
    if !res.success && !res.stderr.trim().is_empty() {
        out.push_str("=== Compiler Diagnostics (stderr) ===\n");
        out.push_str(res.stderr.trim_end());
        out.push_str("\n\n");
    }
    if !res.stdout.trim().is_empty() {
        out.push_str("=== stdout ===\n");
        out.push_str(res.stdout.trim_end());
        out.push_str("\n\n");
    }
    if res.success && !res.stderr.trim().is_empty() {
        out.push_str("=== stderr ===\n");
        out.push_str(res.stderr.trim_end());
        out.push_str("\n\n");
    }
    if !res.command_lines.is_empty() {
        out.push_str("=== Compiler Commands ===\n");
        for cmd in &res.command_lines {
            out.push_str(cmd);
            out.push('\n');
        }
    }
    if res.stdout.trim().is_empty() && res.stderr.trim().is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("(No compiler warnings or errors.)\n");
    }
    out
}

fn format_char_size(chars: usize) -> String {
    if chars >= 1024 {
        format!("{:.1} KB", chars as f64 / 1024.0)
    } else {
        format!("{} chars", chars)
    }
}

