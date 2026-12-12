use crate::ui::settings_editor::{
    count_schema_settings, render_settings_editor, SettingsAction, SettingsEditorState,
};
use crate::ui::source_editor::{render_source_editor, SourceAction, SourceEditorState};
use crate::ui::theme;
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Layout, Margin,
    RichText, Stroke, TextFormat, Ui, Vec2,
};
use std::collections::BTreeMap;
use winhawk_rust::{CatalogMod, InstalledMod, ModMetadata, ParsedModSource, SettingSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailTab {
    #[default]
    Details,
    Settings,
    Source,
    Advanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnTab {
    Installed,
    Explore,
}

#[derive(Debug, Clone)]
pub struct ModDetailState {
    pub mod_id: String,
    pub return_to: ReturnTab,
    pub active_tab: DetailTab,
    pub parsed_source: Option<ParsedModSource>,
    pub settings_state: SettingsEditorState,
    pub source_state: SourceEditorState,
    // Advanced tab editable fields
    pub adv_logging: bool,
    pub adv_debug_logging: bool,
    pub adv_custom_include: String,
    pub adv_custom_exclude: String,
    pub adv_custom_only: bool,
    pub adv_dirty: bool,
    pub confirm_uninstall: bool,
    pub confirm_reset_origin: bool,
    pub fork_modal_open: bool,
    pub fork_new_id: String,
    pub fork_new_name: String,
}

impl ModDetailState {
    pub fn new(
        mod_id: String,
        return_to: ReturnTab,
        active_tab: DetailTab,
        installed: Option<&InstalledMod>,
    ) -> Self {
        let settings_state = if let Some(inst) = installed {
            SettingsEditorState::from_settings(&inst.settings)
        } else {
            SettingsEditorState::from_settings(&BTreeMap::new())
        };

        let (adv_logging, adv_debug_logging, adv_custom_include, adv_custom_exclude, adv_custom_only) =
            if let Some(inst) = installed {
                (
                    inst.logging_enabled,
                    inst.debug_logging_enabled,
                    inst.custom_include.join("\n"),
                    inst.custom_exclude.join("\n"),
                    inst.include_exclude_custom_only,
                )
            } else {
                (false, false, String::new(), String::new(), false)
            };

        Self {
            mod_id,
            return_to,
            active_tab,
            parsed_source: None,
            settings_state,
            source_state: SourceEditorState {
                loading_source: true,
                ..Default::default()
            },
            adv_logging,
            adv_debug_logging,
            adv_custom_include,
            adv_custom_exclude,
            adv_custom_only,
            adv_dirty: false,
            confirm_uninstall: false,
            confirm_reset_origin: false,
            fork_modal_open: false,
            fork_new_id: String::new(),
            fork_new_name: String::new(),
        }
    }

    pub fn sync_from_installed(&mut self, inst: &InstalledMod) {
        if !self.settings_state.dirty {
            self.settings_state = SettingsEditorState::from_settings(&inst.settings);
        }
        if !self.adv_dirty {
            self.adv_logging = inst.logging_enabled;
            self.adv_debug_logging = inst.debug_logging_enabled;
            self.adv_custom_include = inst.custom_include.join("\n");
            self.adv_custom_exclude = inst.custom_exclude.join("\n");
            self.adv_custom_only = inst.include_exclude_custom_only;
        }
    }

    pub fn parse_lines(text: &str) -> Vec<String> {
        text.lines()
            .flat_map(|line| line.split('|'))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

pub enum ModDetailAction {
    None,
    Back,
    ToggleEnabled(bool),
    InstallOrUpdate { is_update: bool },
    Uninstall,
    SaveSettings,
    SaveAdvanced,
    SaveSource,
    Compile { dry_run: bool },
    ReloadSource,
    ForkToCustom { new_id: String, new_name: String },
    SetOriginProtected(bool),
    ResetToOrigin,
}

pub fn render_mod_detail_view(
    ui: &mut Ui,
    state: &mut ModDetailState,
    installed: Option<&InstalledMod>,
    catalog: Option<&CatalogMod>,
    is_busy: bool,
    is_admin: bool,
) -> ModDetailAction {
    let p = theme::palette(ui.ctx());
    let mut action = ModDetailAction::None;

    // Quick Alt+1..4 tab navigation inside Mod Detail
    if !state.fork_modal_open {
        ui.input_mut(|i| {
            if i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::ALT,
                egui::Key::Num1,
            )) {
                state.active_tab = DetailTab::Details;
            } else if i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::ALT,
                egui::Key::Num2,
            )) {
                state.active_tab = DetailTab::Settings;
            } else if i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::ALT,
                egui::Key::Num3,
            )) {
                state.active_tab = DetailTab::Source;
            } else if i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::ALT,
                egui::Key::Num4,
            )) {
                state.active_tab = DetailTab::Advanced;
            }
        });
    }

    let is_installed = installed.is_some();

    // Resolve best metadata from installed, parsed source, or catalog
    let meta: ModMetadata = if let Some(inst) = installed {
        if !inst.metadata.name.is_empty() {
            inst.metadata.clone()
        } else if let Some(cat) = catalog {
            cat.metadata.clone()
        } else {
            inst.metadata.clone()
        }
    } else if let Some(parsed) = &state.parsed_source {
        parsed.metadata.clone()
    } else if let Some(cat) = catalog {
        cat.metadata.clone()
    } else {
        ModMetadata {
            id: state.mod_id.clone(),
            name: state.mod_id.clone(),
            ..Default::default()
        }
    };

    let display_name = if !meta.name.is_empty() {
        meta.name.as_str()
    } else {
        state.mod_id.as_str()
    };

    let installed_ver = installed.map(|i| i.version.as_str()).unwrap_or("");
    let catalog_ver = catalog.map(|c| c.metadata.version.as_str()).unwrap_or("");
    let has_update = is_installed
        && !catalog_ver.is_empty()
        && !installed_ver.is_empty()
        && catalog_ver != installed_ver;

    let schema: Vec<SettingSchema> = if let Some(inst) = installed {
        if !inst.settings_schema.is_empty() {
            inst.settings_schema.clone()
        } else {
            state
                .parsed_source
                .as_ref()
                .map(|ps| ps.settings_schema.clone())
                .unwrap_or_default()
        }
    } else {
        state
            .parsed_source
            .as_ref()
            .map(|ps| ps.settings_schema.clone())
            .unwrap_or_default()
    };
    let settings_count = count_schema_settings(&schema);

    // -----------------------------------------------------------------------
    // 1. Clean Breadcrumb Row (`← Back to Installed` + `Esc` chip)
    // -----------------------------------------------------------------------
    ui.horizontal(|ui| {
        let back_label = match state.return_to {
            ReturnTab::Installed => "← Back to Installed",
            ReturnTab::Explore => "← Back to Explore",
        };
        if theme::ghost_button(ui, back_label).clicked() {
            action = ModDetailAction::Back;
        }
        theme::kbd_chip(ui, "Esc");
        ui.label(RichText::new("/").color(p.text_muted).size(12.5));
        ui.label(
            RichText::new(theme::truncate_text(display_name, 48))
                .color(p.text_secondary)
                .size(12.5),
        );

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if is_busy {
                ui.label(RichText::new("Working...").color(p.text_muted).size(12.0));
                ui.spinner();
            }
        });
    });

    ui.add_space(10.0);

    // -----------------------------------------------------------------------
    // 2. Crisp Hero Header Card
    // -----------------------------------------------------------------------
    theme::card_frame_for(&p)
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Top identity + live enable/disable toggle row
            ui.horizontal(|ui| {
                theme::mod_avatar_sized(ui, &state.mod_id, display_name, 48.0);
                ui.add_space(10.0);

                // Middle identity stack
                let right_reserve = if is_installed { 160.0 } else { 12.0 };
                let id_w = (ui.available_width() - right_reserve).max(200.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(id_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_max_width(id_w);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(theme::heading_text(display_name, 21.0, p.text_primary));

                            let ver_display = if !installed_ver.is_empty() {
                                installed_ver
                            } else {
                                &meta.version
                            };
                            if !ver_display.is_empty() {
                                theme::badge(
                                    ui,
                                    &format!("v{}", ver_display),
                                    p.bg_surface,
                                    p.text_secondary,
                                );
                            }

                            if has_update && !installed.map(|i| i.is_custom).unwrap_or(false) {
                                theme::badge(
                                    ui,
                                    &format!("Update v{}", catalog_ver),
                                    p.warning_soft,
                                    p.warning,
                                );
                            }

                            if let Some(inst) = installed {
                                if inst.is_custom {
                                    theme::badge(ui, "Custom", p.purple_soft, p.purple);
                                } else if inst.origin_protected {
                                    theme::badge(ui, "Protected", p.accent_soft, p.accent);
                                }
                            }
                        });

                        ui.add_space(4.0);

                        // Author, ID (1-click copy), stats & target process pills
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            let id_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(&state.mod_id)
                                            .color(p.text_muted)
                                            .monospace()
                                            .size(11.5),
                                    )
                                    .fill(p.bg_surface)
                                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(0.0, 20.0)),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Click to copy Mod ID");
                            if id_btn.clicked() {
                                ui.ctx().copy_text(state.mod_id.clone());
                            }

                            if !meta.author.is_empty() {
                                ui.label(
                                    RichText::new(format!("•  by {}", meta.author))
                                        .color(p.text_secondary)
                                        .size(12.5),
                                );
                            }

                            if let Some(cat) = catalog {
                                ui.label(
                                    RichText::new(format!(
                                        "•  {} users",
                                        theme::format_users(cat.users)
                                    ))
                                    .color(p.text_secondary)
                                    .size(12.5),
                                );
                                if cat.rating_users > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "•  ★ {:.1} ({})",
                                            cat.stars(),
                                            cat.rating_users
                                        ))
                                        .color(p.warning)
                                        .family(theme::font_semibold())
                                        .size(12.5),
                                    );
                                }
                            }

                            let includes = if !meta.include.is_empty() {
                                &meta.include
                            } else if let Some(inst) = installed {
                                &inst.include
                            } else {
                                &meta.include
                            };
                            if !includes.is_empty() {
                                ui.label(RichText::new("•").color(p.text_muted).size(12.0));
                                for proc_name in includes.iter().take(2) {
                                    theme::chip(ui, proc_name);
                                }
                                if includes.len() > 2 {
                                    ui.label(
                                        RichText::new(format!("+{}", includes.len() - 2))
                                            .color(p.text_muted)
                                            .size(11.5),
                                    );
                                }
                            }
                        });
                    },
                );

                // Right-aligned prominent Enable / Disable live toggle capsule
                if let Some(inst) = installed {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut enabled = inst.is_enabled();
                        Frame::NONE
                            .fill(p.bg_surface)
                            .stroke(Stroke::new(
                                1.0_f32,
                                if enabled {
                                    p.border_strong
                                } else {
                                    p.border_subtle
                                },
                            ))
                            .corner_radius(CornerRadius::same(18))
                            .inner_margin(Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.label(theme::heading_text(
                                        if enabled { "Enabled" } else { "Disabled" },
                                        12.5,
                                        if enabled { p.success } else { p.text_muted },
                                    ));
                                    ui.add_enabled_ui(!is_busy, |ui| {
                                        if theme::toggle_switch(ui, &mut enabled).changed() {
                                            action = ModDetailAction::ToggleEnabled(enabled);
                                        }
                                    });
                                });
                            });
                    });
                }
            });

            // Hairline divider separating Hero Identity from Actions
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);

            // Clean Action Strip: Primary CTA on left, secondary utilities, subtle danger on right
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                if let Some(inst) = installed {
                    // Primary CTA
                    if has_update && !inst.is_custom {
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if theme::primary_button(ui, &format!("Update to v{}", catalog_ver))
                                .on_hover_text(format!(
                                    "Upgrade from v{} → v{}",
                                    installed_ver, catalog_ver
                                ))
                                .clicked()
                            {
                                action = ModDetailAction::InstallOrUpdate { is_update: true };
                            }
                            if theme::secondary_button(ui, "Recompile").clicked() {
                                action = ModDetailAction::Compile { dry_run: false };
                            }
                        });
                    } else {
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if theme::primary_button(ui, "Recompile").clicked() {
                                action = ModDetailAction::Compile { dry_run: false };
                            }
                        });
                    }

                    // Secondary non-destructive actions
                    if !inst.is_custom {
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if theme::secondary_button(ui, "Fork to Custom")
                                .on_hover_text(
                                    "Clone into a standalone local-* custom mod so you can freely modify it",
                                )
                                .clicked()
                            {
                                state.fork_new_id = format!("local-{}-custom", state.mod_id);
                                state.fork_new_name = format!("{} (Custom)", display_name);
                                state.fork_modal_open = true;
                            }
                        });

                        ui.add_space(4.0);
                        let mut protected = inst.origin_protected;
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if ui
                                .checkbox(&mut protected, "Protect from Origin")
                                .on_hover_text(
                                    "Protect from Origin Auto-Update: keep your local source modifications safe during Realtime Origin Sync",
                                )
                                .changed()
                            {
                                action = ModDetailAction::SetOriginProtected(protected);
                            }
                        });
                    }

                    // Right-aligned subtle danger triggers (always require inline confirmation)
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if !state.confirm_uninstall
                                && theme::danger_subtle_button(ui, "Uninstall").clicked()
                            {
                                state.confirm_uninstall = true;
                                state.confirm_reset_origin = false;
                            }

                            if !inst.is_custom
                                && inst.origin_protected
                                && !state.confirm_reset_origin
                                && theme::danger_subtle_button(ui, "Reset to Origin")
                                    .on_hover_text(
                                        "Re-download official source from Origin, clear protection, and recompile",
                                    )
                                    .clicked()
                            {
                                state.confirm_reset_origin = true;
                                state.confirm_uninstall = false;
                            }
                        });
                    });
                } else {
                    ui.add_enabled_ui(!is_busy, |ui| {
                        let install_label = if !catalog_ver.is_empty() {
                            format!("Install v{}", catalog_ver)
                        } else {
                            "Install Mod".to_string()
                        };
                        if theme::primary_button(ui, &install_label).clicked() {
                            action = ModDetailAction::InstallOrUpdate { is_update: false };
                        }
                    });
                    ui.label(
                        RichText::new("Downloads official source, compiles locally, and activates live.")
                            .color(p.text_muted)
                            .size(12.5),
                    );
                }
            });

            // Inline confirmation strip for Uninstall
            if state.confirm_uninstall {
                ui.add_space(10.0);
                match render_inline_confirm_bar(
                    ui,
                    &format!(
                        "Uninstall \"{}\"? Its compiled DLL will be removed and active hooks unloaded.",
                        display_name
                    ),
                    "Confirm Uninstall",
                    is_busy,
                ) {
                    Some(true) => {
                        state.confirm_uninstall = false;
                        action = ModDetailAction::Uninstall;
                    }
                    Some(false) => {
                        state.confirm_uninstall = false;
                    }
                    None => {}
                }
            }

            // Inline confirmation strip for Reset to Origin
            if state.confirm_reset_origin {
                ui.add_space(10.0);
                match render_inline_confirm_bar(
                    ui,
                    "Reset to official Origin source? Local C++ modifications will be overwritten and Origin Protection cleared.",
                    "Confirm Reset to Origin",
                    is_busy,
                ) {
                    Some(true) => {
                        state.confirm_reset_origin = false;
                        action = ModDetailAction::ResetToOrigin;
                    }
                    Some(false) => {
                        state.confirm_reset_origin = false;
                    }
                    None => {}
                }
            }
        });

    // Fork to Custom modal (clean & validated)
    if state.fork_modal_open {
        let mut open = true;
        let mut close_requested = false;
        egui::Window::new("Fork Mod to Custom")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(470.0, 220.0))
            .show(ui.ctx(), |ui| {
                ui.label(
                    RichText::new(
                        "Clone this official mod into an independent local-* custom mod so you can edit C++ freely without Origin Sync overwriting it.",
                    )
                    .color(p.text_secondary)
                    .size(12.5),
                );
                ui.add_space(12.0);
                egui::Grid::new("fork_mod_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(theme::heading_text("New Mod ID", 12.5, p.text_primary));
                        ui.add(
                            egui::TextEdit::singleline(&mut state.fork_new_id)
                                .hint_text("local-my-mod")
                                .desired_width(310.0),
                        );
                        ui.end_row();
                        ui.label(theme::heading_text("Display Name", 12.5, p.text_primary));
                        ui.add(
                            egui::TextEdit::singleline(&mut state.fork_new_name)
                                .hint_text("My Custom Mod")
                                .desired_width(310.0),
                        );
                        ui.end_row();
                    });

                let trimmed_id = state.fork_new_id.trim();
                let valid_id = !trimmed_id.is_empty()
                    && trimmed_id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');

                ui.add_space(8.0);
                if trimmed_id.is_empty() {
                    ui.label(
                        RichText::new("Enter a unique ID (letters, numbers, hyphens).")
                            .color(p.text_muted)
                            .size(11.5),
                    );
                } else if !valid_id {
                    ui.label(
                        RichText::new(
                            "Mod ID may only contain ASCII letters, numbers, '-' and '_'.",
                        )
                        .color(p.danger)
                        .size(11.5),
                    );
                } else {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Source file:").color(p.text_muted).size(11.5));
                        ui.label(
                            RichText::new(format!("{}.wh.cpp", trimmed_id))
                                .color(p.accent)
                                .monospace()
                                .size(11.5),
                        );
                    });
                }

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(valid_id, |ui| {
                            if theme::primary_button(ui, "Fork & Open Editor").clicked() {
                                action = ModDetailAction::ForkToCustom {
                                    new_id: trimmed_id.to_string(),
                                    new_name: state.fork_new_name.trim().to_string(),
                                };
                                close_requested = true;
                            }
                        });
                        if theme::secondary_button(ui, "Cancel").clicked() {
                            close_requested = true;
                        }
                    });
                });
            });
        state.fork_modal_open = open && !close_requested;
    }

    ui.add_space(12.0);

    // -----------------------------------------------------------------------
    // 3. Clean Segmented Tab Bar (`Overview`, `Settings (N)`, `Code & Build`, `Advanced`)
    // -----------------------------------------------------------------------
    ui.horizontal(|ui| {
        Frame::NONE
            .fill(p.bg_surface)
            .stroke(Stroke::new(1.0_f32, p.border_subtle))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    if detail_segmented_tab(
                        ui,
                        "Overview",
                        None,
                        state.active_tab == DetailTab::Details,
                        false,
                    )
                    .clicked()
                    {
                        state.active_tab = DetailTab::Details;
                    }

                    let settings_badge = if settings_count > 0 {
                        Some(settings_count)
                    } else {
                        None
                    };
                    if detail_segmented_tab(
                        ui,
                        "Settings",
                        settings_badge,
                        state.active_tab == DetailTab::Settings,
                        state.settings_state.dirty,
                    )
                    .clicked()
                    {
                        state.active_tab = DetailTab::Settings;
                    }

                    if detail_segmented_tab(
                        ui,
                        "Code & Build",
                        None,
                        state.active_tab == DetailTab::Source,
                        state.source_state.dirty,
                    )
                    .clicked()
                    {
                        state.active_tab = DetailTab::Source;
                    }

                    if detail_segmented_tab(
                        ui,
                        "Advanced",
                        None,
                        state.active_tab == DetailTab::Advanced,
                        state.adv_dirty,
                    )
                    .clicked()
                    {
                        state.active_tab = DetailTab::Advanced;
                    }
                });
            });
    });

    ui.add_space(12.0);

    // -----------------------------------------------------------------------
    // 4. Active Tab Content
    // -----------------------------------------------------------------------
    match state.active_tab {
        DetailTab::Details => {
            render_details_tab(ui, state, installed, catalog, &meta);
        }
        DetailTab::Settings => {
            match render_settings_editor(
                ui,
                &mut state.settings_state,
                &schema,
                is_installed,
                is_busy,
            ) {
                SettingsAction::Save => action = ModDetailAction::SaveSettings,
                SettingsAction::None => {}
            }
        }
        DetailTab::Source => {
            let is_custom = installed.map(|i| i.is_custom).unwrap_or(false);
            let origin_protected = installed.map(|i| i.origin_protected).unwrap_or(false);
            match render_source_editor(
                ui,
                &mut state.source_state,
                &state.mod_id,
                is_installed,
                is_custom,
                origin_protected,
                is_admin,
            ) {
                SourceAction::SaveSource => action = ModDetailAction::SaveSource,
                SourceAction::Compile { dry_run } => action = ModDetailAction::Compile { dry_run },
                SourceAction::ReloadSource => action = ModDetailAction::ReloadSource,
                SourceAction::None => {}
            }
        }
        DetailTab::Advanced => {
            match render_advanced_tab(ui, state, installed, is_busy) {
                AdvancedAction::Save => action = ModDetailAction::SaveAdvanced,
                AdvancedAction::Install => {
                    action = ModDetailAction::InstallOrUpdate { is_update: false };
                }
                AdvancedAction::None => {}
            }
        }
    }

    action
}

fn detail_segmented_tab(
    ui: &mut Ui,
    label: &str,
    count: Option<usize>,
    selected: bool,
    has_unsaved_dot: bool,
) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let resp = theme::segmented_tab(ui, label, count, selected);

    if ui.is_rect_visible(resp.rect) {
        let painter = ui.painter();
        // Crisp 2px accent underline on the active tab
        if selected {
            let inset = 10.0;
            let bar = egui::Rect::from_min_max(
                egui::pos2(resp.rect.left() + inset, resp.rect.bottom() - 2.5),
                egui::pos2(resp.rect.right() - inset, resp.rect.bottom() - 0.5),
            );
            painter.rect_filled(bar, CornerRadius::same(2), p.accent);
        }
        // Subtle amber unsaved indicator dot in upper-right corner
        if has_unsaved_dot {
            let dot = egui::pos2(resp.rect.right() - 6.0, resp.rect.top() + 6.0);
            painter.circle_filled(dot, 3.0, p.warning);
        }
    }

    resp
}

fn render_inline_confirm_bar(
    ui: &mut Ui,
    message: &str,
    confirm_label: &str,
    is_busy: bool,
) -> Option<bool> {
    let p = theme::palette(ui.ctx());
    let mut decision = None;
    Frame::NONE
        .fill(p.danger_soft)
        .stroke(Stroke::new(1.0_f32, p.danger))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::heading_text(message, 12.5, p.text_primary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!is_busy, |ui| {
                        if theme::danger_button(ui, confirm_label).clicked() {
                            decision = Some(true);
                        }
                    });
                    if theme::secondary_button(ui, "Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            });
        });
    decision
}

// ---------------------------------------------------------------------------
// Overview Tab (Metadata Summary + Editorial Markdown README)
// ---------------------------------------------------------------------------

fn render_details_tab(
    ui: &mut Ui,
    state: &ModDetailState,
    installed: Option<&InstalledMod>,
    catalog: Option<&CatalogMod>,
    meta: &ModMetadata,
) {
    let p = theme::palette(ui.ctx());

    // Compact 2-column Metadata Card
    theme::section_frame_for(&p)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            if !meta.description.is_empty() {
                ui.label(
                    RichText::new(&meta.description)
                        .color(p.text_primary)
                        .size(14.0),
                );
                ui.add_space(10.0);
            }

            egui::Grid::new("mod_meta_grid")
                .num_columns(2)
                .spacing([20.0, 7.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Target Processes").color(p.text_muted).size(12.5));
                    ui.horizontal_wrapped(|ui| {
                        let includes = if !meta.include.is_empty() {
                            &meta.include
                        } else if let Some(inst) = installed {
                            &inst.include
                        } else {
                            &meta.include
                        };
                        if includes.is_empty() {
                            ui.label(
                                RichText::new("* (all processes)")
                                    .color(p.text_secondary)
                                    .size(12.5),
                            );
                        } else {
                            for proc_name in includes {
                                theme::chip(ui, proc_name);
                            }
                        }
                    });
                    ui.end_row();

                    if !meta.exclude.is_empty() {
                        ui.label(
                            RichText::new("Excluded Processes")
                                .color(p.text_muted)
                                .size(12.5),
                        );
                        ui.horizontal_wrapped(|ui| {
                            for proc_name in &meta.exclude {
                                theme::chip(ui, proc_name);
                            }
                        });
                        ui.end_row();
                    }

                    ui.label(RichText::new("Architecture").color(p.text_muted).size(12.5));
                    let arch_str = if !meta.architecture.is_empty() {
                        meta.architecture.join(", ")
                    } else if let Some(inst) = installed {
                        if inst.architecture.is_empty() {
                            "x86 + x86-64 (32 & 64-bit)".to_string()
                        } else {
                            inst.architecture.clone()
                        }
                    } else {
                        "x86 + x86-64".to_string()
                    };
                    ui.label(
                        RichText::new(arch_str)
                            .color(p.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                    ui.end_row();

                    if let Some(opts) = &meta.compiler_options {
                        if !opts.is_empty() {
                            ui.label(
                                RichText::new("Compiler Flags")
                                    .color(p.text_muted)
                                    .size(12.5),
                            );
                            ui.label(
                                RichText::new(opts)
                                    .color(p.text_secondary)
                                    .monospace()
                                    .size(12.0),
                            );
                            ui.end_row();
                        }
                    }

                    if let Some(cat) = catalog {
                        ui.label(
                            RichText::new("Published / Updated")
                                .color(p.text_muted)
                                .size(12.5),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{}   •   Updated {}",
                                theme::format_epoch_ms(cat.published_ms),
                                theme::format_epoch_ms(cat.updated_ms)
                            ))
                            .color(p.text_secondary)
                            .size(12.5),
                        );
                        ui.end_row();
                    }

                    let src_folder = installed
                        .and_then(|i| i.source_path.as_ref())
                        .and_then(|p| p.parent());
                    let has_links = meta.github.is_some()
                        || meta.homepage.is_some()
                        || meta.twitter.is_some()
                        || src_folder.is_some();
                    if has_links {
                        ui.label(RichText::new("Links").color(p.text_muted).size(12.5));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            if let Some(gh) = &meta.github {
                                if ui
                                    .link(RichText::new("GitHub ↗").color(p.accent).size(12.5))
                                    .on_hover_text(gh)
                                    .clicked()
                                {
                                    let _ = open::that(gh);
                                }
                            }
                            if let Some(hp) = &meta.homepage {
                                if ui
                                    .link(RichText::new("Homepage ↗").color(p.accent).size(12.5))
                                    .on_hover_text(hp)
                                    .clicked()
                                {
                                    let _ = open::that(hp);
                                }
                            }
                            if let Some(tw) = &meta.twitter {
                                if ui
                                    .link(
                                        RichText::new("Twitter / X ↗").color(p.accent).size(12.5),
                                    )
                                    .on_hover_text(tw)
                                    .clicked()
                                {
                                    let _ = open::that(tw);
                                }
                            }
                            if let Some(folder) = src_folder {
                                if ui
                                    .link(
                                        RichText::new("Open Source Folder ↗")
                                            .color(p.text_secondary)
                                            .size(12.5),
                                    )
                                    .on_hover_text(folder.display().to_string())
                                    .clicked()
                                {
                                    let _ = open::that(folder);
                                }
                            }
                        });
                        ui.end_row();
                    }
                });
        });

    ui.add_space(14.0);

    // Editorial README Card
    theme::card_frame_for(&p)
        .inner_margin(Margin::symmetric(20, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(theme::heading_text("Documentation", 15.0, p.text_primary));
                theme::badge(ui, "README", p.bg_surface, p.text_muted);
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(10.0);

            let readme = installed
                .filter(|i| !i.readme.trim().is_empty())
                .map(|i| i.readme.as_str())
                .or_else(|| {
                    state
                        .parsed_source
                        .as_ref()
                        .filter(|ps| !ps.readme.trim().is_empty())
                        .map(|ps| ps.readme.as_str())
                });

            if let Some(md) = readme {
                render_markdown_readme(ui, md);
            } else if state.source_state.loading_source {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Loading README from mod source...")
                            .color(p.text_secondary),
                    );
                });
            } else {
                theme::empty_state(
                    ui,
                    "No README Documentation",
                    "This mod does not include an embedded README section.",
                );
            }
        });
}

// ---------------------------------------------------------------------------
// Advanced Tab
// ---------------------------------------------------------------------------

enum AdvancedAction {
    None,
    Save,
    Install,
}

fn render_advanced_tab(
    ui: &mut Ui,
    state: &mut ModDetailState,
    installed: Option<&InstalledMod>,
    is_busy: bool,
) -> AdvancedAction {
    let p = theme::palette(ui.ctx());
    let mut act = AdvancedAction::None;

    let Some(inst) = installed else {
        theme::empty_state(
            ui,
            "Install Mod to Configure Advanced Options",
            "Logging switches and custom target process overrides become available once installed.",
        );
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            ui.add_enabled_ui(!is_busy, |ui| {
                if theme::primary_button(ui, "Install Mod Now").clicked() {
                    act = AdvancedAction::Install;
                }
            });
        });
        return act;
    };

    // Unsaved changes bar for Advanced tab
    if state.adv_dirty {
        Frame::NONE
            .fill(p.warning_soft)
            .stroke(Stroke::new(1.0_f32, p.warning))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    theme::status_badge(ui, "Unsaved changes", p.warning, p.bg_card, p.warning);
                    ui.label(
                        RichText::new("Save to update mod logging and process injection rules.")
                            .color(p.text_primary)
                            .size(13.0),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!is_busy, |ui| {
                            if theme::primary_button(ui, "Save Advanced Options").clicked() {
                                act = AdvancedAction::Save;
                            }
                            if theme::secondary_button(ui, "Discard").clicked() {
                                state.adv_logging = inst.logging_enabled;
                                state.adv_debug_logging = inst.debug_logging_enabled;
                                state.adv_custom_include = inst.custom_include.join("\n");
                                state.adv_custom_exclude = inst.custom_exclude.join("\n");
                                state.adv_custom_only = inst.include_exclude_custom_only;
                                state.adv_dirty = false;
                            }
                        });
                    });
                });
            });
        ui.add_space(12.0);
    }

    // Card 1: Diagnostics & Logging
    theme::card_frame_for(&p)
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(theme::heading_text(
                "Diagnostics & Logging",
                15.5,
                p.text_primary,
            ));
            ui.add_space(10.0);

            if render_advanced_toggle_row(
                ui,
                "Enable Mod Logging",
                "Write Wh_Log() diagnostic lines from this mod to the engine log.",
                &mut state.adv_logging,
                !is_busy,
            ) {
                state.adv_dirty = true;
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            if render_advanced_toggle_row(
                ui,
                "Enable Verbose Debug Logging",
                "Record low-level hook lifecycle and symbol resolution diagnostics (DebugLoggingEnabled).",
                &mut state.adv_debug_logging,
                !is_busy,
            ) {
                state.adv_dirty = true;
            }
        });

    ui.add_space(12.0);

    // Card 2: Target Process Overrides
    theme::card_frame_for(&p)
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(theme::heading_text(
                "Target Process Overrides",
                15.5,
                p.text_primary,
            ));
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Specify one executable name or wildcard per line (e.g. explorer.exe, *). Pipe-separated entries ('|') are also supported.",
                )
                .color(p.text_secondary)
                .size(12.5),
            );
            ui.add_space(12.0);

            ui.label(theme::heading_text(
                "Custom Process Inclusion List",
                13.0,
                p.text_primary,
            ));
            ui.add_space(4.0);
            if ui
                .add(
                    egui::TextEdit::multiline(&mut state.adv_custom_include)
                        .code_editor()
                        .desired_rows(3)
                        .desired_width(ui.available_width().min(580.0))
                        .hint_text("e.g. explorer.exe"),
                )
                .changed()
            {
                state.adv_dirty = true;
            }

            ui.add_space(10.0);
            ui.label(theme::heading_text(
                "Custom Process Exclusion List",
                13.0,
                p.text_primary,
            ));
            ui.add_space(4.0);
            if ui
                .add(
                    egui::TextEdit::multiline(&mut state.adv_custom_exclude)
                        .code_editor()
                        .desired_rows(3)
                        .desired_width(ui.available_width().min(580.0))
                        .hint_text("e.g. notepad.exe"),
                )
                .changed()
            {
                state.adv_dirty = true;
            }

            ui.add_space(12.0);
            if render_advanced_toggle_row(
                ui,
                "Use Custom Lists Only",
                "Ignore this mod's built-in @include / @exclude targets and rely strictly on the lists above.",
                &mut state.adv_custom_only,
                !is_busy,
            ) {
                state.adv_dirty = true;
            }

            if !state.adv_dirty {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!is_busy, |ui| {
                        if theme::secondary_button(ui, "Save Advanced Options").clicked() {
                            act = AdvancedAction::Save;
                        }
                    });
                    theme::status_badge(ui, "Saved", p.success, p.success_soft, p.success);
                });
            }
        });

    ui.add_space(12.0);

    // Card 3: Read-only Runtime Info
    theme::section_frame_for(&p)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(theme::heading_text(
                "Installed Mod Runtime Info",
                14.5,
                p.text_primary,
            ));
            ui.add_space(8.0);
            egui::Grid::new("mod_runtime_info_grid")
                .num_columns(2)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Compiled DLL").color(p.text_muted).size(12.5));
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&inst.library_file_name)
                                .color(p.text_primary)
                                .monospace()
                                .size(12.0),
                        );
                        if !inst.library_file_name.is_empty()
                            && theme::ghost_button(ui, "Copy").clicked()
                        {
                            ui.ctx().copy_text(inst.library_file_name.clone());
                        }
                    });
                    ui.end_row();

                    ui.label(RichText::new("Source File").color(p.text_muted).size(12.5));
                    let src_text = inst
                        .source_path
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "Not found".to_string());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&src_text)
                                .color(p.text_secondary)
                                .monospace()
                                .size(12.0),
                        );
                        if let Some(path) = &inst.source_path {
                            if theme::ghost_button(ui, "Copy").clicked() {
                                ui.ctx().copy_text(path.display().to_string());
                            }
                            if let Some(parent) = path.parent() {
                                if theme::ghost_button(ui, "Open Folder ↗").clicked() {
                                    let _ = open::that(parent);
                                }
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(
                        RichText::new("SettingsChangeTime")
                            .color(p.text_muted)
                            .size(12.5),
                    );
                    ui.label(
                        RichText::new(inst.settings_change_time.to_string())
                            .color(p.text_secondary)
                            .monospace()
                            .size(12.0),
                    );
                    ui.end_row();
                });
        });

    act
}

fn render_advanced_toggle_row(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    value: &mut bool,
    enabled: bool,
) -> bool {
    let p = theme::palette(ui.ctx());
    let mut changed = false;
    let left_w = (ui.available_width() - 96.0).max(180.0);

    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(left_w, 0.0),
            Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_max_width(left_w);
                ui.label(theme::heading_text(title, 13.5, p.text_primary));
                ui.label(RichText::new(subtitle).color(p.text_secondary).size(12.0));
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                if theme::toggle_switch(ui, value).changed() {
                    changed = true;
                }
            });
        });
    });

    changed
}

// ---------------------------------------------------------------------------
// Editorial Markdown Renderer for Windhawk READMEs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum InlineSpan {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
    Link { label: String, url: String },
}

fn render_markdown_readme(ui: &mut Ui, markdown: &str) {
    let p = theme::palette(ui.ctx());
    let lines: Vec<&str> = markdown.lines().collect();
    let mut idx = 0;
    let mut block_counter: usize = 0;

    while idx < lines.len() {
        let raw_line = lines[idx];
        let trimmed = raw_line.trim();

        // 1. Fenced code block (```lang ... ```)
        if let Some(lang_rest) = trimmed.strip_prefix("```") {
            let lang = lang_rest.trim().to_string();
            let mut code_buf = String::new();
            idx += 1;
            while idx < lines.len() {
                if lines[idx].trim().starts_with("```") {
                    idx += 1;
                    break;
                }
                if !code_buf.is_empty() {
                    code_buf.push('\n');
                }
                code_buf.push_str(lines[idx]);
                idx += 1;
            }
            block_counter += 1;
            render_md_code_block(ui, &lang, &code_buf, block_counter);
            ui.add_space(8.0);
            continue;
        }

        // 2. Empty line -> clean paragraph spacing
        if trimmed.is_empty() {
            ui.add_space(6.0);
            idx += 1;
            continue;
        }

        // 3. Horizontal rule (--- / *** / ___)
        if is_horizontal_rule(trimmed) {
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(6.0);
            idx += 1;
            continue;
        }

        // 4. Headings (# / ## / ### / ####)
        if let Some(h) = trimmed.strip_prefix("#### ") {
            ui.add_space(6.0);
            ui.label(theme::heading_text(clean_plain_inline(h), 13.5, p.text_primary));
            ui.add_space(2.0);
            idx += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            ui.add_space(10.0);
            ui.label(theme::heading_text(clean_plain_inline(h), 14.5, p.accent));
            ui.add_space(3.0);
            idx += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            ui.add_space(14.0);
            ui.label(theme::heading_text(clean_plain_inline(h), 16.5, p.text_primary));
            ui.add_space(2.0);
            let rect = ui.available_rect_before_wrap();
            ui.painter().line_segment(
                [
                    egui::pos2(rect.left(), rect.top()),
                    egui::pos2(rect.right(), rect.top()),
                ],
                Stroke::new(1.0_f32, p.border_subtle),
            );
            ui.add_space(6.0);
            idx += 1;
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("# ") {
            ui.add_space(10.0);
            ui.label(theme::heading_text(clean_plain_inline(h), 19.0, p.text_primary));
            ui.add_space(4.0);
            idx += 1;
            continue;
        }

        // 5. Blockquotes (> ...)
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while idx < lines.len() {
                let t = lines[idx].trim();
                if let Some(rest) = t.strip_prefix('>') {
                    quote_lines.push(rest.trim());
                    idx += 1;
                } else {
                    break;
                }
            }
            let combined = quote_lines.join(" ");
            render_md_blockquote(ui, &combined);
            ui.add_space(6.0);
            continue;
        }

        // 6. Image links (`![alt](url)` or linked `[![alt](img)](href)`)
        if let Some((alt, url)) = parse_md_image_line(trimmed) {
            render_md_image_card(ui, alt, url);
            ui.add_space(6.0);
            idx += 1;
            continue;
        }

        // 7. Unordered list items (`- ` / `* `, supporting nested indentation)
        let leading_spaces = raw_line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        if let Some(bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let indent = if leading_spaces >= 2 { 24.0 } else { 8.0 };
            let glyph = if leading_spaces >= 2 { "◦" } else { "•" };
            ui.horizontal_top(|ui| {
                ui.add_space(indent);
                ui.label(RichText::new(glyph).color(p.accent).size(13.5));
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    render_inline_markdown(ui, bullet, 13.5);
                });
            });
            ui.add_space(3.0);
            idx += 1;
            continue;
        }

        // 8. Ordered list items (`1. `, `2. `, ...)
        if let Some((num, rest)) = split_ordered_list_item(trimmed) {
            let indent = if leading_spaces >= 2 { 24.0 } else { 8.0 };
            ui.horizontal_top(|ui| {
                ui.add_space(indent);
                ui.label(
                    RichText::new(format!("{}.", num))
                        .color(p.accent)
                        .family(theme::font_semibold())
                        .size(13.0),
                );
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    render_inline_markdown(ui, rest, 13.5);
                });
            });
            ui.add_space(3.0);
            idx += 1;
            continue;
        }

        // 9. Normal paragraph (coalesce consecutive plain lines for editorial flow)
        let mut para_lines = vec![trimmed];
        idx += 1;
        while idx < lines.len() {
            let next = lines[idx].trim();
            if next.is_empty()
                || next.starts_with("```")
                || next.starts_with('#')
                || next.starts_with('>')
                || next.starts_with("- ")
                || next.starts_with("* ")
                || next.starts_with("+ ")
                || is_horizontal_rule(next)
                || parse_md_image_line(next).is_some()
                || split_ordered_list_item(next).is_some()
            {
                break;
            }
            para_lines.push(next);
            idx += 1;
        }
        let paragraph = para_lines.join(" ");
        render_inline_markdown(ui, &paragraph, 13.5);
        ui.add_space(6.0);
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    trimmed.chars().all(|c| c == '-')
        || trimmed.chars().all(|c| c == '*')
        || trimmed.chars().all(|c| c == '_')
}

fn split_ordered_list_item(trimmed: &str) -> Option<(&str, &str)> {
    let dot_idx = trimmed.find(". ")?;
    if dot_idx == 0 || dot_idx > 4 {
        return None;
    }
    let num = &trimmed[..dot_idx];
    if num.chars().all(|c| c.is_ascii_digit()) {
        Some((num, trimmed[dot_idx + 2..].trim()))
    } else {
        None
    }
}

fn parse_md_image_line(trimmed: &str) -> Option<(&str, &str)> {
    // Handle linked image: [![alt](img_url)](target_url)
    if let Some(inner) = trimmed.strip_prefix("[![") {
        let alt_end = inner.find("](")?;
        let alt = &inner[..alt_end];
        let after_alt = &inner[alt_end + 2..];
        if let Some(link_split) = after_alt.find(")](") {
            let href = after_alt[link_split + 3..].strip_suffix(')')?;
            return Some((if alt.is_empty() { "Screenshot" } else { alt }, href));
        }
    }
    // Handle standard image: ![alt](url)
    if let Some(inner) = trimmed.strip_prefix("![") {
        let alt_end = inner.find("](")?;
        let alt = &inner[..alt_end];
        let url = inner[alt_end + 2..].strip_suffix(')')?;
        return Some((if alt.is_empty() { "Screenshot" } else { alt }, url));
    }
    None
}

fn render_md_code_block(ui: &mut Ui, lang: &str, code: &str, block_id: usize) {
    let p = theme::palette(ui.ctx());
    let trimmed_code = code.trim_end();

    Frame::NONE
        .fill(p.bg_code)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Top micro bar: language tag + 1-click Copy button
            Frame::NONE
                .fill(p.bg_surface)
                .corner_radius(CornerRadius {
                    nw: 8,
                    ne: 8,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let tag = if lang.is_empty() { "code" } else { lang };
                        ui.label(
                            RichText::new(tag)
                                .color(p.text_muted)
                                .monospace()
                                .size(11.0),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let copy_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Copy")
                                            .color(p.text_secondary)
                                            .size(11.5),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(Vec2::new(0.0, 20.0)),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Copy code block");
                            if copy_btn.clicked() {
                                ui.ctx().copy_text(trimmed_code.to_string());
                            }
                        });
                    });
                });

            Frame::NONE
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt(("readme_code_block", block_id))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(trimmed_code)
                                    .monospace()
                                    .size(12.0)
                                    .color(p.text_primary),
                            );
                        });
                });
        });
}

fn render_md_blockquote(ui: &mut Ui, text: &str) {
    let p = theme::palette(ui.ctx());
    let resp = Frame::NONE
        .fill(p.bg_surface)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin {
            left: 16,
            right: 12,
            top: 9,
            bottom: 9,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            render_inline_markdown(ui, text, 13.0);
        });

    let rect = resp.response.rect;
    let bar = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 3.0, rect.top() + 5.0),
        egui::pos2(rect.left() + 6.5, rect.bottom() - 5.0),
    );
    ui.painter()
        .rect_filled(bar, CornerRadius::same(2), p.accent);
}

fn render_md_image_card(ui: &mut Ui, alt: &str, url: &str) {
    let p = theme::palette(ui.ctx());
    Frame::NONE
        .fill(p.bg_surface)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                theme::badge(ui, "IMG", p.accent_soft, p.accent);
                ui.label(RichText::new(alt).color(p.text_secondary).size(12.5));
                if ui
                    .link(RichText::new("View image ↗").color(p.accent).size(12.5))
                    .on_hover_text(url)
                    .clicked()
                {
                    let _ = open::that(url);
                }
            });
        });
}

/// Render rich editorial inline markdown (Semibold bold, italic, highlighted inline code,
/// and clickable links) with zero raw `#`/`**`/`\`` clutter.
fn render_inline_markdown(ui: &mut Ui, line: &str, size: f32) {
    let p = theme::palette(ui.ctx());
    let spans = parse_inline_spans(line);
    let has_links = spans.iter().any(|s| matches!(s, InlineSpan::Link { .. }));

    if !has_links {
        // Pure LayoutJob gives browser-grade typographic line wrapping across mixed spans!
        let mut job = egui::text::LayoutJob::default();
        for span in spans {
            append_span_to_job(&mut job, &span, size, &p);
        }
        ui.label(job);
    } else {
        // Flow prose words and clickable links seamlessly on the same baseline
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for span in spans {
                match span {
                    InlineSpan::Link { label, url } => {
                        if ui
                            .link(RichText::new(&label).color(p.accent).size(size))
                            .on_hover_text(&url)
                            .clicked()
                        {
                            let _ = open::that(&url);
                        }
                    }
                    InlineSpan::Code(code) => {
                        let mut job = egui::text::LayoutJob::default();
                        append_span_to_job(&mut job, &InlineSpan::Code(code), size, &p);
                        ui.label(job);
                    }
                    InlineSpan::Text(t) => {
                        for chunk in split_keep_spaces(&t) {
                            ui.label(RichText::new(chunk).color(p.text_primary).size(size));
                        }
                    }
                    InlineSpan::Bold(t) => {
                        for chunk in split_keep_spaces(&t) {
                            ui.label(theme::heading_text(chunk, size, p.text_primary));
                        }
                    }
                    InlineSpan::Italic(t) => {
                        for chunk in split_keep_spaces(&t) {
                            ui.label(
                                RichText::new(chunk)
                                    .color(p.text_secondary)
                                    .italics()
                                    .size(size),
                            );
                        }
                    }
                }
            }
        });
    }
}

fn split_keep_spaces(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b' ' {
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            out.push(&s[start..i]);
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        out.push(&s[start..]);
    }
    out
}

fn append_span_to_job(
    job: &mut egui::text::LayoutJob,
    span: &InlineSpan,
    size: f32,
    p: &theme::Palette,
) {
    match span {
        InlineSpan::Text(t) => {
            job.append(
                t,
                0.0,
                TextFormat {
                    font_id: FontId::new(size, FontFamily::Proportional),
                    color: p.text_primary,
                    ..Default::default()
                },
            );
        }
        InlineSpan::Bold(t) => {
            job.append(
                t,
                0.0,
                TextFormat {
                    font_id: FontId::new(size, theme::font_semibold()),
                    color: p.text_primary,
                    ..Default::default()
                },
            );
        }
        InlineSpan::Italic(t) => {
            job.append(
                t,
                0.0,
                TextFormat {
                    font_id: FontId::new(size, FontFamily::Proportional),
                    color: p.text_secondary,
                    italics: true,
                    ..Default::default()
                },
            );
        }
        InlineSpan::Code(t) => {
            job.append(
                &format!(" {} ", t),
                0.0,
                TextFormat {
                    font_id: FontId::new((size - 1.0).max(11.0), FontFamily::Monospace),
                    color: p.accent,
                    background: p.bg_code,
                    ..Default::default()
                },
            );
        }
        InlineSpan::Link { label, .. } => {
            job.append(
                label,
                0.0,
                TextFormat {
                    font_id: FontId::new(size, FontFamily::Proportional),
                    color: p.accent,
                    ..Default::default()
                },
            );
        }
    }
}

fn parse_inline_spans(input: &str) -> Vec<InlineSpan> {
    let mut spans: Vec<InlineSpan> = Vec::new();
    let mut text_buf = String::new();
    let mut rest = input;

    let flush_text = |buf: &mut String, out: &mut Vec<InlineSpan>| {
        if !buf.is_empty() {
            out.push(InlineSpan::Text(std::mem::take(buf)));
        }
    };

    while !rest.is_empty() {
        // Inline code: `code`
        if let Some(after_tick) = rest.strip_prefix('`') {
            if let Some(end) = after_tick.find('`') {
                flush_text(&mut text_buf, &mut spans);
                let code = &after_tick[..end];
                if !code.is_empty() {
                    spans.push(InlineSpan::Code(code.to_string()));
                }
                rest = &after_tick[end + 1..];
                continue;
            }
        }

        // Bold: **text** or __text__
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                flush_text(&mut text_buf, &mut spans);
                let bold = clean_plain_inline(&after[..end]);
                if !bold.is_empty() {
                    spans.push(InlineSpan::Bold(bold));
                }
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("__") {
            if let Some(end) = after.find("__") {
                flush_text(&mut text_buf, &mut spans);
                let bold = clean_plain_inline(&after[..end]);
                if !bold.is_empty() {
                    spans.push(InlineSpan::Bold(bold));
                }
                rest = &after[end + 2..];
                continue;
            }
        }

        // Markdown link: [label](url)
        if let Some(after_br) = rest.strip_prefix('[') {
            if let Some(mid) = after_br.find("](") {
                let label_raw = &after_br[..mid];
                let after_mid = &after_br[mid + 2..];
                if let Some(close_p) = after_mid.find(')') {
                    let url = after_mid[..close_p].trim();
                    if !url.is_empty() && !label_raw.contains('\n') {
                        flush_text(&mut text_buf, &mut spans);
                        spans.push(InlineSpan::Link {
                            label: clean_plain_inline(label_raw),
                            url: url.to_string(),
                        });
                        rest = &after_mid[close_p + 1..];
                        continue;
                    }
                }
            }
        }

        // Bare URL: https://... or http://...
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | '"' | '\''))
                .unwrap_or(rest.len());
            let mut url = &rest[..end];
            let trimmed_url = url.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':'));
            if !trimmed_url.is_empty() {
                url = trimmed_url;
                flush_text(&mut text_buf, &mut spans);
                spans.push(InlineSpan::Link {
                    label: url.to_string(),
                    url: url.to_string(),
                });
                rest = &rest[url.len()..];
                continue;
            }
        }

        // Italic: *text* (only when not followed by whitespace)
        if let Some(after) = rest.strip_prefix('*') {
            if !after.starts_with(' ') && !after.starts_with('*') {
                if let Some(end) = after.find('*') {
                    if end > 0 && !after[..end].ends_with(' ') {
                        flush_text(&mut text_buf, &mut spans);
                        spans.push(InlineSpan::Italic(after[..end].to_string()));
                        rest = &after[end + 1..];
                        continue;
                    }
                }
            }
        }

        // Advance one UTF-8 character safely
        let ch = rest.chars().next().unwrap();
        text_buf.push(ch);
        rest = &rest[ch.len_utf8()..];
    }

    flush_text(&mut text_buf, &mut spans);
    spans
}

fn clean_plain_inline(s: &str) -> String {
    let mut out = s.replace("**", "").replace("__", "").replace('`', "");
    while let Some(open_b) = out.find('[') {
        if let Some(mid) = out[open_b..].find("](") {
            let mid_abs = open_b + mid;
            if let Some(close_p) = out[mid_abs + 2..].find(')') {
                let close_abs = mid_abs + 2 + close_p;
                let label = out[open_b + 1..mid_abs].to_string();
                out.replace_range(open_b..=close_abs, &label);
                continue;
            }
        }
        break;
    }
    out.trim().to_string()
}

