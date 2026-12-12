use crate::events::{
    is_engine_paused, set_engine_paused, signal_eject_all, signal_reload_all, to_wide_null,
};
use crate::injector::{bump_all_mods_reload_timestamp, load_engine_rules, write_registry_dword};
use crate::service::query_service_status;
use crate::state::{read_daemon_state, trim_process_working_set, StandalonePaths};
use anyhow::{bail, Result};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, LoadIconW, LoadImageW,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
    SetTimer, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HICON, IDI_APPLICATION,
    IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE, LR_SHARED, MF_CHECKED, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_TIMER,
    WM_USER, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

const WM_TRAYICON: u32 = WM_USER + 42;
const TRAY_ICON_ID: u32 = 1;
const TIMER_REFRESH_ID: usize = 1;
const CREATE_NO_WINDOW: u32 = 0x08000000;

const CMD_OPEN_UI: usize = 1001;
const CMD_STATUS_HEADER: usize = 1002;
const CMD_TOGGLE_PAUSE: usize = 1003;
const CMD_RELOAD_MODS: usize = 1004;
const CMD_TOGGLE_SAFE_MODE: usize = 1005;
const CMD_RESTART_EXPLORER: usize = 1006;
const CMD_EXIT: usize = 1007;

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static TRAY_ICON_HANDLE: AtomicUsize = AtomicUsize::new(0);
static LAST_TOOLTIP: OnceLock<Mutex<String>> = OnceLock::new();
static TIMER_TICKS: AtomicU32 = AtomicU32::new(0);

fn current_tray_icon() -> HICON {
    TRAY_ICON_HANDLE.load(Ordering::Relaxed) as HICON
}

/// Locate the Windhawk Rust GUI binary (`WindhawkRust.exe` or `winhawk-rust.exe`).
pub fn find_ui_executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            candidates.push(dir.join("WindhawkRust.exe"));
            candidates.push(dir.join("winhawk-rust.exe"));
        }
    }

    if let Ok(profile) = std::env::var("USERPROFILE") {
        let desktop = PathBuf::from(profile).join("Desktop");
        candidates.push(desktop.join("WindhawkRust.exe"));
        candidates.push(desktop.join("winhawk-rust.exe"));
    }

    let appdata = StandalonePaths::discover().app_data_dir;
    candidates.push(appdata.join("WindhawkRust.exe"));
    candidates.push(appdata.join("winhawk-rust.exe"));

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target").join("release").join("winhawk-rust.exe"));
        candidates.push(cwd.join("target").join("debug").join("winhawk-rust.exe"));
    }

    candidates.into_iter().find(|p| p.exists())
}

fn launch_ui() {
    if let Some(exe) = find_ui_executable() {
        let _ = Command::new(&exe).spawn();
    }
}

fn restart_explorer() {
    let _ = Command::new("taskkill.exe")
        .args(["/F", "/IM", "explorer.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    std::thread::sleep(Duration::from_millis(400));
    let _ = Command::new("explorer.exe").spawn();
}

fn current_engine_summary(paths: &StandalonePaths) -> (String, bool, bool) {
    let (svc_status, svc_running) = query_service_status();
    let state = read_daemon_state(&paths.state_file_path);
    let paused = is_engine_paused()
        || state
            .as_ref()
            .is_some_and(|s| s.paused || s.status.eq_ignore_ascii_case("paused"));
    let rules = load_engine_rules(&paths.registry_root);
    let safe_mode = rules.safe_mode || state.as_ref().is_some_and(|s| s.safe_mode);
    let injected_count = state
        .as_ref()
        .map(|s| s.injected_processes.len())
        .unwrap_or(0);

    let daemon_alive = state
        .as_ref()
        .is_some_and(|s| s.daemon_pid > 0 && !s.status.eq_ignore_ascii_case("stopped"));

    let label = if safe_mode {
        "Safe Mode (Mods Disabled)".to_string()
    } else if paused {
        "Paused".to_string()
    } else if svc_running || daemon_alive {
        if injected_count > 0 {
            format!("Running ({injected_count} procs)")
        } else {
            "Running".to_string()
        }
    } else {
        svc_status
    };

    (label, paused, safe_mode)
}

fn load_tray_icon(hinstance: HINSTANCE) -> HICON {
    unsafe {
        // 1. Load embedded resource ID 1 (compiled from assets/app.rc -> assets/icon.ico).
        let res_icon = LoadImageW(
            hinstance,
            1usize as *const u16,
            IMAGE_ICON,
            16,
            16,
            LR_SHARED,
        );
        if !res_icon.is_null() {
            return res_icon as HICON;
        }

        // 2. Fallback: load icon.ico from disk next to exe or assets/.
        let mut disk_candidates = Vec::new();
        if let Ok(cur) = std::env::current_exe() {
            if let Some(dir) = cur.parent() {
                disk_candidates.push(dir.join("icon.ico"));
                disk_candidates.push(dir.join("assets").join("icon.ico"));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            disk_candidates.push(cwd.join("assets").join("icon.ico"));
        }
        for path in disk_candidates {
            if path.exists() {
                let w = to_wide_null(&path.to_string_lossy());
                let icon = LoadImageW(
                    null_mut(),
                    w.as_ptr(),
                    IMAGE_ICON,
                    16,
                    16,
                    LR_LOADFROMFILE | LR_DEFAULTSIZE,
                );
                if !icon.is_null() {
                    return icon as HICON;
                }
            }
        }

        // 3. Final fallback: standard Win32 application icon.
        LoadIconW(null_mut(), IDI_APPLICATION)
    }
}

fn fill_wide_buf(dest: &mut [u16], text: &str) {
    dest.fill(0);
    let max_len = dest.len().saturating_sub(1);
    for (dst, src) in dest.iter_mut().take(max_len).zip(text.encode_utf16()) {
        *dst = src;
    }
}

unsafe fn add_or_update_tray_icon(hwnd: HWND, icon: HICON, modify: bool) {
    let paths = StandalonePaths::discover();
    let (status_label, _, _) = current_engine_summary(&paths);
    let tip = format!("Windhawk Rust — {status_label}");

    // Avoid redundant Shell_NotifyIconW IPC when modifying with an unchanged tooltip.
    let cache = LAST_TOOLTIP.get_or_init(|| Mutex::new(String::new()));
    if modify {
        if let Ok(guard) = cache.lock() {
            if *guard == tip {
                return;
            }
        }
    }
    if let Ok(mut guard) = cache.lock() {
        *guard = tip.clone();
    }

    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = icon;
    fill_wide_buf(&mut nid.szTip, &tip);

    Shell_NotifyIconW(if modify { NIM_MODIFY } else { NIM_ADD }, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_context_menu(hwnd: HWND) {
    let paths = StandalonePaths::discover();
    let (status_label, paused, safe_mode) = current_engine_summary(&paths);

    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }

    let append = |flags: u32, id: usize, text: &str| {
        let w = to_wide_null(text);
        AppendMenuW(hmenu, flags, id, w.as_ptr());
    };

    append(
        MF_STRING | MF_GRAYED,
        CMD_STATUS_HEADER,
        &format!("Engine Status: {status_label}"),
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    append(MF_STRING, CMD_OPEN_UI, "Open Windhawk Rust UI");
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    append(
        MF_STRING,
        CMD_TOGGLE_PAUSE,
        if paused {
            "Resume Engine"
        } else {
            "Pause Engine"
        },
    );
    append(MF_STRING, CMD_RELOAD_MODS, "Reload All Mods");
    append(
        MF_STRING | if safe_mode { MF_CHECKED } else { MF_UNCHECKED },
        CMD_TOGGLE_SAFE_MODE,
        "Safe Mode",
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    append(MF_STRING, CMD_RESTART_EXPLORER, "Restart Explorer");
    AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
    append(MF_STRING, CMD_EXIT, "Exit");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);

    let selected = TrackPopupMenu(
        hmenu,
        TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_NONOTIFY | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;

    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(hmenu);

    match selected {
        CMD_OPEN_UI => launch_ui(),
        CMD_TOGGLE_PAUSE => {
            let _ = set_engine_paused(!paused);
            add_or_update_tray_icon(hwnd, current_tray_icon(), true);
        }
        CMD_RELOAD_MODS => {
            let _ = bump_all_mods_reload_timestamp(&paths.registry_root);
            let _ = signal_reload_all();
            add_or_update_tray_icon(hwnd, current_tray_icon(), true);
        }
        CMD_TOGGLE_SAFE_MODE => {
            let new_safe = !safe_mode;
            let _ = write_registry_dword(
                &paths.registry_root,
                "Settings",
                "SafeMode",
                if new_safe { 1 } else { 0 },
            );
            if new_safe {
                let _ = signal_eject_all(Duration::from_millis(600));
            } else {
                let _ = signal_reload_all();
            }
            add_or_update_tray_icon(hwnd, current_tray_icon(), true);
        }
        CMD_RESTART_EXPLORER => {
            std::thread::spawn(restart_explorer);
        }
        CMD_EXIT => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if taskbar_msg != 0 && msg == taskbar_msg {
        add_or_update_tray_icon(hwnd, current_tray_icon(), false);
        return 0;
    }

    match msg {
        WM_TRAYICON => {
            let ev = (lparam as u32) & 0xFFFF;
            match ev {
                WM_LBUTTONDBLCLK => launch_ui(),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_context_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_REFRESH_ID {
                add_or_update_tray_icon(hwnd, current_tray_icon(), true);
                let ticks = TIMER_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
                // Gentle periodic working-set trim (~every 60s) when idle.
                if ticks % 6 == 0 {
                    trim_process_working_set();
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_REFRESH_ID);
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Run the native Win32 system tray icon message loop (`--tray`).
pub fn run_tray() -> Result<()> {
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let class_name = to_wide_null("WindhawkRustTrayWindowClass");
        let window_title = to_wide_null("Windhawk Rust Tray");

        TASKBAR_CREATED_MSG.store(
            RegisterWindowMessageW(to_wide_null("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tray_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: null_mut(),
        };

        if RegisterClassExW(&wc) == 0 {
            let err = GetLastError();
            bail!("RegisterClassExW failed with Win32 error {err}");
        }

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            let err = GetLastError();
            bail!("CreateWindowExW failed with Win32 error {err}");
        }

        let icon = load_tray_icon(hinstance);
        TRAY_ICON_HANDLE.store(icon as usize, Ordering::Relaxed);
        add_or_update_tray_icon(hwnd, icon, false);
        // Refresh tooltip gently every 10s (and skip NIM_MODIFY when unchanged).
        SetTimer(hwnd, TIMER_REFRESH_ID, 10_000, None);
        // Trim startup working-set RAM immediately after tray initialization.
        trim_process_working_set();

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !icon.is_null() {
            DestroyIcon(icon);
            TRAY_ICON_HANDLE.store(0, Ordering::Relaxed);
        }
        Ok(())
    }
}
