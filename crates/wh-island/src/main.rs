#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
mod adblock;
mod config;
#[cfg(target_os = "windows")]
mod media;
#[cfg(target_os = "windows")]
mod notifications;
mod pomodoro;
mod renderer;
mod state;
#[cfg(target_os = "windows")]
mod sysinfo_hud;
#[cfg(not(target_os = "windows"))]
mod unix_app;
#[cfg(target_os = "windows")]
mod window;

#[cfg(not(target_os = "windows"))]
fn main() {
    unix_app::run_unix_island();
}

#[cfg(target_os = "windows")]
use std::ffi::OsStr;
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
#[cfg(target_os = "windows")]
use std::ptr::null;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "windows")]
use std::sync::mpsc;
#[cfg(target_os = "windows")]
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::thread;
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HWND, WAIT_OBJECT_0,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_NOTIFY,
    KEY_WOW64_64KEY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, WaitForMultipleObjects, INFINITE,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_LWIN};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, SetProcessDPIAware};

#[cfg(target_os = "windows")]
use crate::adblock::AdBlockCommand;
#[cfg(target_os = "windows")]
use crate::media::MediaCommand;
#[cfg(target_os = "windows")]
use crate::state::{new_shared_state, IslandCommand};
#[cfg(target_os = "windows")]
use crate::sysinfo_hud::SysInfoCommand;

#[cfg(target_os = "windows")]
const INSTANCE_MUTEX: &str = r"Local\WindhawkRustIslandMutex";
#[cfg(target_os = "windows")]
const RELOAD_EVENT: &str = r"Local\WindhawkRustIslandReloadEvent";
#[cfg(target_os = "windows")]
const STOP_EVENT: &str = r"Local\WindhawkRustIslandStopEvent";

#[cfg(target_os = "windows")]
fn main() {
    if std::env::args().any(|a| a == "--bench-expand") {
        run_bench_expand();
        return;
    }

    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            let _ = SetProcessDPIAware();
        }
    }

    // Single-instance guard
    let mutex_name = wide_null(INSTANCE_MUTEX);
    let mutex_handle = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if mutex_handle.is_null() {
        return;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(mutex_handle);
        }
        return;
    }

    let settings = config::load_settings_from_registry();
    let shared = new_shared_state(settings);

    let (ui_cmd_tx, ui_cmd_rx) = mpsc::channel::<IslandCommand>();
    let (media_tx, media_rx) = mpsc::channel::<MediaCommand>();
    let (adblock_tx, adblock_rx) = mpsc::channel::<AdBlockCommand>();
    let (sysinfo_tx, sysinfo_rx) = mpsc::channel::<SysInfoCommand>();
    let stop_flag = Arc::new(AtomicBool::new(false));

    // Spawn backend workers
    media::spawn_media_worker(shared.clone(), media_rx);
    adblock::spawn_adblock_worker(shared.clone(), adblock_rx);
    sysinfo_hud::spawn_sysinfo_worker(shared.clone(), sysinfo_rx);
    notifications::spawn_notifications_worker(shared.clone(), stop_flag.clone());

    // Command router thread (UI -> backend workers)
    let router_state = shared.clone();
    let router_stop = stop_flag.clone();
    let router_media = media_tx.clone();
    let router_adblock = adblock_tx.clone();
    let router_sysinfo = sysinfo_tx.clone();
    thread::Builder::new()
        .name("island-cmd-router".into())
        .spawn(move || {
            while let Ok(cmd) = ui_cmd_rx.recv() {
                match cmd {
                    IslandCommand::MediaPlayPause => {
                        let _ = router_media.send(MediaCommand::PlayPause);
                    }
                    IslandCommand::MediaNext => {
                        let _ = router_media.send(MediaCommand::Next);
                    }
                    IslandCommand::MediaPrevious => {
                        let _ = router_media.send(MediaCommand::Previous);
                    }
                    IslandCommand::SetMasterVolume(v) => {
                        let _ = router_sysinfo.send(SysInfoCommand::SetMasterVolume(v));
                    }
                    IslandCommand::ToggleMasterMute => {
                        let _ = router_sysinfo.send(SysInfoCommand::ToggleMasterMute);
                    }
                    IslandCommand::ToggleSpotifyAdBlock(en) => {
                        let _ = router_adblock.send(AdBlockCommand::SetSpotifyEnabled(en));
                    }
                    IslandCommand::ToggleYoutubeAdBlock(en) => {
                        let _ = router_adblock.send(AdBlockCommand::SetYoutubeEnabled(en));
                    }
                    IslandCommand::ToggleHostsAdBlock(en) => {
                        let _ = router_adblock.send(AdBlockCommand::ApplyHostsShield(en));
                    }
                    IslandCommand::GenerateAdShieldExtension => {
                        let _ = router_adblock.send(AdBlockCommand::GenerateExtension);
                    }
                    IslandCommand::DismissNotification(id) => {
                        if let Ok(mut g) = router_state.write() {
                            g.dismiss_notification(id);
                        }
                    }
                    IslandCommand::DismissActiveToast => {
                        notifications::dismiss_active_toast(&router_state);
                    }
                    IslandCommand::ClearNotifications => {
                        notifications::clear_notifications(&router_state);
                    }
                    IslandCommand::ToggleReplaceWinNotif => {
                        notifications::toggle_replace_windows_notifications(&router_state);
                    }
                    IslandCommand::SendTestNotification => {
                        notifications::send_test_notification(&router_state);
                    }
                    IslandCommand::LockWorkstation => {
                        let _ = std::process::Command::new("rundll32.exe")
                            .args(["user32.dll,LockWorkStation"])
                            .spawn();
                    }
                    IslandCommand::OpenClipboardHistory => unsafe {
                        keybd_event(VK_LWIN as u8, 0, 0, 0);
                        keybd_event(b'V', 0, 0, 0);
                        keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
                        keybd_event(VK_LWIN as u8, 0, KEYEVENTF_KEYUP, 0);
                    },
                    IslandCommand::ReloadSettings(new_cfg) => {
                        let spotify = new_cfg.enable_spotify_adblock;
                        let youtube = new_cfg.enable_youtube_adblock;
                        if let Ok(mut g) = router_state.write() {
                            g.settings = new_cfg;
                            g.bump_revision();
                        }
                        let _ = router_adblock.send(AdBlockCommand::SetSpotifyEnabled(spotify));
                        let _ = router_adblock.send(AdBlockCommand::SetYoutubeEnabled(youtube));
                    }
                    IslandCommand::Shutdown => {
                        router_stop.store(true, Ordering::SeqCst);
                        let _ = router_media.send(MediaCommand::Shutdown);
                        let _ = router_adblock.send(AdBlockCommand::Shutdown);
                        let _ = router_sysinfo.send(SysInfoCommand::Shutdown);
                        break;
                    }
                }
            }
        })
        .ok();

    // Named event watcher thread (Reload / Stop from Windhawk mod DLL)
    let (hwnd_tx, hwnd_rx) = mpsc::channel::<isize>();
    let watcher_stop = stop_flag.clone();
    thread::Builder::new()
        .name("island-event-watcher".into())
        .spawn(move || {
            let Ok(hwnd_raw) = hwnd_rx.recv() else {
                return;
            };
            let hwnd = hwnd_raw as HWND;
            if hwnd.is_null() {
                return;
            }
            let reload_w = wide_null(RELOAD_EVENT);
            let stop_w = wide_null(STOP_EVENT);
            let mod_reg_path_w = wide_null(config::MOD_REG_PATH);
            unsafe {
                let reload_evt = CreateEventW(null(), 0, 0, reload_w.as_ptr());
                let stop_evt = CreateEventW(null(), 0, 0, stop_w.as_ptr());
                let reg_evt = CreateEventW(null(), 0, 0, null());
                if reload_evt.is_null() || stop_evt.is_null() {
                    if !reload_evt.is_null() {
                        CloseHandle(reload_evt);
                    }
                    if !stop_evt.is_null() {
                        CloseHandle(stop_evt);
                    }
                    if !reg_evt.is_null() {
                        CloseHandle(reg_evt);
                    }
                    return;
                }

                // Direct kernel-blocking RegNotifyChangeKeyValue on the mod subtree
                // (`local-dynamic-island` + `\Settings`): catches SettingsChangeTime & all
                // setting edits live in <40ms (0% idle CPU) even if \Settings is recreated!
                let mut reg_key: HKEY = std::ptr::null_mut();
                let mut reg_armed = false;
                if !reg_evt.is_null()
                    && RegOpenKeyExW(
                        HKEY_LOCAL_MACHINE,
                        mod_reg_path_w.as_ptr(),
                        0,
                        KEY_NOTIFY | KEY_WOW64_64KEY,
                        &mut reg_key,
                    ) == ERROR_SUCCESS
                {
                    reg_armed = RegNotifyChangeKeyValue(
                        reg_key,
                        1, // bWatchSubtree = TRUE
                        REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                        reg_evt,
                        1,
                    ) == ERROR_SUCCESS;
                }

                loop {
                    if watcher_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut handles = [reload_evt, stop_evt, reg_evt];
                    let count = if reg_armed { 3 } else { 2 };
                    let wait = WaitForMultipleObjects(count, handles.as_mut_ptr(), 0, INFINITE);
                    if wait == WAIT_OBJECT_0 {
                        PostMessageW(hwnd, window::WM_APP_RELOAD, 0, 0);
                    } else if wait == WAIT_OBJECT_0 + 1 {
                        PostMessageW(hwnd, window::WM_APP_STOP, 0, 0);
                        break;
                    } else if reg_armed && wait == WAIT_OBJECT_0 + 2 {
                        // Brief 40ms debounce so multi-value registry saves coalesce into one reload,
                        // then re-arm watcher BEFORE posting WM_APP_RELOAD!
                        thread::sleep(Duration::from_millis(40));
                        reg_armed = RegNotifyChangeKeyValue(
                            reg_key,
                            1, // bWatchSubtree = TRUE
                            REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME,
                            reg_evt,
                            1,
                        ) == ERROR_SUCCESS;
                        PostMessageW(hwnd, window::WM_APP_RELOAD, 0, 0);
                    } else {
                        break;
                    }
                }
                if !reg_key.is_null() {
                    RegCloseKey(reg_key);
                }
                if !reg_evt.is_null() {
                    CloseHandle(reg_evt);
                }
                CloseHandle(reload_evt);
                CloseHandle(stop_evt);
            }
        })
        .ok();

    // Run Win32 layered window message loop (blocks until WM_APP_STOP / WM_DESTROY)
    window::run_island_window(shared, ui_cmd_tx.clone(), hwnd_tx);

    // Graceful shutdown so adblock unmutes Spotify if muted
    stop_flag.store(true, Ordering::SeqCst);
    let _ = ui_cmd_tx.send(IslandCommand::Shutdown);
    let _ = media_tx.send(MediaCommand::Shutdown);
    let _ = adblock_tx.send(AdBlockCommand::Shutdown);
    let _ = sysinfo_tx.send(SysInfoCommand::Shutdown);
    thread::sleep(Duration::from_millis(120));

    unsafe {
        if !mutex_handle.is_null() {
            CloseHandle(mutex_handle);
        }
    }
}

#[cfg(target_os = "windows")]
fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

#[cfg(target_os = "windows")]
fn run_bench_expand() {
    use crate::pomodoro::PomodoroTimer;
    use crate::renderer::{
        rgba_premul_to_bgra_premul_rect, IslandMode, IslandRenderer, IslandTab, PillRect,
        RenderState, Spring, EXPANDED_H, EXPANDED_R, EXPANDED_W, IDLE_H, IDLE_R, IDLE_W,
        SHADOW_PAD, WIN_H, WIN_W,
    };
    use crate::state::{IslandSnapshot, MediaPlaybackStatus};

    let mut renderer = IslandRenderer::new();
    let mut bgra = vec![0u8; (WIN_W as usize) * (WIN_H as usize) * 4];
    let pomodoro = PomodoroTimer::default();

    let mut snap = IslandSnapshot::default();
    snap.media.active = true;
    snap.media.title = "Idol — YOASOBI (Starlight Sakura Mix)".to_string();
    snap.media.artist = "YOASOBI • Oshi no Ko".to_string();
    snap.media.source_app = "Spotify.exe".to_string();
    snap.media.status = MediaPlaybackStatus::Playing;
    snap.media.position_secs = 74.0;
    snap.media.duration_secs = 213.0;
    snap.sysinfo.battery_percent = Some(96);
    snap.sysinfo.is_charging = true;
    snap.sysinfo.volume_percent = 72;
    snap.sysinfo.cpu_percent = 18.0;
    snap.sysinfo.ram_percent = 46.0;
    snap.sysinfo.ram_used_gb = 7.4;
    snap.sysinfo.ram_total_gb = 16.0;
    snap.sysinfo.cpu_history = vec![12.0, 18.0, 24.0, 15.0, 22.0, 30.0, 19.0, 16.0];
    snap.adblock.ads_blocked_count = 14;

    let mut sw = Spring::new(IDLE_W);
    let mut sh = Spring::new(IDLE_H);
    let mut sr = Spring::new(IDLE_R);
    let mut se = Spring::new(0.0);
    let dt = 1.0 / 120.0;

    // Warm up 2 frames to populate glyph cache (realistic steady-state after first open)
    for _ in 0..2 {
        let pill = PillRect {
            x: (WIN_W as f32 - EXPANDED_W) * 0.5,
            y: SHADOW_PAD,
            w: EXPANDED_W,
            h: EXPANDED_H,
            r: EXPANDED_R,
        };
        let rs = RenderState {
            snapshot: &snap,
            pomodoro: &pomodoro,
            mode: IslandMode::Expanded,
            collapsed_mode: IslandMode::Idle,
            active_tab: IslandTab::MediaAdShield,
            tab_slide_x: IslandTab::MediaAdShield.target_x(),
            tab_slide_vel: 0.0,
            pill,
            expand_t: 1.0,
            eq_phase: 0.0,
            anim_time: 0.0,
            hover_glow: 0.0,
            press_pulse: 0.0,
            hovered_action: None,
        };
        let (rgba, dirty) = renderer.render(&rs);
        rgba_premul_to_bgra_premul_rect(rgba, &mut bgra, WIN_W, dirty);
    }

    let mut times_ms = Vec::with_capacity(120);
    for frame in 0..120 {
        let expanding = frame < 60;
        let (tw, th, tr, te, stiff, damp) = if expanding {
            (EXPANDED_W, EXPANDED_H, EXPANDED_R, 1.0, 320.0, 30.0)
        } else {
            (IDLE_W, IDLE_H, IDLE_R, 0.0, 420.0, 39.0)
        };
        sw.step(tw, stiff, damp, dt);
        sh.step(th, stiff, damp, dt);
        sr.step(tr, stiff, damp, dt);
        se.step_with_epsilon(te, stiff, damp, dt, 0.0005, 0.002);

        let w = sw.value.clamp(16.0, EXPANDED_W + 14.0);
        let h = sh.value.clamp(16.0, EXPANDED_H + 10.0);
        let r = sr.value.clamp(8.0, 34.0);
        let pill = PillRect {
            x: (WIN_W as f32 - w) * 0.5,
            y: SHADOW_PAD,
            w,
            h,
            r,
        };
        let rs = RenderState {
            snapshot: &snap,
            pomodoro: &pomodoro,
            mode: if expanding {
                IslandMode::Expanded
            } else {
                IslandMode::Idle
            },
            collapsed_mode: IslandMode::Idle,
            active_tab: IslandTab::MediaAdShield,
            tab_slide_x: IslandTab::MediaAdShield.target_x(),
            tab_slide_vel: 0.0,
            pill,
            expand_t: se.value.clamp(0.0, 1.0),
            eq_phase: frame as f32 * 0.05,
            anim_time: frame as f32 * dt,
            hover_glow: 0.0,
            press_pulse: 0.0,
            hovered_action: None,
        };

        let t0 = Instant::now();
        let (rgba, dirty) = renderer.render(&rs);
        rgba_premul_to_bgra_premul_rect(rgba, &mut bgra, WIN_W, dirty);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        times_ms.push(elapsed_ms);
    }

    times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg_ms = times_ms.iter().sum::<f64>() / times_ms.len() as f64;
    let p95_ms = times_ms[(times_ms.len() as f64 * 0.95) as usize];
    let p99_ms = times_ms[(times_ms.len() as f64 * 0.99) as usize];
    let max_fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

    println!(
        "BENCH_EXPAND frames={} avg_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_fps={:.1}",
        times_ms.len(),
        avg_ms,
        p95_ms,
        p99_ms,
        max_fps
    );
}
