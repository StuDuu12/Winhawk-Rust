use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, BOOL, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, SetProcessWorkingSetSize,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, IsZoomed, KillTimer, LoadCursorW, PeekMessageW,
    PostQuitMessage, RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, GWL_STYLE,
    HWND_TOPMOST, IDC_ARROW, MSG, PM_REMOVE, SM_CXSCREEN, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_APP, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_CAPTION,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::{
    load_settings_from_registry, DockPosition, IdleMode, MediaDisplayMode, NotchShape,
};
use crate::pomodoro::PomodoroTimer;
use crate::renderer::{
    hit_test, rgba_premul_to_bgra_premul_rect, HitAction, IslandMode, IslandRenderer, IslandTab,
    PillRect, RenderState, Spring, COMPACT_H, COMPACT_R, COMPACT_W, EXPANDED_H, EXPANDED_R,
    EXPANDED_W, IDLE_H, IDLE_R, IDLE_W, MINIMAL_H, MINIMAL_R, MINIMAL_W, STEALTH_H, STEALTH_R,
    STEALTH_W, TOAST_NOTIF_H, TOAST_NOTIF_R, TOAST_NOTIF_W, TOAST_VOL_H, TOAST_VOL_R, TOAST_VOL_W,
    WIN_H, WIN_W,
};
use crate::state::{now_ms, IslandCommand, IslandSnapshot, MediaPlaybackStatus, SharedIslandState};

pub const WM_APP_RELOAD: u32 = WM_APP + 1;
pub const WM_APP_STOP: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_IDLE: usize = 1;
const IDLE_INTERVAL_MS: u32 = 500;
const HOVER_DWELL_MS: u128 = 200; // prevents accidental expand when switching browser tabs
const LEAVE_RETRACT_MS: u128 = 240; // snappy return to work
const VOLUME_TOAST_MS: i64 = 2000;

struct DibSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: *mut core::ffi::c_void,
    bits: *mut u8,
    len: usize,
}

impl DibSurface {
    fn new(width: u32, height: u32) -> Option<Self> {
        unsafe {
            let screen_dc = GetDC(null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(null_mut(), screen_dc);
            if mem_dc.is_null() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed()],
            };
            let mut bits_ptr: *mut core::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                null_mut(),
                0,
            );
            if bitmap.is_null() || bits_ptr.is_null() {
                DeleteDC(mem_dc);
                return None;
            }
            let old_obj = SelectObject(mem_dc, bitmap);
            Some(Self {
                mem_dc,
                bitmap,
                old_obj,
                bits: bits_ptr as *mut u8,
                len: (width as usize) * (height as usize) * 4,
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_null() {
                if !self.old_obj.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                DeleteDC(self.mem_dc);
            }
        }
    }
}

struct IslandWindowState {
    hwnd: HWND,
    shared: SharedIslandState,
    cmd_tx: Sender<IslandCommand>,
    renderer: IslandRenderer,
    surface: DibSurface,
    pomodoro: PomodoroTimer,

    // DWM VSync spring physics
    spring_w: Spring,
    spring_h: Spring,
    spring_r: Spring,
    spring_expand: Spring,
    spring_tab_x: Spring,
    eq_phase: f32,
    anim_time: f32,
    hover_glow: f32,
    press_pulse: f32,

    // UI interaction state
    expanded: bool,
    active_tab: IslandTab,
    hover_point: Option<(f32, f32)>,
    hovered_action: Option<HitAction>,
    tracking_mouse: bool,
    hover_entered_at: Option<Instant>,
    hover_left_at: Option<Instant>,
    dragging_volume: bool,
    dirty_frame: bool,

    // Scheduling / optimization
    last_frame: Instant,
    last_fullscreen_check: Instant,
    last_revision: u64,
    last_minute: u32,
    vsync_active: bool,
    high_res_timer_on: bool,
    window_visible: bool,
    trimmed_on_idle: bool,
    win_x: i32,
    win_y: i32,
    last_media_sig: String,
    media_peek_until_ms: i64,
}

impl IslandWindowState {
    fn compute_position(offset_x: i32, offset_y: i32, dock: DockPosition) -> (i32, i32) {
        unsafe {
            let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if !hmon.is_null() {
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    let mon_w = (mi.rcMonitor.right - mi.rcMonitor.left).max(WIN_W as i32);
                    let x = match dock {
                        DockPosition::TopRight | DockPosition::BottomRight => {
                            mi.rcWork.right - WIN_W as i32 - 8 + offset_x
                        }
                        DockPosition::TopCenter | DockPosition::BottomCenter => {
                            mi.rcMonitor.left + (mon_w - WIN_W as i32) / 2 + offset_x
                        }
                    };
                    let y = if dock.is_bottom() {
                        mi.rcWork.bottom - WIN_H as i32 - offset_y
                    } else {
                        mi.rcMonitor.top + offset_y
                    };
                    return (x, y);
                }
            }
            let screen_w = GetSystemMetrics(SM_CXSCREEN).max(WIN_W as i32);
            let x = (screen_w - WIN_W as i32) / 2 + offset_x;
            let y = offset_y;
            (x, y)
        }
    }

    fn reposition(&mut self, offset_x: i32, offset_y: i32, dock: DockPosition) {
        let (x, y) = Self::compute_position(offset_x, offset_y, dock);
        self.win_x = x;
        self.win_y = y;
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn set_vsync_mode(&mut self, active: bool) {
        if self.vsync_active == active {
            return;
        }
        self.vsync_active = active;
        if active {
            self.last_frame = Instant::now();
            self.trimmed_on_idle = false;
        } else {
            if self.high_res_timer_on {
                unsafe {
                    timeEndPeriod(1);
                }
                self.high_res_timer_on = false;
            }
            if !self.trimmed_on_idle {
                trim_working_set();
                self.trimmed_on_idle = true;
            }
        }
    }

    fn current_pill(&self) -> PillRect {
        let w = self.spring_w.value.clamp(16.0, EXPANDED_W + 14.0);
        let h = self.spring_h.value.clamp(6.0, EXPANDED_H + 10.0);
        let r = self.spring_r.value.clamp(4.0, 44.0);
        let (shape, dock) = self
            .shared
            .read()
            .map(|s| {
                (
                    NotchShape::from_str(&s.settings.notch_shape),
                    DockPosition::from_str(&s.settings.dock_position),
                )
            })
            .unwrap_or((NotchShape::MacbookNotch, DockPosition::TopCenter));
        let x = match dock {
            DockPosition::TopRight | DockPosition::BottomRight => (WIN_W as f32 - w - 16.0).max(8.0),
            DockPosition::TopCenter | DockPosition::BottomCenter => (WIN_W as f32 - w) * 0.5,
        };
        let y = if dock.is_bottom() {
            (WIN_H as f32 - h - 8.0).max(0.0)
        } else {
            match shape {
                NotchShape::FloatingPill if h > STEALTH_H + 4.0 => 10.0,
                _ => 0.0,
            }
        };
        PillRect { x, y, w, h, r }
    }

    fn resolve_collapsed_mode(&self, snap: &IslandSnapshot, now_epoch_ms: i64) -> IslandMode {
        if snap.settings.enable_system_hud
            && snap.sysinfo.volume_changed_at_ms > 0
            && (now_epoch_ms - snap.sysinfo.volume_changed_at_ms) < VOLUME_TOAST_MS
        {
            return IslandMode::ToastVolume;
        }
        if snap.settings.enable_notifications {
            if let Some(toast) = &snap.active_toast {
                if now_epoch_ms < toast.expires_at_ms {
                    return IslandMode::ToastNotification;
                }
            }
        }
        if snap.settings.enable_media
            && snap.media.active
            && snap.media.status == MediaPlaybackStatus::Playing
        {
            match MediaDisplayMode::from_str(&snap.settings.media_display_mode) {
                MediaDisplayMode::AutoPeek => {
                    if now_epoch_ms < self.media_peek_until_ms {
                        return IslandMode::CompactMedia;
                    }
                    // After 3.5s peek, tuck smoothly into the 96x10 edge handle (0% tab obstruction!)
                }
                MediaDisplayMode::UltraCompact | MediaDisplayMode::FullCompact => {
                    return IslandMode::CompactMedia;
                }
            }
        }
        let idle_mode = IdleMode::from_str(&snap.settings.idle_mode);
        if idle_mode == IdleMode::AutoHide && !self.pomodoro.running {
            return IslandMode::Hidden;
        }
        if idle_mode == IdleMode::StealthBezel && !self.pomodoro.running {
            return IslandMode::Stealth;
        }
        IslandMode::Idle
    }

    fn resolve_target_mode(&self, snap: &IslandSnapshot, now_epoch_ms: i64) -> IslandMode {
        if snap.settings.auto_hide_fullscreen && snap.fullscreen_active {
            return IslandMode::Hidden;
        }
        if self.expanded {
            return IslandMode::Expanded;
        }
        self.resolve_collapsed_mode(snap, now_epoch_ms)
    }

    fn target_dimensions(&self, mode: IslandMode, snap: &IslandSnapshot) -> (f32, f32, f32, f32) {
        match mode {
            IslandMode::Hidden => (STEALTH_W, STEALTH_H, STEALTH_R, 0.0),
            IslandMode::Stealth => (STEALTH_W, STEALTH_H, STEALTH_R, 0.0),
            IslandMode::Idle => {
                if IdleMode::from_str(&snap.settings.idle_mode) == IdleMode::MinimalDot
                    && !self.pomodoro.running
                {
                    (MINIMAL_W, MINIMAL_H, MINIMAL_R, 0.0)
                } else {
                    (IDLE_W, IDLE_H, IDLE_R, 0.0)
                }
            }
            IslandMode::CompactMedia => {
                if MediaDisplayMode::from_str(&snap.settings.media_display_mode)
                    == MediaDisplayMode::UltraCompact
                {
                    (164.0, 30.0, 15.0, 0.0)
                } else {
                    (COMPACT_W, COMPACT_H, COMPACT_R, 0.0)
                }
            }
            IslandMode::ToastVolume => (TOAST_VOL_W, TOAST_VOL_H, TOAST_VOL_R, 0.0),
            IslandMode::ToastNotification => (TOAST_NOTIF_W, TOAST_NOTIF_H, TOAST_NOTIF_R, 0.0),
            IslandMode::Expanded => (EXPANDED_W, EXPANDED_H, EXPANDED_R, 1.0),
        }
    }

    fn tick_and_render(&mut self, force_render: bool) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.001, 0.033);
        self.last_frame = now;
        let epoch_ms = now_ms();

        // 1. Check hover dwell & leave retract timers
        let mut hover_pending = false;
        if let Some(entered) = self.hover_entered_at {
            if !self.expanded {
                if now.duration_since(entered).as_millis() >= HOVER_DWELL_MS {
                    self.expanded = true;
                    self.hover_entered_at = None;
                } else {
                    hover_pending = true;
                }
            } else {
                self.hover_entered_at = None;
            }
        }
        if let Some(left) = self.hover_left_at {
            if self.expanded && !self.dragging_volume {
                if now.duration_since(left).as_millis() >= LEAVE_RETRACT_MS {
                    self.expanded = false;
                    self.hover_left_at = None;
                } else {
                    hover_pending = true;
                }
            } else {
                self.hover_left_at = None;
            }
        }

        // 2. Pomodoro tick
        let pomo_running_before = self.pomodoro.running;
        if let Some(finished_phase) = self.pomodoro.tick(now) {
            if let Ok(mut guard) = self.shared.write() {
                let msg = match finished_phase {
                    crate::pomodoro::PomodoroPhase::Focus => {
                        "Focus session complete! Take a 5m break."
                    }
                    crate::pomodoro::PomodoroPhase::ShortBreak => {
                        "Break finished! Ready to focus."
                    }
                };
                guard.push_toast("Pomodoro", "Timer Complete", msg, [251, 113, 133], 4000);
            }
        }

        // 3. Fast fullscreen/game check (~450ms) & toast expiration
        let mut state_changed = self.dirty_frame;
        self.dirty_frame = false;
        if now.duration_since(self.last_fullscreen_check).as_millis() >= 450 {
            self.last_fullscreen_check = now;
            let fs = detect_fullscreen_app(self.hwnd);
            if let Ok(mut guard) = self.shared.write() {
                if guard.fullscreen_active != fs {
                    guard.fullscreen_active = fs;
                    guard.bump_revision();
                    state_changed = true;
                }
                if guard.expire_toast_if_needed(epoch_ms) {
                    state_changed = true;
                }
            }
        }

        // 4. Snapshot read
        let snap = match self.shared.read() {
            Ok(g) => g.clone(),
            Err(_) => return,
        };
        if snap.revision != self.last_revision {
            self.last_revision = snap.revision;
            state_changed = true;
        }

        // Trigger a clean 3.5s Auto-Peek whenever a new track starts or playback resumes
        let media_sig = format!(
            "{}|{}|{:?}",
            snap.media.title, snap.media.artist, snap.media.status
        );
        if media_sig != self.last_media_sig {
            self.last_media_sig = media_sig;
            if snap.media.active && snap.media.status == MediaPlaybackStatus::Playing {
                self.media_peek_until_ms = epoch_ms + 3_500;
                state_changed = true;
            }
        }

        let current_minute = (epoch_ms / 60_000) as u32;
        if current_minute != self.last_minute {
            self.last_minute = current_minute;
            state_changed = true;
        }

        // 5. Mode & unified silky spring step
        let collapsed_mode = self.resolve_collapsed_mode(&snap, epoch_ms);
        let mode = self.resolve_target_mode(&snap, epoch_ms);
        if mode == IslandMode::Hidden {
            if self.window_visible {
                unsafe {
                    ShowWindow(self.hwnd, SW_HIDE);
                }
                self.window_visible = false;
                self.expanded = false;
                self.hover_entered_at = None;
                self.hover_left_at = None;
                trim_working_set();
            }
            self.set_vsync_mode(false);
            return;
        } else if !self.window_visible {
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.window_visible = true;
            state_changed = true;
        }

        let (tw, th, tr, te) = self.target_dimensions(mode, &snap);
        // Skiper / LiquidComponents / iOS-tuned asymmetric elastic spring:
        // subtle organic bounce on expand (~4% settle), crisp zero-wobble snap on retract!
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

        let eq_active = (mode == IslandMode::CompactMedia || mode == IslandMode::Stealth)
            && snap.media.active
            && snap.media.status == MediaPlaybackStatus::Playing
            && !snap.adblock.spotify_ad_muted;
        if eq_active {
            self.eq_phase = (self.eq_phase + dt * 1.45) % 1000.0;
        }

        if animating || eq_active || self.expanded {
            self.anim_time = (self.anim_time + dt) % 10000.0;
        }

        // Smooth hover_glow & press_pulse micro-springs (DesignBookmark tactile polish)
        let target_glow = if self.hovered_action.is_some() { 1.0 } else { 0.0 };
        let glow_diff = target_glow - self.hover_glow;
        let mut micro_anim = false;
        if glow_diff.abs() > 0.01 {
            self.hover_glow += glow_diff * (dt * 14.0).min(1.0);
            micro_anim = true;
        } else {
            self.hover_glow = target_glow;
        }
        if self.press_pulse > 0.01 {
            self.press_pulse = (self.press_pulse - dt * 7.0).max(0.0);
            micro_anim = true;
        } else {
            self.press_pulse = 0.0;
        }

        let toast_active = matches!(mode, IslandMode::ToastVolume | IslandMode::ToastNotification);
        let need_vsync = animating
            || micro_anim
            || eq_active
            || hover_pending
            || self.dragging_volume
            || toast_active;
        self.set_vsync_mode(need_vsync);

        let need_render = force_render
            || state_changed
            || animating
            || micro_anim
            || eq_active
            || toast_active
            || pomo_running_before;
        if !need_render {
            return;
        }

        let pill = self.current_pill();
        self.hovered_action = self
            .hover_point
            .and_then(|(hx, hy)| hit_test(hx, hy, mode, self.active_tab, pill));

        let render_state = RenderState {
            snapshot: &snap,
            pomodoro: &self.pomodoro,
            mode,
            collapsed_mode,
            active_tab: self.active_tab,
            tab_slide_x: self.spring_tab_x.value,
            tab_slide_vel: self.spring_tab_x.velocity,
            pill,
            expand_t: self.spring_expand.value.clamp(0.0, 1.0),
            eq_phase: self.eq_phase,
            anim_time: self.anim_time,
            hover_glow: self.hover_glow,
            press_pulse: self.press_pulse,
            hovered_action: self.hovered_action,
        };

        let (rgba, dirty) = self.renderer.render(&render_state);
        rgba_premul_to_bgra_premul_rect(rgba, self.surface.pixels_mut(), WIN_W, dirty);
        self.present_layered();
    }

    fn present_layered(&self) {
        unsafe {
            let screen_dc = GetDC(null_mut());
            let pt_dst = POINT {
                x: self.win_x,
                y: self.win_y,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let size = SIZE {
                cx: WIN_W as i32,
                cy: WIN_H as i32,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                &pt_dst,
                &size,
                self.surface.mem_dc,
                &pt_src,
                0,
                &blend,
                ULW_ALPHA,
            );
            ReleaseDC(null_mut(), screen_dc);
        }
    }

    fn handle_mouse_move(&mut self, x: f32, y: f32) {
        if !self.tracking_mouse {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                TrackMouseEvent(&mut tme);
            }
            self.tracking_mouse = true;
        }

        self.hover_point = Some((x, y));
        let pill = self.current_pill();

        if self.dragging_volume && self.expanded && self.active_tab == IslandTab::SystemHud {
            let ox = pill.x + (pill.w - EXPANDED_W) * 0.5;
            let lx = x - ox;
            let frac = ((lx - 72.0) / 496.0).clamp(0.0, 1.0);
            let vol = (frac * 100.0).round() as u8;
            let _ = self.cmd_tx.send(IslandCommand::SetMasterVolume(vol));
            self.dirty_frame = true;
            self.set_vsync_mode(true);
            return;
        }

        // Hysteresis margin prevents hover flicker near edges during expand/retract;
        // in stealth bezel mode, also allow a generous 14px top-edge trigger strip!
        let inside = if self.expanded || self.hover_entered_at.is_some() {
            pill.contains_expanded(x, y, 6.0)
        } else if pill.h <= STEALTH_H + 4.0 {
            x >= pill.x - 16.0 && x <= pill.x + pill.w + 16.0 && y <= 16.0
        } else {
            pill.contains(x, y)
        };

        if inside {
            self.hover_left_at = None;
            if !self.expanded && self.hover_entered_at.is_none() {
                self.hover_entered_at = Some(Instant::now());
                self.set_vsync_mode(true);
            } else if self.expanded {
                // Only mark dirty if hovered_action actually changed (avoids redundant redraws!)
                let next_act = hit_test(x, y, IslandMode::Expanded, self.active_tab, pill);
                if next_act != self.hovered_action {
                    self.hovered_action = next_act;
                    self.dirty_frame = true;
                    if !self.vsync_active {
                        self.tick_and_render(true);
                    }
                }
            }
        } else if self.expanded && self.hover_left_at.is_none() {
            self.hover_entered_at = None;
            self.hover_left_at = Some(Instant::now());
            self.set_vsync_mode(true);
        } else {
            self.hover_entered_at = None;
        }
    }

    fn handle_mouse_leave(&mut self) {
        self.tracking_mouse = false;
        self.hover_point = None;
        self.hovered_action = None;
        self.hover_entered_at = None;
        if self.expanded && !self.dragging_volume {
            self.hover_left_at = Some(Instant::now());
            self.set_vsync_mode(true);
        }
    }

    fn handle_left_down(&mut self, x: f32, y: f32) {
        let snap = match self.shared.read() {
            Ok(g) => g.clone(),
            Err(_) => return,
        };
        let mode = self.resolve_target_mode(&snap, now_ms());
        let pill = self.current_pill();

        if let Some(action) = hit_test(x, y, mode, self.active_tab, pill) {
            self.press_pulse = 1.0;
            match action {
                HitAction::ToggleExpand => {
                    self.expanded = !self.expanded;
                    self.hover_entered_at = None;
                    self.hover_left_at = None;
                }
                HitAction::SelectTab(tab) => {
                    self.active_tab = tab;
                    if tab == IslandTab::Notifications {
                        if let Ok(mut g) = self.shared.write() {
                            g.mark_notifications_read();
                        }
                    }
                }
                HitAction::MediaPrev => {
                    let _ = self.cmd_tx.send(IslandCommand::MediaPrevious);
                }
                HitAction::MediaPlayPause => {
                    let _ = self.cmd_tx.send(IslandCommand::MediaPlayPause);
                }
                HitAction::MediaNext => {
                    let _ = self.cmd_tx.send(IslandCommand::MediaNext);
                }
                HitAction::ToggleAdShield => {
                    let next = !(snap.settings.enable_spotify_adblock
                        || snap.settings.enable_youtube_adblock);
                    let _ = self.cmd_tx.send(IslandCommand::ToggleSpotifyAdBlock(next));
                    let _ = self.cmd_tx.send(IslandCommand::ToggleYoutubeAdBlock(next));
                }
                HitAction::OpenMv3Extension => {
                    let _ = self.cmd_tx.send(IslandCommand::GenerateAdShieldExtension);
                    let ext_path = snap.adblock.extension_path.clone();
                    let _ = Command::new("explorer.exe").arg(ext_path).spawn();
                }
                HitAction::ToggleReplaceWinNotif => {
                    let _ = self.cmd_tx.send(IslandCommand::ToggleReplaceWinNotif);
                }
                HitAction::SendTestNotification => {
                    self.expanded = false;
                    self.hover_entered_at = None;
                    self.hover_left_at = None;
                    let _ = self.cmd_tx.send(IslandCommand::SendTestNotification);
                }
                HitAction::ClearNotifications => {
                    let _ = self.cmd_tx.send(IslandCommand::ClearNotifications);
                }
                HitAction::ToggleMute => {
                    let _ = self.cmd_tx.send(IslandCommand::ToggleMasterMute);
                }
                HitAction::SetVolume(v) => {
                    self.dragging_volume = true;
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                    let _ = self.cmd_tx.send(IslandCommand::SetMasterVolume(v));
                }
                HitAction::PomodoroToggle => {
                    self.pomodoro.toggle(Instant::now());
                }
                HitAction::PomodoroReset => {
                    self.pomodoro.reset();
                }
                HitAction::PomodoroSwitchPhase => {
                    self.pomodoro.switch_phase();
                }
                HitAction::QuickSnip => {
                    let _ = Command::new("explorer.exe").arg("ms-screenclip:").spawn();
                }
                HitAction::QuickClipboard => {
                    let _ = self.cmd_tx.send(IslandCommand::OpenClipboardHistory);
                }
                HitAction::QuickLockPc => {
                    let _ = self.cmd_tx.send(IslandCommand::LockWorkstation);
                }
                HitAction::QuickOpenWindhawk => {
                    let exe = r"C:\ProgramData\WindhawkRust\WindhawkRust.exe";
                    if std::path::Path::new(exe).exists() {
                        let _ = Command::new(exe).spawn();
                    } else {
                        let _ = Command::new("explorer.exe")
                            .arg(r"C:\ProgramData\WindhawkRust")
                            .spawn();
                    }
                }
                HitAction::DismissToast => {
                    let _ = self.cmd_tx.send(IslandCommand::DismissActiveToast);
                }
            }
            self.dirty_frame = true;
            self.set_vsync_mode(true);
            self.tick_and_render(true);
        }
    }

    fn handle_left_up(&mut self) {
        if self.dragging_volume {
            self.dragging_volume = false;
            unsafe {
                ReleaseCapture();
            }
        }
    }

    fn handle_right_up(&mut self) {
        if self.expanded {
            self.expanded = false;
            self.hover_left_at = None;
            self.dirty_frame = true;
            self.set_vsync_mode(true);
        } else if let Ok(guard) = self.shared.read() {
            if let Some(t) = &guard.active_toast {
                let _ = self.cmd_tx.send(IslandCommand::DismissNotification(t.id));
                self.dirty_frame = true;
            }
        }
    }

    fn handle_reload(&mut self) {
        let new_settings = load_settings_from_registry();
        let dock = DockPosition::from_str(&new_settings.dock_position);
        self.reposition(new_settings.offset_x, new_settings.offset_y, dock);
        // Apply synchronously into shared state BEFORE tick_and_render so the very first
        // frame immediately reflects the saved style/shape/idleMode with zero race!
        if let Ok(mut guard) = self.shared.write() {
            guard.settings = new_settings.clone();
            guard.bump_revision();
        }
        let _ = self.cmd_tx.send(IslandCommand::ReloadSettings(new_settings));
        self.dirty_frame = true;
        self.set_vsync_mode(true);
        self.tick_and_render(true);
    }
}

pub fn run_island_window(
    shared: SharedIslandState,
    cmd_tx: Sender<IslandCommand>,
    hwnd_tx: Sender<isize>,
) {
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let class_name = wide_null("WindhawkRustDynamicIsland");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);

        let (offset_x, offset_y, dock) = shared
            .read()
            .map(|s| {
                (
                    s.settings.offset_x,
                    s.settings.offset_y,
                    DockPosition::from_str(&s.settings.dock_position),
                )
            })
            .unwrap_or((0, 0, DockPosition::TopCenter));
        let (win_x, win_y) = IslandWindowState::compute_position(offset_x, offset_y, dock);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            class_name.as_ptr(),
            wide_null("Windhawk Rust Dynamic Island").as_ptr(),
            WS_POPUP,
            win_x,
            win_y,
            WIN_W as i32,
            WIN_H as i32,
            null_mut(),
            null_mut(),
            hinstance,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }

        let Some(surface) = DibSurface::new(WIN_W, WIN_H) else {
            DestroyWindow(hwnd);
            return;
        };

        let mut boxed = Box::new(IslandWindowState {
            hwnd,
            shared,
            cmd_tx,
            renderer: IslandRenderer::new(),
            surface,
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
            hover_point: None,
            hovered_action: None,
            tracking_mouse: false,
            hover_entered_at: None,
            hover_left_at: None,
            dragging_volume: false,
            dirty_frame: true,
            last_frame: Instant::now(),
            last_fullscreen_check: Instant::now(),
            last_revision: u64::MAX,
            last_minute: 0,
            vsync_active: false,
            high_res_timer_on: false,
            window_visible: false,
            trimmed_on_idle: false,
            win_x,
            win_y,
            last_media_sig: String::new(),
            media_peek_until_ms: 0,
        });

        boxed.tick_and_render(true);
        SetTimer(hwnd, TIMER_IDLE, IDLE_INTERVAL_MS, None);
        trim_working_set();

        let state_ptr = Box::into_raw(boxed);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        let _ = hwnd_tx.send(hwnd as isize);

        // Hybrid DWM VSync + 0% Idle CPU Message Loop:
        // - When animating: PeekMessageW drain + 1 frame render + DwmFlush() (exact 60/120/144/165Hz VSync!)
        // - When settled/idle: blocking GetMessageW (0.00% CPU!)
        let mut msg: MSG = std::mem::zeroed();
        'main_loop: loop {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut IslandWindowState;
            let vsync_on = !ptr.is_null() && (*ptr).vsync_active;

            if vsync_on {
                // Drain all pending Win32 messages without starving VSync rendering
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        break 'main_loop;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let ptr_now = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut IslandWindowState;
                if ptr_now.is_null() {
                    break 'main_loop;
                }
                let st = &mut *ptr_now;
                st.tick_and_render(false);

                if st.vsync_active {
                    // Lock 1:1 to Windows DWM VSync (zero WM_TIMER jitter!)
                    if DwmFlush() != 0 {
                        if !st.high_res_timer_on {
                            timeBeginPeriod(1);
                            st.high_res_timer_on = true;
                        }
                        std::thread::sleep(Duration::from_millis(8));
                    }
                }
            } else {
                // Idle: block in kernel until next message or 1s timer -> 0.00% CPU
                let res = GetMessageW(&mut msg, null_mut(), 0, 0);
                if res <= 0 {
                    break 'main_loop;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Clean up boxed state
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut IslandWindowState;
        if !ptr.is_null() {
            if (*ptr).high_res_timer_on {
                timeEndPeriod(1);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut IslandWindowState;
    if !ptr.is_null() {
        let state = &mut *ptr;
        match msg {
            WM_TIMER if wparam == TIMER_IDLE => {
                if !state.vsync_active {
                    state.tick_and_render(false);
                }
                return 0;
            }
            WM_MOUSEMOVE => {
                let x = (lparam & 0xFFFF) as i16 as f32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
                state.handle_mouse_move(x, y);
                return 0;
            }
            WM_MOUSELEAVE => {
                state.handle_mouse_leave();
                return 0;
            }
            WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as f32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
                state.handle_left_down(x, y);
                return 0;
            }
            WM_LBUTTONUP => {
                state.handle_left_up();
                return 0;
            }
            WM_RBUTTONUP => {
                state.handle_right_up();
                return 0;
            }
            WM_DISPLAYCHANGE => {
                let (ox, oy, dock) = state
                    .shared
                    .read()
                    .map(|s| {
                        (
                            s.settings.offset_x,
                            s.settings.offset_y,
                            DockPosition::from_str(&s.settings.dock_position),
                        )
                    })
                    .unwrap_or((0, 0, DockPosition::TopCenter));
                state.reposition(ox, oy, dock);
                state.tick_and_render(true);
                return 0;
            }
            WM_APP_RELOAD => {
                state.handle_reload();
                return 0;
            }
            WM_APP_STOP => {
                DestroyWindow(hwnd);
                return 0;
            }
            WM_DESTROY => {
                KillTimer(hwnd, TIMER_IDLE);
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
    } else if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn is_known_game_exe(exe_lower: &str) -> bool {
    if exe_lower.ends_with("-win64-shipping.exe")
        || exe_lower.ends_with("-win64-test.exe")
        || exe_lower.contains("unityplayer")
    {
        return true;
    }
    matches!(
        exe_lower,
        "league of legends.exe"
            | "valorant.exe"
            | "cs2.exe"
            | "csgo.exe"
            | "dota2.exe"
            | "genshinimpact.exe"
            | "yuanshen.exe"
            | "starrail.exe"
            | "zenlesszonezero.exe"
            | "tslgame.exe"
            | "robloxplayerbeta.exe"
            | "minecraft.windows.exe"
            | "overwatch.exe"
            | "r5apex.exe"
            | "eldenring.exe"
            | "cyberpunk2077.exe"
            | "gta5.exe"
            | "rdr2.exe"
            | "fc24.exe"
            | "fc25.exe"
            | "fc26.exe"
            | "narakabladepoint.exe"
            | "deadlock.exe"
            | "helldivers2.exe"
            | "bg3.exe"
            | "bg3_dx11.exe"
            | "destiny2.exe"
            | "warframe.x64.exe"
            | "rainbowsix.exe"
            | "cod.exe"
    )
}

fn foreground_exe_name_lower(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let name = full.rsplit('\\').next().unwrap_or(&full);
        Some(name.to_ascii_lowercase())
    }
}

fn detect_fullscreen_app(self_hwnd: HWND) -> bool {
    unsafe {
        let mut quns: i32 = 0;
        if SHQueryUserNotificationState(&mut quns) == 0
            && (quns == QUNS_RUNNING_D3D_FULL_SCREEN || quns == QUNS_PRESENTATION_MODE)
        {
            return true;
        }

        let fg = GetForegroundWindow();
        if fg.is_null() || fg == self_hwnd {
            return false;
        }

        let mut cls = [0u16; 64];
        let len = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32);
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "TaskListThumbnailWnd"
            ) {
                return false;
            }
        }

        // Fast-path for active games (TFT/LoL, Valorant, CS2, Genshin, Unreal/Unity games, etc.):
        // immediately hide even in borderless/windowed mode for 0% FPS drop & clean game HUD!
        if let Some(exe_lower) = foreground_exe_name_lower(fg) {
            if is_known_game_exe(&exe_lower) {
                return true;
            }
        }

        let mut win_rect: RECT = std::mem::zeroed();
        if GetWindowRect(fg, &mut win_rect) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        if hmon.is_null() {
            return false;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }

        let mr = mi.rcMonitor;
        let wr = mi.rcWork;
        let covers_monitor = win_rect.left <= mr.left + 2
            && win_rect.top <= mr.top + 2
            && win_rect.right >= mr.right - 2
            && win_rect.bottom >= mr.bottom - 2;
        if !covers_monitor {
            return false;
        }

        // Key distinction on Windows 11:
        // - Normal maximized work apps (Chrome, VS Code, Explorer) stop at `rcWork` (excluding taskbar).
        // - Borderless fullscreen games & fullscreen videos cover the ENTIRE `rcMonitor` (over taskbar)!
        let taskbar_visible = (wr.bottom < mr.bottom)
            || (wr.top > mr.top)
            || (wr.left > mr.left)
            || (wr.right < mr.right);
        if taskbar_visible {
            return true;
        }

        // Fallback when user has Windows Taskbar auto-hidden (`rcWork == rcMonitor`):
        // only treat as fullscreen if window is NOT a standard captioned maximized desktop app.
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        IsZoomed(fg) == 0 && (style & WS_CAPTION) != WS_CAPTION
    }
}

fn trim_working_set() {
    unsafe {
        let _ok: BOOL = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
