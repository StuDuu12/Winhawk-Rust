use crate::ui::mod_detail::DetailTab;
use crate::ui::theme;
use eframe::egui::{self, RichText, Ui};
use std::collections::{HashMap, HashSet};
use winhawk_rust::{CatalogMod, InstalledMod, ModTemplate, OriginSyncConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum InstalledFilter {
    #[default]
    All,
    Active,
    Disabled,
    Updates,
    Custom,
}

#[derive(Debug, Clone)]
pub struct NewModModalState {
    pub open: bool,
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    pub include_processes: String,
    pub template: ModTemplate,
    pub error: Option<String>,
}

impl Default for NewModModalState {
    fn default() -> Self {
        Self {
            open: false,
            id: String::new(),
            name: String::new(),
            description: String::new(),
            author: String::new(),
            include_processes: "explorer.exe".to_string(),
            template: ModTemplate::Minimal,
            error: None,
        }
    }
}

impl NewModModalState {
    pub fn reset_and_open(&mut self) {
        *self = Self {
            open: true,
            ..Default::default()
        };
    }
}

pub enum InstalledAction {
    None,
    ToggleEnabled { mod_id: String, enabled: bool },
    OpenDetail { mod_id: String, tab: DetailTab },
    UpdateMod { mod_id: String },
    GoToExplore,
    GoToMigration,
    SyncOriginNow,
    UpdateAllOfficial,
    CreateCustomMod {
        id: String,
        name: String,
        description: String,
        author: String,
        include_processes: Vec<String>,
        template: ModTemplate,
    },
}

#[allow(clippy::too_many_arguments)]
pub fn render_installed_view(
    ui: &mut Ui,
    mods: &[InstalledMod],
    catalog_map: &HashMap<String, &CatalogMod>,
    search: &mut String,
    loading: bool,
    busy_mods: &HashSet<String>,
    is_standalone: bool,
    show_migration_banner: bool,
    origin_cfg: &OriginSyncConfig,
    origin_sync_busy: bool,
    new_mod_modal: &mut NewModModalState,
) -> InstalledAction {
    let mut action = InstalledAction::None;
    let p = theme::palette(ui.ctx());

    let enabled_count = mods.iter().filter(|m| m.is_enabled()).count();
    let disabled_count = mods.len().saturating_sub(enabled_count);
    let updates_count = mods
        .iter()
        .filter(|m| !m.is_custom && resolve_update_version(m, catalog_map).is_some())
        .count();
    let custom_count = mods.iter().filter(|m| m.is_custom).count();
    let pending_official = origin_cfg.pending_updates.len();

    // 1. Clean Page Header
    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::heading_text("Installed Mods", 22.0, p.text_primary));
                ui.add_space(6.0);
                if pending_official > 0 {
                    theme::status_badge(
                        ui,
                        &format!(
                            "{} official update{}",
                            pending_official,
                            if pending_official == 1 { "" } else { "s" }
                        ),
                        p.warning,
                        p.warning_soft,
                        p.warning,
                    );
                } else if origin_cfg.enabled {
                    theme::status_badge(
                        ui,
                        "Origin Live",
                        p.success,
                        p.success_soft,
                        p.success,
                    );
                }
            });

            let mode_text = if is_standalone {
                "Pure-Rust Standalone"
            } else {
                "Legacy Mode"
            };
            ui.label(
                RichText::new(format!(
                    "{} mods  •  {} active  •  {}",
                    mods.len(),
                    enabled_count,
                    mode_text
                ))
                .color(p.text_secondary)
                .size(13.0),
            );
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::primary_button(ui, "+ New Custom Mod").clicked() {
                new_mod_modal.reset_and_open();
            }

            ui.add_enabled_ui(!origin_sync_busy, |ui| {
                if theme::secondary_button(
                    ui,
                    if origin_sync_busy {
                        "Syncing..."
                    } else {
                        "Sync Origin"
                    },
                )
                .on_hover_text("Check upstream Windhawk Origin for official mod updates")
                .clicked()
                {
                    action = InstalledAction::SyncOriginNow;
                }

                if pending_official > 0
                    && theme::secondary_button(ui, "Update All Official").clicked()
                {
                    action = InstalledAction::UpdateAllOfficial;
                }
            });

            if origin_sync_busy {
                ui.spinner();
            }
        });
    });

    ui.add_space(12.0);

    // 2. Quick Filter Pills + Search Box (Ctrl+K)
    let filter_id = egui::Id::new("installed_active_filter");
    let mut active_filter = ui
        .ctx()
        .data(|d| d.get_temp::<InstalledFilter>(filter_id))
        .unwrap_or_default();

    ui.horizontal_wrapped(|ui| {
        if theme::pill_filter(
            ui,
            "All",
            active_filter == InstalledFilter::All,
            Some(mods.len()),
        )
        .clicked()
        {
            active_filter = InstalledFilter::All;
        }
        if theme::pill_filter(
            ui,
            "Active",
            active_filter == InstalledFilter::Active,
            Some(enabled_count),
        )
        .clicked()
        {
            active_filter = InstalledFilter::Active;
        }
        if theme::pill_filter(
            ui,
            "Disabled",
            active_filter == InstalledFilter::Disabled,
            Some(disabled_count),
        )
        .clicked()
        {
            active_filter = InstalledFilter::Disabled;
        }
        if theme::pill_filter(
            ui,
            "Updates",
            active_filter == InstalledFilter::Updates,
            Some(updates_count),
        )
        .clicked()
        {
            active_filter = InstalledFilter::Updates;
        }
        if theme::pill_filter(
            ui,
            "Custom",
            active_filter == InstalledFilter::Custom,
            Some(custom_count),
        )
        .clicked()
        {
            active_filter = InstalledFilter::Custom;
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let search_resp = theme::search_input(
                ui,
                search,
                "Filter installed mods...",
                Some("Ctrl+K"),
                240.0,
            );
            if theme::take_focus_search_request(ui.ctx()) {
                search_resp.request_focus();
            }
        });
    });

    ui.ctx()
        .data_mut(|d| d.insert_temp(filter_id, active_filter));

    ui.add_space(14.0);

    // Optional Migration Banner (only when Legacy is present & not yet migrated)
    if show_migration_banner {
        theme::section_frame_for(&p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                theme::badge(ui, "Standalone Ready", p.accent_soft, p.accent);
                ui.label(
                    RichText::new(
                        "Migrate your mods to Pure-Rust Standalone mode to run independently.",
                    )
                    .color(p.text_secondary)
                    .size(13.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Open Migration Setup").clicked() {
                        action = InstalledAction::GoToMigration;
                    }
                });
            });
        });
        ui.add_space(12.0);
    }

    if loading && mods.is_empty() {
        theme::card_frame_for(&p).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new("Loading installed Windhawk mods...")
                        .color(p.text_secondary)
                        .size(13.5),
                );
            });
        });
        return action;
    }

    if mods.is_empty() {
        theme::empty_state(
            ui,
            "No installed mods yet",
            "Explore the catalog of 1,000+ community mods or create your own custom C++ mod.",
        );
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            if theme::primary_button(ui, "Explore Mod Catalog").clicked() {
                action = InstalledAction::GoToExplore;
            }
        });
        if new_mod_modal.open {
            let modal_act = render_new_custom_mod_modal(ui.ctx(), new_mod_modal);
            if !matches!(modal_act, InstalledAction::None) {
                action = modal_act;
            }
        }
        return action;
    }

    // Filter mods
    let q = search.trim().to_lowercase();
    let filtered: Vec<&InstalledMod> = mods
        .iter()
        .filter(|m| match active_filter {
            InstalledFilter::All => true,
            InstalledFilter::Active => m.is_enabled(),
            InstalledFilter::Disabled => !m.is_enabled(),
            InstalledFilter::Updates => {
                !m.is_custom && resolve_update_version(m, catalog_map).is_some()
            }
            InstalledFilter::Custom => m.is_custom,
        })
        .filter(|m| {
            if q.is_empty() {
                return true;
            }
            m.display_name().to_lowercase().contains(&q)
                || m.id.to_lowercase().contains(&q)
                || m.metadata.description.to_lowercase().contains(&q)
                || m.metadata.author.to_lowercase().contains(&q)
                || m.include.iter().any(|proc_name| proc_name.to_lowercase().contains(&q))
        })
        .collect();

    if filtered.is_empty() {
        theme::empty_state(
            ui,
            "No matching mods",
            "Try clearing your search query or switching to the 'All' filter.",
        );
        if new_mod_modal.open {
            let modal_act = render_new_custom_mod_modal(ui.ctx(), new_mod_modal);
            if !matches!(modal_act, InstalledAction::None) {
                action = modal_act;
            }
        }
        return action;
    }

    // 3. Responsive 2-Column Bookmark Directory Grid
    let avail_w = ui.available_width();
    let cols = if avail_w >= 780.0 { 2 } else { 1 };
    let gap = 14.0;
    let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(280.0);

    for chunk in filtered.chunks(cols) {
        ui.horizontal_top(|ui| {
            for (idx, m) in chunk.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(gap);
                }
                let update_ver = if m.is_custom {
                    None
                } else {
                    resolve_update_version(m, catalog_map)
                };
                let is_busy = busy_mods.contains(&m.id);

                ui.allocate_ui_with_layout(
                    egui::vec2(card_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let card_action =
                            render_installed_card(ui, m, update_ver.as_deref(), is_busy);
                        if !matches!(card_action, InstalledAction::None) {
                            action = card_action;
                        }
                    },
                );
            }
        });
        ui.add_space(gap);
    }

    // 4. New Custom Mod Modal
    if new_mod_modal.open {
        let modal_act = render_new_custom_mod_modal(ui.ctx(), new_mod_modal);
        if !matches!(modal_act, InstalledAction::None) {
            action = modal_act;
        }
    }

    action
}

pub fn resolve_update_version(
    m: &InstalledMod,
    catalog_map: &HashMap<String, &CatalogMod>,
) -> Option<String> {
    if let Some(cat) = catalog_map.get(&m.id) {
        if !cat.metadata.version.is_empty()
            && !m.version.is_empty()
            && cat.metadata.version != m.version
        {
            return Some(cat.metadata.version.clone());
        }
    }
    if m.has_update() {
        return m.latest_version.clone();
    }
    None
}

fn render_installed_card(
    ui: &mut Ui,
    m: &InstalledMod,
    update_version: Option<&str>,
    is_busy: bool,
) -> InstalledAction {
    let mut action = InstalledAction::None;
    let p = theme::palette(ui.ctx());

    // Track hover from previous frame for crisp 1px border lift
    let hover_id = ui.make_persistent_id(("installed_card_hover", &m.id));
    let was_hovered = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(hover_id))
        .unwrap_or(false);

    let frame_resp = theme::elevated_card(ui, was_hovered).show(ui, |ui| {
        ui.set_width(ui.available_width());

        // Top Row: Avatar + Title/Pills + Prominent Toggle Switch
        ui.horizontal_top(|ui| {
            if theme::mod_avatar(ui, &m.id, m.display_name()).clicked() {
                action = InstalledAction::OpenDetail {
                    mod_id: m.id.clone(),
                    tab: DetailTab::Details,
                };
            }
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    let title_color = if m.is_enabled() {
                        p.text_primary
                    } else {
                        p.text_muted
                    };
                    let title_resp = ui.add(
                        egui::Label::new(theme::heading_text(m.display_name(), 15.0, title_color))
                            .sense(egui::Sense::click()),
                    );
                    if title_resp.clicked() {
                        action = InstalledAction::OpenDetail {
                            mod_id: m.id.clone(),
                            tab: DetailTab::Details,
                        };
                    }
                    if title_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                });

                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    if !m.version.is_empty() {
                        theme::badge(
                            ui,
                            &format!("v{}", m.version),
                            p.bg_surface,
                            p.text_secondary,
                        );
                    }
                    if m.is_custom {
                        theme::badge(ui, "Custom", p.purple_soft, p.purple);
                    } else if m.origin_protected {
                        theme::badge(ui, "Protected", p.accent_soft, p.accent);
                    }
                    if let Some(new_ver) = update_version {
                        theme::badge(
                            ui,
                            &format!("Update v{}", new_ver),
                            p.warning_soft,
                            p.warning,
                        );
                    }
                });
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if is_busy {
                    ui.spinner();
                } else {
                    let mut enabled = m.is_enabled();
                    let resp = theme::toggle_switch(ui, &mut enabled).on_hover_text(if enabled {
                        "Enabled — click to disable"
                    } else {
                        "Disabled — click to enable"
                    });
                    if resp.changed() {
                        action = InstalledAction::ToggleEnabled {
                            mod_id: m.id.clone(),
                            enabled,
                        };
                    }
                }
            });
        });

        ui.add_space(10.0);

        // Middle: Crisp 2-line description
        let desc = if m.metadata.description.is_empty() {
            "No description available."
        } else {
            &m.metadata.description
        };
        ui.label(
            RichText::new(theme::truncate_text(desc, 128))
                .color(p.text_secondary)
                .size(13.0),
        );

        ui.add_space(10.0);

        // Process chips (max 2) + author
        ui.horizontal_wrapped(|ui| {
            for proc_name in m.include.iter().take(2) {
                theme::chip(ui, proc_name);
            }
            if m.include.len() > 2 {
                theme::chip(ui, &format!("+{}", m.include.len() - 2));
            }
            if !m.metadata.author.is_empty() {
                ui.label(
                    RichText::new(format!("by {}", m.metadata.author))
                        .color(p.text_muted)
                        .size(11.5),
                );
            }
        });

        ui.add_space(12.0);

        // Footer: Just 2 clean buttons (Settings/Update + Details)
        ui.horizontal(|ui| {
            if update_version.is_some() {
                ui.add_enabled_ui(!is_busy, |ui| {
                    if theme::primary_button(ui, "Update").clicked() {
                        action = InstalledAction::UpdateMod {
                            mod_id: m.id.clone(),
                        };
                    }
                });
                if theme::secondary_button(ui, "Settings").clicked() {
                    action = InstalledAction::OpenDetail {
                        mod_id: m.id.clone(),
                        tab: DetailTab::Settings,
                    };
                }
            } else {
                let settings_label = if !m.settings_schema.is_empty() {
                    format!("Settings ({})", m.settings.len())
                } else {
                    "Settings".to_string()
                };
                if theme::secondary_button(ui, &settings_label).clicked() {
                    action = InstalledAction::OpenDetail {
                        mod_id: m.id.clone(),
                        tab: DetailTab::Settings,
                    };
                }
                if theme::ghost_button(ui, "Details").clicked() {
                    action = InstalledAction::OpenDetail {
                        mod_id: m.id.clone(),
                        tab: DetailTab::Details,
                    };
                }
            }
        });
    });

    let is_hovered = ui.rect_contains_pointer(frame_resp.response.rect);
    ui.ctx().data_mut(|d| d.insert_temp(hover_id, is_hovered));

    action
}

fn render_new_custom_mod_modal(
    ctx: &egui::Context,
    modal: &mut NewModModalState,
) -> InstalledAction {
    let mut action = InstalledAction::None;
    let mut open = modal.open;
    let mut close_requested = false;
    let p = theme::palette(ctx);

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close_requested = true;
    }

    egui::Window::new("Create New Custom Mod")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .fixed_size(egui::vec2(500.0, 380.0))
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Create a protected local C++23 Windhawk mod (auto-prefixed 'local-'). Custom mods are always protected from Origin auto-updates.",
                )
                .color(p.text_secondary)
                .size(12.5),
            );
            ui.add_space(12.0);

            egui::Grid::new("new_custom_mod_grid")
                .num_columns(2)
                .spacing([14.0, 10.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Mod ID").color(p.text_primary).size(13.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut modal.id)
                            .hint_text("e.g. my-taskbar-tweak (saved as local-...)")
                            .desired_width(320.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Display Name").color(p.text_primary).size(13.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut modal.name)
                            .hint_text("e.g. My Taskbar Tweak")
                            .desired_width(320.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Description").color(p.text_primary).size(13.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut modal.description)
                            .hint_text("Short description of what your mod does")
                            .desired_width(320.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Author").color(p.text_primary).size(13.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut modal.author)
                            .hint_text("Your name or handle")
                            .desired_width(320.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Target Process").color(p.text_primary).size(13.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut modal.include_processes)
                            .hint_text("explorer.exe (separate multiple with '|' or ',')")
                            .desired_width(320.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Template").color(p.text_primary).size(13.0));
                    egui::ComboBox::from_id_salt("custom_mod_template_combo")
                        .selected_text(modal.template.label())
                        .width(320.0)
                        .show_ui(ui, |ui| {
                            for &tpl in ModTemplate::all() {
                                ui.selectable_value(&mut modal.template, tpl, tpl.label());
                            }
                        });
                    ui.end_row();
                });

            if let Some(err) = &modal.error {
                ui.add_space(8.0);
                ui.label(RichText::new(err).color(p.danger).size(12.5));
            }

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Create & Open Editor").clicked() {
                        if modal.id.trim().is_empty() && modal.name.trim().is_empty() {
                            modal.error =
                                Some("Please enter a Mod ID or Display Name.".to_string());
                        } else {
                            let raw_id = if modal.id.trim().is_empty() {
                                modal.name.trim().to_string()
                            } else {
                                modal.id.trim().to_string()
                            };
                            let display_name = if modal.name.trim().is_empty() {
                                raw_id.clone()
                            } else {
                                modal.name.trim().to_string()
                            };
                            let includes: Vec<String> = modal
                                .include_processes
                                .split(['|', ',', ';', '\n'])
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect();
                            action = InstalledAction::CreateCustomMod {
                                id: raw_id,
                                name: display_name,
                                description: modal.description.trim().to_string(),
                                author: modal.author.trim().to_string(),
                                include_processes: if includes.is_empty() {
                                    vec!["explorer.exe".to_string()]
                                } else {
                                    includes
                                },
                                template: modal.template,
                            };
                            modal.error = None;
                            close_requested = true;
                        }
                    }
                    if theme::secondary_button(ui, "Cancel").clicked() {
                        close_requested = true;
                    }
                });
            });
        });

    modal.open = open && !close_requested;
    action
}
