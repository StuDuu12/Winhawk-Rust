use crate::ui::theme;
use eframe::egui::{self, RichText, Ui};
use std::collections::{HashMap, HashSet};
use winhawk_rust::catalog::filter_and_sort_catalog;
use winhawk_rust::{CatalogData, CatalogFilter, CatalogMod, CatalogSort, InstalledMod};

const PAGE_SIZE: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExploreCategory {
    #[default]
    All,
    Featured,
    Taskbar,
    StartMenu,
    Explorer,
    Window,
    Volume,
    Installed,
    NotInstalled,
}

impl ExploreCategory {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Featured => "Featured",
            Self::Taskbar => "Taskbar",
            Self::StartMenu => "Start Menu",
            Self::Explorer => "Explorer",
            Self::Window => "Window",
            Self::Volume => "Volume",
            Self::Installed => "Installed",
            Self::NotInstalled => "Not Installed",
        }
    }

    fn all() -> &'static [Self] {
        &[
            Self::All,
            Self::Featured,
            Self::Taskbar,
            Self::StartMenu,
            Self::Explorer,
            Self::Window,
            Self::Volume,
            Self::Installed,
            Self::NotInstalled,
        ]
    }

    fn to_catalog_filter(self) -> CatalogFilter {
        match self {
            Self::Featured => CatalogFilter::Featured,
            Self::Installed => CatalogFilter::Installed,
            Self::NotInstalled => CatalogFilter::NotInstalled,
            _ => CatalogFilter::All,
        }
    }

    fn matches_mod(self, m: &CatalogMod) -> bool {
        match self {
            Self::All | Self::Featured | Self::Installed | Self::NotInstalled => true,
            Self::Taskbar => {
                let hay = format!(
                    "{} {} {}",
                    m.id, m.metadata.name, m.metadata.description
                )
                .to_lowercase();
                hay.contains("taskbar") || hay.contains("tray") || hay.contains("clock")
            }
            Self::StartMenu => {
                let hay = format!(
                    "{} {} {} {}",
                    m.id,
                    m.metadata.name,
                    m.metadata.description,
                    m.metadata.include.join(" ")
                )
                .to_lowercase();
                hay.contains("start menu")
                    || hay.contains("start-menu")
                    || hay.contains("startmenu")
                    || hay.contains("notification")
                    || hay.contains("shellexperiencehost")
            }
            Self::Explorer => {
                let hay = format!(
                    "{} {} {}",
                    m.id, m.metadata.name, m.metadata.description
                )
                .to_lowercase();
                hay.contains("explorer") || hay.contains("file ") || hay.contains("folder")
            }
            Self::Window => {
                let hay = format!(
                    "{} {} {}",
                    m.id, m.metadata.name, m.metadata.description
                )
                .to_lowercase();
                hay.contains("window")
                    || hay.contains("titlebar")
                    || hay.contains("title bar")
                    || hay.contains("dwm")
                    || hay.contains("snap")
            }
            Self::Volume => {
                let hay = format!(
                    "{} {} {}",
                    m.id, m.metadata.name, m.metadata.description
                )
                .to_lowercase();
                hay.contains("volume")
                    || hay.contains("audio")
                    || hay.contains("sound")
                    || hay.contains("sndvol")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExploreState {
    pub search: String,
    pub filter: CatalogFilter,
    pub category: ExploreCategory,
    pub sort: CatalogSort,
    pub visible_count: usize,
}

impl Default for ExploreState {
    fn default() -> Self {
        Self {
            search: String::new(),
            filter: CatalogFilter::All,
            category: ExploreCategory::All,
            sort: CatalogSort::Popular,
            visible_count: PAGE_SIZE,
        }
    }
}

pub enum ExploreAction {
    None,
    OpenDetail { mod_id: String },
    InstallOrUpdate { mod_id: String, is_update: bool },
    RefreshCatalog,
}

pub fn render_explore_view(
    ui: &mut Ui,
    state: &mut ExploreState,
    catalog: Option<&CatalogData>,
    installed_mods: &[InstalledMod],
    installed_ids: &HashSet<String>,
    loading_catalog: bool,
    busy_mods: &HashSet<String>,
) -> ExploreAction {
    let mut action = ExploreAction::None;
    let p = theme::palette(ui.ctx());

    // 1. Clean Directory Header
    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::heading_text("Explore Catalog", 22.0, p.text_primary));
                if let Some(cat) = catalog {
                    ui.add_space(6.0);
                    theme::badge(
                        ui,
                        &format!("{} mods", theme::format_number_commas(cat.mods.len())),
                        p.accent_soft,
                        p.accent,
                    );
                }
            });
            let sub = catalog
                .filter(|c| !c.fetched_at.is_empty())
                .map(|c| format!("Curated Windhawk community mods  •  Synced {}", c.fetched_at))
                .unwrap_or_else(|| "Curated Windhawk community mods".to_string());
            ui.label(RichText::new(sub).color(p.text_secondary).size(13.0));
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(!loading_catalog, |ui| {
                if theme::secondary_button(ui, "Refresh Catalog").clicked() {
                    action = ExploreAction::RefreshCatalog;
                }
            });
            if loading_catalog {
                ui.spinner();
            }
        });
    });

    ui.add_space(12.0);

    // 2. DesignBookmark-Style Search + Sort Bar
    ui.horizontal(|ui| {
        let search_w = (ui.available_width() - 190.0).max(240.0);
        let search_resp = theme::search_input(
            ui,
            &mut state.search,
            "Search mods, authors, or processes (e.g. explorer.exe)...",
            Some("Ctrl+K"),
            search_w,
        );
        if search_resp.changed() {
            state.visible_count = PAGE_SIZE;
        }
        if theme::take_focus_search_request(ui.ctx()) {
            search_resp.request_focus();
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt("catalog_sort_combo")
                .selected_text(format!("Sort: {}", state.sort.label()))
                .width(172.0)
                .show_ui(ui, |ui| {
                    for &sort_opt in CatalogSort::all() {
                        if ui
                            .selectable_label(state.sort == sort_opt, sort_opt.label())
                            .clicked()
                        {
                            state.sort = sort_opt;
                            state.visible_count = PAGE_SIZE;
                        }
                    }
                });
        });
    });

    ui.add_space(10.0);

    // 3. Category Quick Pills
    ui.horizontal_wrapped(|ui| {
        for &cat in ExploreCategory::all() {
            if theme::pill_filter(ui, cat.label(), state.category == cat, None).clicked() {
                state.category = cat;
                state.filter = cat.to_catalog_filter();
                state.visible_count = PAGE_SIZE;
            }
        }
    });

    ui.add_space(12.0);

    let Some(cat) = catalog else {
        theme::card_frame_for(&p).show(ui, |ui| {
            ui.horizontal(|ui| {
                if loading_catalog {
                    ui.spinner();
                    ui.label(
                        RichText::new("Fetching full Windhawk catalog from mods.windhawk.net...")
                            .color(p.text_secondary),
                    );
                } else {
                    ui.label(
                        RichText::new("Catalog not loaded yet.").color(p.text_secondary),
                    );
                    if theme::primary_button(ui, "Fetch Online Catalog").clicked() {
                        action = ExploreAction::RefreshCatalog;
                    }
                }
            });
        });
        return action;
    };

    let base_filtered = filter_and_sort_catalog(
        &cat.mods,
        &state.search,
        state.category.to_catalog_filter(),
        state.sort,
        installed_ids,
    );
    let filtered: Vec<&CatalogMod> = base_filtered
        .into_iter()
        .filter(|m| state.category.matches_mod(m))
        .collect();

    ui.label(
        RichText::new(format!(
            "Showing {} of {} matching mods",
            theme::format_number_commas(filtered.len().min(state.visible_count)),
            theme::format_number_commas(filtered.len())
        ))
        .color(p.text_muted)
        .size(12.0),
    );
    ui.add_space(8.0);

    if filtered.is_empty() {
        theme::empty_state(
            ui,
            "No mods match this filter",
            "Try a different category pill or broaden your search keywords.",
        );
        return action;
    }

    let installed_ver_map: HashMap<&str, &str> = installed_mods
        .iter()
        .map(|m| (m.id.as_str(), m.version.as_str()))
        .collect();

    // 4. Responsive 2-3 Column Curated Bookmark Cards
    let avail_w = ui.available_width();
    let cols = if avail_w >= 1120.0 {
        3
    } else if avail_w >= 720.0 {
        2
    } else {
        1
    };
    let gap = 14.0;
    let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(260.0);

    let visible_slice = &filtered[..filtered.len().min(state.visible_count)];

    for chunk in visible_slice.chunks(cols) {
        ui.horizontal_top(|ui| {
            for (idx, m) in chunk.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(gap);
                }
                let installed_ver = installed_ver_map.get(m.id.as_str()).copied();
                let is_busy = busy_mods.contains(&m.id);

                ui.allocate_ui_with_layout(
                    egui::vec2(card_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let card_act = render_catalog_card(ui, m, installed_ver, is_busy);
                        if !matches!(card_act, ExploreAction::None) {
                            action = card_act;
                        }
                    },
                );
            }
        });
        ui.add_space(gap);
    }

    if filtered.len() > state.visible_count {
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            let remaining = filtered.len() - state.visible_count;
            let btn_label = format!(
                "Load More ({} remaining)",
                theme::format_number_commas(remaining)
            );
            if theme::secondary_button(ui, &btn_label).clicked() {
                state.visible_count += PAGE_SIZE;
            }
        });
    }

    action
}

fn render_catalog_card(
    ui: &mut Ui,
    m: &CatalogMod,
    installed_ver: Option<&str>,
    is_busy: bool,
) -> ExploreAction {
    let mut action = ExploreAction::None;
    let p = theme::palette(ui.ctx());
    let has_update = installed_ver
        .map(|v| !v.is_empty() && !m.metadata.version.is_empty() && v != m.metadata.version)
        .unwrap_or(false);

    let hover_id = ui.make_persistent_id(("explore_card_hover", &m.id));
    let was_hovered = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(hover_id))
        .unwrap_or(false);

    let frame_resp = theme::elevated_card(ui, was_hovered).show(ui, |ui| {
        ui.set_width(ui.available_width());

        // Top Row: Avatar + Title + Rating/Users
        ui.horizontal_top(|ui| {
            if theme::mod_avatar(ui, &m.id, m.display_name()).clicked() {
                action = ExploreAction::OpenDetail {
                    mod_id: m.id.clone(),
                };
            }
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    let title_resp = ui.add(
                        egui::Label::new(theme::heading_text(
                            m.display_name(),
                            14.5,
                            p.text_primary,
                        ))
                        .sense(egui::Sense::click()),
                    );
                    if title_resp.clicked() {
                        action = ExploreAction::OpenDetail {
                            mod_id: m.id.clone(),
                        };
                    }
                    if title_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                });

                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    if m.rating_users > 0 {
                        ui.label(
                            RichText::new(format!("★ {:.1}", m.stars()))
                                .color(p.warning)
                                .size(12.0),
                        );
                        ui.label(RichText::new("•").color(p.text_muted).size(11.5));
                    }
                    ui.label(
                        RichText::new(format!("{} users", theme::format_users(m.users)))
                            .color(p.text_secondary)
                            .size(12.0),
                    );
                    if m.featured {
                        theme::badge(ui, "Featured", p.purple_soft, p.purple);
                    }
                });
            });
        });

        ui.add_space(10.0);

        // Crisp 2-line description
        let desc = if m.metadata.description.is_empty() {
            "No description provided."
        } else {
            &m.metadata.description
        };
        ui.label(
            RichText::new(theme::truncate_text(desc, 118))
                .color(p.text_secondary)
                .size(12.5),
        );

        ui.add_space(12.0);

        // Footer: 1 process chip on left + single clean CTA on right
        ui.horizontal(|ui| {
            if let Some(first_proc) = m.metadata.include.first() {
                theme::chip(ui, first_proc);
            } else if !m.metadata.author.is_empty() {
                ui.label(
                    RichText::new(format!("by {}", m.metadata.author))
                        .color(p.text_muted)
                        .size(11.5),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if is_busy {
                    ui.spinner();
                } else if installed_ver.is_none() {
                    if theme::primary_button(ui, "Install").clicked() {
                        action = ExploreAction::InstallOrUpdate {
                            mod_id: m.id.clone(),
                            is_update: false,
                        };
                    }
                } else if has_update {
                    if theme::primary_button(ui, "Update").clicked() {
                        action = ExploreAction::InstallOrUpdate {
                            mod_id: m.id.clone(),
                            is_update: true,
                        };
                    }
                } else if theme::secondary_button(ui, "Installed ✓").clicked() {
                    action = ExploreAction::OpenDetail {
                        mod_id: m.id.clone(),
                    };
                }
            });
        });
    });

    let is_hovered = ui.rect_contains_pointer(frame_resp.response.rect);
    ui.ctx().data_mut(|d| d.insert_temp(hover_id, is_hovered));

    action
}
