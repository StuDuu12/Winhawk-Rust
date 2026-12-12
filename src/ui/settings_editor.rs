use crate::ui::theme;
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use std::collections::BTreeMap;
use winhawk_rust::{SettingKind, SettingSchema, SettingValue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsViewMode {
    #[default]
    Visual,
    Raw,
}

#[derive(Debug, Clone)]
pub struct SettingsEditorState {
    pub values: BTreeMap<String, SettingValue>,
    pub original: BTreeMap<String, SettingValue>,
    pub dirty: bool,
    pub mode: SettingsViewMode,
    pub search_filter: String,
    pub modified_only: bool,
    pub new_raw_key: String,
    pub new_raw_value: String,
    pub new_raw_is_dword: bool,
    pub raw_filter: String,
    pub raw_add_error: Option<String>,
}

impl SettingsEditorState {
    pub fn from_settings(settings: &BTreeMap<String, SettingValue>) -> Self {
        Self {
            values: settings.clone(),
            original: settings.clone(),
            dirty: false,
            mode: SettingsViewMode::Visual,
            search_filter: String::new(),
            modified_only: false,
            new_raw_key: String::new(),
            new_raw_value: String::new(),
            new_raw_is_dword: false,
            raw_filter: String::new(),
            raw_add_error: None,
        }
    }

    pub fn mark_saved(&mut self) {
        self.original = self.values.clone();
        self.dirty = false;
    }

    pub fn reset_to_defaults(&mut self, schema: &[SettingSchema]) {
        let mut defaults = BTreeMap::new();
        populate_defaults("", schema, &mut defaults);
        self.values = defaults;
        self.dirty = self.values != self.original;
    }

    pub fn discard_changes(&mut self) {
        self.values = self.original.clone();
        self.dirty = false;
    }
}

pub enum SettingsAction {
    None,
    Save,
}

/// Count user-facing settings recursively (useful for tab counters and filter totals).
pub fn count_schema_settings(schema: &[SettingSchema]) -> usize {
    schema
        .iter()
        .map(|item| match &item.kind {
            SettingKind::Object { fields } => {
                let inner = count_schema_settings(fields);
                if inner == 0 {
                    1
                } else {
                    inner
                }
            }
            _ => 1,
        })
        .sum()
}

pub fn render_settings_editor(
    ui: &mut Ui,
    state: &mut SettingsEditorState,
    schema: &[SettingSchema],
    is_installed: bool,
    is_busy: bool,
) -> SettingsAction {
    let p = theme::palette(ui.ctx());
    let mut action = SettingsAction::None;

    // Ctrl+S shortcut saves pending settings immediately
    if is_installed && state.dirty && !is_busy {
        let save_shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
        if ui.input_mut(|i| i.consume_shortcut(&save_shortcut)) {
            action = SettingsAction::Save;
        }
    }

    if !is_installed {
        Frame::NONE
            .fill(p.accent_soft)
            .stroke(Stroke::new(1.0_f32, p.accent))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    theme::badge(ui, "Preview", p.bg_card, p.accent);
                    ui.label(
                        RichText::new(
                            "Install this mod first to customize and apply settings live.",
                        )
                        .color(p.text_primary)
                        .size(13.0),
                    );
                });
            });
        ui.add_space(10.0);
    }

    let total_settings = count_schema_settings(schema);
    let modified_count = count_modified_settings("", schema, &state.values);

    // Top control strip: Segmented Simple Form / Raw Registry switch + subtle utility actions
    ui.horizontal_wrapped(|ui| {
        Frame::NONE
            .fill(p.bg_surface)
            .stroke(Stroke::new(1.0_f32, p.border_subtle))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if theme::segmented_tab(
                        ui,
                        "Simple Form",
                        Some(total_settings),
                        state.mode == SettingsViewMode::Visual,
                    )
                    .clicked()
                    {
                        state.mode = SettingsViewMode::Visual;
                    }
                    if theme::segmented_tab(
                        ui,
                        "Raw Registry",
                        Some(state.values.len()),
                        state.mode == SettingsViewMode::Raw,
                    )
                    .clicked()
                    {
                        state.mode = SettingsViewMode::Raw;
                    }
                });
            });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if is_installed {
                if !schema.is_empty() {
                    ui.add_enabled_ui(!is_busy, |ui| {
                        if theme::ghost_button(ui, "Reset Defaults")
                            .on_hover_text(
                                "Restore all settings to the mod's defaults (requires Save to apply)",
                            )
                            .clicked()
                        {
                            state.reset_to_defaults(schema);
                        }
                    });
                }

                if !state.dirty {
                    theme::status_badge(ui, "Saved", p.success, p.success_soft, p.success);
                }
            }
        });
    });

    // Sticky Unsaved Changes Bar — unmistakable whenever dirty == true
    if is_installed && state.dirty {
        ui.add_space(10.0);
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
                        RichText::new("Save to apply changes live to running processes.")
                            .color(p.text_primary)
                            .size(13.0),
                    );
                    theme::kbd_chip(ui, "Ctrl+S");

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!is_busy, |ui| {
                            let label = if is_busy {
                                "Saving..."
                            } else {
                                "Save & Apply Live"
                            };
                            if theme::primary_button(ui, label).clicked() {
                                action = SettingsAction::Save;
                            }
                            if theme::secondary_button(ui, "Discard").clicked() {
                                state.discard_changes();
                            }
                        });
                    });
                });
            });
    }

    ui.add_space(12.0);

    match state.mode {
        SettingsViewMode::Visual => {
            if schema.is_empty() {
                theme::empty_state(
                    ui,
                    "No Visual Settings Schema",
                    "This mod does not define a // ==WindhawkModSettings== YAML schema.",
                );
                if !state.values.is_empty() {
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        if theme::secondary_button(
                            ui,
                            &format!("Inspect {} Raw Registry Keys", state.values.len()),
                        )
                        .clicked()
                        {
                            state.mode = SettingsViewMode::Raw;
                        }
                    });
                }
            } else {
                // Search & quick filter row
                ui.horizontal_wrapped(|ui| {
                    let search_w = (ui.available_width() - 180.0).clamp(240.0, 440.0);
                    let search_resp = theme::search_input(
                        ui,
                        &mut state.search_filter,
                        "Filter settings...",
                        Some("Ctrl+K"),
                        search_w,
                    );
                    if theme::take_focus_search_request(ui.ctx()) {
                        search_resp.request_focus();
                    }

                    if modified_count > 0 || state.modified_only {
                        if theme::pill_filter(
                            ui,
                            "Modified",
                            state.modified_only,
                            Some(modified_count),
                        )
                        .on_hover_text("Show only settings that differ from schema defaults")
                        .clicked()
                        {
                            state.modified_only = !state.modified_only;
                        }
                    }
                });

                let query = state.search_filter.trim().to_lowercase();
                let filtering = !query.is_empty() || state.modified_only;

                let matched_items: Vec<&SettingSchema> = schema
                    .iter()
                    .filter(|item| {
                        schema_matches_filter("", item, &query, state.modified_only, &state.values)
                    })
                    .collect();

                if filtering {
                    let matched_leaf_count: usize = matched_items
                        .iter()
                        .map(|item| {
                            count_matching_leaves(
                                "",
                                item,
                                &query,
                                state.modified_only,
                                &state.values,
                            )
                        })
                        .sum();

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Showing {} of {} settings",
                                matched_leaf_count, total_settings
                            ))
                            .color(p.text_muted)
                            .size(12.0),
                        );
                        if theme::ghost_button(ui, "Clear filters").clicked() {
                            state.search_filter.clear();
                            state.modified_only = false;
                        }
                    });
                }

                ui.add_space(10.0);

                if matched_items.is_empty() {
                    theme::empty_state(
                        ui,
                        "No matching settings",
                        "Try a broader keyword or clear your active filter.",
                    );
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        if theme::secondary_button(ui, "Clear Filter").clicked() {
                            state.search_filter.clear();
                            state.modified_only = false;
                        }
                    });
                } else {
                    let mut changed = false;
                    for item in matched_items {
                        if render_schema_item(
                            ui,
                            "",
                            item,
                            &mut state.values,
                            is_installed && !is_busy,
                            &query,
                            state.modified_only,
                            0,
                        ) {
                            changed = true;
                        }
                        ui.add_space(8.0);
                    }
                    if changed {
                        state.dirty = state.values != state.original;
                    }
                }
            }
        }
        SettingsViewMode::Raw => {
            render_raw_editor(ui, state, is_installed && !is_busy);
        }
    }

    action
}

fn join_path(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{}.{}", prefix, key)
    }
}

fn is_item_modified(
    prefix: &str,
    schema: &SettingSchema,
    values: &BTreeMap<String, SettingValue>,
) -> bool {
    let full_key = join_path(prefix, &schema.key);
    match &schema.kind {
        SettingKind::Bool { default } => values
            .get(&full_key)
            .map(|v| v.as_bool() != *default)
            .unwrap_or(false),
        SettingKind::Int { default } => values
            .get(&full_key)
            .map(|v| v.as_i64() != *default)
            .unwrap_or(false),
        SettingKind::String { default } | SettingKind::Select { default, .. } => values
            .get(&full_key)
            .map(|v| v.as_str() != *default)
            .unwrap_or(false),
        SettingKind::StringArray { default } => {
            if !has_any_indexed_key(values, &full_key) {
                false
            } else {
                read_indexed_strings(values, &full_key) != *default
            }
        }
        SettingKind::IntArray { default } => {
            if !has_any_indexed_key(values, &full_key) {
                false
            } else {
                read_indexed_ints(values, &full_key) != *default
            }
        }
        SettingKind::Object { fields } => fields
            .iter()
            .any(|f| is_item_modified(&full_key, f, values)),
        SettingKind::ObjectArray { .. } => count_object_array_items(values, &full_key) > 0,
    }
}

fn count_modified_settings(
    prefix: &str,
    schema: &[SettingSchema],
    values: &BTreeMap<String, SettingValue>,
) -> usize {
    schema
        .iter()
        .map(|item| match &item.kind {
            SettingKind::Object { fields } => {
                let full_key = join_path(prefix, &item.key);
                count_modified_settings(&full_key, fields, values)
            }
            _ => usize::from(is_item_modified(prefix, item, values)),
        })
        .sum()
}

fn item_matches_text(prefix: &str, schema: &SettingSchema, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let full_key = join_path(prefix, &schema.key);
    if schema.name.to_lowercase().contains(query)
        || schema.key.to_lowercase().contains(query)
        || full_key.to_lowercase().contains(query)
    {
        return true;
    }
    if let Some(desc) = &schema.description {
        if desc.to_lowercase().contains(query) {
            return true;
        }
    }
    if let SettingKind::Select { options, .. } = &schema.kind {
        if options
            .iter()
            .any(|o| o.label.to_lowercase().contains(query) || o.value.to_lowercase().contains(query))
        {
            return true;
        }
    }
    false
}

fn schema_matches_filter(
    prefix: &str,
    schema: &SettingSchema,
    query: &str,
    modified_only: bool,
    values: &BTreeMap<String, SettingValue>,
) -> bool {
    if modified_only && !is_item_modified(prefix, schema, values) {
        return false;
    }
    if item_matches_text(prefix, schema, query) {
        return true;
    }
    let full_key = join_path(prefix, &schema.key);
    match &schema.kind {
        SettingKind::Object { fields } => fields
            .iter()
            .any(|f| schema_matches_filter(&full_key, f, query, modified_only, values)),
        SettingKind::ObjectArray { item_fields } => item_fields
            .iter()
            .any(|f| item_matches_text(&full_key, f, query)),
        _ => false,
    }
}

fn count_matching_leaves(
    prefix: &str,
    schema: &SettingSchema,
    query: &str,
    modified_only: bool,
    values: &BTreeMap<String, SettingValue>,
) -> usize {
    if !schema_matches_filter(prefix, schema, query, modified_only, values) {
        return 0;
    }
    match &schema.kind {
        SettingKind::Object { fields } => {
            let full_key = join_path(prefix, &schema.key);
            let self_matched = item_matches_text(prefix, schema, query);
            let child_query = if self_matched { "" } else { query };
            let inner: usize = fields
                .iter()
                .map(|f| count_matching_leaves(&full_key, f, child_query, modified_only, values))
                .sum();
            inner.max(1)
        }
        _ => 1,
    }
}

fn reset_single_field(
    full_key: &str,
    kind: &SettingKind,
    values: &mut BTreeMap<String, SettingValue>,
) {
    match kind {
        SettingKind::Bool { default } => {
            values.insert(
                full_key.to_string(),
                SettingValue::Dword(if *default { 1 } else { 0 }),
            );
        }
        SettingKind::Int { default } => {
            values.insert(full_key.to_string(), SettingValue::Dword(*default as u32));
        }
        SettingKind::String { default } | SettingKind::Select { default, .. } => {
            values.insert(full_key.to_string(), SettingValue::String(default.clone()));
        }
        SettingKind::StringArray { default } => {
            write_indexed_strings(values, full_key, default);
        }
        SettingKind::IntArray { default } => {
            write_indexed_ints(values, full_key, default);
        }
        SettingKind::Object { fields } => {
            populate_defaults(full_key, fields, values);
        }
        SettingKind::ObjectArray { .. } => {
            let prefix = format!("{}[", full_key);
            values.retain(|k, _| !k.starts_with(&prefix));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_schema_item(
    ui: &mut Ui,
    prefix: &str,
    schema: &SettingSchema,
    values: &mut BTreeMap<String, SettingValue>,
    editable: bool,
    query: &str,
    modified_only: bool,
    depth: usize,
) -> bool {
    let p = theme::palette(ui.ctx());
    let full_key = join_path(prefix, &schema.key);
    let modified = is_item_modified(prefix, schema, values);
    let mut changed = false;

    let frame = if depth == 0 {
        theme::card_frame_for(&p).inner_margin(Margin::symmetric(16, 13))
    } else {
        theme::section_frame_for(&p).inner_margin(Margin::symmetric(12, 10))
    };

    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        match &schema.kind {
            SettingKind::Bool { default } => {
                let mut current = values
                    .get(&full_key)
                    .map(|v| v.as_bool())
                    .unwrap_or(*default);

                let total_w = ui.available_width();
                let left_w = (total_w - 116.0).max(160.0);

                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_max_width(left_w);
                            if render_field_header(
                                ui,
                                &schema.name,
                                schema.description.as_deref(),
                                &full_key,
                                modified,
                                editable,
                            ) {
                                reset_single_field(&full_key, &schema.kind, values);
                                changed = true;
                            }
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(editable, |ui| {
                            if theme::toggle_switch(ui, &mut current).changed() {
                                values.insert(
                                    full_key.clone(),
                                    SettingValue::Dword(if current { 1 } else { 0 }),
                                );
                                changed = true;
                            }
                        });
                        ui.label(
                            RichText::new(if current { "On" } else { "Off" })
                                .color(if current { p.success } else { p.text_muted })
                                .family(theme::font_semibold())
                                .size(12.0),
                        );
                    });
                });
            }

            SettingKind::Int { default } => {
                let mut current = values
                    .get(&full_key)
                    .map(|v| v.as_i64())
                    .unwrap_or(*default);

                if render_field_header(
                    ui,
                    &schema.name,
                    schema.description.as_deref(),
                    &full_key,
                    modified,
                    editable,
                ) {
                    reset_single_field(&full_key, &schema.kind, values);
                    changed = true;
                }
                ui.add_space(8.0);

                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if stepper_button(ui, "−", "Decrease by 1").clicked() {
                            current = current.saturating_sub(1);
                            values.insert(full_key.clone(), SettingValue::Dword(current as u32));
                            changed = true;
                        }
                        let drag_resp = ui.add_sized(
                            [96.0, 28.0],
                            egui::DragValue::new(&mut current).speed(1.0),
                        );
                        if drag_resp.changed() {
                            values.insert(full_key.clone(), SettingValue::Dword(current as u32));
                            changed = true;
                        }
                        if stepper_button(ui, "+", "Increase by 1").clicked() {
                            current = current.saturating_add(1);
                            values.insert(full_key.clone(), SettingValue::Dword(current as u32));
                            changed = true;
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("Default: {}", default))
                                .color(p.text_muted)
                                .size(11.5),
                        );
                    });
                });
            }

            SettingKind::String { default } => {
                let mut current = values
                    .get(&full_key)
                    .map(|v| v.as_str())
                    .unwrap_or_else(|| default.clone());

                if render_field_header(
                    ui,
                    &schema.name,
                    schema.description.as_deref(),
                    &full_key,
                    modified,
                    editable,
                ) {
                    reset_single_field(&full_key, &schema.kind, values);
                    changed = true;
                }
                ui.add_space(8.0);

                let is_multiline =
                    current.contains('\n') || default.contains('\n') || current.len() > 95;

                ui.add_enabled_ui(editable, |ui| {
                    if is_multiline {
                        let resp = ui.add(
                            egui::TextEdit::multiline(&mut current)
                                .code_editor()
                                .desired_rows(3)
                                .desired_width(ui.available_width().min(620.0)),
                        );
                        if resp.changed() {
                            values.insert(full_key.clone(), SettingValue::String(current));
                            changed = true;
                        }
                    } else {
                        ui.horizontal(|ui| {
                            if let Some(swatch) = parse_hex_color(&current) {
                                let (rect, resp) =
                                    ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                                ui.painter().rect(
                                    rect,
                                    CornerRadius::same(6),
                                    swatch,
                                    Stroke::new(1.0_f32, p.border_strong),
                                    StrokeKind::Inside,
                                );
                                resp.on_hover_text(format!("Color preview: {}", current.trim()));
                            }
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut current)
                                    .desired_width(ui.available_width().min(540.0)),
                            );
                            if resp.changed() {
                                values.insert(full_key.clone(), SettingValue::String(current));
                                changed = true;
                            }
                        });
                    }
                });
            }

            SettingKind::Select { default, options } => {
                let current = values
                    .get(&full_key)
                    .map(|v| v.as_str())
                    .unwrap_or_else(|| default.clone());
                let selected_label = options
                    .iter()
                    .find(|o| o.value == current)
                    .map(|o| o.label.as_str())
                    .unwrap_or(&current);

                if render_field_header(
                    ui,
                    &schema.name,
                    schema.description.as_deref(),
                    &full_key,
                    modified,
                    editable,
                ) {
                    reset_single_field(&full_key, &schema.kind, values);
                    changed = true;
                }
                ui.add_space(8.0);

                ui.add_enabled_ui(editable, |ui| {
                    egui::ComboBox::from_id_salt(&full_key)
                        .selected_text(RichText::new(selected_label).color(p.text_primary))
                        .width(ui.available_width().min(380.0))
                        .show_ui(ui, |ui| {
                            for opt in options {
                                if ui
                                    .selectable_label(current == opt.value, &opt.label)
                                    .clicked()
                                {
                                    values.insert(
                                        full_key.clone(),
                                        SettingValue::String(opt.value.clone()),
                                    );
                                    changed = true;
                                }
                            }
                        });
                });
            }

            SettingKind::StringArray { default } => {
                let mut items = read_indexed_strings(values, &full_key);
                if items.is_empty() && !has_any_indexed_key(values, &full_key) {
                    items = default.clone();
                }

                let left_w = (ui.available_width() - 96.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_max_width(left_w);
                            if render_field_header(
                                ui,
                                &schema.name,
                                schema.description.as_deref(),
                                &full_key,
                                modified,
                                editable,
                            ) {
                                reset_single_field(&full_key, &schema.kind, values);
                                changed = true;
                            }
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        theme::badge(
                            ui,
                            &format!("{} items", items.len()),
                            p.bg_surface,
                            p.text_secondary,
                        );
                    });
                });
                ui.add_space(8.0);

                let mut remove_idx = None;
                let mut local_changed = false;
                for (i, item) in items.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        theme::chip(ui, &format!("[{}]", i));
                        ui.add_enabled_ui(editable, |ui| {
                            if ui
                                .add(
                                    egui::TextEdit::singleline(item)
                                        .desired_width((ui.available_width() - 56.0).max(160.0)),
                                )
                                .changed()
                            {
                                local_changed = true;
                            }
                            if remove_icon_button(ui, "Remove item").clicked() {
                                remove_idx = Some(i);
                            }
                        });
                    });
                    ui.add_space(4.0);
                }

                if let Some(idx) = remove_idx {
                    items.remove(idx);
                    local_changed = true;
                }

                ui.add_space(2.0);
                ui.add_enabled_ui(editable, |ui| {
                    if theme::secondary_button(ui, "+ Add Item").clicked() {
                        items.push(String::new());
                        local_changed = true;
                    }
                });

                if local_changed {
                    write_indexed_strings(values, &full_key, &items);
                    changed = true;
                }
            }

            SettingKind::IntArray { default } => {
                let mut items = read_indexed_ints(values, &full_key);
                if items.is_empty() && !has_any_indexed_key(values, &full_key) {
                    items = default.clone();
                }

                let left_w = (ui.available_width() - 96.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_max_width(left_w);
                            if render_field_header(
                                ui,
                                &schema.name,
                                schema.description.as_deref(),
                                &full_key,
                                modified,
                                editable,
                            ) {
                                reset_single_field(&full_key, &schema.kind, values);
                                changed = true;
                            }
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        theme::badge(
                            ui,
                            &format!("{} items", items.len()),
                            p.bg_surface,
                            p.text_secondary,
                        );
                    });
                });
                ui.add_space(8.0);

                let mut remove_idx = None;
                let mut local_changed = false;
                for (i, item) in items.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        theme::chip(ui, &format!("[{}]", i));
                        ui.add_enabled_ui(editable, |ui| {
                            if stepper_button(ui, "−", "Decrease").clicked() {
                                *item = item.saturating_sub(1);
                                local_changed = true;
                            }
                            if ui
                                .add_sized([84.0, 26.0], egui::DragValue::new(item).speed(1.0))
                                .changed()
                            {
                                local_changed = true;
                            }
                            if stepper_button(ui, "+", "Increase").clicked() {
                                *item = item.saturating_add(1);
                                local_changed = true;
                            }
                            if remove_icon_button(ui, "Remove number").clicked() {
                                remove_idx = Some(i);
                            }
                        });
                    });
                    ui.add_space(4.0);
                }

                if let Some(idx) = remove_idx {
                    items.remove(idx);
                    local_changed = true;
                }

                ui.add_space(2.0);
                ui.add_enabled_ui(editable, |ui| {
                    if theme::secondary_button(ui, "+ Add Number").clicked() {
                        items.push(0);
                        local_changed = true;
                    }
                });

                if local_changed {
                    write_indexed_ints(values, &full_key, &items);
                    changed = true;
                }
            }

            SettingKind::Object { fields } => {
                let force_open = (!query.is_empty() || modified_only).then_some(true);
                let header_title = format!("{}  ({})", schema.name, count_schema_settings(fields));
                let mut header = egui::CollapsingHeader::new(theme::heading_text(
                    header_title,
                    14.0,
                    p.text_primary,
                ))
                .id_salt(&full_key)
                .default_open(false);
                if let Some(open) = force_open {
                    header = header.open(Some(open));
                }

                header.show(ui, |ui| {
                    if let Some(desc) = &schema.description {
                        if !desc.trim().is_empty() {
                            ui.label(RichText::new(desc).color(p.text_secondary).size(12.5));
                            ui.add_space(6.0);
                        }
                    }
                    let self_matched = item_matches_text(prefix, schema, query);
                    let child_query = if self_matched { "" } else { query };
                    for field in fields {
                        if !schema_matches_filter(
                            &full_key,
                            field,
                            child_query,
                            modified_only,
                            values,
                        ) {
                            continue;
                        }
                        if render_schema_item(
                            ui,
                            &full_key,
                            field,
                            values,
                            editable,
                            child_query,
                            modified_only,
                            depth + 1,
                        ) {
                            changed = true;
                        }
                        ui.add_space(6.0);
                    }
                });
            }

            SettingKind::ObjectArray { item_fields } => {
                let count = count_object_array_items(values, &full_key);
                let force_open = (!query.is_empty()).then_some(true);
                let header_title = format!("{}  ({} entries)", schema.name, count);
                let mut header = egui::CollapsingHeader::new(theme::heading_text(
                    header_title,
                    14.0,
                    p.text_primary,
                ))
                .id_salt(&full_key)
                .default_open(count > 0 && count <= 3);
                if let Some(open) = force_open {
                    header = header.open(Some(open));
                }

                header.show(ui, |ui| {
                    if let Some(desc) = &schema.description {
                        if !desc.trim().is_empty() {
                            ui.label(RichText::new(desc).color(p.text_secondary).size(12.5));
                            ui.add_space(6.0);
                        }
                    }

                    let mut remove_idx = None;
                    for i in 0..count {
                        let item_prefix = format!("{}[{}]", full_key, i);
                        theme::section_frame_for(&p)
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    theme::badge(
                                        ui,
                                        &format!("Entry #{}", i + 1),
                                        p.accent_soft,
                                        p.accent,
                                    );
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            ui.add_enabled_ui(editable, |ui| {
                                                if theme::danger_subtle_button(ui, "Remove")
                                                    .clicked()
                                                {
                                                    remove_idx = Some(i);
                                                }
                                            });
                                        },
                                    );
                                });
                                ui.add_space(8.0);
                                for field in item_fields {
                                    if render_schema_item(
                                        ui,
                                        &item_prefix,
                                        field,
                                        values,
                                        editable,
                                        "",
                                        false,
                                        depth + 1,
                                    ) {
                                        changed = true;
                                    }
                                    ui.add_space(6.0);
                                }
                            });
                        ui.add_space(8.0);
                    }

                    if let Some(idx) = remove_idx {
                        remove_object_array_item(values, &full_key, idx, count);
                        changed = true;
                    }

                    ui.add_enabled_ui(editable, |ui| {
                        if theme::secondary_button(ui, "+ Add Entry").clicked() {
                            let new_prefix = format!("{}[{}]", full_key, count);
                            populate_defaults(&new_prefix, item_fields, values);
                            changed = true;
                        }
                    });
                });
            }
        }
    });

    changed
}

/// Clean de-cluttered field header: Semibold title (hover for Registry key),
/// optional modified dot + 1-click reset button, and crisp high-contrast description.
fn render_field_header(
    ui: &mut Ui,
    name: &str,
    desc: Option<&str>,
    key: &str,
    modified: bool,
    editable: bool,
) -> bool {
    let p = theme::palette(ui.ctx());
    let mut reset_clicked = false;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(theme::heading_text(name, 14.0, p.text_primary))
            .on_hover_text(format!("Registry key: {}", key));

        if modified {
            let (dot_rect, dot_resp) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 3.2, p.accent);
            dot_resp.on_hover_text("Modified from default");

            if editable {
                let reset_btn = ui
                    .add(
                        egui::Button::new(RichText::new("↺").size(12.0).color(p.text_muted))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(4))
                            .min_size(Vec2::splat(20.0)),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Reset this setting to default");
                if reset_btn.clicked() {
                    reset_clicked = true;
                }
            }
        }
    });

    if let Some(d) = desc {
        if !d.trim().is_empty() {
            ui.add_space(2.0);
            ui.label(RichText::new(d.trim()).color(p.text_secondary).size(12.5));
        }
    }

    reset_clicked
}

fn stepper_button(ui: &mut Ui, glyph: &str, tooltip: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    ui.add(
        egui::Button::new(theme::heading_text(glyph, 13.5, p.text_primary))
            .fill(p.bg_surface)
            .stroke(Stroke::new(1.0_f32, p.border_strong))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(28.0, 28.0)),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
    .on_hover_text(tooltip)
}

fn remove_icon_button(ui: &mut Ui, tooltip: &str) -> egui::Response {
    let p = theme::palette(ui.ctx());
    ui.add(
        egui::Button::new(theme::heading_text("×", 14.0, p.danger))
            .fill(p.danger_soft)
            .stroke(Stroke::new(1.0_f32, p.border_subtle))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(26.0, 26.0)),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
    .on_hover_text(tooltip)
}

fn parse_hex_color(input: &str) -> Option<Color32> {
    let hex = input.trim().strip_prefix('#')?;
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Color32::from_rgb(r, g, b))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Color32::from_rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        _ => None,
    }
}

fn render_raw_editor(ui: &mut Ui, state: &mut SettingsEditorState, editable: bool) {
    let p = theme::palette(ui.ctx());

    ui.horizontal_wrapped(|ui| {
        let search_w = (ui.available_width() - 120.0).clamp(220.0, 400.0);
        let search_resp = theme::search_input(
            ui,
            &mut state.raw_filter,
            "Filter registry keys...",
            Some("Ctrl+K"),
            search_w,
        );
        if theme::take_focus_search_request(ui.ctx()) {
            search_resp.request_focus();
        }
    });
    ui.add_space(10.0);

    // Add new key card
    if editable {
        theme::card_frame_for(&p)
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::heading_text("Add Registry Value", 13.5, p.text_primary));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.new_raw_key)
                            .hint_text("KeyName")
                            .desired_width(200.0),
                    );
                    egui::ComboBox::from_id_salt("new_raw_type")
                        .selected_text(if state.new_raw_is_dword {
                            "REG_DWORD"
                        } else {
                            "REG_SZ"
                        })
                        .width(110.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut state.new_raw_is_dword, false, "REG_SZ");
                            ui.selectable_value(&mut state.new_raw_is_dword, true, "REG_DWORD");
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut state.new_raw_value)
                            .hint_text(if state.new_raw_is_dword {
                                "0"
                            } else {
                                "Value..."
                            })
                            .desired_width(200.0),
                    );
                    if theme::secondary_button(ui, "+ Add Key").clicked() {
                        let k = state.new_raw_key.trim().to_string();
                        if k.is_empty() {
                            state.raw_add_error = Some("Key name cannot be empty.".to_string());
                        } else if state.new_raw_is_dword {
                            match state.new_raw_value.trim().parse::<u32>() {
                                Ok(parsed) => {
                                    state.values.insert(k, SettingValue::Dword(parsed));
                                    state.new_raw_key.clear();
                                    state.new_raw_value.clear();
                                    state.raw_add_error = None;
                                    state.dirty = state.values != state.original;
                                }
                                Err(_) => {
                                    state.raw_add_error = Some(
                                        "REG_DWORD must be a valid non-negative 32-bit integer."
                                            .to_string(),
                                    );
                                }
                            }
                        } else {
                            state
                                .values
                                .insert(k, SettingValue::String(state.new_raw_value.clone()));
                            state.new_raw_key.clear();
                            state.new_raw_value.clear();
                            state.raw_add_error = None;
                            state.dirty = state.values != state.original;
                        }
                    }
                });
                if let Some(err) = &state.raw_add_error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).color(p.danger).size(12.0));
                }
            });
        ui.add_space(10.0);
    }

    if state.values.is_empty() {
        theme::empty_state(
            ui,
            "No Registry Settings Stored",
            "Add a key above or switch to Simple Form to configure this mod.",
        );
        return;
    }

    let filter_l = state.raw_filter.trim().to_lowercase();
    let keys: Vec<String> = state
        .values
        .keys()
        .filter(|k| filter_l.is_empty() || k.to_lowercase().contains(&filter_l))
        .cloned()
        .collect();

    if keys.is_empty() {
        theme::empty_state(
            ui,
            "No matching registry keys",
            "Try a different search keyword or clear the filter.",
        );
        return;
    }

    let mut to_remove: Option<String> = None;

    theme::card_frame_for(&p)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (idx, key) in keys.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                }
                if let Some(val) = state.values.get_mut(key) {
                    ui.horizontal(|ui| {
                        let (type_bg, type_fg) = match val {
                            SettingValue::Dword(_) => (p.purple_soft, p.purple),
                            SettingValue::String(_) => (p.accent_soft, p.accent),
                        };
                        theme::badge(ui, val.type_label(), type_bg, type_fg);

                        ui.add_sized(
                            [250.0, 22.0],
                            egui::Label::new(
                                RichText::new(key)
                                    .color(p.text_primary)
                                    .monospace()
                                    .size(12.0),
                            )
                            .truncate(),
                        )
                        .on_hover_text(key);

                        ui.add_enabled_ui(editable, |ui| match val {
                            SettingValue::String(s) => {
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(s)
                                            .desired_width((ui.available_width() - 48.0).max(140.0)),
                                    )
                                    .changed()
                                {
                                    state.dirty = true;
                                }
                            }
                            SettingValue::Dword(d) => {
                                let mut v = *d as i64;
                                if ui
                                    .add_sized([110.0, 26.0], egui::DragValue::new(&mut v).speed(1.0))
                                    .changed()
                                {
                                    *d = v as u32;
                                    state.dirty = true;
                                }
                            }
                        });

                        if editable && remove_icon_button(ui, "Delete registry key").clicked() {
                            to_remove = Some(key.clone());
                        }
                    });
                }
            }
        });

    if let Some(k) = to_remove {
        state.values.remove(&k);
        state.dirty = state.values != state.original;
    } else if state.dirty {
        state.dirty = state.values != state.original;
    }
}

fn has_any_indexed_key(values: &BTreeMap<String, SettingValue>, base: &str) -> bool {
    let prefix = format!("{}[", base);
    values.keys().any(|k| k.starts_with(&prefix))
}

fn read_indexed_strings(values: &BTreeMap<String, SettingValue>, base: &str) -> Vec<String> {
    let mut indexed: Vec<(usize, String)> = Vec::new();
    let prefix = format!("{}[", base);
    for (k, v) in values {
        if let Some(rest) = k.strip_prefix(&prefix) {
            if let Some(idx_str) = rest.strip_suffix(']') {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    indexed.push((idx, v.as_str()));
                }
            }
        }
    }
    indexed.sort_by_key(|(i, _)| *i);
    indexed.into_iter().map(|(_, s)| s).collect()
}

fn write_indexed_strings(
    values: &mut BTreeMap<String, SettingValue>,
    base: &str,
    items: &[String],
) {
    let prefix = format!("{}[", base);
    values.retain(|k, _| !(k.starts_with(&prefix) && k.ends_with(']')));
    for (i, item) in items.iter().enumerate() {
        values.insert(
            format!("{}[{}]", base, i),
            SettingValue::String(item.clone()),
        );
    }
}

fn read_indexed_ints(values: &BTreeMap<String, SettingValue>, base: &str) -> Vec<i64> {
    let mut indexed: Vec<(usize, i64)> = Vec::new();
    let prefix = format!("{}[", base);
    for (k, v) in values {
        if let Some(rest) = k.strip_prefix(&prefix) {
            if let Some(idx_str) = rest.strip_suffix(']') {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    indexed.push((idx, v.as_i64()));
                }
            }
        }
    }
    indexed.sort_by_key(|(i, _)| *i);
    indexed.into_iter().map(|(_, n)| n).collect()
}

fn write_indexed_ints(values: &mut BTreeMap<String, SettingValue>, base: &str, items: &[i64]) {
    let prefix = format!("{}[", base);
    values.retain(|k, _| !(k.starts_with(&prefix) && k.ends_with(']')));
    for (i, item) in items.iter().enumerate() {
        values.insert(
            format!("{}[{}]", base, i),
            SettingValue::Dword(*item as u32),
        );
    }
}

fn count_object_array_items(values: &BTreeMap<String, SettingValue>, base: &str) -> usize {
    let prefix = format!("{}[", base);
    let mut max_idx: Option<usize> = None;
    for k in values.keys() {
        if let Some(rest) = k.strip_prefix(&prefix) {
            if let Some(end) = rest.find(']') {
                if let Ok(idx) = rest[..end].parse::<usize>() {
                    max_idx = Some(max_idx.map_or(idx, |m| m.max(idx)));
                }
            }
        }
    }
    max_idx.map_or(0, |m| m + 1)
}

fn remove_object_array_item(
    values: &mut BTreeMap<String, SettingValue>,
    base: &str,
    remove_idx: usize,
    total_count: usize,
) {
    let prefix = format!("{}[", base);
    let mut to_reinsert: Vec<(String, SettingValue)> = Vec::new();
    let keys: Vec<String> = values
        .keys()
        .filter(|k| k.starts_with(&prefix))
        .cloned()
        .collect();

    for k in keys {
        if let Some(val) = values.remove(&k) {
            if let Some(rest) = k.strip_prefix(&prefix) {
                if let Some(end) = rest.find(']') {
                    if let Ok(idx) = rest[..end].parse::<usize>() {
                        let tail = &rest[end + 1..];
                        if idx < remove_idx {
                            to_reinsert.push((k, val));
                        } else if idx > remove_idx && idx < total_count {
                            to_reinsert.push((format!("{}[{}]{}", base, idx - 1, tail), val));
                        }
                    }
                }
            }
        }
    }
    for (k, v) in to_reinsert {
        values.insert(k, v);
    }
}

fn populate_defaults(
    prefix: &str,
    schema: &[SettingSchema],
    out: &mut BTreeMap<String, SettingValue>,
) {
    for item in schema {
        let full_key = join_path(prefix, &item.key);
        match &item.kind {
            SettingKind::Bool { default } => {
                out.insert(full_key, SettingValue::Dword(if *default { 1 } else { 0 }));
            }
            SettingKind::Int { default } => {
                out.insert(full_key, SettingValue::Dword(*default as u32));
            }
            SettingKind::String { default } | SettingKind::Select { default, .. } => {
                out.insert(full_key, SettingValue::String(default.clone()));
            }
            SettingKind::StringArray { default } => {
                for (i, s) in default.iter().enumerate() {
                    out.insert(format!("{}[{}]", full_key, i), SettingValue::String(s.clone()));
                }
            }
            SettingKind::IntArray { default } => {
                for (i, n) in default.iter().enumerate() {
                    out.insert(format!("{}[{}]", full_key, i), SettingValue::Dword(*n as u32));
                }
            }
            SettingKind::Object { fields } => {
                populate_defaults(&full_key, fields, out);
            }
            SettingKind::ObjectArray { .. } => {
                // Default to empty array unless user adds entries
            }
        }
    }
}
