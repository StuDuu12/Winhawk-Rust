//! Cross-platform Dynamic Island runtime for macOS & Linux/Ubuntu.
//! Reuses the exact same `IslandRenderer` (analytical SDF, 7 visual styles, 3 notch shapes,
//! plush rounding, 4 tabs) inside a borderless, transparent, always-on-top native overlay window,
//! backed by native macOS (`osascript`/`pmset`) and Linux (`playerctl`/`pactl`/`/proc`) telemetry.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions, Vec2};

use crate::config::{load_settings_from_unix_json, unix_settings_path, IdleMode, NotchShape};
use crate::pomodoro::PomodoroTimer;
use crate::renderer::{
    hit_test, HitAction, IslandMode, IslandRenderer, IslandTab, PillRect, RenderState, Spring,
    COMPACT_H, COMPACT_R, COMPACT_W, EXPANDED_H, EXPANDED_R, EXPANDED_W, IDLE_H, IDLE_R, IDLE_W,
    MINIMAL_H, MINIMAL_R, MINIMAL_W, STEALTH_H, STEALTH_R, STEALTH_W, TOAST_NOTIF_H, TOAST_NOTIF_R,
    TOAST_NOTIF_W, TOAST_VOL_H, TOAST_VOL_R, TOAST_VOL_W, WIN_H, WIN_W,
};
use crate::state::{new_shared_state, MediaPlaybackStatus, SharedIslandState};

pub fn run_unix_island() {
    let settings = load_settings_from_unix_json();
    let shared = new_shared_state(settings);
    let stop_flag = Arc::new(AtomicBool::new(false));

    spawn_unix_telemetry_worker(shared.clone(), stop_flag.clone());
    spawn_unix_settings_watcher(shared.clone(), stop_flag.clone());

    let viewport = egui::ViewportBuilder::default()
        .with_title("Windhawk Rust Dynamic Island")
        .with_inner_size([WIN_W as f32, WIN_H as f32])
        .with_decorations(false)
        .with_transparent(true)
        .with_window_level(egui::WindowLevel::AlwaysOnTop)
        .with_taskbar(false)
        .with_resizable(false);

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let app_shared = shared.clone();
    let app_stop = stop_flag.clone();
    let _ = eframe::run_native(
        "Windhawk Rust Dynamic Island",
        options,
        Box::new(move |_cc| Ok(Box::new(UnixIslandApp::new(app_shared, app_stop)))),
    );
    stop_flag.store(true, Ordering::SeqCst);
}

struct UnixIslandApp {
    shared: SharedIslandState,
    stop_flag: Arc<AtomicBool>,
    renderer: IslandRenderer,
    texture: Option<TextureHandle>,
    pomodoro: PomodoroTimer,
    spring_w: Spring,
    spring_h: Spring,
    spring_r: Spring,
    spring_expand: Spring,
    spring_tab_x: Spring,
    eq_phase: f32,
    anim_time: f32,
    hover_glow: f32,
    press_pulse: f32,
    expanded: bool,
    active_tab: IslandTab,
    hovered_action: Option<HitAction>,
    last_frame: Instant,
    positioned: bool,
}

impl UnixIslandApp {
    fn new(shared: SharedIslandState, stop_flag: Arc<AtomicBool>) -> Self {
        Self {
            shared,
            stop_flag,
            renderer: IslandRenderer::new(),
            texture: None,
            pomodoro: PomodoroTimer::default(),
            spring_w: Spring::new(IDLE_W),
            spring_h: Spring::new(IDLE_H),
            spring_r: Spring::new(IDLE_R),
            spring_expand: Spring::new(0.0),
            spring_tab_x: Spring::new(IslandTab::MediaAdShield.target_x()),
            eq_phase: 0.0,
            anim_time: 0.0,
            hover_glow: 0.0,
            press_pulse: 0.0,
            expanded: false,
            active_tab: IslandTab::MediaAdShield,
            hovered_action: None,
            last_frame: Instant::now(),
            positioned: false,
        }
    }

    fn current_pill(&self, shape: NotchShape) -> PillRect {
        let w = self.spring_w.value.max(40.0);
        let h = self.spring_h.value.max(12.0);
        let r = self.spring_r.value.clamp(6.0, h * 0.5);
        let x = (WIN_W as f32 - w) * 0.5;
        let y = match shape {
            NotchShape::FloatingPill if h > STEALTH_H + 4.0 => 10.0,
            _ => 0.0,
        };
        PillRect { x, y, w, h, r }
    }
}

impl Drop for UnixIslandApp {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }
}

impl eframe::App for UnixIslandApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.positioned {
            if let Some(mon) = ctx.input(|i| i.viewport().monitor_size) {
                let x = ((mon.x - WIN_W as f32) * 0.5).max(0.0);
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, 0.0)));
                self.positioned = true;
            }
        }

        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.001, 0.033);
        self.last_frame = now;
        let epoch_ms = now_ms();

        let _ = self.pomodoro.tick(now);

        let snap = match self.shared.read() {
            Ok(g) => g.clone(),
            Err(_) => return,
        };

        let shape = NotchShape::from_str(&snap.settings.notch_shape);
        let pill = self.current_pill(shape);

        let collapsed_mode = if snap.settings.enable_notifications
            && snap
                .active_toast
                .as_ref()
                .is_some_and(|t| epoch_ms < t.expires_at_ms)
        {
            IslandMode::ToastNotification
        } else if snap.settings.enable_media
            && snap.media.active
            && snap.media.status == MediaPlaybackStatus::Playing
        {
            IslandMode::CompactMedia
        } else {
            match IdleMode::from_str(&snap.settings.idle_mode) {
                IdleMode::StealthBezel if !self.pomodoro.running => IslandMode::Stealth,
                IdleMode::AutoHide if !self.pomodoro.running => IslandMode::Stealth,
                _ => IslandMode::Idle,
            }
        };

        // Pointer hover & click handling
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let clicked = ctx.input(|i| i.pointer.primary_clicked());
        if let Some(pos) = pointer {
            let inside = pos.x >= pill.x - 10.0
                && pos.x <= pill.x + pill.w + 10.0
                && pos.y >= pill.y
                && pos.y <= pill.y + pill.h + 10.0;
            if inside {
                self.expanded = true;
                self.hover_glow = (self.hover_glow + dt * 5.0).min(1.0);
                let hit_mode = if self.expanded {
                    IslandMode::Expanded
                } else {
                    collapsed_mode
                };
                let act = hit_test(pos.x, pos.y, hit_mode, self.active_tab, pill);
                self.hovered_action = act;
                if clicked {
                    if let Some(action) = act {
                        self.press_pulse = 1.0;
                        handle_unix_action(action, &mut self.active_tab, &mut self.pomodoro, &self.shared);
                    }
                }
            } else {
                self.expanded = false;
                self.hovered_action = None;
                self.hover_glow = (self.hover_glow - dt * 4.0).max(0.0);
            }
        } else {
            self.expanded = false;
            self.hovered_action = None;
            self.hover_glow = (self.hover_glow - dt * 4.0).max(0.0);
        }

        let mode = if self.expanded {
            IslandMode::Expanded
        } else {
            collapsed_mode
        };

        let (tw, th, tr, te) = match mode {
            IslandMode::Hidden | IslandMode::Stealth => (STEALTH_W, STEALTH_H, STEALTH_R, 0.0),
            IslandMode::Idle => {
                if IdleMode::from_str(&snap.settings.idle_mode) == IdleMode::MinimalDot
                    && !self.pomodoro.running
                {
                    (MINIMAL_W, MINIMAL_H, MINIMAL_R, 0.0)
                } else {
                    (IDLE_W, IDLE_H, IDLE_R, 0.0)
                }
            }
            IslandMode::CompactMedia => (COMPACT_W, COMPACT_H, COMPACT_R, 0.0),
            IslandMode::ToastVolume => (TOAST_VOL_W, TOAST_VOL_H, TOAST_VOL_R, 0.0),
            IslandMode::ToastNotification => (TOAST_NOTIF_W, TOAST_NOTIF_H, TOAST_NOTIF_R, 0.0),
            IslandMode::Expanded => (EXPANDED_W, EXPANDED_H, EXPANDED_R, 1.0),
        };

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.expanded = false;
        }
        let (stiff, damp) = if te > self.spring_expand.value || tw > self.spring_w.value {
            (340.0, 26.5)
        } else {
            (430.0, 36.0)
        };
        let mut animating = false;
        animating |= self.spring_w.step(tw, stiff, damp, dt);
        animating |= self.spring_h.step(th, stiff, damp, dt);
        animating |= self.spring_r.step(tr, stiff, damp, dt);
        animating |= self
            .spring_expand
            .step_with_epsilon(te, stiff, damp, dt, 0.0005, 0.002);
        animating |= self
            .spring_tab_x
            .step(self.active_tab.target_x(), 380.0, 28.0, dt);

        if self.press_pulse > 0.001 {
            self.press_pulse = (self.press_pulse - dt * 5.0).max(0.0);
            animating = true;
        }
        self.anim_time = (self.anim_time + dt) % 1000.0;
        let eq_active = mode == IslandMode::CompactMedia
            && snap.media.status == MediaPlaybackStatus::Playing;
        if eq_active {
            self.eq_phase = (self.eq_phase + dt * 1.45) % 1000.0;
        }

        let render_pill = self.current_pill(shape);
        let rs = RenderState {
            snapshot: &snap,
            pomodoro: &self.pomodoro,
            mode,
            collapsed_mode,
            active_tab: self.active_tab,
            tab_slide_x: self.spring_tab_x.value,
            tab_slide_vel: self.spring_tab_x.velocity,
            pill: render_pill,
            expand_t: self.spring_expand.value.clamp(0.0, 1.0),
            eq_phase: self.eq_phase,
            anim_time: self.anim_time,
            hover_glow: self.hover_glow,
            press_pulse: self.press_pulse,
            hovered_action: self.hovered_action,
        };

        let (rgba_premul, _dirty) = self.renderer.render(&rs);
        let img = ColorImage::from_rgba_premultiplied(
            [WIN_W as usize, WIN_H as usize],
            rgba_premul,
        );
        match &mut self.texture {
            Some(tex) => tex.set(img, TextureOptions::LINEAR),
            None => {
                self.texture = Some(ctx.load_texture("island_fb", img, TextureOptions::LINEAR));
            }
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                if let Some(tex) = &self.texture {
                    ui.image((tex.id(), Vec2::new(WIN_W as f32, WIN_H as f32)));
                }
            });

        if animating || eq_active || self.expanded {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

fn handle_unix_action(
    action: HitAction,
    active_tab: &mut IslandTab,
    pomodoro: &mut PomodoroTimer,
    shared: &SharedIslandState,
) {
    match action {
        HitAction::SelectTab(tab) => *active_tab = tab,
        HitAction::MediaPlayPause => send_unix_media_cmd("play-pause"),
        HitAction::MediaNext => send_unix_media_cmd("next"),
        HitAction::MediaPrev => send_unix_media_cmd("previous"),
        HitAction::PomodoroToggle => pomodoro.toggle(Instant::now()),
        HitAction::PomodoroReset => pomodoro.reset(),
        HitAction::PomodoroSwitchPhase => pomodoro.switch_phase(),
        HitAction::ClearNotifications => {
            if let Ok(mut g) = shared.write() {
                g.notifications.clear();
                g.unread_notifications = 0;
                g.active_toast = None;
                g.bump_revision();
            }
        }
        HitAction::SendTestNotification => {
            if let Ok(mut g) = shared.write() {
                g.push_toast(
                    "Windhawk Rust",
                    "Dynamic Island Ready",
                    "Cross-platform notifications active!",
                    [56, 189, 248],
                    4000,
                );
            }
        }
        HitAction::DismissToast => {
            if let Ok(mut g) = shared.write() {
                g.active_toast = None;
                g.bump_revision();
            }
        }
        _ => {}
    }
}

fn send_unix_media_cmd(cmd: &str) {
    #[cfg(target_os = "macos")]
    {
        let script = match cmd {
            "next" => "tell application \"Spotify\" to next track",
            "previous" => "tell application \"Spotify\" to previous track",
            _ => "tell application \"Spotify\" to playpause",
        };
        let _ = Command::new("osascript").args(["-e", script]).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("playerctl").arg(cmd).spawn();
    }
}

fn spawn_unix_settings_watcher(shared: SharedIslandState, stop_flag: Arc<AtomicBool>) {
    let _ = thread::Builder::new()
        .name("island-unix-config".into())
        .spawn(move || {
            let path = unix_settings_path();
            let mut last_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            while !stop_flag.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(450));
                let cur = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                if cur != last_mtime {
                    last_mtime = cur;
                    let cfg = load_settings_from_unix_json();
                    if let Ok(mut g) = shared.write() {
                        g.settings = cfg;
                        g.bump_revision();
                    }
                }
            }
        });
}

fn spawn_unix_telemetry_worker(shared: SharedIslandState, stop_flag: Arc<AtomicBool>) {
    let _ = thread::Builder::new()
        .name("island-unix-telemetry".into())
        .spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                poll_unix_media(&shared);
                poll_unix_sysinfo(&shared);
                thread::sleep(Duration::from_millis(1500));
            }
        });
}

fn poll_unix_media(shared: &SharedIslandState) {
    #[cfg(target_os = "linux")]
    {
        let Ok(out) = Command::new("playerctl")
            .args(["metadata", "--format", "{{status}}||{{title}}||{{artist}}||{{playerName}}"])
            .output()
        else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let parts: Vec<&str> = line.split("||").collect();
        if parts.len() >= 4 {
            let status = match parts[0].trim().to_ascii_lowercase().as_str() {
                "playing" => MediaPlaybackStatus::Playing,
                "paused" => MediaPlaybackStatus::Paused,
                _ => MediaPlaybackStatus::Stopped,
            };
            if let Ok(mut g) = shared.write() {
                g.media.active = !parts[1].trim().is_empty();
                g.media.status = status;
                g.media.title = parts[1].trim().to_string();
                g.media.artist = parts[2].trim().to_string();
                g.media.source_app = parts[3].trim().to_string();
                g.bump_revision();
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script = r#"if application "Spotify" is running then
            tell application "Spotify"
                return (player state as string) & "||" & (name of current track as string) & "||" & (artist of current track as string) & "||Spotify"
            end tell
        end if"#;
        let Ok(out) = Command::new("osascript").args(["-e", script]).output() else {
            return;
        };
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let parts: Vec<&str> = line.split("||").collect();
        if parts.len() >= 4 {
            let status = match parts[0].trim().to_ascii_lowercase().as_str() {
                "playing" => MediaPlaybackStatus::Playing,
                "paused" => MediaPlaybackStatus::Paused,
                _ => MediaPlaybackStatus::Stopped,
            };
            if let Ok(mut g) = shared.write() {
                g.media.active = !parts[1].trim().is_empty();
                g.media.status = status;
                g.media.title = parts[1].trim().to_string();
                g.media.artist = parts[2].trim().to_string();
                g.media.source_app = parts[3].trim().to_string();
                g.bump_revision();
            }
        }
    }
}

fn poll_unix_sysinfo(shared: &SharedIslandState) {
    #[cfg(target_os = "linux")]
    {
        let bat = std::fs::read_to_string("/sys/class/power_supply/BAT0/capacity")
            .or_else(|_| std::fs::read_to_string("/sys/class/power_supply/BAT1/capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok());
        let charging = std::fs::read_to_string("/sys/class/power_supply/BAT0/status")
            .or_else(|_| std::fs::read_to_string("/sys/class/power_supply/BAT1/status"))
            .map(|s| s.trim().eq_ignore_ascii_case("Charging"))
            .unwrap_or(false);
        if let Ok(mut g) = shared.write() {
            g.sysinfo.battery_percent = bat;
            g.sysinfo.is_charging = charging;
            g.bump_revision();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("pmset").args(["-g", "batt"]).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let charging = text.contains("AC Power") || text.contains("charging;");
            let bat = text
                .split_whitespace()
                .find(|w| w.ends_with("%;"))
                .and_then(|w| w.trim_end_matches("%;").parse::<u8>().ok());
            if let Ok(mut g) = shared.write() {
                g.sysinfo.battery_percent = bat;
                g.sysinfo.is_charging = charging;
                g.bump_revision();
            }
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
