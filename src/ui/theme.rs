use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Margin, Response, RichText, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};
use std::path::Path;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Theme Mode & Semantic Palette (DesignBookmark-inspired Dark & Light)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub fn is_dark(self) -> bool {
        matches!(self, ThemeMode::Dark)
    }

    pub fn toggle(self) -> Self {
        match self {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    pub fn palette(self) -> Palette {
        match self {
            ThemeMode::Dark => Palette::dark(),
            ThemeMode::Light => Palette::light(),
        }
    }

    /// Load persisted theme preference from `<app_data_dir>/ui_theme.txt`.
    pub fn load_saved(app_data_dir: &Path) -> Self {
        let path = app_data_dir.join("ui_theme.txt");
        match std::fs::read_to_string(path) {
            Ok(s) if s.trim().eq_ignore_ascii_case("light") => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }

    /// Persist theme preference to `<app_data_dir>/ui_theme.txt` (best effort).
    pub fn save(self, app_data_dir: &Path) {
        let _ = std::fs::create_dir_all(app_data_dir);
        let path = app_data_dir.join("ui_theme.txt");
        let value = match self {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        };
        let _ = std::fs::write(path, value);
    }
}

/// Complete high-contrast semantic color palette (WCAG AA/AAA).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub is_dark: bool,

    // Layered surfaces
    pub bg_canvas: Color32,
    pub bg_sidebar: Color32,
    pub bg_surface: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub bg_code: Color32,

    // 1px hairline borders
    pub border_subtle: Color32,
    pub border_strong: Color32,

    // Typography hierarchy
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,

    // Brand & semantic accents
    pub accent: Color32,
    pub accent_cta: Color32,
    pub accent_soft: Color32,
    pub success: Color32,
    pub success_soft: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub purple: Color32,
    pub purple_soft: Color32,
}

impl Palette {
    /// Obsidian Dark — crisp neutral charcoal surfaces & sharp ink contrast.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            bg_canvas: Color32::from_rgb(10, 10, 12),
            bg_sidebar: Color32::from_rgb(15, 15, 18),
            bg_surface: Color32::from_rgb(20, 20, 24),
            bg_card: Color32::from_rgb(26, 26, 31),
            bg_card_hover: Color32::from_rgb(36, 36, 43),
            bg_input: Color32::from_rgb(14, 14, 18),
            bg_code: Color32::from_rgb(14, 15, 20),
            border_subtle: Color32::from_rgb(40, 40, 48),
            border_strong: Color32::from_rgb(64, 64, 76),
            text_primary: Color32::from_rgb(248, 249, 251),
            text_secondary: Color32::from_rgb(184, 188, 200),
            text_muted: Color32::from_rgb(142, 147, 162),
            accent: Color32::from_rgb(59, 130, 246),
            accent_cta: Color32::from_rgb(37, 99, 235),
            accent_soft: Color32::from_rgba_unmultiplied(59, 130, 246, 38),
            success: Color32::from_rgb(48, 209, 88),
            success_soft: Color32::from_rgba_unmultiplied(48, 209, 88, 34),
            warning: Color32::from_rgb(245, 165, 36),
            warning_soft: Color32::from_rgba_unmultiplied(245, 165, 36, 36),
            danger: Color32::from_rgb(239, 68, 68),
            danger_soft: Color32::from_rgba_unmultiplied(239, 68, 68, 36),
            purple: Color32::from_rgb(192, 132, 252),
            purple_soft: Color32::from_rgba_unmultiplied(168, 85, 247, 36),
        }
    }

    /// Crisp Light — DesignBookmark warm gallery paper + pure white cards.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            bg_canvas: Color32::from_rgb(246, 246, 244),
            bg_sidebar: Color32::from_rgb(239, 238, 235),
            bg_surface: Color32::from_rgb(242, 241, 239),
            bg_card: Color32::from_rgb(255, 255, 255),
            bg_card_hover: Color32::from_rgb(250, 250, 248),
            bg_input: Color32::from_rgb(255, 255, 255),
            bg_code: Color32::from_rgb(240, 239, 236),
            border_subtle: Color32::from_rgb(228, 227, 223),
            border_strong: Color32::from_rgb(200, 199, 194),
            text_primary: Color32::from_rgb(23, 24, 26),
            text_secondary: Color32::from_rgb(82, 82, 78),
            text_muted: Color32::from_rgb(107, 106, 101),
            accent: Color32::from_rgb(37, 99, 235),
            accent_cta: Color32::from_rgb(37, 99, 235),
            accent_soft: Color32::from_rgba_unmultiplied(37, 99, 235, 24),
            success: Color32::from_rgb(21, 128, 61),
            success_soft: Color32::from_rgba_unmultiplied(22, 163, 74, 26),
            warning: Color32::from_rgb(180, 83, 9),
            warning_soft: Color32::from_rgba_unmultiplied(217, 119, 6, 26),
            danger: Color32::from_rgb(185, 28, 28),
            danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
            purple: Color32::from_rgb(126, 34, 206),
            purple_soft: Color32::from_rgba_unmultiplied(147, 51, 234, 24),
        }
    }
}

// ---------------------------------------------------------------------------
// Backward-compatible Dark Constants (prefer `theme::palette(ui.ctx())`)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub const BG_PRIMARY: Color32 = Color32::from_rgb(10, 10, 12);
#[allow(dead_code)]
pub const BG_SECONDARY: Color32 = Color32::from_rgb(20, 20, 24);
#[allow(dead_code)]
pub const BG_CARD: Color32 = Color32::from_rgb(26, 26, 31);
#[allow(dead_code)]
pub const BG_CARD_HOVER: Color32 = Color32::from_rgb(36, 36, 43);
#[allow(dead_code)]
pub const BG_INPUT: Color32 = Color32::from_rgb(14, 14, 18);
#[allow(dead_code)]
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(40, 40, 48);
#[allow(dead_code)]
pub const BORDER_ACTIVE: Color32 = Color32::from_rgb(59, 130, 246);

#[allow(dead_code)]
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(248, 249, 251);
#[allow(dead_code)]
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(184, 188, 200);
#[allow(dead_code)]
pub const TEXT_MUTED: Color32 = Color32::from_rgb(142, 147, 162);

#[allow(dead_code)]
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(59, 130, 246);
#[allow(dead_code)]
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 99, 235);
#[allow(dead_code)]
pub const ACCENT_GREEN: Color32 = Color32::from_rgb(48, 209, 88);
#[allow(dead_code)]
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 165, 36);
#[allow(dead_code)]
pub const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
#[allow(dead_code)]
pub const ACCENT_PURPLE: Color32 = Color32::from_rgb(192, 132, 252);

// ---------------------------------------------------------------------------
// Context State Helpers (Active Theme & Ctrl+K Search Focus Signal)
// ---------------------------------------------------------------------------

const FONTS_CONFIGURED_ID: &str = "wh_fonts_configured_v2";
const FOCUS_SEARCH_REQ_ID: &str = "wh_focus_search_req";

/// Returns the active `ThemeMode` from the egui context.
pub fn current_mode(ctx: &egui::Context) -> ThemeMode {
    if ctx.style().visuals.dark_mode {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

/// Returns the active `Palette` (Dark or Light) for the given egui context.
pub fn palette(ctx: &egui::Context) -> Palette {
    current_mode(ctx).palette()
}

/// Signal the active view's search bar to take keyboard focus (triggered by `Ctrl+K`).
pub fn request_focus_search(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(Id::new(FOCUS_SEARCH_REQ_ID), true));
}

/// Consume a pending `Ctrl+K` focus-search signal (returns `true` once).
pub fn take_focus_search_request(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| {
        let requested = d
            .get_temp::<bool>(Id::new(FOCUS_SEARCH_REQ_ID))
            .unwrap_or(false);
        if requested {
            d.insert_temp(Id::new(FOCUS_SEARCH_REQ_ID), false);
        }
        requested
    })
}

// ---------------------------------------------------------------------------
// Typography & Fonts (Segoe UI + Segoe UI Semibold + Consolas)
// ---------------------------------------------------------------------------

/// Dedicated crisp Semibold font family (`seguisb.ttf`) for titles, card names, and CTAs.
pub fn font_semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// Crisp Semibold `RichText` helper (replaces blurry faux-bold `.strong()`).
pub fn heading_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .family(font_semibold())
        .size(size)
        .color(color)
}

/// Backward-compatible entry point applying default Obsidian Dark theme.
#[allow(dead_code)]
pub fn apply_theme(ctx: &egui::Context) {
    apply_theme_mode(ctx, ThemeMode::Dark);
}

/// Configure crisp Windows fonts (once per context) and apply Dark or Light visuals.
pub fn apply_theme_mode(ctx: &egui::Context, mode: ThemeMode) {
    let fonts_ready = ctx.data(|d| {
        d.get_temp::<bool>(Id::new(FONTS_CONFIGURED_ID))
            .unwrap_or(false)
    });
    if !fonts_ready {
        configure_fonts(ctx);
        ctx.data_mut(|d| d.insert_temp(Id::new(FONTS_CONFIGURED_ID), true));
    }

    let p = mode.palette();
    let mut style = (*ctx.style()).clone();

    // 4pt spacing grid & crisp typography scale
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.5);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.interact_size = Vec2::new(36.0, 28.0);
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.floating = true;

    style
        .text_styles
        .insert(TextStyle::Heading, FontId::new(22.0, font_semibold()));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );

    let mut visuals = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.dark_mode = p.is_dark;
    visuals.override_text_color = Some(p.text_primary);
    visuals.panel_fill = p.bg_canvas;
    visuals.window_fill = p.bg_card;
    visuals.extreme_bg_color = p.bg_input;
    visuals.faint_bg_color = p.bg_surface;
    visuals.code_bg_color = p.bg_code;

    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.5_f32, p.accent);
    visuals.hyperlink_color = p.accent;

    // Noninteractive (frames, labels, dividers)
    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    // Inactive (idle buttons, inputs, dropdowns)
    visuals.widgets.inactive.bg_fill = if p.is_dark {
        Color32::from_rgb(31, 32, 39)
    } else {
        Color32::from_rgb(255, 255, 255)
    };
    visuals.widgets.inactive.weak_bg_fill = p.bg_surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    // Hovered
    visuals.widgets.hovered.bg_fill = p.bg_card_hover;
    visuals.widgets.hovered.weak_bg_fill = p.bg_card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    // Active / Pressed
    visuals.widgets.active.bg_fill = if p.is_dark {
        Color32::from_rgb(28, 49, 86)
    } else {
        Color32::from_rgb(219, 234, 254)
    };
    visuals.widgets.active.weak_bg_fill = visuals.widgets.active.bg_fill;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    // Open (expanded ComboBox / menu trigger)
    visuals.widgets.open.bg_fill = p.bg_card_hover;
    visuals.widgets.open.weak_bg_fill = p.bg_card_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, p.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 20,
        spread: 0,
        color: if p.is_dark {
            Color32::from_black_alpha(120)
        } else {
            Color32::from_black_alpha(28)
        },
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: if p.is_dark {
            Color32::from_black_alpha(110)
        } else {
            Color32::from_black_alpha(24)
        },
    };

    style.visuals = visuals;
    ctx.set_style(style);
}

fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // 1. Segoe UI for crisp Windows + Vietnamese Unicode rendering;
    //    drop built-in Ubuntu-Light across all families to save RAM & glyph atlas memory.
    let proportional_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
    ];
    for path in proportional_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
            for fam in fonts.families.values_mut() {
                fam.retain(|name| name != "Ubuntu-Light");
            }
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "win_ui".to_owned());
            fonts.font_data.remove("Ubuntu-Light");
            break;
        }
    }

    // 2. Segoe UI Semibold dedicated family for ultra-crisp titles, headers & CTAs.
    //    Fall back to Proportional entries so Unicode symbols/emoji still render seamlessly.
    let mut semibold_chain = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let semibold_candidates = [
        r"C:\Windows\Fonts\seguisb.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\arialbd.ttf",
    ];
    for path in semibold_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "win_semibold".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            semibold_chain.insert(0, "win_semibold".to_owned());
            break;
        }
    }
    fonts.families.insert(font_semibold(), semibold_chain);

    // 3. Consolas for compact crisp monospace code & technical metadata; drop Hack.
    let mono_candidates = [
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\lucon.ttf",
    ];
    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
            for fam in fonts.families.values_mut() {
                fam.retain(|name| name != "Hack");
            }
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "win_mono".to_owned());
            fonts.font_data.remove("Hack");
            break;
        }
    }

    // 4. Safety invariant: NEVER leave a dangling font key in ANY font family.
    let available = &fonts.font_data;
    for fam in fonts.families.values_mut() {
        fam.retain(|name| available.contains_key(name));
    }

    ctx.set_fonts(fonts);
}

// ---------------------------------------------------------------------------
// Surface Frames (Theme-Aware & Backward-Compatible)
// ---------------------------------------------------------------------------

/// Card frame using an explicit `Palette`.
pub fn card_frame_for(p: &Palette) -> Frame {
    Frame::NONE
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
}

/// Theme-aware card frame derived from `ui.ctx()`.
#[allow(dead_code)]
pub fn card_frame_ui(ui: &Ui) -> Frame {
    card_frame_for(&palette(ui.ctx()))
}

/// Backward-compatible dark card frame (prefer `card_frame_ui(ui)` or `card_frame_for(&p)`).
#[allow(dead_code)]
pub fn card_frame() -> Frame {
    card_frame_for(&Palette::dark())
}

/// Recessed section frame using an explicit `Palette`.
pub fn section_frame_for(p: &Palette) -> Frame {
    Frame::NONE
        .fill(p.bg_surface)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

/// Theme-aware section frame derived from `ui.ctx()`.
#[allow(dead_code)]
pub fn section_frame_ui(ui: &Ui) -> Frame {
    section_frame_for(&palette(ui.ctx()))
}

/// Backward-compatible dark section frame (prefer `section_frame_ui(ui)` or `section_frame_for(&p)`).
#[allow(dead_code)]
pub fn section_frame() -> Frame {
    section_frame_for(&Palette::dark())
}

/// Interactive Liquid-Glass card frame with plush rounding, hover elevation & hairline lift.
#[allow(dead_code)]
pub fn elevated_card(ui: &Ui, hovered: bool) -> Frame {
    let p = palette(ui.ctx());
    Frame::NONE
        .fill(if hovered { p.bg_card_hover } else { p.bg_card })
        .stroke(Stroke::new(
            if hovered { 1.2_f32 } else { 1.0_f32 },
            if hovered {
                p.border_strong
            } else {
                p.border_subtle
            },
        ))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(16))
}

// ---------------------------------------------------------------------------
// Monogram Category Avatar (`mod_avatar`)
// ---------------------------------------------------------------------------

/// Compute a crisp 2-letter uppercase monogram from a mod title or id.
pub fn mod_monogram(mod_id: &str, title: &str) -> String {
    let source = if title.trim().is_empty() {
        mod_id
    } else {
        title
    };
    let words: Vec<&str> = source
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    // Skip generic leading noise like "Windows", "Win11", "11", "10" when more specific words exist
    let meaningful: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| {
            let lw = w.to_ascii_lowercase();
            !matches!(lw.as_str(), "windows" | "win" | "win11" | "win10" | "11" | "10")
        })
        .collect();

    let pick = if meaningful.len() >= 2 {
        meaningful
    } else if !meaningful.is_empty() {
        meaningful
    } else {
        words
    };

    if pick.len() >= 2 {
        let a = pick[0].chars().next().unwrap_or('M');
        let b = pick[1].chars().next().unwrap_or('D');
        format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase())
    } else if let Some(first) = pick.first() {
        let mut chars = first.chars();
        let a = chars.next().unwrap_or('M').to_ascii_uppercase();
        let b = chars.next().unwrap_or('W').to_ascii_uppercase();
        format!("{}{}", a, b)
    } else {
        "WH".to_string()
    }
}

/// Deterministic category tint `(bg_soft, border, fg)` for a mod.
pub fn mod_category_colors(mod_id: &str, title: &str, is_dark: bool) -> (Color32, Color32, Color32) {
    let key = format!("{} {}", mod_id, title).to_ascii_lowercase();

    // (dark_fg, light_fg)
    let (dark_fg, light_fg) = if mod_id.to_ascii_lowercase().starts_with("local-") {
        (Color32::from_rgb(192, 132, 252), Color32::from_rgb(126, 34, 206)) // Purple (Custom)
    } else if key.contains("clock") || key.contains("time") || key.contains("date") {
        (Color32::from_rgb(129, 140, 248), Color32::from_rgb(67, 56, 202)) // Indigo (Clock)
    } else if key.contains("taskbar") || key.contains("tray") {
        (Color32::from_rgb(96, 165, 250), Color32::from_rgb(29, 78, 216)) // Blue (Taskbar)
    } else if key.contains("start") || key.contains("notification") || key.contains("action") {
        (Color32::from_rgb(34, 211, 238), Color32::from_rgb(14, 116, 144)) // Cyan (Start/Notif)
    } else if key.contains("explorer")
        || key.contains("file")
        || key.contains("folder")
        || key.contains("context")
    {
        (Color32::from_rgb(251, 191, 36), Color32::from_rgb(180, 83, 9)) // Amber (Explorer)
    } else if key.contains("volume")
        || key.contains("audio")
        || key.contains("sound")
        || key.contains("media")
    {
        (Color32::from_rgb(74, 222, 128), Color32::from_rgb(21, 128, 61)) // Green (Volume)
    } else if key.contains("window")
        || key.contains("titlebar")
        || key.contains("dwm")
        || key.contains("blur")
        || key.contains("mica")
    {
        (Color32::from_rgb(251, 113, 133), Color32::from_rgb(190, 18, 60)) // Rose (Window)
    } else {
        // Deterministic hash across crisp palette hues
        let hash: usize = mod_id
            .bytes()
            .fold(5381usize, |acc, b| acc.wrapping_mul(33).wrapping_add(b as usize));
        const HUES: [(Color32, Color32); 6] = [
            (Color32::from_rgb(96, 165, 250), Color32::from_rgb(29, 78, 216)),
            (Color32::from_rgb(129, 140, 248), Color32::from_rgb(67, 56, 202)),
            (Color32::from_rgb(34, 211, 238), Color32::from_rgb(14, 116, 144)),
            (Color32::from_rgb(74, 222, 128), Color32::from_rgb(21, 128, 61)),
            (Color32::from_rgb(251, 191, 36), Color32::from_rgb(180, 83, 9)),
            (Color32::from_rgb(251, 113, 133), Color32::from_rgb(190, 18, 60)),
        ];
        HUES[hash % HUES.len()]
    };

    let fg = if is_dark { dark_fg } else { light_fg };
    let [r, g, b, _] = fg.to_array();
    let bg = Color32::from_rgba_unmultiplied(r, g, b, if is_dark { 34 } else { 24 });
    let border = Color32::from_rgba_unmultiplied(r, g, b, if is_dark { 96 } else { 78 });
    (bg, border, fg)
}

/// Crisp 36×36 rounded monogram badge deterministically colored by mod category.
#[allow(dead_code)]
pub fn mod_avatar(ui: &mut Ui, mod_id: &str, title: &str) -> Response {
    mod_avatar_sized(ui, mod_id, title, 36.0)
}

/// Monogram category badge with custom square size (e.g. `36.0` on cards, `44.0` in Mod Detail).
#[allow(dead_code)]
pub fn mod_avatar_sized(ui: &mut Ui, mod_id: &str, title: &str, size: f32) -> Response {
    let p = palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());

    if ui.is_rect_visible(rect) {
        let (bg, border, fg) = mod_category_colors(mod_id, title, p.is_dark);
        let radius = if size >= 42.0 { 10.0 } else { 8.0 };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(radius as u8),
            bg,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
        let letters = mod_monogram(mod_id, title);
        let font_size = (size * 0.39).clamp(11.0, 18.0);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            letters,
            FontId::new(font_size, font_semibold()),
            fg,
        );
    }

    response
}

// ---------------------------------------------------------------------------
// Buttons, Filters, Tabs & Chips
// ---------------------------------------------------------------------------

/// High-contrast primary CTA button.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    let btn = egui::Button::new(heading_text(text, 13.0, Color32::WHITE))
        .fill(p.accent_cta)
        .stroke(Stroke::new(1.0_f32, p.accent))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// Crisp outlined secondary action button (adapts to Dark & Light).
#[allow(dead_code)]
pub fn secondary_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    let btn = egui::Button::new(heading_text(text, 13.0, p.text_primary))
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0_f32, p.border_strong))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// Low-chrome ghost button for tertiary actions (Back, Cancel, Clear, etc.).
#[allow(dead_code)]
pub fn ghost_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    let btn = egui::Button::new(
        RichText::new(text)
            .size(13.0)
            .color(p.text_secondary),
    )
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(0.0, 28.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// Destructive confirm button (solid crisp crimson with white Semibold text).
pub fn danger_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    let fill = if p.is_dark {
        Color32::from_rgb(196, 32, 32)
    } else {
        Color32::from_rgb(205, 34, 34)
    };
    let btn = egui::Button::new(heading_text(text, 13.0, Color32::WHITE))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, p.danger))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// Subtle outlined danger trigger button (for initial Uninstall/Reset before confirmation).
#[allow(dead_code)]
pub fn danger_subtle_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    let btn = egui::Button::new(heading_text(text, 13.0, p.danger))
        .fill(p.danger_soft)
        .stroke(Stroke::new(1.0_f32, p.danger))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// DesignBookmark-style full-round filter pill with optional item count.
#[allow(dead_code)]
pub fn pill_filter(ui: &mut Ui, label: &str, selected: bool, count: Option<usize>) -> Response {
    let p = palette(ui.ctx());
    let text = match count {
        Some(n) => format!("{}  {}", label, n),
        None => label.to_string(),
    };
    let fill = if selected {
        p.accent_soft
    } else {
        p.bg_surface
    };
    let stroke = if selected {
        Stroke::new(1.0_f32, p.accent)
    } else {
        Stroke::new(1.0_f32, p.border_subtle)
    };
    let fg = if selected {
        p.accent
    } else {
        p.text_secondary
    };
    let rich = if selected {
        heading_text(text, 12.5, fg)
    } else {
        RichText::new(text).size(12.5).color(fg)
    };

    let btn = egui::Button::new(rich)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(16))
        .min_size(Vec2::new(0.0, 28.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// Crisp segmented tab item (ideal for Mod Detail tabs & Settings Simple/Raw switch).
#[allow(dead_code)]
pub fn segmented_tab(ui: &mut Ui, label: &str, count: Option<usize>, selected: bool) -> Response {
    let p = palette(ui.ctx());
    let text = match count {
        Some(n) => format!("{} ({})", label, n),
        None => label.to_string(),
    };
    let fill = if selected { p.bg_card } else { Color32::TRANSPARENT };
    let stroke = if selected {
        Stroke::new(1.0_f32, p.border_strong)
    } else {
        Stroke::NONE
    };
    let fg = if selected {
        p.text_primary
    } else {
        p.text_secondary
    };
    let rich = if selected {
        heading_text(text, 13.0, fg)
    } else {
        RichText::new(text).size(13.0).color(fg)
    };
    let btn = egui::Button::new(rich)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 30.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

/// Render a rounded semantic pill badge.
pub fn badge(ui: &mut Ui, text: &str, bg: Color32, fg: Color32) {
    Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(heading_text(text, 11.5, fg));
        });
}

/// Render a crisp semantic pill badge with a glowing 6px status dot on the left.
#[allow(dead_code)]
pub fn status_badge(ui: &mut Ui, text: &str, dot_color: Color32, bg: Color32, fg: Color32) {
    Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                let [r, g, b, _] = dot_color.to_array();
                ui.painter().circle_filled(
                    dot_rect.center(),
                    4.5,
                    Color32::from_rgba_unmultiplied(r, g, b, 55),
                );
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.0, dot_color);
                ui.label(heading_text(text, 11.5, fg));
            });
        });
}

/// Render a subtle theme-aware outline chip (e.g. for target processes like `explorer.exe`).
pub fn chip(ui: &mut Ui, text: &str) {
    let p = palette(ui.ctx());
    Frame::NONE
        .fill(p.bg_surface)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .color(p.text_secondary)
                    .size(11.0)
                    .monospace(),
            );
        });
}

/// Render a crisp keyboard shortcut cap (e.g. `Ctrl+K`, `Esc`, `F5`).
pub fn kbd_chip(ui: &mut Ui, keys: &str) {
    let p = palette(ui.ctx());
    Frame::NONE
        .fill(p.bg_surface)
        .stroke(Stroke::new(1.0_f32, p.border_strong))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(keys)
                    .color(p.text_muted)
                    .size(10.5)
                    .monospace(),
            );
        });
}

/// Crisp DesignBookmark-style empty state card.
#[allow(dead_code)]
pub fn empty_state(ui: &mut Ui, title: &str, subtitle: &str) {
    let p = palette(ui.ctx());
    section_frame_for(&p)
        .inner_margin(Margin::symmetric(24, 28))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                ui.painter().circle(
                    icon_rect.center(),
                    19.0,
                    p.accent_soft,
                    Stroke::new(1.0_f32, p.border_strong),
                );
                ui.painter().text(
                    icon_rect.center(),
                    Align2::CENTER_CENTER,
                    "○",
                    FontId::new(18.0, font_semibold()),
                    p.accent,
                );
                ui.add_space(10.0);
                ui.label(heading_text(title, 16.0, p.text_primary));
                ui.add_space(4.0);
                ui.label(RichText::new(subtitle).size(13.0).color(p.text_secondary));
            });
        });
}

/// Framed search input with optional `Ctrl+K` hint chip and instant clear `×` button.
#[allow(dead_code)]
pub fn search_input(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    kbd_hint: Option<&str>,
    desired_width: f32,
) -> Response {
    let p = palette(ui.ctx());
    let mut text_resp: Option<Response> = None;
    let mut cleared = false;

    Frame::NONE
        .fill(p.bg_input)
        .stroke(Stroke::new(1.0_f32, p.border_strong))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("⌕").size(14.0).color(p.text_muted));
                let edit_w = (desired_width - 74.0).max(120.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(value)
                        .hint_text(RichText::new(hint).color(p.text_muted))
                        .frame(false)
                        .desired_width(edit_w),
                );
                if !value.is_empty() {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("×").size(13.5).color(p.text_secondary))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(4))
                                .min_size(Vec2::splat(20.0)),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Clear search")
                        .clicked()
                    {
                        value.clear();
                        cleared = true;
                    }
                } else if let Some(keys) = kbd_hint {
                    kbd_chip(ui, keys);
                }
                text_resp = Some(resp);
            });
        });

    let mut resp = text_resp.expect("search_input always renders TextEdit");
    if cleared {
        resp.mark_changed();
    }
    resp
}

// ---------------------------------------------------------------------------
// Left Navigation Rail Item (`sidebar_nav_item`)
// ---------------------------------------------------------------------------

/// Left sidebar navigation button with crisp 3px active indicator, icon, label & count badge.
#[allow(dead_code)]
pub fn sidebar_nav_item(
    ui: &mut Ui,
    icon_glyph: &str,
    label: &str,
    badge_count: Option<usize>,
    selected: bool,
) -> Response {
    let badge_owned = badge_count.map(format_number_commas);
    sidebar_nav_item_with_dot(ui, icon_glyph, label, badge_owned.as_deref(), None, selected)
}

/// Left sidebar navigation button supporting formatted badge text and an optional live status dot.
pub fn sidebar_nav_item_with_dot(
    ui: &mut Ui,
    icon_glyph: &str,
    label: &str,
    badge_text: Option<&str>,
    dot_color: Option<Color32>,
    selected: bool,
) -> Response {
    let p = palette(ui.ctx());
    let desired = Vec2::new(ui.available_width(), 36.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let painter = ui.painter();

        let fill = if selected {
            p.accent_soft
        } else if hovered {
            p.bg_card_hover
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if selected {
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(
                    p.accent.r(),
                    p.accent.g(),
                    p.accent.b(),
                    if p.is_dark { 84 } else { 70 },
                ),
            )
        } else {
            Stroke::NONE
        };

        painter.rect(rect, CornerRadius::same(8), fill, stroke, StrokeKind::Inside);

        // Crisp 3px left accent rail when selected
        if selected {
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 3.0, rect.top() + 8.0),
                Vec2::new(3.0, rect.height() - 16.0),
            );
            painter.rect_filled(bar, CornerRadius::same(2), p.accent);
        }

        let fg = if selected {
            p.text_primary
        } else if hovered {
            p.text_primary
        } else {
            p.text_secondary
        };
        let icon_fg = if selected { p.accent } else { fg };

        // Icon glyph
        painter.text(
            egui::pos2(rect.left() + 20.0, rect.center().y),
            Align2::CENTER_CENTER,
            icon_glyph,
            FontId::new(14.0, FontFamily::Proportional),
            icon_fg,
        );

        // Label
        let label_font = if selected {
            FontId::new(13.5, font_semibold())
        } else {
            FontId::new(13.5, FontFamily::Proportional)
        };
        painter.text(
            egui::pos2(rect.left() + 36.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            label_font,
            fg,
        );

        // Right-aligned badge & optional status dot
        let mut cursor_x = rect.right() - 10.0;

        if let Some(text) = badge_text {
            let badge_font = FontId::new(11.0, font_semibold());
            let galley = painter.layout_no_wrap(
                text.to_string(),
                badge_font,
                if selected { p.accent } else { p.text_muted },
            );
            let pill_w = (galley.size().x + 12.0).max(24.0);
            let pill_h = 19.0;
            let pill_rect = egui::Rect::from_min_size(
                egui::pos2(cursor_x - pill_w, rect.center().y - pill_h * 0.5),
                Vec2::new(pill_w, pill_h),
            );
            let pill_bg = if selected {
                Color32::from_rgba_unmultiplied(
                    p.accent.r(),
                    p.accent.g(),
                    p.accent.b(),
                    if p.is_dark { 46 } else { 32 },
                )
            } else {
                p.bg_card
            };
            painter.rect(
                pill_rect,
                CornerRadius::same(9),
                pill_bg,
                Stroke::new(1.0_f32, p.border_subtle),
                StrokeKind::Inside,
            );
            painter.galley(
                egui::pos2(
                    pill_rect.center().x - galley.size().x * 0.5,
                    pill_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                if selected { p.accent } else { p.text_muted },
            );
            cursor_x = pill_rect.left() - 8.0;
        }

        if let Some(dot) = dot_color {
            let center = egui::pos2(cursor_x - 3.5, rect.center().y);
            painter.circle_filled(
                center,
                5.0,
                Color32::from_rgba_unmultiplied(dot.r(), dot.g(), dot.b(), 55),
            );
            painter.circle_filled(center, 3.2, dot);
        }
    }

    response
}

// ---------------------------------------------------------------------------
// Tactile Toggle Switch
// ---------------------------------------------------------------------------

/// Smooth, larger, tactile pill toggle switch (adapts cleanly to Dark & Light).
pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let p = palette(ui.ctx());
    let desired_size = Vec2::new(44.0, 24.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    response = response.on_hover_cursor(CursorIcon::PointingHand);

    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, "")
    });

    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let radius = 0.5 * rect.height();

        let off_fill = if p.is_dark {
            Color32::from_rgb(52, 54, 66)
        } else {
            Color32::from_rgb(206, 205, 199)
        };
        let on_fill = if p.is_dark {
            Color32::from_rgb(34, 197, 94)
        } else {
            Color32::from_rgb(22, 163, 74)
        };
        let bg_fill = lerp_color(off_fill, on_fill, how_on);

        let stroke_color = if response.hovered() {
            p.accent
        } else if *on {
            on_fill
        } else {
            p.border_strong
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            radius,
            bg_fill,
            Stroke::new(1.0_f32, stroke_color),
            StrokeKind::Inside,
        );

        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = egui::pos2(circle_x, rect.center().y);
        // Subtle shadow behind thumb for tactile depth
        painter.circle_filled(
            egui::pos2(center.x, center.y + 1.0),
            0.73 * radius,
            Color32::from_black_alpha(45),
        );
        painter.circle(
            center,
            0.73 * radius,
            Color32::WHITE,
            Stroke::new(0.5_f32, Color32::from_black_alpha(20)),
        );
    }

    response
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let r = (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8;
    let g = (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8;
    let bl = (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8;
    Color32::from_rgb(r, g, bl)
}

// ---------------------------------------------------------------------------
// Text & Number Formatting Helpers
// ---------------------------------------------------------------------------

/// Format user count cleanly (e.g. 128144 -> "128.1K").
pub fn format_users(users: u64) -> String {
    if users >= 1_000_000 {
        format!("{:.1}M", users as f64 / 1_000_000.0)
    } else if users >= 1_000 {
        format!("{:.1}K", users as f64 / 1_000.0)
    } else {
        users.to_string()
    }
}

/// Format integer with thousands separators (e.g. 1079 -> "1,079").
pub fn format_number_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format unix milliseconds timestamp as YYYY-MM-DD.
pub fn format_epoch_ms(ms: u64) -> String {
    if ms == 0 {
        return "—".to_string();
    }
    let secs = (ms / 1000) as i64;
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "—".to_string())
}

/// Truncate a string safely on char boundaries for compact cards.
pub fn truncate_text(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}...", collected.trim_end())
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_apply_theme_does_not_panic() {
        let ctx = egui::Context::default();

        // Dark mode + full frame render pass (verifies font atlas & widgets in Dark)
        apply_theme_mode(&ctx, ThemeMode::Dark);
        assert!(ctx.style().visuals.dark_mode);
        assert_eq!(current_mode(&ctx), ThemeMode::Dark);
        assert_eq!(palette(&ctx), Palette::dark());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label(heading_text("Windhawk Rust", 22.0, palette(ctx).text_primary));
                let _ = mod_avatar(ui, "windows-11-taskbar-styler", "Windows 11 Taskbar Styler");
                let mut on = false;
                let _ = toggle_switch(ui, &mut on);
                let _ = pill_filter(ui, "Active", false, Some(7));
                status_badge(
                    ui,
                    "Running",
                    palette(ctx).success,
                    palette(ctx).success_soft,
                    palette(ctx).success,
                );
                let _ = sidebar_nav_item(ui, "▣", "Installed Mods", Some(7), true);
            });
        });

        // Light mode switch on same context (reuses configured fonts safely)
        apply_theme_mode(&ctx, ThemeMode::Light);
        assert!(!ctx.style().visuals.dark_mode);
        assert_eq!(current_mode(&ctx), ThemeMode::Light);
        assert_eq!(palette(&ctx), Palette::light());
        assert_eq!(ThemeMode::Dark.toggle(), ThemeMode::Light);
        assert_eq!(ThemeMode::Light.toggle(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.label(), "Dark");
        assert_eq!(ThemeMode::Light.label(), "Light");

        // Fresh context directly in Light mode + full frame pass
        let light_ctx = egui::Context::default();
        apply_theme_mode(&light_ctx, ThemeMode::Light);
        assert!(!light_ctx.style().visuals.dark_mode);
        let _ = light_ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label(heading_text("Windhawk Rust", 22.0, palette(ctx).text_primary));
                let _ = mod_avatar(ui, "taskbar-clock-customization", "Taskbar Clock Customization");
                let mut on = true;
                let _ = toggle_switch(ui, &mut on);
                let _ = pill_filter(ui, "All", true, Some(7));
                kbd_chip(ui, "Ctrl+K");
            });
        });

        // Backward-compat apply_theme entry point
        let compat_ctx = egui::Context::default();
        apply_theme(&compat_ctx);
        assert!(compat_ctx.style().visuals.dark_mode);
    }

    #[test]
    fn test_mod_monogram_and_formatting() {
        assert_eq!(
            mod_monogram("windows-11-taskbar-styler", "Windows 11 Taskbar Styler"),
            "TS"
        );
        assert_eq!(
            mod_monogram("taskbar-clock-customization", "Taskbar Clock Customization"),
            "TC"
        );
        assert_eq!(format_number_commas(1079), "1,079");
        assert_eq!(format_number_commas(42), "42");
    }

    #[test]
    fn test_focus_search_request_roundtrip() {
        let ctx = egui::Context::default();
        assert!(!take_focus_search_request(&ctx));
        request_focus_search(&ctx);
        assert!(take_focus_search_request(&ctx));
        assert!(!take_focus_search_request(&ctx));
    }
}
