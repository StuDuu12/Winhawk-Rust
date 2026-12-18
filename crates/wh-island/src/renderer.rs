use std::collections::HashMap;
use std::f32::consts::TAU;
use std::path::Path as FsPath;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use chrono::{Datelike, Local, Weekday};
use tiny_skia::{
    FillRule, FilterQuality, LineCap, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Rect,
    Stroke, Transform,
};

use crate::config::{AccentMode, DockPosition, IdleMode, IslandStyle, NotchShape};
use crate::pomodoro::PomodoroTimer;
use crate::state::{now_ms, IslandSnapshot, MediaPlaybackStatus};

pub const WIN_W: u32 = 720;
pub const WIN_H: u32 = 340;
pub const SHADOW_PAD: f32 = 30.0;

pub const STEALTH_W: f32 = 96.0;
pub const STEALTH_H: f32 = 10.0;
pub const STEALTH_R: f32 = 5.0;

pub const IDLE_W: f32 = 240.0;
pub const IDLE_H: f32 = 38.0;
pub const IDLE_R: f32 = 19.0;

pub const MINIMAL_W: f32 = 124.0;
pub const MINIMAL_H: f32 = 28.0;
pub const MINIMAL_R: f32 = 14.0;

pub const COMPACT_W: f32 = 340.0;
pub const COMPACT_H: f32 = 48.0;
pub const COMPACT_R: f32 = 24.0;

pub const TOAST_NOTIF_W: f32 = 560.0;
pub const TOAST_NOTIF_H: f32 = 92.0;
pub const TOAST_NOTIF_R: f32 = 36.0;

pub const TOAST_VOL_W: f32 = 480.0;
pub const TOAST_VOL_H: f32 = 78.0;
pub const TOAST_VOL_R: f32 = 34.0;

pub const EXPANDED_W: f32 = 660.0;
pub const EXPANDED_H: f32 = 280.0;
pub const EXPANDED_R: f32 = 42.0;

pub const TAB_W: f32 = 152.0;
pub const TAB_H: f32 = 34.0;
pub const TAB_Y: f32 = 14.0;
pub const TAB_X_MEDIA: f32 = 18.0;
pub const TAB_X_NOTIF: f32 = 176.0;
pub const TAB_X_SYSTEM: f32 = 334.0;
pub const TAB_X_FOCUS: f32 = 492.0;

// Starlight Sakura Anime Palette
const SAKURA_PINK: [u8; 3] = [255, 107, 157]; // #FF6B9D
const STARLIGHT_VIOLET: [u8; 3] = [168, 85, 247]; // #A855F7
const SKY_CYAN: [u8; 3] = [56, 189, 248]; // #38BDF8

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl DirtyRect {
    pub fn full() -> Self {
        Self {
            x: 0,
            y: 0,
            w: WIN_W,
            h: WIN_H,
        }
    }

    pub fn from_pill(pill: PillRect) -> Self {
        let pad_l = 26.0_f32; // covers concave top ears (up to 18px) + outer aura
        let pad_t = 4.0_f32;
        let pad_r = 76.0_f32; // covers iOS 17 detached dual-activity satellite capsule + aura
        let pad_b = 18.0_f32;
        let x0 = (pill.x - pad_l).floor().clamp(0.0, WIN_W as f32) as u32;
        let y0 = (pill.y - pad_t).floor().clamp(0.0, WIN_H as f32) as u32;
        let x1 = (pill.x + pill.w + pad_r).ceil().clamp(0.0, WIN_W as f32) as u32;
        let y1 = (pill.y + pill.h + pad_b).ceil().clamp(0.0, WIN_H as f32) as u32;
        Self {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0),
            h: y1.saturating_sub(y0),
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.w == 0 || self.h == 0 {
            return other;
        }
        if other.w == 0 || other.h == 0 {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w).min(WIN_W);
        let y1 = (self.y + self.h).max(other.y + other.h).min(WIN_H);
        Self {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0),
            h: y1.saturating_sub(y0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandTab {
    MediaAdShield,
    Notifications,
    SystemHud,
    FocusTools,
}

impl IslandTab {
    pub fn target_x(self) -> f32 {
        match self {
            Self::MediaAdShield => TAB_X_MEDIA,
            Self::Notifications => TAB_X_NOTIF,
            Self::SystemHud => TAB_X_SYSTEM,
            Self::FocusTools => TAB_X_FOCUS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandMode {
    Hidden,
    Stealth,
    Idle,
    CompactMedia,
    ToastVolume,
    ToastNotification,
    Expanded,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
}

impl Spring {
    pub fn new(initial: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
        }
    }

    /// Semi-implicit Euler spring step for pixel-space coordinates.
    pub fn step(&mut self, target: f32, stiffness: f32, damping: f32, dt: f32) -> bool {
        self.step_with_epsilon(target, stiffness, damping, dt, 0.06, 0.20)
    }

    /// Semi-implicit Euler spring step with custom settle epsilons (for normalized 0..1 springs).
    pub fn step_with_epsilon(
        &mut self,
        target: f32,
        stiffness: f32,
        damping: f32,
        dt: f32,
        pos_eps: f32,
        vel_eps: f32,
    ) -> bool {
        let clamped_dt = dt.clamp(0.001, 0.033);
        let substeps = 2;
        let h = clamped_dt / substeps as f32;
        for _ in 0..substeps {
            let force = (target - self.value) * stiffness;
            let accel = force - self.velocity * damping;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
        if (target - self.value).abs() < pos_eps && self.velocity.abs() < vel_eps {
            self.value = target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PillRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub r: f32,
}

impl PillRect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn contains_expanded(&self, px: f32, py: f32, pad: f32) -> bool {
        px >= self.x - pad
            && px <= self.x + self.w + pad
            && py >= self.y - pad
            && py <= self.y + self.h + pad
    }

    #[inline]
    fn coverage_u8(&self, px: f32, py: f32) -> u8 {
        let r = self.r.min(self.w * 0.5).min(self.h * 0.5).max(0.5);
        let cx = self.x + self.w * 0.5;
        let cy = self.y + self.h * 0.5;
        let qx = (px - cx).abs() - (self.w * 0.5 - r);
        let qy = (py - cy).abs() - (self.h * 0.5 - r);
        let dist = if qx > 0.0 && qy > 0.0 {
            (qx * qx + qy * qy).sqrt() - r
        } else {
            qx.max(qy) - r
        };
        if dist <= -0.5 {
            255
        } else if dist >= 0.5 {
            0
        } else {
            ((0.5 - dist) * 255.0).round() as u8
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitAction {
    ToggleExpand,
    SelectTab(IslandTab),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    ToggleAdShield,
    OpenMv3Extension,
    ToggleReplaceWinNotif,
    SendTestNotification,
    ClearNotifications,
    ToggleMute,
    SetVolume(u8),
    PomodoroToggle,
    PomodoroReset,
    PomodoroSwitchPhase,
    QuickSnip,
    QuickClipboard,
    QuickLockPc,
    QuickOpenWindhawk,
    DismissToast,
}

pub struct RenderState<'a> {
    pub snapshot: &'a IslandSnapshot,
    pub pomodoro: &'a PomodoroTimer,
    pub mode: IslandMode,
    pub collapsed_mode: IslandMode,
    pub active_tab: IslandTab,
    pub tab_slide_x: f32,
    pub tab_slide_vel: f32,
    pub pill: PillRect,
    pub expand_t: f32,
    pub eq_phase: f32,
    pub anim_time: f32,
    pub hover_glow: f32,
    pub press_pulse: f32,
    pub hovered_action: Option<HitAction>,
}

struct CachedGlyph {
    min_x: i32,
    min_y: i32,
    w: usize,
    h: usize,
    advance: f32,
    alpha: Vec<u8>,
}

pub struct IslandRenderer {
    pixmap: Pixmap,
    thumb_mask: Mask,
    font_regular: Option<FontArc>,
    font_semibold: Option<FontArc>,
    fallback_fonts: Vec<FontArc>,
    fallback_loaded: bool,
    glyph_cache: HashMap<(char, u16, bool), CachedGlyph>,
    cached_thumb_id: u64,
    cached_thumb_pixmap: Option<Pixmap>,
    prev_dirty: DirtyRect,
}

impl IslandRenderer {
    pub fn new() -> Self {
        let pixmap = Pixmap::new(WIN_W, WIN_H).expect("allocate island pixmap");
        let thumb_mask = Mask::new(WIN_W, WIN_H).expect("allocate thumb mask");
        let font_regular = load_font_candidates(&[
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ]);
        let font_semibold = load_font_candidates(&[
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        ])
        .or_else(|| font_regular.clone());

        Self {
            pixmap,
            thumb_mask,
            font_regular,
            font_semibold,
            fallback_fonts: Vec::new(),
            fallback_loaded: false,
            glyph_cache: HashMap::with_capacity(512),
            cached_thumb_id: 0,
            cached_thumb_pixmap: None,
            prev_dirty: DirtyRect::full(),
        }
    }

    pub fn render(&mut self, state: &RenderState<'_>) -> (&[u8], DirtyRect) {
        clear_pixmap_rect(&mut self.pixmap, self.prev_dirty);

        if state.mode == IslandMode::Hidden || state.pill.w < 8.0 || state.pill.h < 8.0 {
            let dirty = self.prev_dirty;
            self.prev_dirty = DirtyRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            };
            return (self.pixmap.data(), dirty);
        }

        let cur_dirty = DirtyRect::from_pill(state.pill);
        let union_dirty = self.prev_dirty.union(cur_dirty);
        self.prev_dirty = cur_dirty;

        self.sync_thumbnail_cache(state.snapshot);

        let accent_mode = AccentMode::from_str(&state.snapshot.settings.accent_mode);
        let accent_rgb = accent_mode.resolve_rgb(state.snapshot.media.accent_color);

        let style = IslandStyle::from_str(&state.snapshot.settings.style_theme);
        let dock = DockPosition::from_str(&state.snapshot.settings.dock_position);
        let shape = if dock.is_bottom() {
            NotchShape::FloatingPill
        } else {
            NotchShape::from_str(&state.snapshot.settings.notch_shape)
        };

        // 1. Soft Apple drop shadow
        draw_fast_anime_shadow(self.pixmap.data_mut(), state.pill, state.anim_time);

        // 2. Single-pass themed Notch/Pill glass body + seamless hairline/accent rim
        draw_anime_glass_pill(self.pixmap.data_mut(), state.pill, state.anim_time, style, shape);

        // 3. Analytical pill clip during mid-morph
        let clip_pill = if state.expand_t > 0.46 && state.expand_t < 0.985 {
            Some(PillRect {
                x: state.pill.x + 2.0,
                y: state.pill.y + 2.0,
                w: (state.pill.w - 4.0).max(1.0),
                h: (state.pill.h - 4.0).max(1.0),
                r: (state.pill.r - 2.0).max(1.0),
            })
        } else {
            None
        };

        if state.expand_t > 0.42 {
            let motif_alpha = ((state.expand_t - 0.42) / 0.58).clamp(0.0, 1.0);
            if motif_alpha > 0.02 {
                if style == IslandStyle::SakuraAnime {
                    draw_sakura_bokeh_bg(
                        &mut self.pixmap,
                        state.pill,
                        state.anim_time,
                        motif_alpha,
                        clip_pill,
                    );
                } else {
                    // Apple iOS 17 / Liquid Glass soft radial ambient glow behind album art
                    let glow_rgb = if state.snapshot.media.active {
                        accent_rgb
                    } else {
                        let (_, _, r1, r2, _, _, _, _) = style.visual_tokens();
                        [
                            ((r1[0] as u16 + r2[0] as u16) / 2) as u8,
                            ((r1[1] as u16 + r2[1] as u16) / 2) as u8,
                            ((r1[2] as u16 + r2[2] as u16) / 2) as u8,
                        ]
                    };
                    draw_radial_ambient_glow(
                        self.pixmap.data_mut(),
                        state.pill.x + 86.0,
                        state.pill.y + 114.0,
                        168.0,
                        glow_rgb,
                        if style.is_light() { 0.14 * motif_alpha } else { 0.22 * motif_alpha },
                        Some(state.pill),
                    );
                }
            }
        }

        // 4. Liquid Components / SmoothUI staggered crossfade choreography
        let collapsed_alpha = (1.0 - (state.expand_t / 0.28)).clamp(0.0, 1.0);
        if collapsed_alpha > 0.02 {
            match state.collapsed_mode {
                IslandMode::Stealth => {
                    self.draw_stealth_handle(state, style, accent_rgb, collapsed_alpha)
                }
                IslandMode::Idle => self.draw_idle_content(state, collapsed_alpha),
                IslandMode::CompactMedia => {
                    self.draw_compact_media_content(state, accent_rgb, collapsed_alpha);
                }
                IslandMode::ToastVolume => self.draw_volume_toast(state, collapsed_alpha),
                IslandMode::ToastNotification => {
                    self.draw_notification_toast(state, collapsed_alpha)
                }
                IslandMode::Expanded | IslandMode::Hidden => {}
            }
        }

        let raw_exp = ((state.expand_t - 0.36) / 0.64).clamp(0.0, 1.0);
        let expanded_alpha = raw_exp * raw_exp * (3.0 - 2.0 * raw_exp); // smoothstep cubic ease
        if expanded_alpha > 0.02 {
            let dy = (1.0 - expanded_alpha) * 12.0;
            self.draw_expanded_content(state, accent_rgb, expanded_alpha, dy, clip_pill);
        }

        (self.pixmap.data(), union_dirty)
    }

    fn sync_thumbnail_cache(&mut self, snapshot: &IslandSnapshot) {
        if snapshot.media.thumbnail_id == self.cached_thumb_id {
            return;
        }
        self.cached_thumb_id = snapshot.media.thumbnail_id;
        self.cached_thumb_pixmap = None;

        if let Some(rgba) = &snapshot.media.thumbnail_rgba {
            let w = snapshot.media.thumbnail_width;
            let h = snapshot.media.thumbnail_height;
            if w > 0 && h > 0 && rgba.len() == (w as usize * h as usize * 4) {
                if let Some(mut pm) = Pixmap::new(w, h) {
                    let dst = pm.data_mut();
                    for (src_px, dst_px) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                        let a = src_px[3] as u16;
                        dst_px[0] = ((src_px[0] as u16 * a + 127) / 255) as u8;
                        dst_px[1] = ((src_px[1] as u16 * a + 127) / 255) as u8;
                        dst_px[2] = ((src_px[2] as u16 * a + 127) / 255) as u8;
                        dst_px[3] = src_px[3];
                    }
                    self.cached_thumb_pixmap = Some(pm);
                }
            }
        }
    }

    /// Minimal top/bottom edge pull-tab handle (`96×10 px`):
    /// takes almost zero space while giving a clear clickable/hoverable Apple Home-Bar trigger,
    /// plus 5 animated micro-equalizer bars when music is playing in background!
    fn draw_stealth_handle(
        &mut self,
        state: &RenderState<'_>,
        style: IslandStyle,
        accent: [u8; 3],
        alpha: f32,
    ) {
        let pill = state.pill;
        let is_light = style.is_light();
        let (_, _, rim1, rim2, _, _, _, _) = style.visual_tokens();
        let hovered = state.hovered_action == Some(HitAction::ToggleExpand);
        let boost = if hovered { 0.45 + 0.55 * state.hover_glow } else { 0.0 };

        // Subtle hairline border so the 10px edge lip is gently visible on any wallpaper
        let rim_a = ((72.0 + 110.0 * boost) * alpha).round() as u8;
        draw_card_box(
            self.pixmap.data_mut(),
            pill.x,
            pill.y,
            pill.w,
            pill.h,
            pill.r,
            [0, 0, 0, 0],
            [rim2[0], rim2[1], rim2[2], rim_a],
            None,
        );

        let playing = state.snapshot.media.active
            && state.snapshot.media.status == MediaPlaybackStatus::Playing
            && !state.snapshot.adblock.spotify_ad_muted;
        let cy = pill.y + pill.h * 0.5;

        if playing {
            // 5 micro-equalizer bars pulsing smoothly inside the 96x10 edge handle
            let start_x = pill.x + (pill.w - 22.0) * 0.5;
            for i in 0..5 {
                let fi = i as f32;
                let s = 0.5 + 0.5 * (state.eq_phase * 2.6 + fi * 1.15).sin();
                let bh = (2.6 + s * 4.2).min(pill.h - 2.6);
                let col = if style == IslandStyle::MinimalStealth {
                    [236, 240, 246, (235.0 * alpha).round() as u8]
                } else {
                    [
                        accent[0].saturating_add(45),
                        accent[1].saturating_add(45),
                        accent[2].saturating_add(45),
                        (245.0 * alpha).round() as u8,
                    ]
                };
                fill_rrect_solid(
                    self.pixmap.data_mut(),
                    start_x + fi * 4.8,
                    cy - bh * 0.5,
                    2.2,
                    bh,
                    1.1,
                    col,
                    None,
                );
            }
        } else {
            // Centered Apple-style pull-tab bar (`34×3.0 px`)
            let bar_w = 34.0 + 6.0 * boost;
            let bar_h = 3.0;
            let bx = pill.x + (pill.w - bar_w) * 0.5;
            let by = cy - bar_h * 0.5;
            let bar_a = ((148.0 + 104.0 * boost) * alpha).round() as u8;
            let bar_col = if is_light {
                [30, 41, 59, bar_a]
            } else if hovered {
                [
                    rim1[0].saturating_add(40),
                    rim1[1].saturating_add(40),
                    rim1[2].saturating_add(40),
                    bar_a,
                ]
            } else {
                [226, 232, 240, bar_a]
            };
            fill_rrect_solid(
                self.pixmap.data_mut(),
                bx,
                by,
                bar_w,
                bar_h,
                bar_h * 0.5,
                bar_col,
                None,
            );
        }

        // Tiny glowing indicator dot on the right side if unread notifications exist
        if state.snapshot.unread_notifications > 0 {
            let pulse = 0.72 + 0.28 * (state.anim_time * 3.0).sin();
            draw_glow_dot(
                self.pixmap.data_mut(),
                pill.x + pill.w - 11.0,
                cy,
                2.4 * pulse,
                [56, 189, 248, (240.0 * alpha).round() as u8],
                None,
            );
        }
    }

    fn draw_idle_content(&mut self, state: &RenderState<'_>, alpha: f32) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let pill = state.pill;
        let idle_mode = IdleMode::from_str(&state.snapshot.settings.idle_mode);
        let shield_on = state.snapshot.settings.enable_spotify_adblock
            || state.snapshot.settings.enable_youtube_adblock
            || state.snapshot.adblock.hosts_shield_enabled;
        let cy = pill.y + pill.h * 0.5;

        if idle_mode == IdleMode::MinimalDot && !state.pomodoro.running {
            let dot_col = if shield_on {
                [34, 197, 94, a(255)]
            } else {
                [100, 116, 139, a(220)]
            };
            draw_glow_dot(self.pixmap.data_mut(), pill.x + 24.0, cy, 4.5, dot_col, None);
            let time_str = Local::now().format("%H:%M").to_string();
            self.draw_text_sharp(
                &time_str,
                pill.x + 42.0,
                cy + 6.0,
                17.5,
                true,
                [248, 250, 252, a(255)],
                None,
            );
            return;
        }

        // Left: 21px Semibold clock + subtle Vietnamese date (e.g. "T6 12/12") or Pomodoro countdown
        if state.pomodoro.running {
            draw_glow_dot(
                self.pixmap.data_mut(),
                pill.x + 24.0,
                cy,
                4.8,
                [255, 107, 157, a(255)],
                None,
            );
            let label = state.pomodoro.formatted_mm_ss();
            self.draw_text_sharp(
                &label,
                pill.x + 38.0,
                cy + 7.0,
                20.0,
                true,
                [255, 130, 175, a(255)],
                None,
            );
        } else {
            let now_dt = Local::now();
            let time_str = now_dt.format("%H:%M").to_string();
            let time_w = self.measure_text(&time_str, 21.0, true);
            self.draw_text_sharp(
                &time_str,
                pill.x + 22.0,
                cy + 7.2,
                21.0,
                true,
                [248, 250, 252, a(255)],
                None,
            );
            let date_str = format_vn_short_date(&now_dt);
            self.draw_text_sharp(
                &date_str,
                pill.x + 22.0 + time_w + 10.0,
                cy + 5.0,
                13.0,
                false,
                [148, 163, 184, a(235)],
                None,
            );
        }

        // Center-right: Twinkling anime star ✦ OR live Sakura unread notification badge
        let unread = state.snapshot.unread_notifications;
        if unread > 0 {
            let badge = format!("🔔 {unread}");
            let bw = (self.measure_text(&badge, 12.5, true) + 16.0).max(40.0);
            let bx = pill.x + pill.w * 0.56 - bw * 0.5;
            fill_rrect_solid(
                self.pixmap.data_mut(),
                bx,
                cy - 12.0,
                bw,
                24.0,
                12.0,
                [255, 107, 157, a(64)],
                None,
            );
            let txt = format!("{unread}");
            let tw = self.measure_text(&txt, 13.0, true);
            draw_star4(
                &mut self.pixmap,
                bx + 12.0,
                cy,
                4.5,
                [255, 130, 180, a(255)],
            );
            self.draw_text_sharp(
                &txt,
                bx + 21.0 + ((bw - 26.0 - tw) * 0.5).max(0.0),
                cy + 4.5,
                13.0,
                true,
                [255, 220, 236, a(255)],
                None,
            );
        } else {
            let twinkle = 0.65 + 0.35 * (state.anim_time * 2.4).sin();
            let star_r = 6.0 + 1.5 * twinkle;
            let star_a = ((160.0 + 90.0 * twinkle) * alpha).round() as u8;
            draw_star4(
                &mut self.pixmap,
                pill.x + pill.w * 0.55,
                cy,
                star_r,
                [255, 168, 210, star_a],
            );
        }

        // Right: Glowing AdShield dot + 17px Semibold battery %
        let dot_col = if shield_on {
            [34, 197, 94, a(255)]
        } else {
            [100, 116, 139, a(220)]
        };
        if let Some(bat) = state.snapshot.sysinfo.battery_percent {
            let bat_text = if state.snapshot.sysinfo.is_charging {
                format!("{bat}%+")
            } else {
                format!("{bat}%")
            };
            let text_w = self.measure_text(&bat_text, 17.0, true);
            let text_x = pill.x + pill.w - 22.0 - text_w;
            draw_glow_dot(self.pixmap.data_mut(), text_x - 14.0, cy, 4.8, dot_col, None);
            let bat_col = if state.snapshot.sysinfo.is_charging {
                [74, 222, 128, a(255)]
            } else if bat <= 20 {
                [251, 113, 133, a(255)]
            } else {
                [226, 232, 240, a(250)]
            };
            self.draw_text_sharp(&bat_text, text_x, cy + 6.0, 17.0, true, bat_col, None);
        } else {
            let tag = if shield_on { "Shield" } else { "Idle" };
            let text_w = self.measure_text(tag, 15.5, true);
            let text_x = pill.x + pill.w - 22.0 - text_w;
            draw_glow_dot(self.pixmap.data_mut(), text_x - 14.0, cy, 4.8, dot_col, None);
            self.draw_text_sharp(tag, text_x, cy + 5.5, 15.5, true, [203, 213, 225, a(245)], None);
        }
    }

    /// iOS 17 Figma "Minimal" Dual-Activity detached satellite capsule:
    /// When music is playing AND a secondary activity (Pomodoro or unread notifications) is active,
    /// floats a sleek circular liquid-glass capsule beside the main pill.
    fn draw_dual_activity_satellite(
        &mut self,
        state: &RenderState<'_>,
        style: IslandStyle,
        alpha: f32,
    ) {
        let unread = state.snapshot.unread_notifications;
        let pomo = state.pomodoro.running;
        if !pomo && unread == 0 {
            return;
        }
        let pill = state.pill;
        let sat_d = (pill.h - 10.0).clamp(32.0, 44.0);
        let sat_x = pill.x + pill.w + 10.0;
        let sat_y = pill.y + (pill.h - sat_d) * 0.5;
        if sat_x + sat_d + 4.0 > WIN_W as f32 {
            return;
        }
        let sat_pill = PillRect {
            x: sat_x,
            y: sat_y,
            w: sat_d,
            h: sat_d,
            r: sat_d * 0.5,
        };
        draw_anime_glass_pill(
            self.pixmap.data_mut(),
            sat_pill,
            state.anim_time,
            style,
            NotchShape::FloatingPill,
        );
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let cx = sat_x + sat_d * 0.5;
        let cy = sat_y + sat_d * 0.5;
        if pomo {
            let pulse = 0.72 + 0.28 * (state.anim_time * 3.5).sin();
            draw_glow_dot(
                self.pixmap.data_mut(),
                cx,
                cy,
                5.5 * pulse,
                [255, 107, 157, a(255)],
                None,
            );
        } else {
            let txt = if unread > 9 {
                "9+".to_string()
            } else {
                format!("{unread}")
            };
            let tw = self.measure_text(&txt, 14.0, true);
            self.draw_text_sharp(
                &txt,
                cx - tw * 0.5,
                cy + 5.0,
                14.0,
                true,
                [255, 224, 240, a(255)],
                None,
            );
        }
    }

    fn draw_compact_media_content(&mut self, state: &RenderState<'_>, accent: [u8; 3], alpha: f32) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let pill = state.pill;
        let cy = pill.y + pill.h * 0.5;
        let style = IslandStyle::from_str(&state.snapshot.settings.style_theme);
        let is_light = style.is_light();
        let (_, _, grad_c1, grad_c2, grad_c3, _, _, _) = style.visual_tokens();

        // Optical concentricity: hugs the pill curve cleanly with zero clipping!
        let ultra_compact = pill.w < 210.0;
        let pad = if ultra_compact { 4.0 } else { 7.0 };
        let art_size = (pill.h - pad * 2.0).clamp(20.0, 36.0);
        let art_r = (pill.r - pad).clamp(8.0, art_size * 0.5);
        let art_x = pill.x + pad;
        let art_y = cy - art_size * 0.5;
        // Soft radial album-art aura behind the compact artwork
        draw_radial_ambient_glow(
            self.pixmap.data_mut(),
            art_x + art_size * 0.5,
            cy,
            if ultra_compact { 30.0 } else { 46.0 },
            accent,
            if is_light { 0.14 * alpha } else { 0.24 * alpha },
            Some(pill),
        );
        self.draw_album_art(art_x, art_y, art_size, art_r, accent, alpha, None);

        if !ultra_compact {
            let title_x = art_x + art_size + 11.0;
            let eq_block_w = 48.0;
            let max_title_w = (pill.x + pill.w - eq_block_w - title_x - 8.0).max(70.0);
            let title_col = if is_light {
                [15, 23, 42, a(255)]
            } else {
                [252, 253, 255, a(255)]
            };
            let artist_col = if is_light {
                [71, 85, 105, a(240)]
            } else {
                [203, 213, 225, a(235)]
            };

            if state.snapshot.adblock.spotify_ad_muted || state.snapshot.adblock.youtube_ad_active {
                self.draw_text_sharp(
                    "Ad Muted ✓",
                    title_x,
                    cy + 5.5,
                    15.0,
                    true,
                    [74, 222, 128, a(255)],
                    None,
                );
            } else {
                let raw_title = if state.snapshot.media.title.is_empty() {
                    "Now Playing"
                } else {
                    state.snapshot.media.title.as_str()
                };
                let title = self.truncate_text(raw_title, 14.8, true, max_title_w);
                if state.snapshot.media.artist.is_empty() {
                    self.draw_text_sharp(&title, title_x, cy + 5.5, 14.8, true, title_col, None);
                } else {
                    self.draw_text_sharp(&title, title_x, cy - 2.2, 14.8, true, title_col, None);
                    let artist =
                        self.truncate_text(&state.snapshot.media.artist, 11.8, false, max_title_w);
                    self.draw_text_sharp(&artist, title_x, cy + 12.6, 11.8, false, artist_col, None);
                }
            }
        }

        // 6 razor-thin Apple Music waveform bars matched to album art / active Visual Style
        let eq_x = if ultra_compact {
            pill.x + pill.w - 38.0
        } else {
            pill.x + pill.w - 44.0
        };
        let max_bar_h = if ultra_compact { 12.0 } else { 17.0 };
        let playing = state.snapshot.media.status == MediaPlaybackStatus::Playing
            && !state.snapshot.adblock.spotify_ad_muted;
        let weights = [0.62_f32, 0.92, 0.78, 1.0, 0.84, 0.56];
        for (i, w_mul) in weights.iter().enumerate() {
            let fi = i as f32;
            let bar_h = if playing {
                let s1 = (state.eq_phase * 2.5 + fi * 1.15).sin();
                let s2 = (state.eq_phase * 1.6 - fi * 0.75).cos();
                let norm = 0.5 + 0.34 * s1 + 0.16 * s2;
                (3.0 + norm.clamp(0.0, 1.0) * (max_bar_h - 3.5) * w_mul).clamp(3.0, max_bar_h)
            } else {
                3.0 + 2.0 * w_mul
            };
            let t = fi / 5.0;
            let rgb = if style == IslandStyle::MinimalStealth {
                [238, 240, 246]
            } else if style == IslandStyle::FrostedLight {
                [37, 99, 235]
            } else if state.snapshot.media.active {
                let hi = [
                    accent[0].saturating_add(55),
                    accent[1].saturating_add(55),
                    accent[2].saturating_add(55),
                ];
                sample_tri_grad(accent, hi, grad_c2, t)
            } else {
                sample_tri_grad(grad_c1, grad_c2, grad_c3, t)
            };
            fill_rrect_solid(
                self.pixmap.data_mut(),
                eq_x + fi * 4.8,
                cy - bar_h * 0.5,
                2.5,
                bar_h,
                1.25,
                [rgb[0], rgb[1], rgb[2], a(if playing { 248 } else { 150 })],
                None,
            );
        }
    }

    fn draw_volume_toast(&mut self, state: &RenderState<'_>, alpha: f32) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let pill = state.pill;
        let cy = pill.y + pill.h * 0.5;
        let vol = state.snapshot.sysinfo.volume_percent.min(100);
        let muted = state.snapshot.sysinfo.is_muted || vol == 0;

        draw_speaker_icon(
            &mut self.pixmap,
            pill.x + 30.0,
            cy,
            muted,
            [248, 250, 252, a(255)],
        );

        let label = if muted { "Audio Muted" } else { "Master Volume" };
        self.draw_text_sharp(
            label,
            pill.x + 58.0,
            pill.y + 27.0,
            14.0,
            true,
            [186, 198, 222, a(245)],
            None,
        );

        let bar_x = pill.x + 58.0;
        let bar_y = pill.y + 42.0;
        let bar_w = pill.w - 142.0;
        let bar_h = 13.0;
        fill_rrect_solid(
            self.pixmap.data_mut(),
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            6.5,
            [28, 34, 58, a(255)],
            None,
        );

        let fill_w = (bar_w * (vol as f32 / 100.0)).max(if vol > 0 { 13.0 } else { 0.0 });
        if fill_w > 0.5 {
            if muted {
                fill_rrect_solid(
                    self.pixmap.data_mut(),
                    bar_x,
                    bar_y,
                    fill_w,
                    bar_h,
                    6.5,
                    [244, 63, 94, a(250)],
                    None,
                );
            } else {
                fill_rrect_hgrad3(
                    self.pixmap.data_mut(),
                    bar_x,
                    bar_y,
                    fill_w,
                    bar_h,
                    6.5,
                    SAKURA_PINK,
                    STARLIGHT_VIOLET,
                    SKY_CYAN,
                    a(255),
                    None,
                );
                fill_circle_fast(
                    self.pixmap.data_mut(),
                    bar_x + fill_w - 5.5,
                    bar_y + bar_h * 0.5,
                    6.0,
                    [255, 255, 255, a(245)],
                    None,
                );
            }
        }

        let pct = format!("{vol}%");
        self.draw_text_sharp(
            &pct,
            pill.x + pill.w - 72.0,
            cy + 6.5,
            19.0,
            true,
            if muted {
                [251, 113, 133, a(255)]
            } else {
                [248, 250, 252, a(255)]
            },
            None,
        );
    }

    fn draw_notification_toast(&mut self, state: &RenderState<'_>, alpha: f32) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let pill = state.pill;
        let Some(toast) = &state.snapshot.active_toast else {
            return;
        };
        let style = IslandStyle::from_str(&state.snapshot.settings.style_theme);
        let is_light = style.is_light();
        let acc = toast.accent_color;
        let cy = pill.y + pill.h * 0.5 - 2.0;

        // Soft Apple iOS 17 / Liquid Glass ambient glow behind notification icon
        draw_radial_ambient_glow(
            self.pixmap.data_mut(),
            pill.x + 42.0,
            cy,
            72.0,
            acc,
            if is_light { 0.16 * alpha } else { 0.24 * alpha },
            Some(pill),
        );

        // Left Liquid-Glass squircle app icon badge (48x48, r=16)
        let ix = pill.x + 18.0;
        let iy = cy - 24.0;
        draw_card_box(
            self.pixmap.data_mut(),
            ix,
            iy,
            48.0,
            48.0,
            16.0,
            [acc[0], acc[1], acc[2], a(if is_light { 42 } else { 52 })],
            [acc[0], acc[1], acc[2], a(155)],
            None,
        );

        // Context-aware vector icon (Battery/Power, AdShield, Media, or App Initials/Bell)
        let hay = format!("{} {} {}", toast.app_name, toast.title, toast.body).to_ascii_lowercase();
        let icx = ix + 24.0;
        let icy = iy + 24.0;
        if hay.contains("power")
            || hay.contains("battery")
            || hay.contains("energy")
            || hay.contains("sạc")
            || hay.contains("pin")
        {
            // Crisp Apple Battery glyph
            draw_card_box(
                self.pixmap.data_mut(),
                icx - 12.0,
                icy - 7.0,
                22.0,
                14.0,
                4.0,
                [acc[0], acc[1], acc[2], a(40)],
                [acc[0], acc[1], acc[2], a(255)],
                None,
            );
            // Battery terminal cap
            fill_rrect_solid(
                self.pixmap.data_mut(),
                icx + 11.0,
                icy - 3.0,
                2.8,
                6.0,
                1.4,
                [acc[0], acc[1], acc[2], a(235)],
                None,
            );
            // Inner charge fill
            let fill_w = if hay.contains("energy") || hay.contains("low") {
                9.0
            } else {
                15.0
            };
            fill_rrect_solid(
                self.pixmap.data_mut(),
                icx - 9.0,
                icy - 4.0,
                fill_w,
                8.0,
                2.0,
                [acc[0], acc[1], acc[2], a(250)],
                None,
            );
        } else if hay.contains("spotify") || hay.contains("youtube") || hay.contains("music") {
            // Crisp 3-bar audio waveform glyph
            for (dx, bh) in [(-6.5_f32, 10.0_f32), (0.0, 18.0), (6.5, 12.0)] {
                fill_rrect_solid(
                    self.pixmap.data_mut(),
                    icx + dx - 2.0,
                    icy - bh * 0.5,
                    4.0,
                    bh,
                    2.0,
                    [acc[0], acc[1], acc[2], a(255)],
                    None,
                );
            }
        } else {
            // Crisp rounded app monogram badge (2 letters from app_name)
            let mono: String = toast
                .app_name
                .split_whitespace()
                .filter_map(|w| w.chars().next())
                .take(2)
                .collect::<String>()
                .to_ascii_uppercase();
            let glyph = if mono.is_empty() {
                "!".to_string()
            } else {
                mono
            };
            let gw = self.measure_text(&glyph, 16.5, true);
            self.draw_text_sharp(
                &glyph,
                icx - gw * 0.5,
                icy + 6.0,
                16.5,
                true,
                [acc[0], acc[1], acc[2], a(255)],
                None,
            );
        }

        let tx = pill.x + 78.0;
        let max_w = (pill.w - 134.0).max(120.0);

        // Top row: refined translucent App pill + crisp Semibold title
        let app_tag = self.truncate_text(&toast.app_name, 11.5, true, 124.0);
        let app_w = self.measure_text(&app_tag, 11.5, true) + 16.0;
        draw_card_box(
            self.pixmap.data_mut(),
            tx,
            pill.y + 13.0,
            app_w,
            20.0,
            10.0,
            [acc[0], acc[1], acc[2], a(if is_light { 34 } else { 42 })],
            [acc[0], acc[1], acc[2], a(110)],
            None,
        );
        self.draw_text_sharp(
            &app_tag,
            tx + 8.0,
            pill.y + 26.5,
            11.5,
            true,
            [acc[0], acc[1], acc[2], a(255)],
            None,
        );

        let title_x = tx + app_w + 10.0;
        let title_max = (max_w - app_w - 10.0).max(80.0);
        let title = self.truncate_text(&toast.title, 17.0, true, title_max);
        self.draw_text_sharp(
            &title,
            title_x,
            pill.y + 28.5,
            17.0,
            true,
            if is_light {
                [15, 23, 42, a(255)]
            } else {
                [250, 252, 255, a(255)]
            },
            None,
        );

        // 2 cleanly wrapped lines of body copy
        if !toast.body.is_empty() {
            let (line1, line2) = self.wrap_two_lines(&toast.body, 14.0, false, max_w);
            self.draw_text_sharp(
                &line1,
                tx,
                pill.y + 52.0,
                14.0,
                false,
                if is_light {
                    [51, 65, 85, a(245)]
                } else {
                    [198, 208, 228, a(245)]
                },
                None,
            );
            if !line2.is_empty() {
                self.draw_text_sharp(
                    &line2,
                    tx,
                    pill.y + 70.0,
                    14.0,
                    false,
                    if is_light {
                        [100, 116, 139, a(235)]
                    } else {
                        [162, 174, 200, a(230)]
                    },
                    None,
                );
            }
        }

        // Right '×' frosted circular dismiss button (28x28)
        let dx = pill.x + pill.w - 44.0;
        let dy = pill.y + 15.0;
        let dis_hov = state.hovered_action == Some(HitAction::DismissToast);
        draw_card_box(
            self.pixmap.data_mut(),
            dx,
            dy,
            28.0,
            28.0,
            14.0,
            if dis_hov {
                [72, 82, 124, a(240)]
            } else if is_light {
                [203, 213, 225, a(210)]
            } else {
                [32, 38, 58, a(210)]
            },
            [255, 255, 255, a(45)],
            None,
        );
        self.draw_text_sharp(
            "×",
            dx + 8.5,
            dy + 20.0,
            17.5,
            true,
            if is_light {
                [30, 41, 59, a(250)]
            } else {
                [226, 232, 240, a(250)]
            },
            None,
        );

        // Sleek inset countdown progress bar tinted with notification's semantic accent
        let total_ms = state.snapshot.toast_duration_ms.max(1500) as f32;
        let rem_ms = (toast.expires_at_ms - now_ms()).max(0) as f32;
        let frac = (rem_ms / total_ms).clamp(0.0, 1.0);
        let bar_x = pill.x + 42.0;
        let bar_y = pill.y + pill.h - 9.0;
        let bar_w = (pill.w - 84.0).max(40.0);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            bar_x,
            bar_y,
            bar_w,
            2.6,
            1.3,
            if is_light {
                [203, 213, 225, a(160)]
            } else {
                [255, 255, 255, a(26)]
            },
            None,
        );
        if frac > 0.01 {
            let acc_hi = [
                acc[0].saturating_add(48),
                acc[1].saturating_add(48),
                acc[2].saturating_add(48),
            ];
            fill_rrect_hgrad3(
                self.pixmap.data_mut(),
                bar_x,
                bar_y,
                (bar_w * frac).max(4.0),
                2.6,
                1.3,
                acc,
                acc_hi,
                acc,
                a(245),
                None,
            );
        }
    }

    fn draw_expanded_content(
        &mut self,
        state: &RenderState<'_>,
        accent: [u8; 3],
        alpha: f32,
        dy: f32,
        clip: Option<PillRect>,
    ) {
        let ox = state.pill.x + (state.pill.w - EXPANDED_W) * 0.5;
        let oy = state.pill.y + dy;
        let a = |v: u8| (v as f32 * alpha).round() as u8;

        let style = IslandStyle::from_str(&state.snapshot.settings.style_theme);
        let (_, _, _, _, _, _, tab_fill, tab_border) = style.visual_tokens();
        let tab_track_col = if style.is_light() {
            [222, 228, 240, a(235)]
        } else {
            [18, 20, 28, a(235)]
        };

        // Top 4-Tab Bar track
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 14.0,
            oy + TAB_Y - 2.0,
            EXPANDED_W - 28.0,
            TAB_H + 4.0,
            19.0,
            tab_track_col,
            clip,
        );

        // Kinetic Velocity-Stretched Sliding Tab Pill (themed per IslandStyle!)
        let stretch = (state.tab_slide_vel.abs() * 0.012).min(18.0);
        let slide_w = TAB_W + stretch;
        let slide_x = (ox + state.tab_slide_x - stretch * 0.5)
            .clamp(ox + TAB_X_MEDIA, ox + TAB_X_FOCUS + TAB_W - slide_w);
        draw_card_box(
            self.pixmap.data_mut(),
            slide_x,
            oy + TAB_Y,
            slide_w,
            TAB_H,
            17.0,
            [tab_fill[0], tab_fill[1], tab_fill[2], a(242)],
            [tab_border[0], tab_border[1], tab_border[2], a(180)],
            clip,
        );

        let tabs = [
            (IslandTab::MediaAdShield, "Media", TAB_X_MEDIA),
            (IslandTab::Notifications, "Alerts", TAB_X_NOTIF),
            (IslandTab::SystemHud, "System", TAB_X_SYSTEM),
            (IslandTab::FocusTools, "Focus", TAB_X_FOCUS),
        ];
        for (tab, label, rel_x) in tabs {
            let tx = ox + rel_x;
            let ty = oy + TAB_Y;
            let is_active = state.active_tab == tab;
            let hovered = state.hovered_action == Some(HitAction::SelectTab(tab));
            if !is_active && hovered {
                let ha = ((110.0 + 55.0 * state.hover_glow) * alpha).round() as u8;
                fill_rrect_solid(
                    self.pixmap.data_mut(),
                    tx,
                    ty,
                    TAB_W,
                    TAB_H,
                    17.0,
                    [36, 44, 78, ha],
                    clip,
                );
            }
            let text_w = self.measure_text(label, 13.5, true);
            let text_col = if is_active {
                [255, 255, 255, a(255)]
            } else if hovered {
                [232, 238, 248, a(250)]
            } else {
                [156, 168, 198, a(235)]
            };
            self.draw_text_sharp(
                label,
                tx + (TAB_W - text_w) * 0.5,
                ty + 22.0,
                13.5,
                true,
                text_col,
                clip,
            );
            // Unread sakura dot on Notifications tab
            if tab == IslandTab::Notifications && state.snapshot.unread_notifications > 0 {
                draw_glow_dot(
                    self.pixmap.data_mut(),
                    tx + TAB_W - 14.0,
                    ty + 11.0,
                    3.5,
                    [255, 107, 157, a(255)],
                    clip,
                );
            }
        }

        match state.active_tab {
            IslandTab::MediaAdShield => self.draw_tab_media(state, ox, oy, accent, alpha, clip),
            IslandTab::Notifications => self.draw_tab_notifications(state, ox, oy, alpha, clip),
            IslandTab::SystemHud => self.draw_tab_system(state, ox, oy, alpha, clip),
            IslandTab::FocusTools => self.draw_tab_focus(state, ox, oy, alpha, clip),
        }
    }

    fn draw_tab_media(
        &mut self,
        state: &RenderState<'_>,
        ox: f32,
        oy: f32,
        accent: [u8; 3],
        alpha: f32,
        clip: Option<PillRect>,
    ) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let media = &state.snapshot.media;
        let ad = &state.snapshot.adblock;

        let style = IslandStyle::from_str(&state.snapshot.settings.style_theme);
        let (_, _, grad_c1, grad_c2, grad_c3, _, _, _) = style.visual_tokens();
        let is_light = style.is_light();

        // 96x96 rounded (24px plush squircle) album art (left)
        self.draw_album_art(ox + 24.0, oy + 62.0, 96.0, 24.0, accent, alpha, clip);

        // Top-right metadata row: App badge (left) + 6-bar waveform equalizer (far right — Apple/Boring.Notch symmetry!)
        let app_label = if media.source_app.is_empty() {
            "Ready"
        } else {
            pretty_app_name(&media.source_app)
        };
        let app_w = self.measure_text(app_label, 12.5, true) + 20.0;
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 138.0,
            oy + 62.0,
            app_w.min(140.0),
            24.0,
            12.0,
            if is_light { [214, 222, 236, a(235)] } else { [30, 34, 48, a(235)] },
            clip,
        );
        self.draw_text_sharp(
            app_label,
            ox + 148.0,
            oy + 78.5,
            12.5,
            true,
            if is_light { [30, 41, 59, a(255)] } else { [216, 224, 240, a(255)] },
            clip,
        );

        // Animated 6-bar liquid waveform equalizer on top-right (graduated silhouette even when idle!)
        let is_playing = media.status == MediaPlaybackStatus::Playing;
        let eq_x = ox + 590.0;
        let eq_cy = oy + 74.0;
        let idle_heights = [7.0_f32, 13.0, 18.0, 14.0, 9.0, 6.0];
        for i in 0..6 {
            let phase = state.eq_phase * 2.4 + (i as f32) * 0.85;
            let bar_h = if is_playing {
                6.0 + (0.5 + 0.5 * phase.sin()) * 17.0
            } else {
                idle_heights[i] * (0.85 + 0.15 * (state.anim_time * 1.4 + i as f32 * 0.6).sin())
            };
            let t = i as f32 / 5.0;
            let c = if style == IslandStyle::MinimalStealth {
                [235, 235, 240]
            } else if style == IslandStyle::FrostedLight {
                [37, 99, 235]
            } else {
                sample_tri_grad(grad_c1, grad_c2, grad_c3, t)
            };
            let bar_a = if is_playing { a(250) } else { a(135) };
            fill_rrect_solid(
                self.pixmap.data_mut(),
                eq_x + (i as f32) * 7.5,
                eq_cy - bar_h * 0.5,
                4.0,
                bar_h,
                2.0,
                [c[0], c[1], c[2], bar_a],
                clip,
            );
        }

        let title = if media.title.is_empty() {
            "Play Spotify or YouTube".to_string()
        } else {
            self.truncate_text(&media.title, 19.5, true, 480.0)
        };
        self.draw_text_sharp(
            &title,
            ox + 138.0,
            oy + 109.0,
            19.5,
            true,
            if is_light { [15, 23, 42, a(255)] } else { [252, 253, 255, a(255)] },
            clip,
        );

        let artist = if media.artist.is_empty() {
            "Waiting for active media session...".to_string()
        } else {
            self.truncate_text(&media.artist, 14.5, false, 480.0)
        };
        self.draw_text_sharp(
            &artist,
            ox + 138.0,
            oy + 131.0,
            14.5,
            false,
            if is_light { [71, 85, 105, a(245)] } else { [156, 166, 188, a(245)] },
            clip,
        );

        // Full-width Apple Progress Bar right under Artist (x=138..634, w=496, y=148)
        let bar_x = ox + 138.0;
        let bar_y = oy + 148.0;
        let bar_w = 496.0;
        fill_rrect_solid(
            self.pixmap.data_mut(),
            bar_x,
            bar_y,
            bar_w,
            6.0,
            3.0,
            if is_light { [203, 213, 225, a(240)] } else { [36, 40, 56, a(240)] },
            clip,
        );
        let frac = if media.duration_secs > 0.5 {
            (media.position_secs / media.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if frac > 0.01 {
            let fw = (bar_w * frac).max(8.0);
            let (p1, p2, p3) = if style == IslandStyle::MinimalStealth {
                ([240, 240, 245], [220, 220, 228], [240, 240, 245])
            } else if style == IslandStyle::FrostedLight {
                ([37, 99, 235], [59, 130, 246], [14, 165, 233])
            } else {
                (grad_c1, grad_c2, grad_c3)
            };
            fill_rrect_hgrad3(
                self.pixmap.data_mut(),
                bar_x,
                bar_y,
                fw,
                6.0,
                3.0,
                p1,
                p2,
                p3,
                a(255),
                clip,
            );
            draw_glow_dot(
                self.pixmap.data_mut(),
                bar_x + fw,
                bar_y + 3.0,
                4.5,
                [255, 255, 255, a(255)],
                clip,
            );
        }
        let pos_txt = format_mm_ss(media.position_secs);
        let dur_txt = format_mm_ss(media.duration_secs);
        self.draw_text_sharp(
            &pos_txt,
            bar_x,
            bar_y + 20.0,
            11.5,
            false,
            [138, 148, 172, a(230)],
            clip,
        );
        let dw = self.measure_text(&dur_txt, 11.5, false);
        self.draw_text_sharp(
            &dur_txt,
            bar_x + bar_w - dw,
            bar_y + 20.0,
            11.5,
            false,
            [138, 148, 172, a(230)],
            clip,
        );

        // Subtle Liquid-Glass hairline divider between Hero Media & Control Dock
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 28.0,
            oy + 186.0,
            608.0,
            1.0,
            0.5,
            if is_light {
                [148, 163, 184, a(65)]
            } else {
                [255, 255, 255, a(24)]
            },
            clip,
        );

        // Bottom Unified Apple Control Dock (y = 196..252):
        // Left: AdShield toggle pill | Center: Prev / Play-Pause / Next | Right: MV3 Ext
        let shield_on = state.snapshot.settings.enable_spotify_adblock
            || state.snapshot.settings.enable_youtube_adblock;
        let sh_hov = state.hovered_action == Some(HitAction::ToggleAdShield);
        let sh_bg = if shield_on {
            hover_tint([18, 46, 36], [24, 68, 52], sh_hov, state.hover_glow, a(235))
        } else {
            hover_tint([24, 27, 40], [40, 46, 66], sh_hov, state.hover_glow, a(235))
        };
        let sh_border = if shield_on {
            [42, 145, 92, a(170)]
        } else {
            [56, 62, 86, a(150)]
        };
        draw_card_box(
            self.pixmap.data_mut(),
            ox + 24.0,
            oy + 204.0,
            188.0,
            38.0,
            19.0,
            sh_bg,
            sh_border,
            clip,
        );
        let dot_col = if shield_on {
            [52, 211, 153, a(255)]
        } else {
            [110, 120, 145, a(220)]
        };
        draw_glow_dot(self.pixmap.data_mut(), ox + 44.0, oy + 223.0, 4.5, dot_col, clip);
        let ad_label = format!(
            "AdShield {} · {}",
            if shield_on { "ON" } else { "OFF" },
            ad.ads_blocked_count
        );
        self.draw_text_sharp(
            &ad_label,
            ox + 58.0,
            oy + 228.0,
            13.5,
            true,
            if shield_on {
                [167, 243, 208, a(255)]
            } else {
                [190, 198, 218, a(245)]
            },
            clip,
        );

        // Dead-Center Apple Media Controls: Prev (264, 204, 38x38), Play/Pause (312, 200, 46x46), Next (368, 204, 38x38)
        let prev_hov = state.hovered_action == Some(HitAction::MediaPrev);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 264.0,
            oy + 204.0,
            38.0,
            38.0,
            19.0,
            hover_tint([24, 27, 40], [48, 54, 78], prev_hov, state.hover_glow, a(240)),
            clip,
        );
        if clip.is_none() || clip.unwrap().contains(ox + 283.0, oy + 223.0) {
            draw_prev_icon(&mut self.pixmap, ox + 283.0, oy + 223.0, [242, 245, 252, a(255)]);
        }

        let pp_hov = state.hovered_action == Some(HitAction::MediaPlayPause);
        let pp_pad = if pp_hov { state.press_pulse * 1.5 } else { 0.0 };
        // Soft luminous aura behind hero Play/Pause button (iOS 17 / Liquid Glass polish)
        draw_radial_ambient_glow(
            self.pixmap.data_mut(),
            ox + 335.0,
            oy + 223.0,
            36.0,
            if is_light { [59, 130, 246] } else { grad_c2 },
            if pp_hov { 0.34 * alpha } else { 0.18 * alpha },
            clip,
        );
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 311.0 + pp_pad,
            oy + 199.0 + pp_pad,
            48.0 - pp_pad * 2.0,
            48.0 - pp_pad * 2.0,
            24.0,
            hover_tint([250, 252, 255], [235, 244, 255], pp_hov, state.hover_glow, a(255)),
            clip,
        );
        if clip.is_none() || clip.unwrap().contains(ox + 335.0, oy + 223.0) {
            if media.status == MediaPlaybackStatus::Playing {
                draw_pause_icon(&mut self.pixmap, ox + 335.0, oy + 223.0, [10, 12, 20, a(255)]);
            } else {
                draw_play_icon(&mut self.pixmap, ox + 336.0, oy + 223.0, [10, 12, 20, a(255)]);
            }
        }

        let next_hov = state.hovered_action == Some(HitAction::MediaNext);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 368.0,
            oy + 204.0,
            38.0,
            38.0,
            19.0,
            hover_tint([24, 27, 40], [48, 54, 78], next_hov, state.hover_glow, a(240)),
            clip,
        );
        if clip.is_none() || clip.unwrap().contains(ox + 387.0, oy + 223.0) {
            draw_next_icon(&mut self.pixmap, ox + 387.0, oy + 223.0, [242, 245, 252, a(255)]);
        }

        // Far-Right: MV3 Extension Pill Button (528..634, y=204, 106x38)
        let ext_hov = state.hovered_action == Some(HitAction::OpenMv3Extension);
        draw_card_box(
            self.pixmap.data_mut(),
            ox + 528.0,
            oy + 204.0,
            106.0,
            38.0,
            19.0,
            hover_tint([24, 27, 40], [44, 50, 74], ext_hov, state.hover_glow, a(240)),
            [58, 64, 90, a(155)],
            clip,
        );
        let ext_txt = "MV3 Ext";
        let ext_tw = self.measure_text(ext_txt, 13.5, true);
        self.draw_text_sharp(
            ext_txt,
            ox + 528.0 + (106.0 - ext_tw) * 0.5,
            oy + 228.0,
            13.5,
            true,
            [224, 232, 246, a(255)],
            clip,
        );
    }

    fn draw_tab_notifications(
        &mut self,
        state: &RenderState<'_>,
        ox: f32,
        oy: f32,
        alpha: f32,
        clip: Option<PillRect>,
    ) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let rep_on = state.snapshot.settings.replace_windows_notifications;

        // Header Row (y = 60..94): [Replace Win Toast: ON/OFF]  [Test Alert]  [Clear All]
        let rep_hov = state.hovered_action == Some(HitAction::ToggleReplaceWinNotif);
        let rep_bg = if rep_on {
            hover_tint([30, 88, 66], [42, 126, 92], rep_hov, state.hover_glow, a(220))
        } else {
            hover_tint([34, 40, 68], [56, 66, 106], rep_hov, state.hover_glow, a(235))
        };
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 22.0,
            oy + 60.0,
            246.0,
            34.0,
            12.0,
            rep_bg,
            clip,
        );
        draw_glow_dot(
            self.pixmap.data_mut(),
            ox + 38.0,
            oy + 77.0,
            4.2,
            if rep_on {
                [74, 222, 128, a(255)]
            } else {
                [148, 163, 184, a(220)]
            },
            clip,
        );
        let rep_lbl = if rep_on {
            "Replace Win Toast: ON"
        } else {
            "Replace Win Toast: OFF"
        };
        self.draw_text_sharp(
            rep_lbl,
            ox + 50.0,
            oy + 82.0,
            13.5,
            true,
            if rep_on {
                [140, 250, 180, a(255)]
            } else {
                [206, 214, 232, a(245)]
            },
            clip,
        );

        let test_hov = state.hovered_action == Some(HitAction::SendTestNotification);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 426.0,
            oy + 60.0,
            104.0,
            34.0,
            12.0,
            hover_tint([130, 42, 92], [186, 64, 128], test_hov, state.hover_glow, a(230)),
            clip,
        );
        let tt_w = self.measure_text("Test Alert", 13.5, true);
        self.draw_text_sharp(
            "Test Alert",
            ox + 426.0 + (104.0 - tt_w) * 0.5,
            oy + 82.0,
            13.5,
            true,
            [255, 226, 240, a(255)],
            clip,
        );

        let clr_hov = state.hovered_action == Some(HitAction::ClearNotifications);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 538.0,
            oy + 60.0,
            100.0,
            34.0,
            12.0,
            hover_tint([32, 38, 66], [56, 66, 108], clr_hov, state.hover_glow, a(240)),
            clip,
        );
        let cl_w = self.measure_text("Clear All", 13.5, true);
        self.draw_text_sharp(
            "Clear All",
            ox + 538.0 + (100.0 - cl_w) * 0.5,
            oy + 82.0,
            13.5,
            true,
            [216, 224, 242, a(250)],
            clip,
        );

        // Notification History (latest 3 items)
        let items = &state.snapshot.notification_history;
        if items.is_empty() {
            draw_card_box(
                self.pixmap.data_mut(),
                ox + 22.0,
                oy + 106.0,
                616.0,
                154.0,
                16.0,
                [20, 25, 48, a(230)],
                [42, 50, 86, a(180)],
                clip,
            );
            let msg1 = "✦ Chưa có thông báo mới";
            let w1 = self.measure_text(msg1, 16.0, true);
            self.draw_text_sharp(
                msg1,
                ox + 22.0 + (616.0 - w1) * 0.5,
                oy + 174.0,
                16.0,
                true,
                [226, 232, 248, a(245)],
                clip,
            );
            let msg2 = "Bấm \"Test Alert\" hoặc chờ thông báo Windows xuất hiện tại đây.";
            let w2 = self.measure_text(msg2, 13.5, false);
            self.draw_text_sharp(
                msg2,
                ox + 22.0 + (616.0 - w2) * 0.5,
                oy + 200.0,
                13.5,
                false,
                [152, 166, 198, a(230)],
                clip,
            );
            return;
        }

        let now_epoch = now_ms();
        for (i, item) in items.iter().take(3).enumerate() {
            let cy = oy + 104.0 + i as f32 * 53.0;
            draw_card_box(
                self.pixmap.data_mut(),
                ox + 22.0,
                cy,
                616.0,
                48.0,
                13.0,
                [23, 28, 52, a(240)],
                [42, 50, 86, a(195)],
                clip,
            );

            let acc = item.accent_color;
            let app_tag = self.truncate_text(&item.app_name, 11.5, true, 108.0);
            let app_w = self.measure_text(&app_tag, 11.5, true) + 14.0;
            fill_rrect_solid(
                self.pixmap.data_mut(),
                ox + 34.0,
                cy + 7.0,
                app_w,
                19.0,
                9.5,
                [acc[0], acc[1], acc[2], a(54)],
                clip,
            );
            self.draw_text_sharp(
                &app_tag,
                ox + 41.0,
                cy + 20.5,
                11.5,
                true,
                [acc[0], acc[1], acc[2], a(255)],
                clip,
            );

            let rel = format_relative_time(now_epoch - item.timestamp_ms);
            let rel_w = self.measure_text(&rel, 11.5, false);
            self.draw_text_sharp(
                &rel,
                ox + 624.0 - rel_w,
                cy + 20.5,
                11.5,
                false,
                [142, 156, 188, a(225)],
                clip,
            );

            let title_x = ox + 34.0 + app_w + 10.0;
            let title_max = (624.0 - rel_w - 16.0 - (34.0 + app_w + 10.0)).max(120.0);
            let title = self.truncate_text(&item.title, 14.5, true, title_max);
            self.draw_text_sharp(
                &title,
                title_x,
                cy + 21.5,
                14.5,
                true,
                [248, 250, 252, a(255)],
                clip,
            );

            if !item.body.is_empty() {
                let body = self.truncate_text(&item.body, 13.0, false, 586.0);
                self.draw_text_sharp(
                    &body,
                    ox + 34.0,
                    cy + 40.5,
                    13.0,
                    false,
                    [172, 184, 212, a(235)],
                    clip,
                );
            }
        }
    }

    fn draw_tab_system(
        &mut self,
        state: &RenderState<'_>,
        ox: f32,
        oy: f32,
        alpha: f32,
        clip: Option<PillRect>,
    ) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let sys = &state.snapshot.sysinfo;
        let muted = sys.is_muted || sys.volume_percent == 0;

        // Volume row (y = 62..100)
        let mute_hov = state.hovered_action == Some(HitAction::ToggleMute);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 22.0,
            oy + 62.0,
            38.0,
            38.0,
            13.0,
            hover_tint([26, 33, 60], [60, 72, 112], mute_hov, state.hover_glow, a(245)),
            clip,
        );
        if clip.is_none() || clip.unwrap().contains(ox + 41.0, oy + 81.0) {
            draw_speaker_icon(&mut self.pixmap, ox + 41.0, oy + 81.0, muted, [244, 248, 255, a(255)]);
        }

        let bar_x = ox + 72.0;
        let bar_y = oy + 74.0;
        let bar_w = 496.0;
        fill_rrect_solid(
            self.pixmap.data_mut(),
            bar_x,
            bar_y,
            bar_w,
            13.0,
            6.5,
            [28, 34, 60, a(250)],
            clip,
        );
        let fill_w = (bar_w * (sys.volume_percent.min(100) as f32 / 100.0)).max(0.0);
        if fill_w > 1.0 {
            if muted {
                fill_rrect_solid(
                    self.pixmap.data_mut(),
                    bar_x,
                    bar_y,
                    fill_w,
                    13.0,
                    6.5,
                    [244, 63, 94, a(245)],
                    clip,
                );
            } else {
                fill_rrect_hgrad3(
                    self.pixmap.data_mut(),
                    bar_x,
                    bar_y,
                    fill_w,
                    13.0,
                    6.5,
                    SAKURA_PINK,
                    STARLIGHT_VIOLET,
                    SKY_CYAN,
                    a(255),
                    clip,
                );
                draw_glow_dot(
                    self.pixmap.data_mut(),
                    bar_x + fill_w - 4.0,
                    bar_y + 6.5,
                    6.0,
                    [255, 255, 255, a(255)],
                    clip,
                );
            }
        }
        let vol_str = format!("{}%", sys.volume_percent);
        self.draw_text_sharp(
            &vol_str,
            ox + 582.0,
            oy + 87.0,
            19.0,
            true,
            [248, 250, 252, a(255)],
            clip,
        );

        // 4 spacious metric cards: y = 116..256, each 148x140, gap 8
        // Card 1: Battery
        let c1x = ox + 22.0;
        let cy = oy + 116.0;
        draw_card_box(
            self.pixmap.data_mut(),
            c1x,
            cy,
            148.0,
            140.0,
            16.0,
            [23, 28, 52, a(242)],
            [74, 222, 128, a(95)],
            clip,
        );
        self.draw_text_sharp("Battery", c1x + 16.0, cy + 28.0, 14.0, true, [172, 184, 212, a(245)], clip);
        let bat_val = match sys.battery_percent {
            Some(b) => format!("{b}%"),
            None => "AC".to_string(),
        };
        self.draw_text_sharp(&bat_val, c1x + 16.0, cy + 72.0, 28.0, true, [74, 222, 128, a(255)], clip);
        let bat_sub = if sys.battery_percent.is_some() {
            if sys.is_charging { "Charging ⚡" } else { "On Battery" }
        } else {
            "Desktop AC"
        };
        self.draw_text_sharp(bat_sub, c1x + 16.0, cy + 100.0, 13.0, false, [162, 174, 202, a(235)], clip);
        let bat_frac = sys.battery_percent.unwrap_or(100) as f32 / 100.0;
        fill_rrect_solid(self.pixmap.data_mut(), c1x + 16.0, cy + 118.0, 116.0, 6.0, 3.0, [34, 42, 72, a(240)], clip);
        fill_rrect_solid(self.pixmap.data_mut(), c1x + 16.0, cy + 118.0, (116.0 * bat_frac).max(4.0), 6.0, 3.0, [74, 222, 128, a(250)], clip);

        // Card 2: CPU + Live Mini Sparkline Graph!
        let c2x = ox + 178.0;
        draw_card_box(
            self.pixmap.data_mut(),
            c2x,
            cy,
            148.0,
            140.0,
            16.0,
            [23, 28, 52, a(242)],
            [96, 180, 255, a(95)],
            clip,
        );
        self.draw_text_sharp("CPU", c2x + 16.0, cy + 28.0, 14.0, true, [172, 184, 212, a(245)], clip);
        let cpu_val = format!("{:.0}%", sys.cpu_percent.clamp(0.0, 100.0));
        self.draw_text_sharp(&cpu_val, c2x + 16.0, cy + 72.0, 28.0, true, [96, 180, 255, a(255)], clip);
        draw_sparkline(
            self.pixmap.data_mut(),
            c2x + 16.0,
            cy + 88.0,
            116.0,
            38.0,
            &sys.cpu_history,
            [96, 180, 255, a(250)],
            clip,
        );

        // Card 3: RAM (% + X.X / XX.X GB)
        let c3x = ox + 334.0;
        draw_card_box(
            self.pixmap.data_mut(),
            c3x,
            cy,
            148.0,
            140.0,
            16.0,
            [23, 28, 52, a(242)],
            [192, 132, 252, a(95)],
            clip,
        );
        self.draw_text_sharp("RAM", c3x + 16.0, cy + 28.0, 14.0, true, [172, 184, 212, a(245)], clip);
        let ram_val = format!("{:.0}%", sys.ram_percent.clamp(0.0, 100.0));
        self.draw_text_sharp(&ram_val, c3x + 16.0, cy + 72.0, 28.0, true, [192, 132, 252, a(255)], clip);
        let ram_sub = if sys.ram_total_gb > 0.5 {
            format!("{:.1} / {:.0} GB", sys.ram_used_gb, sys.ram_total_gb)
        } else {
            "Memory".to_string()
        };
        self.draw_text_sharp(&ram_sub, c3x + 16.0, cy + 100.0, 13.0, false, [162, 174, 202, a(235)], clip);
        let ram_frac = (sys.ram_percent / 100.0).clamp(0.0, 1.0);
        fill_rrect_solid(self.pixmap.data_mut(), c3x + 16.0, cy + 118.0, 116.0, 6.0, 3.0, [34, 42, 72, a(240)], clip);
        fill_rrect_solid(self.pixmap.data_mut(), c3x + 16.0, cy + 118.0, (116.0 * ram_frac).max(4.0), 6.0, 3.0, [192, 132, 252, a(250)], clip);

        // Card 4: Network
        let c4x = ox + 490.0;
        draw_card_box(
            self.pixmap.data_mut(),
            c4x,
            cy,
            148.0,
            140.0,
            16.0,
            [23, 28, 52, a(242)],
            [255, 130, 180, a(95)],
            clip,
        );
        self.draw_text_sharp("Network", c4x + 16.0, cy + 28.0, 14.0, true, [172, 184, 212, a(245)], clip);
        let net_down = format!("↓ {}", format_kbps(sys.net_down_kbps));
        let net_up = format!("↑ {}", format_kbps(sys.net_up_kbps));
        self.draw_text_sharp(&net_down, c4x + 16.0, cy + 72.0, 22.0, true, [255, 130, 180, a(255)], clip);
        self.draw_text_sharp(&net_up, c4x + 16.0, cy + 104.0, 16.0, true, [120, 210, 255, a(245)], clip);
        self.draw_text_sharp("Live Traffic", c4x + 16.0, cy + 126.0, 12.0, false, [148, 162, 194, a(225)], clip);
    }

    fn draw_tab_focus(
        &mut self,
        state: &RenderState<'_>,
        ox: f32,
        oy: f32,
        alpha: f32,
        clip: Option<PillRect>,
    ) {
        let a = |v: u8| (v as f32 * alpha).round() as u8;
        let pomo = state.pomodoro;

        // Left Pomodoro Card (x=22..294, y=60..260, 272x200)
        draw_card_box(
            self.pixmap.data_mut(),
            ox + 22.0,
            oy + 60.0,
            272.0,
            200.0,
            16.0,
            [23, 28, 52, a(242)],
            [SAKURA_PINK[0], SAKURA_PINK[1], SAKURA_PINK[2], a(110)],
            clip,
        );
        let phase_hdr = format!("Pomodoro ({})", pomo.completed_sessions);
        self.draw_text_sharp(
            &phase_hdr,
            ox + 38.0,
            oy + 88.0,
            14.0,
            true,
            [255, 136, 182, a(255)],
            clip,
        );

        // [Focus / Break] toggle pill (x=192..278, y=70..96)
        let ph_hov = state.hovered_action == Some(HitAction::PomodoroSwitchPhase);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 192.0,
            oy + 70.0,
            86.0,
            26.0,
            13.0,
            hover_tint([38, 44, 76], [64, 74, 120], ph_hov, state.hover_glow, a(240)),
            clip,
        );
        let ph_lbl = pomo.phase_label();
        let ph_w = self.measure_text(ph_lbl, 12.0, true);
        self.draw_text_sharp(
            ph_lbl,
            ox + 192.0 + (86.0 - ph_w) * 0.5,
            oy + 87.5,
            12.0,
            true,
            [248, 250, 252, a(250)],
            clip,
        );

        // Huge 40px Semibold timer digits
        let mmss = pomo.formatted_mm_ss();
        self.draw_text_sharp(
            &mmss,
            ox + 38.0,
            oy + 154.0,
            40.0,
            true,
            [248, 250, 252, a(255)],
            clip,
        );

        // Glowing progress bar
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 38.0,
            oy + 178.0,
            240.0,
            6.0,
            3.0,
            [34, 42, 72, a(240)],
            clip,
        );
        let pw = (240.0 * pomo.progress()).max(0.0);
        if pw > 1.0 {
            fill_rrect_hgrad3(
                self.pixmap.data_mut(),
                ox + 38.0,
                oy + 178.0,
                pw,
                6.0,
                3.0,
                SAKURA_PINK,
                STARLIGHT_VIOLET,
                SKY_CYAN,
                a(255),
                clip,
            );
        }

        // [Start/Pause] (x=38..154, y=208..244) + [Reset] (x=164..278, y=208..244)
        let sp_hov = state.hovered_action == Some(HitAction::PomodoroToggle);
        let sp_col = if pomo.running {
            hover_tint([132, 46, 84], [186, 68, 118], sp_hov, state.hover_glow, a(240))
        } else {
            hover_tint([232, 62, 124], [255, 108, 160], sp_hov, state.hover_glow, a(250))
        };
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 38.0,
            oy + 208.0,
            116.0,
            36.0,
            12.0,
            sp_col,
            clip,
        );
        let sp_txt = if pomo.running { "Pause" } else { "Start" };
        let sp_w = self.measure_text(sp_txt, 14.5, true);
        self.draw_text_sharp(
            sp_txt,
            ox + 38.0 + (116.0 - sp_w) * 0.5,
            oy + 231.0,
            14.5,
            true,
            [255, 255, 255, a(255)],
            clip,
        );

        let rs_hov = state.hovered_action == Some(HitAction::PomodoroReset);
        fill_rrect_solid(
            self.pixmap.data_mut(),
            ox + 164.0,
            oy + 208.0,
            114.0,
            36.0,
            12.0,
            hover_tint([32, 40, 68], [58, 68, 110], rs_hov, state.hover_glow, a(245)),
            clip,
        );
        let rs_w = self.measure_text("Reset", 14.5, true);
        self.draw_text_sharp(
            "Reset",
            ox + 164.0 + (114.0 - rs_w) * 0.5,
            oy + 231.0,
            14.5,
            true,
            [220, 228, 244, a(250)],
            clip,
        );

        // Right 2x3 Quick Action Tiles (each 104x95, gap 9 -> x = 308, 421, 534; y = 60, 165)
        let muted = state.snapshot.sysinfo.is_muted;
        let shield_on = state.snapshot.settings.enable_spotify_adblock
            || state.snapshot.settings.enable_youtube_adblock;
        let clip_sub = if state.snapshot.clipboard_preview.is_empty() {
            "Win+V".to_string()
        } else {
            self.truncate_text(&state.snapshot.clipboard_preview, 11.5, false, 84.0)
        };

        let actions: [(f32, f32, &str, &str, [u8; 3], HitAction); 6] = [
            (308.0, 60.0, "Snip", "Win+Shift+S", [96, 180, 255], HitAction::QuickSnip),
            (421.0, 60.0, "Clipboard", &clip_sub, [255, 168, 210], HitAction::QuickClipboard),
            (
                534.0,
                60.0,
                if muted { "Unmute" } else { "Mute" },
                if muted { "Muted" } else { "Audio" },
                if muted { [251, 113, 133] } else { [236, 242, 252] },
                HitAction::ToggleMute,
            ),
            (308.0, 165.0, "Lock PC", "Win+L", [251, 191, 36], HitAction::QuickLockPc),
            (
                421.0,
                165.0,
                "AdShield",
                if shield_on { "Active ✓" } else { "Paused" },
                if shield_on { [74, 222, 128] } else { [164, 176, 200] },
                HitAction::ToggleAdShield,
            ),
            (534.0, 165.0, "Windhawk", "Open UI", [192, 132, 252], HitAction::QuickOpenWindhawk),
        ];

        for (rx, ry, title, sub, col, act) in actions {
            let ax = ox + rx;
            let ay = oy + ry;
            let hov = state.hovered_action == Some(act);
            draw_card_box(
                self.pixmap.data_mut(),
                ax,
                ay,
                104.0,
                95.0,
                15.0,
                hover_tint([23, 28, 52], [38, 46, 84], hov, state.hover_glow, a(246)),
                if hov {
                    [col[0], col[1], col[2], a(225)]
                } else {
                    [42, 50, 86, a(195)]
                },
                clip,
            );
            self.draw_text_sharp(
                title,
                ax + 12.0,
                ay + 42.0,
                14.5,
                true,
                [col[0], col[1], col[2], a(255)],
                clip,
            );
            self.draw_text_sharp(
                sub,
                ax + 12.0,
                ay + 68.0,
                11.5,
                false,
                [164, 176, 204, a(235)],
                clip,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_album_art(
        &mut self,
        x: f32,
        y: f32,
        size: f32,
        radius: f32,
        _accent: [u8; 3],
        alpha: f32,
        clip: Option<PillRect>,
    ) {
        let a = (255.0 * alpha).round() as u8;
        // Luxury dark obsidian frosted music tile (replaces flat muddy-green placeholder)
        draw_card_box(
            self.pixmap.data_mut(),
            x,
            y,
            size,
            size,
            radius,
            [18, 21, 32, a],
            [52, 58, 82, (a as u16 * 180 / 255) as u8],
            clip,
        );

        if let Some(src) = &self.cached_thumb_pixmap {
            let sx = size / src.width() as f32;
            let sy = size / src.height() as f32;
            let tr = DirtyRect {
                x: x.floor().max(0.0) as u32,
                y: y.floor().max(0.0) as u32,
                w: (size.ceil() as u32 + 2).min(WIN_W),
                h: (size.ceil() as u32 + 2).min(WIN_H),
            };
            clear_mask_rect(&mut self.thumb_mask, tr);
            if let Some(clip_path) = rounded_rect_path(x, y, size, size, radius) {
                self.thumb_mask.fill_path(
                    &clip_path,
                    FillRule::Winding,
                    true,
                    Transform::identity(),
                );
                // Strictly intersect thumbnail mask with `clip_pill` so album art NEVER paints
                // outside the morphing pill / dirty rect (prevents ghost pixels on retract!).
                if let Some(cp) = clip {
                    let mw = self.thumb_mask.width();
                    let mh = self.thumb_mask.height();
                    let x0 = tr.x.min(mw);
                    let y0 = tr.y.min(mh);
                    let x1 = (tr.x + tr.w).min(mw);
                    let y1 = (tr.y + tr.h).min(mh);
                    let mdata = self.thumb_mask.data_mut();
                    for py in y0..y1 {
                        let row = (py * mw) as usize;
                        for px in x0..x1 {
                            let idx = row + px as usize;
                            let m = mdata[idx] as u32;
                            if m > 0 {
                                let c = cp.coverage_u8(px as f32 + 0.5, py as f32 + 0.5) as u32;
                                mdata[idx] = ((m * c + 127) / 255) as u8;
                            }
                        }
                    }
                }
                self.pixmap.draw_pixmap(
                    0,
                    0,
                    src.as_ref(),
                    &PixmapPaint {
                        opacity: alpha.clamp(0.0, 1.0),
                        blend_mode: tiny_skia::BlendMode::SourceOver,
                        quality: FilterQuality::Bilinear,
                    },
                    Transform::from_scale(sx, sy).post_translate(x, y),
                    Some(&self.thumb_mask),
                );
            }
        } else if clip.is_none() || clip.unwrap().contains(x + size * 0.5, y + size * 0.5) {
            // Apple Music / Liquid Glass layered gradient audio-disc emblem (replaces flat star)
            let c1 = [
                (_accent[0] as u16 * 60 / 100 + 28) as u8,
                (_accent[1] as u16 * 55 / 100 + 34) as u8,
                (_accent[2] as u16 * 75 / 100 + 58) as u8,
            ];
            let c2 = [
                (_accent[0] as u16 * 35 / 100 + 18) as u8,
                (_accent[1] as u16 * 30 / 100 + 22) as u8,
                (_accent[2] as u16 * 50 / 100 + 44) as u8,
            ];
            fill_rrect_hgrad3(
                self.pixmap.data_mut(),
                x + 1.0,
                y + 1.0,
                (size - 2.0).max(1.0),
                (size - 2.0).max(1.0),
                (radius - 1.0).max(1.0),
                c1,
                c2,
                [24, 30, 52],
                (235.0 * alpha).round() as u8,
                clip,
            );
            let cx = x + size * 0.5;
            let cy = y + size * 0.5;
            // Subtle concentric frosted disc ring
            let ring_r = size * 0.30;
            draw_card_box(
                self.pixmap.data_mut(),
                cx - ring_r,
                cy - ring_r,
                ring_r * 2.0,
                ring_r * 2.0,
                ring_r,
                [255, 255, 255, (18.0 * alpha).round() as u8],
                [255, 255, 255, (72.0 * alpha).round() as u8],
                clip,
            );
            // Crisp 3-bar Apple audio waveform icon centered inside the disc
            let bw = (size * 0.068).max(3.0);
            let gap = bw * 1.9;
            let bar_specs = [
                (-gap, size * 0.18),
                (0.0, size * 0.30),
                (gap, size * 0.21),
            ];
            for (dx, bh) in bar_specs {
                fill_rrect_solid(
                    self.pixmap.data_mut(),
                    cx + dx - bw * 0.5,
                    cy - bh * 0.5,
                    bw,
                    bh,
                    bw * 0.5,
                    [248, 250, 255, (242.0 * alpha).round() as u8],
                    clip,
                );
            }
        }
    }

    fn font(&self, bold: bool) -> Option<&FontArc> {
        if bold {
            self.font_semibold.as_ref().or(self.font_regular.as_ref())
        } else {
            self.font_regular.as_ref().or(self.font_semibold.as_ref())
        }
    }

    fn ensure_fallback_fonts_loaded(&mut self) {
        if self.fallback_loaded {
            return;
        }
        self.fallback_loaded = true;
        // Multi-language Windows system font fallback chain (lazy-loaded on first CJK/Unicode char):
        // Japanese (Yu Gothic / MS Gothic), Chinese Simplified (YaHei), Chinese Traditional (JhengHei),
        // Korean (Malgun Gothic), Thai/Arabic/Hebrew (Tahoma), Symbols & Emoji (Segoe UI Symbol/Emoji).
        let candidates: &[&str] = &[
            r"C:\Windows\Fonts\YuGothM.ttc",
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msjh.ttc",
            r"C:\Windows\Fonts\malgun.ttf",
            r"C:\Windows\Fonts\msgothic.ttc",
            r"C:\Windows\Fonts\tahoma.ttf",
            r"C:\Windows\Fonts\seguisym.ttf",
            r"C:\Windows\Fonts\seguiemj.ttf",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ];
        for path in candidates {
            if let Some(f) = load_single_font(path) {
                self.fallback_fonts.push(f);
            }
        }
    }

    fn resolve_font_for_char(&mut self, ch: char, bold: bool) -> Option<(FontArc, ab_glyph::GlyphId)> {
        let primary = self.font(bold)?.clone();
        let gid = primary.glyph_id(ch);
        if gid.0 != 0 || ch.is_whitespace() || ch.is_control() {
            return Some((primary, gid));
        }

        self.ensure_fallback_fonts_loaded();
        for fb in &self.fallback_fonts {
            let fgid = fb.glyph_id(ch);
            if fgid.0 != 0 {
                return Some((fb.clone(), fgid));
            }
        }

        Some((primary, gid))
    }

    fn get_or_rasterize_glyph(&mut self, ch: char, size_px: f32, bold: bool) -> Option<&CachedGlyph> {
        let size_q4 = (size_px * 4.0).round() as u16;
        let key = (ch, size_q4, bold);
        if !self.glyph_cache.contains_key(&key) {
            let (font, gid) = self.resolve_font_for_char(ch, bold)?;
            let scaled = font.as_scaled(PxScale::from(size_px));
            let advance = scaled.h_advance(gid);
            let glyph = gid.with_scale_and_position(PxScale::from(size_px), ab_glyph::point(0.0, 0.0));
            let entry = if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let w = bounds.width().ceil().max(0.0) as usize;
                let h = bounds.height().ceil().max(0.0) as usize;
                let mut alpha = vec![0u8; w * h];
                outlined.draw(|gx, gy, cov| {
                    let idx = (gy as usize) * w + (gx as usize);
                    if idx < alpha.len() {
                        // Perceptual gamma sharpening (0.74) for Retina-crisp text on dark glass
                        let c = cov.clamp(0.0, 1.0);
                        let sharp = if c > 0.001 { c.powf(0.74) } else { 0.0 };
                        alpha[idx] = (sharp * 255.0).round() as u8;
                    }
                });
                CachedGlyph {
                    min_x: bounds.min.x.floor() as i32,
                    min_y: bounds.min.y.floor() as i32,
                    w,
                    h,
                    advance,
                    alpha,
                }
            } else {
                CachedGlyph {
                    min_x: 0,
                    min_y: 0,
                    w: 0,
                    h: 0,
                    advance,
                    alpha: Vec::new(),
                }
            };
            self.glyph_cache.insert(key, entry);
        }
        self.glyph_cache.get(&key)
    }

    fn measure_text(&mut self, text: &str, size_px: f32, bold: bool) -> f32 {
        let Some(primary) = self.font(bold).cloned() else {
            return text.chars().count() as f32 * size_px * 0.55;
        };
        let primary_scaled = primary.as_scaled(PxScale::from(size_px));
        let mut width = 0.0_f32;
        let mut prev_primary: Option<ab_glyph::GlyphId> = None;
        for ch in text.chars() {
            let pgid = primary.glyph_id(ch);
            if pgid.0 != 0 || ch.is_whitespace() || ch.is_control() {
                if let Some(p) = prev_primary {
                    width += primary_scaled.kern(p, pgid);
                }
                width += primary_scaled.h_advance(pgid);
                prev_primary = Some(pgid);
            } else {
                prev_primary = None;
                if let Some(g) = self.get_or_rasterize_glyph(ch, size_px, bold) {
                    width += g.advance;
                } else {
                    width += size_px * 0.9;
                }
            }
        }
        width
    }

    fn truncate_text(&mut self, text: &str, size_px: f32, bold: bool, max_w: f32) -> String {
        if self.measure_text(text, size_px, bold) <= max_w {
            return text.to_string();
        }
        let ellipsis = "…";
        let ell_w = self.measure_text(ellipsis, size_px, bold);
        let mut out = String::new();
        for ch in text.chars() {
            out.push(ch);
            if self.measure_text(&out, size_px, bold) + ell_w > max_w {
                out.pop();
                break;
            }
        }
        out.push_str(ellipsis);
        out
    }

    fn wrap_two_lines(&mut self, text: &str, size_px: f32, bold: bool, max_w: f32) -> (String, String) {
        if self.measure_text(text, size_px, bold) <= max_w {
            return (text.to_string(), String::new());
        }
        // If text has spaces, prefer word-boundary wrapping; otherwise (CJK) wrap by character width.
        let has_spaces = text.chars().any(|c| c.is_whitespace());
        if !has_spaces {
            let mut line1 = String::new();
            let mut split_byte = text.len();
            for (idx, ch) in text.char_indices() {
                line1.push(ch);
                if self.measure_text(&line1, size_px, bold) > max_w {
                    line1.pop();
                    split_byte = idx;
                    break;
                }
            }
            let rest = &text[split_byte..];
            let line2 = self.truncate_text(rest, size_px, bold, max_w);
            return (line1, line2);
        }

        let mut line1 = String::new();
        let mut rest_words: Vec<&str> = Vec::new();
        let mut on_second = false;
        for word in text.split_whitespace() {
            if !on_second {
                let candidate = if line1.is_empty() {
                    word.to_string()
                } else {
                    format!("{line1} {word}")
                };
                if self.measure_text(&candidate, size_px, bold) <= max_w || line1.is_empty() {
                    line1 = candidate;
                } else {
                    on_second = true;
                    rest_words.push(word);
                }
            } else {
                rest_words.push(word);
            }
        }
        if rest_words.is_empty() {
            return (self.truncate_text(&line1, size_px, bold, max_w), String::new());
        }
        let line2 = self.truncate_text(&rest_words.join(" "), size_px, bold, max_w);
        (line1, line2)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_sharp(
        &mut self,
        text: &str,
        x: f32,
        baseline_y: f32,
        size_px: f32,
        bold: bool,
        rgba: [u8; 4],
        clip: Option<PillRect>,
    ) {
        let shadow_a = ((rgba[3] as f32) * 0.70).round() as u8;
        if shadow_a > 4 {
            self.draw_text(
                text,
                x,
                baseline_y + 1.0,
                size_px,
                bold,
                [4, 5, 10, shadow_a],
                clip,
            );
        }
        self.draw_text(text, x, baseline_y, size_px, bold, rgba, clip);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        baseline_y: f32,
        size_px: f32,
        bold: bool,
        rgba: [u8; 4],
        clip: Option<PillRect>,
    ) {
        if rgba[3] == 0 {
            return;
        }
        let Some(font) = self.font(bold).cloned() else {
            return;
        };
        let scaled = font.as_scaled(PxScale::from(size_px));
        let mut pen_x = x;
        let base_y = baseline_y.round() as i32;
        let mut prev = None;
        let pm_w = WIN_W as i32;
        let pm_h = WIN_H as i32;
        let col_a = rgba[3] as u32;
        let col_r = rgba[0] as u32;
        let col_g = rgba[1] as u32;
        let col_b = rgba[2] as u32;

        for ch in text.chars() {
            let _ = self.get_or_rasterize_glyph(ch, size_px, bold);
        }

        let size_q4 = (size_px * 4.0).round() as u16;
        let data = self.pixmap.data_mut();

        for ch in text.chars() {
            let gid = scaled.glyph_id(ch);
            if gid.0 != 0 {
                if let Some(p) = prev {
                    pen_x += scaled.kern(p, gid);
                }
                prev = Some(gid);
            } else {
                prev = None;
            }
            if let Some(g) = self.glyph_cache.get(&(ch, size_q4, bold)) {
                let gx0 = pen_x.round() as i32 + g.min_x;
                let gy0 = base_y + g.min_y;
                for gy in 0..g.h {
                    let py = gy0 + gy as i32;
                    if py < 0 || py >= pm_h {
                        continue;
                    }
                    let row_off = gy * g.w;
                    let dst_row = (py as usize) * (WIN_W as usize);
                    for gx in 0..g.w {
                        let cov = g.alpha[row_off + gx] as u32;
                        if cov == 0 {
                            continue;
                        }
                        let px = gx0 + gx as i32;
                        if px < 0 || px >= pm_w {
                            continue;
                        }
                        let mut eff_a = (cov * col_a + 127) / 255;
                        if let Some(cp) = clip {
                            let mc = cp.coverage_u8(px as f32 + 0.5, py as f32 + 0.5) as u32;
                            if mc == 0 {
                                continue;
                            }
                            if mc < 255 {
                                eff_a = (eff_a * mc + 127) / 255;
                            }
                        }
                        if eff_a == 0 {
                            continue;
                        }
                        let inv_a = 255 - eff_a;
                        let idx = (dst_row + px as usize) * 4;
                        let sr = (col_r * eff_a + 127) / 255;
                        let sg = (col_g * eff_a + 127) / 255;
                        let sb = (col_b * eff_a + 127) / 255;
                        data[idx] = (sr + (data[idx] as u32 * inv_a + 127) / 255).min(255) as u8;
                        data[idx + 1] =
                            (sg + (data[idx + 1] as u32 * inv_a + 127) / 255).min(255) as u8;
                        data[idx + 2] =
                            (sb + (data[idx + 2] as u32 * inv_a + 127) / 255).min(255) as u8;
                        data[idx + 3] =
                            (eff_a + (data[idx + 3] as u32 * inv_a + 127) / 255).min(255) as u8;
                    }
                }
                pen_x += g.advance;
            }
        }
    }
}

/// Converts premultiplied RGBA8 -> premultiplied BGRA8 ONLY inside `dirty` bounding rect.
pub fn rgba_premul_to_bgra_premul_rect(
    src_rgba: &[u8],
    dst_bgra: &mut [u8],
    stride_w: u32,
    dirty: DirtyRect,
) {
    if dirty.w == 0 || dirty.h == 0 {
        return;
    }
    let stride = stride_w as usize;
    let x0 = dirty.x as usize;
    let x1 = (dirty.x + dirty.w).min(stride_w) as usize;
    let y0 = dirty.y as usize;
    let y1 = (dirty.y + dirty.h).min(WIN_H) as usize;
    for y in y0..y1 {
        let row_start = (y * stride + x0) * 4;
        let row_end = (y * stride + x1) * 4;
        let s_row = &src_rgba[row_start..row_end];
        let d_row = &mut dst_bgra[row_start..row_end];
        for (s, d) in s_row.chunks_exact(4).zip(d_row.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
    }
}

// ============================================================================
// Ultra-Fast Analytical SDF Scanline Rasterizer
// ============================================================================

#[inline]
fn blend_premul(dst: &mut [u8], sr: u32, sg: u32, sb: u32, sa: u32) {
    if sa == 0 {
        return;
    }
    if sa >= 255 {
        dst[0] = sr as u8;
        dst[1] = sg as u8;
        dst[2] = sb as u8;
        dst[3] = 255;
        return;
    }
    let inv = 255 - sa;
    dst[0] = (sr + (dst[0] as u32 * inv + 127) / 255).min(255) as u8;
    dst[1] = (sg + (dst[1] as u32 * inv + 127) / 255).min(255) as u8;
    dst[2] = (sb + (dst[2] as u32 * inv + 127) / 255).min(255) as u8;
    dst[3] = (sa + (dst[3] as u32 * inv + 127) / 255).min(255) as u8;
}

fn draw_fast_anime_shadow(data: &mut [u8], pill: PillRect, _anim_time: f32) {
    // Smooth analytical cubic-falloff macOS ambient drop shadow (zero hard double-ring banding!)
    let emerge = ((pill.h - STEALTH_H) / 28.0).clamp(0.0, 1.0);
    if emerge <= 0.02 {
        return;
    }
    let blur = 14.0_f32;
    let y_off = 4.0_f32;
    let scx = pill.x + pill.w * 0.5;
    let scy = pill.y + y_off + pill.h * 0.5;
    let half_w = pill.w * 0.5;
    let half_h = pill.h * 0.5;
    let r = pill.r.min(half_w).min(half_h).max(1.0);
    let max_a = 92.0 * emerge;

    let x0 = (pill.x - blur).floor().clamp(0.0, WIN_W as f32) as usize;
    let y0 = (pill.y + y_off - blur * 0.4).floor().clamp(0.0, WIN_H as f32) as usize;
    let x1 = (pill.x + pill.w + blur).ceil().clamp(0.0, WIN_W as f32) as usize;
    let y1 = (pill.y + y_off + pill.h + blur).ceil().clamp(0.0, WIN_H as f32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let stride = WIN_W as usize;
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let qy = (py - scy).abs() - (half_h - r);
        let row = y * stride;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let qx = (px - scx).abs() - (half_w - r);
            let dist = if qx > 0.0 && qy > 0.0 {
                (qx * qx + qy * qy).sqrt() - r
            } else {
                qx.max(qy) - r
            };
            if dist >= blur {
                continue;
            }
            let a = if dist <= 0.0 {
                max_a.round() as u32
            } else {
                let t = 1.0 - (dist / blur);
                (t * t * t * max_a).round() as u32
            };
            if a == 0 {
                continue;
            }
            let idx = (row + x) * 4;
            blend_premul(&mut data[idx..idx + 4], 0, 0, 0, a);
        }
    }
}

/// Renders a true flush top-attached Apple / Boring.Notch Dynamic Island silhouette:
/// - Pure OLED obsidian black (`#040508` @ 99% opacity — zero background text bleed!)
/// - Signature concave outward top shoulder fillets ("MacBook Notch ears")
/// - Ultra-refined `1px` dark-titanium frosted hairline rim (zero color seam, zero loud neon box!)
fn draw_anime_glass_pill(
    data: &mut [u8],
    pill: PillRect,
    anim_time: f32,
    style: IslandStyle,
    shape: NotchShape,
) {
    let ear_r = match shape {
        NotchShape::MacbookNotch => ((pill.h - STEALTH_H) * 0.28).clamp(0.0, 18.0),
        NotchShape::FloatingPill | NotchShape::CompactBar => 0.0,
    };
    let x0 = (pill.x - ear_r - 1.0).floor().clamp(0.0, WIN_W as f32) as usize;
    let y0 = pill.y.floor().clamp(0.0, WIN_H as f32) as usize;
    let x1 = (pill.x + pill.w + ear_r + 1.0).ceil().clamp(0.0, WIN_W as f32) as usize;
    let y1 = (pill.y + pill.h + 1.0).ceil().clamp(0.0, WIN_H as f32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let r = match shape {
        NotchShape::CompactBar => pill.r.min(34.0).min(pill.h * 0.5).max(1.0),
        NotchShape::FloatingPill => pill.r.min(pill.w * 0.5).min(pill.h * 0.5).max(1.0),
        NotchShape::MacbookNotch => pill.r.min(pill.w * 0.5).min(pill.h).max(1.0),
    };
    let left = pill.x;
    let right = pill.x + pill.w;
    let top = pill.y;
    let bottom = pill.y + pill.h;
    let half_w = pill.w * 0.5;
    let half_h = pill.h * 0.5;
    let cx = left + half_w;
    let cy = top + half_h;

    let emerge = ((pill.h - STEALTH_H) / 24.0).clamp(0.0, 1.0);
    let (body_top, body_bot, rim1, rim2, rim3, rim_max_a, _, _) = style.visual_tokens();

    let span_w = (x1 - x0).max(1);
    let phase = anim_time * 0.55;
    // Smooth periodic seamless rim LUT (zero discontinuity!)
    let mut rim_lut = Vec::with_capacity(span_w);
    for xi in 0..span_w {
        let angle = (xi as f32 / span_w as f32) * TAU + phase;
        let t = 0.5 + 0.5 * angle.sin();
        rim_lut.push(sample_tri_grad(rim1, rim2, rim3, t));
    }

    let stride = WIN_W as usize;
    let body_a = if style.is_liquid_glass() {
        (232.0 + 18.0 * emerge).round() as u32
    } else if style.is_light() {
        (228.0 + 22.0 * emerge).round() as u32
    } else {
        (230.0 + 23.0 * emerge).round() as u32
    };
    let rim_thickness = match style {
        IslandStyle::AppleOled | IslandStyle::MinimalStealth => 1.15_f32,
        IslandStyle::LiquidGlass => 1.75_f32,
        _ => 1.55_f32,
    };

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let vt = ((py - top) / pill.h.max(1.0)).clamp(0.0, 1.0);
        // Liquid Glass top caustic specular sheen (subtle refractive highlight along upper curve)
        let caustic = if style.is_liquid_glass() {
            ((1.0 - vt * 2.8).max(0.0).powi(2)) * 42.0 * emerge
        } else if !matches!(style, IslandStyle::MinimalStealth) {
            ((1.0 - vt * 3.6).max(0.0).powi(2)) * 12.0 * emerge
        } else {
            0.0
        };
        let br = (body_top[0] + (body_bot[0] - body_top[0]) * vt * emerge + caustic).clamp(0.0, 255.0) as u32;
        let bg = (body_top[1] + (body_bot[1] - body_top[1]) * vt * emerge + caustic * 1.08).clamp(0.0, 255.0) as u32;
        let bb = (body_top[2] + (body_bot[2] - body_top[2]) * vt * emerge + caustic * 1.2).clamp(0.0, 255.0) as u32;
        let b_sr = (br * body_a + 127) / 255;
        let b_sg = (bg * body_a + 127) / 255;
        let b_sb = (bb * body_a + 127) / 255;

        let rim_top_fade = if shape == NotchShape::FloatingPill {
            emerge
        } else {
            ((py - top - 2.0) / 10.0).clamp(0.0, 1.0) * emerge
        };
        let row_off = y * stride;

        for x in x0..x1 {
            let px = x as f32 + 0.5;

            let dist = if shape == NotchShape::FloatingPill {
                let qx = (px - cx).abs() - (half_w - r);
                let qy = (py - cy).abs() - (half_h - r);
                if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - r
                } else {
                    qx.max(qy) - r
                }
            } else if ear_r > 0.5 && py < top + ear_r && (px < left || px > right) {
                let ear_cx = if px < left { left - ear_r } else { right + ear_r };
                let ear_cy = top + ear_r;
                let d_circle = ((px - ear_cx).powi(2) + (py - ear_cy).powi(2)).sqrt();
                ear_r - d_circle
            } else {
                let dx_l = left - px;
                let dx_r = px - right;
                let dx_side = dx_l.max(dx_r);
                let dy_bot = py - bottom;
                if py > bottom - r && (px < left + r || px > right - r) {
                    let ccx = if px < left + r { left + r } else { right - r };
                    let ccy = bottom - r;
                    ((px - ccx).powi(2) + (py - ccy).powi(2)).sqrt() - r
                } else {
                    dx_side.max(dy_bot)
                }
            };

            if dist >= 0.5 {
                continue;
            }

            let idx = (row_off + x) * 4;
            if dist <= -rim_thickness || rim_top_fade <= 0.02 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                let a = ((body_a as f32) * cov).round() as u32;
                let sr = (br * a + 127) / 255;
                let sg = (bg * a + 127) / 255;
                let sb = (bb * a + 127) / 255;
                if cov >= 0.999 {
                    blend_premul(&mut data[idx..idx + 4], b_sr, b_sg, b_sb, body_a);
                } else {
                    blend_premul(&mut data[idx..idx + 4], sr, sg, sb, a);
                }
            } else {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                let rim_rgb = rim_lut[x - x0];
                let ra = (rim_max_a * cov * rim_top_fade).round() as u32;
                let sr = (rim_rgb[0] as u32 * ra + 127) / 255;
                let sg = (rim_rgb[1] as u32 * ra + 127) / 255;
                let sb = (rim_rgb[2] as u32 * ra + 127) / 255;
                blend_premul(&mut data[idx..idx + 4], sr, sg, sb, ra);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rrect_solid(
    data: &mut [u8],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    rgba: [u8; 4],
    clip: Option<PillRect>,
) {
    if rgba[3] == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut x0 = x.floor().clamp(0.0, WIN_W as f32) as usize;
    let mut y0 = y.floor().clamp(0.0, WIN_H as f32) as usize;
    let mut x1 = (x + w).ceil().clamp(0.0, WIN_W as f32) as usize;
    let mut y1 = (y + h).ceil().clamp(0.0, WIN_H as f32) as usize;
    if let Some(cp) = clip {
        x0 = x0.max(cp.x.floor().clamp(0.0, WIN_W as f32) as usize);
        y0 = y0.max(cp.y.floor().clamp(0.0, WIN_H as f32) as usize);
        x1 = x1.min((cp.x + cp.w).ceil().clamp(0.0, WIN_W as f32) as usize);
        y1 = y1.min((cp.y + cp.h).ceil().clamp(0.0, WIN_H as f32) as usize);
    }
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let r = r.min(w * 0.5).min(h * 0.5).max(0.5);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let inner_hw = w * 0.5 - r;
    let inner_hh = h * 0.5 - r;

    let ca = rgba[3] as u32;
    let sr_full = (rgba[0] as u32 * ca + 127) / 255;
    let sg_full = (rgba[1] as u32 * ca + 127) / 255;
    let sb_full = (rgba[2] as u32 * ca + 127) / 255;
    let stride = WIN_W as usize;

    for py_i in y0..y1 {
        let py = py_i as f32 + 0.5;
        let qy = (py - cy).abs() - inner_hh;
        let in_flat_y = qy <= -0.5;
        let row_off = py_i * stride;

        for px_i in x0..x1 {
            let px = px_i as f32 + 0.5;
            let qx = (px - cx).abs() - inner_hw;

            let mut eff_a = if in_flat_y && qx <= -0.5 {
                ca
            } else {
                let dist = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - r
                } else {
                    qx.max(qy) - r
                };
                if dist >= 0.5 {
                    continue;
                }
                if dist <= -0.5 {
                    ca
                } else {
                    ((0.5 - dist) * ca as f32).round() as u32
                }
            };

            if let Some(cp) = clip {
                let mc = cp.coverage_u8(px, py) as u32;
                if mc == 0 {
                    continue;
                }
                if mc < 255 {
                    eff_a = (eff_a * mc + 127) / 255;
                }
            }
            if eff_a == 0 {
                continue;
            }
            let idx = (row_off + px_i) * 4;
            if eff_a == ca {
                blend_premul(&mut data[idx..idx + 4], sr_full, sg_full, sb_full, ca);
            } else {
                let sr = (rgba[0] as u32 * eff_a + 127) / 255;
                let sg = (rgba[1] as u32 * eff_a + 127) / 255;
                let sb = (rgba[2] as u32 * eff_a + 127) / 255;
                blend_premul(&mut data[idx..idx + 4], sr, sg, sb, eff_a);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rrect_hgrad3(
    data: &mut [u8],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    c0: [u8; 3],
    c1: [u8; 3],
    c2: [u8; 3],
    alpha: u8,
    clip: Option<PillRect>,
) {
    if alpha == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut x0 = x.floor().clamp(0.0, WIN_W as f32) as usize;
    let mut y0 = y.floor().clamp(0.0, WIN_H as f32) as usize;
    let mut x1 = (x + w).ceil().clamp(0.0, WIN_W as f32) as usize;
    let mut y1 = (y + h).ceil().clamp(0.0, WIN_H as f32) as usize;
    if let Some(cp) = clip {
        x0 = x0.max(cp.x.floor().clamp(0.0, WIN_W as f32) as usize);
        y0 = y0.max(cp.y.floor().clamp(0.0, WIN_H as f32) as usize);
        x1 = x1.min((cp.x + cp.w).ceil().clamp(0.0, WIN_W as f32) as usize);
        y1 = y1.min((cp.y + cp.h).ceil().clamp(0.0, WIN_H as f32) as usize);
    }
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let r = r.min(w * 0.5).min(h * 0.5).max(0.5);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let inner_hw = w * 0.5 - r;
    let inner_hh = h * 0.5 - r;
    let ca = alpha as u32;
    let stride = WIN_W as usize;

    let span = x1 - x0;
    let mut lut = Vec::with_capacity(span);
    for px_i in x0..x1 {
        let t = ((px_i as f32 + 0.5 - x) / w).clamp(0.0, 1.0);
        lut.push(sample_tri_grad(c0, c1, c2, t));
    }

    for py_i in y0..y1 {
        let py = py_i as f32 + 0.5;
        let qy = (py - cy).abs() - inner_hh;
        let in_flat_y = qy <= -0.5;
        let row_off = py_i * stride;

        for px_i in x0..x1 {
            let px = px_i as f32 + 0.5;
            let qx = (px - cx).abs() - inner_hw;

            let mut eff_a = if in_flat_y && qx <= -0.5 {
                ca
            } else {
                let dist = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt() - r
                } else {
                    qx.max(qy) - r
                };
                if dist >= 0.5 {
                    continue;
                }
                if dist <= -0.5 {
                    ca
                } else {
                    ((0.5 - dist) * ca as f32).round() as u32
                }
            };

            if let Some(cp) = clip {
                let mc = cp.coverage_u8(px, py) as u32;
                if mc == 0 {
                    continue;
                }
                if mc < 255 {
                    eff_a = (eff_a * mc + 127) / 255;
                }
            }
            if eff_a == 0 {
                continue;
            }
            let rgb = lut[px_i - x0];
            let sr = (rgb[0] as u32 * eff_a + 127) / 255;
            let sg = (rgb[1] as u32 * eff_a + 127) / 255;
            let sb = (rgb[2] as u32 * eff_a + 127) / 255;
            let idx = (row_off + px_i) * 4;
            blend_premul(&mut data[idx..idx + 4], sr, sg, sb, eff_a);
        }
    }
}

fn fill_circle_fast(
    data: &mut [u8],
    cx: f32,
    cy: f32,
    r: f32,
    rgba: [u8; 4],
    clip: Option<PillRect>,
) {
    if rgba[3] == 0 || r <= 0.0 {
        return;
    }
    let x0 = (cx - r - 1.0).floor().clamp(0.0, WIN_W as f32) as usize;
    let y0 = (cy - r - 1.0).floor().clamp(0.0, WIN_H as f32) as usize;
    let x1 = (cx + r + 1.0).ceil().clamp(0.0, WIN_W as f32) as usize;
    let y1 = (cy + r + 1.0).ceil().clamp(0.0, WIN_H as f32) as usize;
    let ca = rgba[3] as u32;
    let stride = WIN_W as usize;

    for py_i in y0..y1 {
        let dy = py_i as f32 + 0.5 - cy;
        let row_off = py_i * stride;
        for px_i in x0..x1 {
            let dx = px_i as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt() - r;
            if dist >= 0.5 {
                continue;
            }
            let mut eff_a = if dist <= -0.5 {
                ca
            } else {
                ((0.5 - dist) * ca as f32).round() as u32
            };
            if let Some(cp) = clip {
                let mc = cp.coverage_u8(px_i as f32 + 0.5, py_i as f32 + 0.5) as u32;
                if mc == 0 {
                    continue;
                }
                if mc < 255 {
                    eff_a = (eff_a * mc + 127) / 255;
                }
            }
            if eff_a == 0 {
                continue;
            }
            let sr = (rgba[0] as u32 * eff_a + 127) / 255;
            let sg = (rgba[1] as u32 * eff_a + 127) / 255;
            let sb = (rgba[2] as u32 * eff_a + 127) / 255;
            let idx = (row_off + px_i) * 4;
            blend_premul(&mut data[idx..idx + 4], sr, sg, sb, eff_a);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sparkline(
    data: &mut [u8],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    samples: &[f32],
    rgba: [u8; 4],
    clip: Option<PillRect>,
) {
    // Subtle sparkline grid baseline
    fill_rrect_solid(data, x, y + h - 1.5, w, 1.5, 0.75, [42, 50, 86, rgba[3] / 2], clip);
    if samples.len() < 2 {
        return;
    }
    let step_x = w / (samples.len() - 1) as f32;
    for i in 0..(samples.len() - 1) {
        let v0 = samples[i].clamp(0.0, 100.0) / 100.0;
        let v1 = samples[i + 1].clamp(0.0, 100.0) / 100.0;
        let x0 = x + i as f32 * step_x;
        let y0 = y + h - v0 * (h - 4.0) - 2.0;
        let x1 = x + (i + 1) as f32 * step_x;
        let y1 = y + h - v1 * (h - 4.0) - 2.0;
        draw_line_fast(data, x0, y0, x1, y1, rgba, clip);
    }
}

fn draw_line_fast(
    data: &mut [u8],
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    rgba: [u8; 4],
    clip: Option<PillRect>,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    let ca = rgba[3] as u32;
    let sr = (rgba[0] as u32 * ca + 127) / 255;
    let sg = (rgba[1] as u32 * ca + 127) / 255;
    let sb = (rgba[2] as u32 * ca + 127) / 255;
    let stride = WIN_W as usize;

    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let px = (x0 + dx * t).round() as i32;
        let py = (y0 + dy * t).round() as i32;
        for oy in 0..=1 {
            let yy = py + oy;
            if px < 0 || yy < 0 || px >= WIN_W as i32 || yy >= WIN_H as i32 {
                continue;
            }
            if let Some(cp) = clip {
                if !cp.contains(px as f32, yy as f32) {
                    continue;
                }
            }
            let idx = (yy as usize * stride + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], sr, sg, sb, ca);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_card_box(
    data: &mut [u8],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: [u8; 4],
    border: [u8; 4],
    clip: Option<PillRect>,
) {
    fill_rrect_solid(data, x, y, w, h, r, border, clip);
    fill_rrect_solid(
        data,
        x + 1.0,
        y + 1.0,
        (w - 2.0).max(1.0),
        (h - 2.0).max(1.0),
        (r - 1.0).max(1.0),
        fill,
        clip,
    );
}

/// Soft analytical radial ambient glow (Apple Music / Liquid Glass backlight, clipped to pill).
fn draw_radial_ambient_glow(
    data: &mut [u8],
    cx: f32,
    cy: f32,
    radius: f32,
    rgb: [u8; 3],
    max_alpha: f32,
    clip: Option<PillRect>,
) {
    if radius <= 1.0 || max_alpha <= 0.005 {
        return;
    }
    let mut x0 = (cx - radius).floor().clamp(0.0, WIN_W as f32) as usize;
    let mut y0 = (cy - radius).floor().clamp(0.0, WIN_H as f32) as usize;
    let mut x1 = (cx + radius).ceil().clamp(0.0, WIN_W as f32) as usize;
    let mut y1 = (cy + radius).ceil().clamp(0.0, WIN_H as f32) as usize;
    if let Some(cp) = clip {
        x0 = x0.max(cp.x.floor().clamp(0.0, WIN_W as f32) as usize);
        y0 = y0.max(cp.y.floor().clamp(0.0, WIN_H as f32) as usize);
        x1 = x1.min((cp.x + cp.w).ceil().clamp(0.0, WIN_W as f32) as usize);
        y1 = y1.min((cp.y + cp.h).ceil().clamp(0.0, WIN_H as f32) as usize);
    }
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let inv_r2 = 1.0 / (radius * radius);
    let stride = WIN_W as usize;
    let cr = rgb[0] as u32;
    let cg = rgb[1] as u32;
    let cb = rgb[2] as u32;

    for y in y0..y1 {
        let dy = (y as f32 + 0.5) - cy;
        let dy2 = dy * dy;
        let row = y * stride;
        for x in x0..x1 {
            let dx = (x as f32 + 0.5) - cx;
            let d2 = (dx * dx + dy2) * inv_r2;
            if d2 >= 1.0 {
                continue;
            }
            let falloff = (1.0 - d2).powi(2);
            let mut a_f = falloff * max_alpha * 255.0;
            if let Some(cp) = clip {
                let c = cp.coverage_u8(x as f32 + 0.5, y as f32 + 0.5) as f32 / 255.0;
                if c <= 0.0 {
                    continue;
                }
                a_f *= c;
            }
            let a = a_f.round() as u32;
            if a == 0 {
                continue;
            }
            let idx = (row + x) * 4;
            let sr = (cr * a + 127) / 255;
            let sg = (cg * a + 127) / 255;
            let sb = (cb * a + 127) / 255;
            blend_premul(&mut data[idx..idx + 4], sr, sg, sb, a);
        }
    }
}

fn draw_glow_dot(
    data: &mut [u8],
    cx: f32,
    cy: f32,
    r: f32,
    rgba: [u8; 4],
    clip: Option<PillRect>,
) {
    fill_circle_fast(
        data,
        cx,
        cy,
        r * 2.0,
        [rgba[0], rgba[1], rgba[2], rgba[3] / 4],
        clip,
    );
    fill_circle_fast(data, cx, cy, r, rgba, clip);
}

fn draw_sakura_bokeh_bg(
    pixmap: &mut Pixmap,
    pill: PillRect,
    anim_time: f32,
    alpha: f32,
    clip: Option<PillRect>,
) {
    let seeds: [(f32, f32, f32, f32, [u8; 3]); 3] = [
        (0.16, 0.30, 14.0, 0.45, SAKURA_PINK),
        (0.52, 0.74, 16.0, 0.32, STARLIGHT_VIOLET),
        (0.84, 0.32, 14.0, 0.50, SKY_CYAN),
    ];
    let a = (18.0 * alpha).round() as u8;
    let data = pixmap.data_mut();
    for (i, (fx, fy, r, spd, col)) in seeds.iter().enumerate() {
        let phase = anim_time * *spd + i as f32 * 1.7;
        let cx = pill.x + pill.w * *fx + phase.sin() * 10.0;
        let cy = pill.y + pill.h * *fy + (phase * 0.8).cos() * 5.0;
        fill_circle_fast(data, cx, cy, *r, [col[0], col[1], col[2], a], clip);
    }

    let twinkle = 0.6 + 0.4 * (anim_time * 2.2).sin();
    let sa = (92.0 * alpha * twinkle).round() as u8;
    let sx = pill.x + pill.w - 22.0;
    let sy = pill.y + 62.0;
    if clip.is_none() || clip.unwrap().contains(sx, sy) {
        draw_star4(pixmap, sx, sy, 5.5, [255, 186, 224, sa]);
    }
}

fn draw_anime_equalizer_6(
    data: &mut [u8],
    x: f32,
    cy: f32,
    playing: bool,
    phase: f32,
    alpha: f32,
) {
    let freqs = [1.05_f32, 1.55, 0.90, 1.35, 1.15, 1.45];
    let offsets = [0.0_f32, 1.1, 2.2, 3.3, 4.4, 5.5];
    let colors: [[u8; 3]; 6] = [
        SAKURA_PINK,
        [232, 98, 198],
        [192, 90, 232],
        STARLIGHT_VIOLET,
        [116, 138, 248],
        SKY_CYAN,
    ];
    let a = (255.0 * alpha).round() as u8;
    for i in 0..6 {
        let bx = x + i as f32 * 6.5;
        let bh = if playing {
            let s = ((phase * freqs[i] * TAU + offsets[i]).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
            5.0 + s * 17.0
        } else {
            4.0
        };
        let c = colors[i];
        fill_rrect_solid(
            data,
            bx,
            cy - bh * 0.5,
            3.5,
            bh,
            1.75,
            [c[0], c[1], c[2], a],
            None,
        );
    }
}

fn hover_tint(base: [u8; 3], hov: [u8; 3], is_hov: bool, glow: f32, alpha: u8) -> [u8; 4] {
    if !is_hov {
        return [base[0], base[1], base[2], alpha];
    }
    let t = (0.45 + 0.55 * glow).clamp(0.0, 1.0);
    [
        lerp_u8(base[0], hov[0], t),
        lerp_u8(base[1], hov[1], t),
        lerp_u8(base[2], hov[2], t),
        alpha,
    ]
}

fn sample_tri_grad(c0: [u8; 3], c1: [u8; 3], c2: [u8; 3], t: f32) -> [u8; 3] {
    if t <= 0.5 {
        let u = t * 2.0;
        [
            lerp_u8(c0[0], c1[0], u),
            lerp_u8(c0[1], c1[1], u),
            lerp_u8(c0[2], c1[2], u),
        ]
    } else {
        let u = (t - 0.5) * 2.0;
        [
            lerp_u8(c1[0], c2[0], u),
            lerp_u8(c1[1], c2[1], u),
            lerp_u8(c1[2], c2[2], u),
        ]
    }
}

fn clear_pixmap_rect(pixmap: &mut Pixmap, rect: DirtyRect) {
    if rect.w == 0 || rect.h == 0 {
        return;
    }
    let stride = WIN_W as usize;
    let x0 = rect.x as usize;
    let x1 = (rect.x + rect.w).min(WIN_W) as usize;
    let y0 = rect.y as usize;
    let y1 = (rect.y + rect.h).min(WIN_H) as usize;
    let data = pixmap.data_mut();
    for y in y0..y1 {
        let start = (y * stride + x0) * 4;
        let end = (y * stride + x1) * 4;
        data[start..end].fill(0);
    }
}

fn clear_mask_rect(mask: &mut Mask, rect: DirtyRect) {
    if rect.w == 0 || rect.h == 0 {
        return;
    }
    let stride = WIN_W as usize;
    let x0 = rect.x as usize;
    let x1 = (rect.x + rect.w).min(WIN_W) as usize;
    let y0 = rect.y as usize;
    let y1 = (rect.y + rect.h).min(WIN_H) as usize;
    let data = mask.data_mut();
    for y in y0..y1 {
        let start = y * stride + x0;
        let end = y * stride + x1;
        data[start..end].fill(0);
    }
}

/// Hit-tests window-local coordinates `(px, py)` against the active island layout.
pub fn hit_test(
    px: f32,
    py: f32,
    mode: IslandMode,
    active_tab: IslandTab,
    pill: PillRect,
) -> Option<HitAction> {
    if mode == IslandMode::Hidden || !pill.contains(px, py) {
        return None;
    }

    if mode != IslandMode::Expanded {
        return match mode {
            IslandMode::ToastNotification => {
                // Click on '×' dismiss button or anywhere on toast dismisses it cleanly
                Some(HitAction::DismissToast)
            }
            _ => Some(HitAction::ToggleExpand),
        };
    }

    let ox = pill.x + (pill.w - EXPANDED_W) * 0.5;
    let lx = px - ox;
    let ly = py - pill.y;

    if (TAB_Y..=(TAB_Y + TAB_H)).contains(&ly) {
        if (TAB_X_MEDIA..=(TAB_X_MEDIA + TAB_W)).contains(&lx) {
            return Some(HitAction::SelectTab(IslandTab::MediaAdShield));
        }
        if (TAB_X_NOTIF..=(TAB_X_NOTIF + TAB_W)).contains(&lx) {
            return Some(HitAction::SelectTab(IslandTab::Notifications));
        }
        if (TAB_X_SYSTEM..=(TAB_X_SYSTEM + TAB_W)).contains(&lx) {
            return Some(HitAction::SelectTab(IslandTab::SystemHud));
        }
        if (TAB_X_FOCUS..=(TAB_X_FOCUS + TAB_W)).contains(&lx) {
            return Some(HitAction::SelectTab(IslandTab::FocusTools));
        }
    }

    match active_tab {
        IslandTab::MediaAdShield => {
            if in_rect(lx, ly, 24.0, 204.0, 188.0, 38.0) {
                return Some(HitAction::ToggleAdShield);
            }
            if in_rect(lx, ly, 264.0, 204.0, 38.0, 38.0) {
                return Some(HitAction::MediaPrev);
            }
            if in_rect(lx, ly, 312.0, 200.0, 46.0, 46.0) {
                return Some(HitAction::MediaPlayPause);
            }
            if in_rect(lx, ly, 368.0, 204.0, 38.0, 38.0) {
                return Some(HitAction::MediaNext);
            }
            if in_rect(lx, ly, 528.0, 204.0, 106.0, 38.0) {
                return Some(HitAction::OpenMv3Extension);
            }
        }
        IslandTab::Notifications => {
            if in_rect(lx, ly, 22.0, 60.0, 246.0, 34.0) {
                return Some(HitAction::ToggleReplaceWinNotif);
            }
            if in_rect(lx, ly, 426.0, 60.0, 104.0, 34.0) {
                return Some(HitAction::SendTestNotification);
            }
            if in_rect(lx, ly, 538.0, 60.0, 100.0, 34.0) {
                return Some(HitAction::ClearNotifications);
            }
        }
        IslandTab::SystemHud => {
            if in_rect(lx, ly, 22.0, 62.0, 38.0, 38.0) {
                return Some(HitAction::ToggleMute);
            }
            if in_rect(lx, ly, 68.0, 62.0, 504.0, 38.0) {
                let frac = ((lx - 72.0) / 496.0).clamp(0.0, 1.0);
                let vol = (frac * 100.0).round() as u8;
                return Some(HitAction::SetVolume(vol));
            }
        }
        IslandTab::FocusTools => {
            if in_rect(lx, ly, 192.0, 70.0, 86.0, 26.0) {
                return Some(HitAction::PomodoroSwitchPhase);
            }
            if in_rect(lx, ly, 38.0, 208.0, 116.0, 36.0) {
                return Some(HitAction::PomodoroToggle);
            }
            if in_rect(lx, ly, 164.0, 208.0, 114.0, 36.0) {
                return Some(HitAction::PomodoroReset);
            }
            if in_rect(lx, ly, 308.0, 60.0, 104.0, 95.0) {
                return Some(HitAction::QuickSnip);
            }
            if in_rect(lx, ly, 421.0, 60.0, 104.0, 95.0) {
                return Some(HitAction::QuickClipboard);
            }
            if in_rect(lx, ly, 534.0, 60.0, 104.0, 95.0) {
                return Some(HitAction::ToggleMute);
            }
            if in_rect(lx, ly, 308.0, 165.0, 104.0, 95.0) {
                return Some(HitAction::QuickLockPc);
            }
            if in_rect(lx, ly, 421.0, 165.0, 104.0, 95.0) {
                return Some(HitAction::ToggleAdShield);
            }
            if in_rect(lx, ly, 534.0, 165.0, 104.0, 95.0) {
                return Some(HitAction::QuickOpenWindhawk);
            }
        }
    }

    None
}

fn in_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32) -> bool {
    px >= x && px <= x + w && py >= y && py <= y + h
}

fn load_single_font(path: &str) -> Option<FontArc> {
    if !FsPath::new(path).exists() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if path.to_ascii_lowercase().ends_with(".ttc") {
        // Parse TrueType Collection (.ttc) at index 0 via ab_glyph::FontVec::try_from_vec_and_index
        ab_glyph::FontVec::try_from_vec_and_index(bytes, 0)
            .ok()
            .map(FontArc::new)
    } else {
        FontArc::try_from_vec(bytes).ok()
    }
}

fn load_font_candidates(paths: &[&str]) -> Option<FontArc> {
    for p in paths {
        if let Some(font) = load_single_font(p) {
            return Some(font);
        }
    }
    None
}

fn pretty_app_name(raw: &str) -> &str {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("spotify") {
        "Spotify"
    } else if lower.contains("chrome") {
        "Chrome"
    } else if lower.contains("brave") {
        "Brave"
    } else if lower.contains("msedge") || lower.contains("edge") {
        "Edge"
    } else if lower.contains("firefox") {
        "Firefox"
    } else if lower.contains("youtube") {
        "YouTube"
    } else {
        raw.strip_suffix(".exe").unwrap_or(raw)
    }
}

fn format_kbps(kbps: f32) -> String {
    if kbps >= 1024.0 {
        format!("{:.1}M", kbps / 1024.0)
    } else {
        format!("{:.0}K", kbps.max(0.0))
    }
}

fn format_mm_ss(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

fn format_vn_short_date(dt: &chrono::DateTime<Local>) -> String {
    let wd = match dt.weekday() {
        Weekday::Mon => "T2",
        Weekday::Tue => "T3",
        Weekday::Wed => "T4",
        Weekday::Thu => "T5",
        Weekday::Fri => "T6",
        Weekday::Sat => "T7",
        Weekday::Sun => "CN",
    };
    format!("{wd} {:02}/{:02}", dt.day(), dt.month())
}

fn format_relative_time(age_ms: i64) -> String {
    let secs = (age_ms / 1000).max(0);
    if secs < 60 {
        "now".to_string()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn draw_star4(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, rgba: [u8; 4]) {
    let inner = r * 0.28;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r);
    pb.quad_to(cx + inner * 0.4, cy - inner * 0.4, cx + r, cy);
    pb.quad_to(cx + inner * 0.4, cy + inner * 0.4, cx, cy + r);
    pb.quad_to(cx - inner * 0.4, cy + inner * 0.4, cx - r, cy);
    pb.quad_to(cx - inner * 0.4, cy - inner * 0.4, cx, cy - r);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_play_icon(pixmap: &mut Pixmap, cx: f32, cy: f32, rgba: [u8; 4]) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 5.5, cy - 8.0);
    pb.line_to(cx + 8.0, cy);
    pb.line_to(cx - 5.5, cy + 8.0);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_pause_icon(pixmap: &mut Pixmap, cx: f32, cy: f32, rgba: [u8; 4]) {
    fill_rrect_solid(pixmap.data_mut(), cx - 6.5, cy - 8.0, 4.5, 16.0, 1.6, rgba, None);
    fill_rrect_solid(pixmap.data_mut(), cx + 2.0, cy - 8.0, 4.5, 16.0, 1.6, rgba, None);
}

fn draw_prev_icon(pixmap: &mut Pixmap, cx: f32, cy: f32, rgba: [u8; 4]) {
    fill_rrect_solid(pixmap.data_mut(), cx - 7.0, cy - 6.5, 2.5, 13.0, 1.2, rgba, None);
    let mut pb = PathBuilder::new();
    pb.move_to(cx + 6.5, cy - 6.5);
    pb.line_to(cx - 3.0, cy);
    pb.line_to(cx + 6.5, cy + 6.5);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_next_icon(pixmap: &mut Pixmap, cx: f32, cy: f32, rgba: [u8; 4]) {
    fill_rrect_solid(pixmap.data_mut(), cx + 4.5, cy - 6.5, 2.5, 13.0, 1.2, rgba, None);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 6.5, cy - 6.5);
    pb.line_to(cx + 3.0, cy);
    pb.line_to(cx - 6.5, cy + 6.5);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_speaker_icon(pixmap: &mut Pixmap, cx: f32, cy: f32, muted: bool, rgba: [u8; 4]) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 7.5, cy - 3.8);
    pb.line_to(cx - 3.0, cy - 3.8);
    pb.line_to(cx + 2.0, cy - 8.0);
    pb.line_to(cx + 2.0, cy + 8.0);
    pb.line_to(cx - 3.0, cy + 3.8);
    pb.line_to(cx - 7.5, cy + 3.8);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }

    let mut stroke_paint = Paint::default();
    if muted {
        stroke_paint.set_color_rgba8(251, 113, 133, rgba[3]);
    } else {
        stroke_paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    }
    stroke_paint.anti_alias = true;
    let stroke = Stroke {
        width: 1.8,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };

    if muted {
        let mut xp = PathBuilder::new();
        xp.move_to(cx + 4.8, cy - 3.8);
        xp.line_to(cx + 10.2, cy + 3.8);
        xp.move_to(cx + 10.2, cy - 3.8);
        xp.line_to(cx + 4.8, cy + 3.8);
        if let Some(p) = xp.finish() {
            pixmap.stroke_path(&p, &stroke_paint, &stroke, Transform::identity(), None);
        }
    } else if let Some(r) = Rect::from_xywh(cx + 4.0, cy - 5.0, 5.0, 10.0) {
        let mut wp = PathBuilder::new();
        wp.move_to(r.left(), r.top());
        wp.quad_to(r.right(), cy, r.left(), r.bottom());
        if let Some(p) = wp.finish() {
            pixmap.stroke_path(&p, &stroke_paint, &stroke, Transform::identity(), None);
        }
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_smoothly_to_target() {
        let mut spring = Spring::new(IDLE_W);
        let mut active = true;
        for _ in 0..360 {
            active = spring.step(EXPANDED_W, 320.0, 30.0, 1.0 / 120.0);
            if !active {
                break;
            }
        }
        assert!(!active);
        assert!((spring.value - EXPANDED_W).abs() < 0.01);
        assert_eq!(spring.velocity, 0.0);
    }

    #[test]
    fn normalized_expand_spring_uses_fine_epsilon_with_no_snap() {
        let mut s = Spring::new(0.0);
        let mut active = true;
        for _ in 0..480 {
            active = s.step_with_epsilon(1.0, 320.0, 30.0, 1.0 / 120.0, 0.0005, 0.002);
            if !active {
                break;
            }
        }
        assert!(!active);
        assert!((s.value - 1.0).abs() < 1e-4);
    }

    #[test]
    fn tab_slide_spring_glides_across_4_tabs() {
        let mut tab_spring = Spring::new(IslandTab::MediaAdShield.target_x());
        let target = IslandTab::FocusTools.target_x();
        let mut active = true;
        for _ in 0..360 {
            active = tab_spring.step(target, 380.0, 28.0, 1.0 / 120.0);
            if !active {
                break;
            }
        }
        assert!(!active);
        assert!((tab_spring.value - TAB_X_FOCUS).abs() < 0.01);
    }

    #[test]
    fn rgba_premul_to_bgra_rect_swaps_red_and_blue_channels() {
        let src = [10, 20, 30, 200, 255, 0, 128, 255];
        let mut dst = [0u8; 8];
        rgba_premul_to_bgra_premul_rect(
            &src,
            &mut dst,
            2,
            DirtyRect {
                x: 0,
                y: 0,
                w: 2,
                h: 1,
            },
        );
        assert_eq!(dst, [30, 20, 10, 200, 128, 0, 255, 255]);
    }

    #[test]
    fn hit_test_expanded_4_tabs_and_new_controls() {
        let pill = PillRect {
            x: SHADOW_PAD,
            y: SHADOW_PAD,
            w: EXPANDED_W,
            h: EXPANDED_H,
            r: EXPANDED_R,
        };
        // Tab 2: Notifications
        assert_eq!(
            hit_test(
                SHADOW_PAD + TAB_X_NOTIF + 50.0,
                SHADOW_PAD + TAB_Y + 16.0,
                IslandMode::Expanded,
                IslandTab::MediaAdShield,
                pill
            ),
            Some(HitAction::SelectTab(IslandTab::Notifications))
        );
        // Notifications: Test Alert button
        assert_eq!(
            hit_test(
                SHADOW_PAD + 470.0,
                SHADOW_PAD + 76.0,
                IslandMode::Expanded,
                IslandTab::Notifications,
                pill
            ),
            Some(HitAction::SendTestNotification)
        );
        // Media play/pause button (centered in bottom control dock)
        assert_eq!(
            hit_test(
                SHADOW_PAD + 335.0,
                SHADOW_PAD + 223.0,
                IslandMode::Expanded,
                IslandTab::MediaAdShield,
                pill
            ),
            Some(HitAction::MediaPlayPause)
        );
        // Volume slider midpoint -> ~50%
        assert_eq!(
            hit_test(
                SHADOW_PAD + 72.0 + 248.0,
                SHADOW_PAD + 80.0,
                IslandMode::Expanded,
                IslandTab::SystemHud,
                pill
            ),
            Some(HitAction::SetVolume(50))
        );
        // Focus & Tools: Lock PC quick tile
        assert_eq!(
            hit_test(
                SHADOW_PAD + 350.0,
                SHADOW_PAD + 200.0,
                IslandMode::Expanded,
                IslandTab::FocusTools,
                pill
            ),
            Some(HitAction::QuickLockPc)
        );
        // Outside pill returns None
        assert_eq!(
            hit_test(4.0, 4.0, IslandMode::Expanded, IslandTab::MediaAdShield, pill),
            None
        );
    }

    #[test]
    fn multilanguage_cjk_korean_vietnamese_glyphs_resolve_without_tofu() {
        let mut r = IslandRenderer::new();
        for ch in ['ế', 'ウ', 'ル', '漢', '字', '한', '글', 'ไ'] {
            let (_, gid) = r
                .resolve_font_for_char(ch, true)
                .expect("font should resolve");
            assert_ne!(gid.0, 0, "Expected real non-.notdef glyph for '{ch}'");
            let g = r
                .get_or_rasterize_glyph(ch, 18.0, true)
                .expect("glyph should rasterize");
            assert!(g.w > 0 && g.h > 0, "Expected non-empty bitmap for '{ch}'");
        }
    }
}
