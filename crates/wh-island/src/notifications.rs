use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime};

use windows::core::{PWSTR, VARIANT};
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ControlTypePropertyId,
    UIA_TextControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, SetWindowPos, ShowWindow, ShowWindowAsync,
    GWL_EXSTYLE, GWL_STYLE, HWND_BOTTOM, SM_CXSCREEN, SM_CYSCREEN, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_NOSIZE, SW_HIDE, WS_CAPTION, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::state::{now_ms, SharedIslandState};

const ENGINE_LOG_PATH: &str = r"C:\ProgramData\WindhawkRust\Logs\engine.log";
const ORIGIN_SYNC_PATH: &str = r"C:\ProgramData\WindhawkRust\origin_sync.json";
const DEDUP_WINDOW_MS: i64 = 4_000;
const TOAST_TTL_MS: i64 = 5_000;

/// Deduplicates notifications by normalized `(app, title, body)` within a 4-second window.
#[derive(Debug, Default)]
pub struct NotificationDeduplicator {
    recent: HashMap<(String, String, String), i64>,
}

impl NotificationDeduplicator {
    pub fn new() -> Self {
        Self {
            recent: HashMap::new(),
        }
    }

    pub fn should_accept(&mut self, app: &str, title: &str, body: &str, current_ms: i64) -> bool {
        self.recent
            .retain(|_, ts| current_ms.saturating_sub(*ts) < DEDUP_WINDOW_MS);

        let key = (
            app.trim().to_ascii_lowercase(),
            title.trim().to_ascii_lowercase(),
            body.trim().to_ascii_lowercase(),
        );
        if key.1.is_empty() && key.2.is_empty() {
            return false;
        }
        if let Some(&prev) = self.recent.get(&key) {
            if current_ms.saturating_sub(prev) < DEDUP_WINDOW_MS {
                return false;
            }
        }
        self.recent.insert(key, current_ms);
        true
    }
}

/// Public command helpers for UI / command router integration.
#[allow(dead_code)]
pub fn send_test_notification(state: &SharedIslandState) {
    if let Ok(mut snap) = state.write() {
        snap.push_test_notification();
    }
}

#[allow(dead_code)]
pub fn clear_notifications(state: &SharedIslandState) {
    if let Ok(mut snap) = state.write() {
        snap.clear_notifications();
    }
}

#[allow(dead_code)]
pub fn dismiss_active_toast(state: &SharedIslandState) {
    if let Ok(mut snap) = state.write() {
        snap.dismiss_active_toast();
    }
}

#[allow(dead_code)]
pub fn toggle_replace_windows_notifications(state: &SharedIslandState) -> bool {
    if let Ok(mut snap) = state.write() {
        snap.settings.replace_windows_notifications = !snap.settings.replace_windows_notifications;
        let now_on = snap.settings.replace_windows_notifications;
        snap.bump_revision();
        return now_on;
    }
    true
}

/// Spawns the background notifications listener & Windows toast replacement thread.
/// Captures live Windows toast popups from `ShellExperienceHost.exe` via UIA (and optionally hides
/// them with `SW_HIDE` when `replace_windows_notifications` is enabled), plus WinRT
/// `UserNotificationListener`, `engine.log`, and `origin_sync.json`.
pub fn spawn_notifications_worker(
    state: SharedIslandState,
    stop_flag: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("island-notifications".to_string())
        .spawn(move || {
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            run_notifications_loop(&state, &stop_flag);
            if com_ok {
                unsafe {
                    CoUninitialize();
                }
            }
        })
        .expect("failed to spawn island-notifications thread")
}

fn run_notifications_loop(state: &SharedIslandState, stop_flag: &Arc<AtomicBool>) {
    let listener = UserNotificationListener::Current().ok();
    let uia: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };

    let mut seen_ids: HashSet<u32> = HashSet::new();
    let mut seeded_existing = false;
    let mut dedup = NotificationDeduplicator::new();

    // Seed seen_wal_hashes from existing wpndatabase.db + wpndatabase.db-wal so SQLite page rewrites
    // or WAL checkpoints NEVER replay old/historical notifications as phantom alerts!
    let wpn_wal_path = wpn_database_wal_path();
    let mut wpn_wal_offset: u64 = wpn_wal_path
        .as_deref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let mut seen_wal_hashes: HashSet<u64> = seed_existing_wpn_hashes();
    let mut last_origin_mtime: Option<SystemTime> = fs::metadata(ORIGIN_SYNC_PATH)
        .and_then(|m| m.modified())
        .ok();
    let mut last_origin_event_sig: String = read_latest_origin_update_event().unwrap_or_default();

    let mut tick: u32 = 0;

    while !stop_flag.load(Ordering::Relaxed) {
        let (enabled, replace_win_toasts) = state
            .read()
            .map(|s| {
                (
                    s.settings.enable_notifications,
                    s.settings.replace_windows_notifications,
                )
            })
            .unwrap_or((true, true));

        if enabled {
            // Ultra-fast 80ms poll: capture & immediately suppress native Windows + app bottom-right
            // toast popups BEFORE their slide-in animation becomes visible!
            if let Some(ref uia_client) = uia {
                poll_shell_toast_windows(state, uia_client, replace_win_toasts, &mut dedup);
            }

            // Fast ~240ms poll: tail Windows WPN SQLite WAL (`wpndatabase.db-wal`) with persistent
            // content-hash deduplication so ONLY genuinely brand-new Windows notifications fire!
            if tick % 3 == 0 {
                if let Some(ref wal_p) = wpn_wal_path {
                    let got_new = poll_wpn_wal_notifications(
                        state,
                        wal_p,
                        &mut wpn_wal_offset,
                        &mut seen_wal_hashes,
                        &mut dedup,
                    );
                    if got_new && replace_win_toasts {
                        if let Some(ref uia_client) = uia {
                            poll_shell_toast_windows(state, uia_client, true, &mut dedup);
                        }
                    }
                }
            }

            // Slower ~1.2s poll: WinRT UserNotificationListener + actual Origin mod updates.
            if tick % 15 == 0 {
                if let Some(ref l) = listener {
                    poll_winrt_notifications(state, l, &mut seen_ids, &mut seeded_existing, &mut dedup);
                }
                poll_origin_sync(
                    state,
                    &mut last_origin_mtime,
                    &mut last_origin_event_sig,
                    &mut dedup,
                );
            }
        }

        tick = tick.wrapping_add(1);
        thread::sleep(Duration::from_millis(80));
    }
}

fn semantic_notification_accent(app: &str, title: &str, body: &str) -> [u8; 3] {
    let hay = format!("{} {} {}", app, title, body).to_ascii_lowercase();
    if hay.contains("energy saver")
        || hay.contains("low battery")
        || hay.contains("tiết kiệm pin")
        || hay.contains("warning")
        || hay.contains("cảnh báo")
    {
        [245, 158, 11] // Warm Amber
    } else if hay.contains("charging")
        || hay.contains("đang sạc")
        || hay.contains("power")
        || hay.contains("battery")
        || hay.contains("adshield")
    {
        [52, 211, 153] // Crisp Emerald
    } else if hay.contains("error") || hay.contains("failed") || hay.contains("threat") {
        [251, 113, 133] // Rose Red
    } else if hay.contains("spotify") || hay.contains("youtube") || hay.contains("music") {
        [168, 85, 247] // Vibrant Violet
    } else {
        [56, 189, 248] // Clean Apple Sky Blue
    }
}

fn suppress_native_toast_hwnd(hwnd: HWND) {
    unsafe {
        // Move completely off-screen + hide + async hide so Windows 11 ShellExperienceHost
        // cannot flash or re-show the bottom-right toast popup!
        let _ = SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            -32000,
            -32000,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW,
        );
        let _ = ShowWindowAsync(hwnd, SW_HIDE);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// Scans visible top-level windows for Windows 10/11 `ShellExperienceHost.exe` / `ShellHost.exe`
/// toast popups (`Windows.UI.Core.CoreWindow` titled "New notification" / "Thông báo mới"),
/// extracts text via UIA, pushes into `IslandSnapshot`, and immediately suppresses the native popup.
fn poll_shell_toast_windows(
    state: &SharedIslandState,
    uia: &IUIAutomation,
    replace_win_toasts: bool,
    dedup: &mut NotificationDeduplicator,
) {
    let toast_hwnds = find_visible_windows_toast_hwnds();
    for hwnd in toast_hwnds {
        if let Some((app, title, body)) = extract_uia_toast_text(uia, hwnd) {
            if dedup.should_accept(&app, &title, &body, now_ms()) {
                let accent = semantic_notification_accent(&app, &title, &body);
                if let Ok(mut snap) = state.write() {
                    snap.push_notification(
                        app,
                        if title.is_empty() {
                            "New Notification".to_string()
                        } else {
                            title
                        },
                        body,
                        accent,
                        TOAST_TTL_MS,
                    );
                }
            }
        }
        // Always suppress the native popup window when replacement is enabled (even if UIA
        // already captured it on an earlier tick or is still inflating its visual tree).
        if replace_win_toasts {
            suppress_native_toast_hwnd(hwnd);
        }
    }
}

fn is_custom_toast_app_exe(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "zalo.exe"
            | "telegram.exe"
            | "discord.exe"
            | "slack.exe"
            | "ms-teams.exe"
            | "teams.exe"
            | "chrome.exe"
            | "msedge.exe"
            | "brave.exe"
            | "opera.exe"
            | "vivaldi.exe"
            | "firefox.exe"
            | "steamwebhelper.exe"
    )
}

fn find_visible_windows_toast_hwnds() -> Vec<HWND> {
    struct EnumCtx {
        found: Vec<HWND>,
        scr_w: i32,
        scr_h: i32,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }

        let ctx = &mut *(lparam.0 as *mut EnumCtx);

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 180 || h < 45 || w > 580 || h > 420 {
            return BOOL(1);
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let Some(exe) = query_process_exe_name(pid) else {
            return BOOL(1);
        };
        let exe_lower = exe.to_ascii_lowercase();

        let near_bottom_right =
            rect.right >= ctx.scr_w - 80 && rect.bottom >= ctx.scr_h - 180 && rect.top >= ctx.scr_h / 2;

        // 1. Native Windows 10/11 ShellExperienceHost / ShellHost toast popups (any language/title)
        if exe_lower == "shellexperiencehost.exe" || exe_lower == "shellhost.exe" {
            let mut class_buf = [0u16; 64];
            let class_len = GetClassNameW(hwnd, &mut class_buf);
            if class_len <= 0 {
                return BOOL(1);
            }
            let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if class_name != "Windows.UI.Core.CoreWindow" {
                return BOOL(1);
            }

            let mut title_buf = [0u16; 128];
            let title_len = GetWindowTextW(hwnd, &mut title_buf);
            let title_lower = if title_len > 0 {
                String::from_utf16_lossy(&title_buf[..title_len as usize])
                    .trim()
                    .to_ascii_lowercase()
            } else {
                String::new()
            };
            let is_toast_title = title_lower.contains("new notification")
                || title_lower.contains("thông báo mới")
                || title_lower == "notification"
                || title_lower == "windows notification";
            // Exclude Start Menu / Action Center / Quick Settings / Calendar (all > 420px tall or named)
            let is_shell_flyout = title_lower.contains("start")
                || title_lower.contains("quick settings")
                || title_lower.contains("notification center")
                || title_lower.contains("control center")
                || title_lower.contains("search");

            if is_toast_title || (near_bottom_right && !is_shell_flyout && h <= 360) {
                ctx.found.push(hwnd);
            }
            return BOOL(1);
        }

        // 2. Custom bottom-right notification popups from desktop apps (Zalo, Chrome, Edge, Discord, Telegram, etc.)
        if near_bottom_right && h <= 240 && w <= 480 && is_custom_toast_app_exe(&exe_lower) {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let is_borderless_popup = (style & WS_CAPTION.0) != WS_CAPTION.0;
            let is_floating =
                (ex_style & WS_EX_TOPMOST.0) != 0 || (ex_style & WS_EX_TOOLWINDOW.0) != 0;
            if is_borderless_popup && is_floating {
                ctx.found.push(hwnd);
            }
        }

        BOOL(1)
    }

    let mut ctx = EnumCtx {
        found: Vec::new(),
        scr_w: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1280),
        scr_h: unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(720),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    ctx.found
}

fn query_process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Some(full.rsplit('\\').next().unwrap_or(&full).to_string())
    }
}

fn extract_uia_toast_text(uia: &IUIAutomation, hwnd: HWND) -> Option<(String, String, String)> {
    unsafe {
        let root = uia.ElementFromHandle(hwnd).ok()?;
        let text_variant = VARIANT::from(UIA_TextControlTypeId.0);
        let cond = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &text_variant)
            .ok()?;
        let elements = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let count = elements.Length().unwrap_or(0).min(24);
        let mut lines: Vec<String> = Vec::new();

        for i in 0..count {
            let Ok(el) = elements.GetElement(i) else {
                continue;
            };
            let Ok(name_bstr) = el.CurrentName() else {
                continue;
            };
            let s = name_bstr.to_string().trim().to_string();
            if s.is_empty() || is_toast_chrome_text(&s) {
                continue;
            }
            if lines.last().map(|prev| prev == &s).unwrap_or(false) {
                continue;
            }
            lines.push(s);
        }

        match lines.len() {
            0 => None,
            1 => Some(("Windows".to_string(), lines[0].clone(), String::new())),
            2 => Some(("Windows".to_string(), lines[0].clone(), lines[1].clone())),
            _ => Some((
                lines[0].clone(),
                lines[1].clone(),
                lines[2..].join(" · "),
            )),
        }
    }
}

fn is_toast_chrome_text(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "close"
            | "dismiss"
            | "settings"
            | "new notification"
            | "thông báo mới"
            | "đóng"
            | "bỏ qua"
            | "cài đặt"
    )
}

fn wpn_database_wal_path() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(
        std::path::PathBuf::from(local)
            .join("Microsoft")
            .join("Windows")
            .join("Notifications")
            .join("wpndatabase.db-wal"),
    )
}

fn hash_toast_content(app: &str, title: &str, body: &str) -> u64 {
    let mut h = DefaultHasher::new();
    app.trim().to_ascii_lowercase().hash(&mut h);
    title.trim().to_ascii_lowercase().hash(&mut h);
    body.trim().to_ascii_lowercase().hash(&mut h);
    h.finish()
}

fn scan_file_toast_hashes(path: &Path, out: &mut HashSet<u64>) {
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut cursor = 0usize;
    while let Some(rel_start) = text[cursor..].find("<toast") {
        let abs_start = cursor + rel_start;
        let Some(rel_end) = text[abs_start..].find("</toast>") else {
            break;
        };
        let abs_end = abs_start + rel_end + "</toast>".len();
        if let Some((app, title, body)) = parse_wpn_toast_xml(&text[abs_start..abs_end]) {
            out.insert(hash_toast_content(&app, &title, &body));
        }
        cursor = abs_end;
    }
}

fn seed_existing_wpn_hashes() -> HashSet<u64> {
    let mut hashes = HashSet::with_capacity(256);
    if let Some(wal) = wpn_database_wal_path() {
        scan_file_toast_hashes(&wal, &mut hashes);
        let db = wal.with_file_name("wpndatabase.db");
        scan_file_toast_hashes(&db, &mut hashes);
    }
    hashes
}

/// Pure-Rust zero-dependency tailer of Windows Notification Platform's `wpndatabase.db-wal`.
/// Uses persistent `seen_hashes` so SQLite page rewrites / WAL checkpoints NEVER replay old toasts!
fn poll_wpn_wal_notifications(
    state: &SharedIslandState,
    wal_path: &Path,
    offset: &mut u64,
    seen_hashes: &mut HashSet<u64>,
    dedup: &mut NotificationDeduplicator,
) -> bool {
    let Ok(meta) = fs::metadata(wal_path) else {
        return false;
    };
    let len = meta.len();
    if len == *offset {
        return false;
    }
    // WAL checkpointed/truncated by Windows -> advance cursor cleanly WITHOUT replaying old pages!
    if len < *offset {
        *offset = len;
        return false;
    }
    let read_start = if len.saturating_sub(*offset) > 256 * 1024 {
        len.saturating_sub(256 * 1024)
    } else {
        *offset
    };

    let Ok(mut file) = File::open(wal_path) else {
        return false;
    };
    if file.seek(SeekFrom::Start(read_start)).is_err() {
        return false;
    }
    let to_read = (len - read_start) as usize;
    let mut buf = vec![0u8; to_read];
    if file.read(&mut buf).unwrap_or(0) == 0 {
        return false;
    }
    *offset = len;

    let text = String::from_utf8_lossy(&buf);
    let mut cursor = 0usize;
    let mut found_toasts: Vec<(String, String, String)> = Vec::new();
    while let Some(rel_start) = text[cursor..].find("<toast") {
        let abs_start = cursor + rel_start;
        let Some(rel_end) = text[abs_start..].find("</toast>") else {
            break;
        };
        let abs_end = abs_start + rel_end + "</toast>".len();
        let xml = &text[abs_start..abs_end];
        if let Some(parsed) = parse_wpn_toast_xml(xml) {
            found_toasts.push(parsed);
        }
        cursor = abs_end;
    }

    let mut emitted_any = false;
    for (app, title, body) in found_toasts {
        let h = hash_toast_content(&app, &title, &body);
        if !seen_hashes.insert(h) {
            // Already seen in wpndatabase.db or earlier WAL frame -> skip SQLite page rewrite replay!
            continue;
        }
        if seen_hashes.len() > 2048 {
            seen_hashes.clear();
            seen_hashes.insert(h);
        }
        if dedup.should_accept(&app, &title, &body, now_ms()) {
            let accent = semantic_notification_accent(&app, &title, &body);
            if let Ok(mut snap) = state.write() {
                snap.push_notification(app, title, body, accent, TOAST_TTL_MS);
            }
            emitted_any = true;
        }
    }
    emitted_any
}

fn parse_wpn_toast_xml(xml: &str) -> Option<(String, String, String)> {
    // Extract optional <header ... title="..."/>
    let mut app_name = String::new();
    if let Some(h_idx) = xml.find("<header") {
        if let Some(h_end) = xml[h_idx..].find('>') {
            let header_tag = &xml[h_idx..h_idx + h_end];
            if let Some(t_idx) = header_tag.find("title=\"") {
                let val_start = t_idx + 7;
                if let Some(val_end) = header_tag[val_start..].find('"') {
                    app_name = unescape_xml(&header_tag[val_start..val_start + val_end]);
                }
            }
        }
    }

    // Extract all <text ...>...</text> elements
    let mut texts: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while let Some(rel_open) = xml[pos..].find("<text") {
        let open_idx = pos + rel_open;
        let Some(tag_close_rel) = xml[open_idx..].find('>') else {
            break;
        };
        let content_start = open_idx + tag_close_rel + 1;
        // Skip self-closing <text .../>
        if xml.as_bytes().get(content_start.saturating_sub(2)) == Some(&b'/') {
            pos = content_start;
            continue;
        }
        let Some(end_rel) = xml[content_start..].find("</text>") else {
            break;
        };
        let raw = xml[content_start..content_start + end_rel].trim();
        let clean = unescape_xml(raw);
        if !clean.is_empty() && !is_toast_chrome_text(&clean) {
            texts.push(clean);
        }
        pos = content_start + end_rel + "</text>".len();
    }

    if texts.is_empty() {
        return None;
    }

    let final_app = if !app_name.is_empty() {
        app_name
    } else {
        "Windows".to_string()
    };
    let title = texts[0].clone();
    let body = if texts.len() > 1 {
        texts[1..].join(" · ")
    } else {
        String::new()
    };
    Some((final_app, title, body))
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn poll_winrt_notifications(
    state: &SharedIslandState,
    listener: &UserNotificationListener,
    seen_ids: &mut HashSet<u32>,
    seeded_existing: &mut bool,
    dedup: &mut NotificationDeduplicator,
) {
    let Ok(access) = listener.GetAccessStatus() else {
        return;
    };
    if access != UserNotificationListenerAccessStatus::Allowed {
        return;
    }

    let Ok(list) = listener
        .GetNotificationsAsync(NotificationKinds::Toast)
        .and_then(|op| op.get())
    else {
        return;
    };

    let count = list.Size().unwrap_or(0);
    let mut current_ids = HashSet::with_capacity(count as usize);

    for i in 0..count {
        let Ok(notif) = list.GetAt(i) else {
            continue;
        };
        let Ok(id) = notif.Id() else {
            continue;
        };
        current_ids.insert(id);

        if !*seeded_existing {
            seen_ids.insert(id);
            continue;
        }
        if !seen_ids.insert(id) {
            continue;
        }

        let app_name = notif
            .AppInfo()
            .and_then(|info| info.DisplayInfo())
            .and_then(|disp| disp.DisplayName())
            .map(|s| s.to_string_lossy())
            .unwrap_or_else(|_| "Windows".to_string());

        let (title, body) = extract_winrt_toast_text(&notif);
        if title.is_empty() && body.is_empty() {
            continue;
        }

        let final_title = if title.is_empty() {
            "Notification".to_string()
        } else {
            title
        };
        if !dedup.should_accept(&app_name, &final_title, &body, now_ms()) {
            continue;
        }

        let accent = semantic_notification_accent(&app_name, &final_title, &body);
        if let Ok(mut snap) = state.write() {
            snap.push_notification(app_name, final_title, body, accent, TOAST_TTL_MS);
        }
    }

    *seeded_existing = true;
    if seen_ids.len() > 256 {
        seen_ids.retain(|id| current_ids.contains(id));
    }
}

fn extract_winrt_toast_text(notif: &windows::UI::Notifications::UserNotification) -> (String, String) {
    let Ok(inner) = notif.Notification() else {
        return (String::new(), String::new());
    };
    let Ok(visual) = inner.Visual() else {
        return (String::new(), String::new());
    };
    let Ok(template) = KnownNotificationBindings::ToastGeneric() else {
        return (String::new(), String::new());
    };
    let Ok(binding) = visual.GetBinding(&template) else {
        return (String::new(), String::new());
    };
    let Ok(elements) = binding.GetTextElements() else {
        return (String::new(), String::new());
    };
    let count = elements.Size().unwrap_or(0);
    let mut lines = Vec::new();
    for i in 0..count {
        if let Ok(el) = elements.GetAt(i) {
            if let Ok(text) = el.Text() {
                let s = text.to_string_lossy().trim().to_string();
                if !s.is_empty() {
                    lines.push(s);
                }
            }
        }
    }
    match lines.len() {
        0 => (String::new(), String::new()),
        1 => (lines[0].clone(), String::new()),
        _ => (lines[0].clone(), lines[1..].join(" · ")),
    }
}

fn poll_engine_log(
    state: &SharedIslandState,
    offset: &mut u64,
    dedup: &mut NotificationDeduplicator,
) {
    let path = Path::new(ENGINE_LOG_PATH);
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    let len = meta.len();
    if len < *offset {
        *offset = 0;
    }
    if len == *offset {
        return;
    }

    let to_read = (len - *offset).min(16 * 1024) as usize;
    let Ok(mut file) = File::open(path) else {
        return;
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return;
    }
    let mut buf = vec![0u8; to_read];
    let Ok(n) = file.read(&mut buf) else {
        return;
    };
    *offset += n as u64;

    let chunk = String::from_utf8_lossy(&buf[..n]);
    for line in chunk.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        // Only surface genuine engine errors (not routine background process injections)
        if lower.contains("error") && !lower.contains("lenovovantage") {
            let accent = [239, 68, 68];
            let title = "Windhawk Engine Alert";
            if dedup.should_accept("Windhawk Rust", title, trimmed, now_ms()) {
                if let Ok(mut snap) = state.write() {
                    snap.push_notification("Windhawk Rust", title, trimmed, accent, TOAST_TTL_MS);
                }
            }
            break;
        }
    }
}

/// Extract the latest *actual* mod-update event message from `origin_sync.json`
/// (ignoring routine 5-minute `304 Not Modified` / timestamp-only checks).
fn read_latest_origin_update_event() -> Option<String> {
    let raw = fs::read_to_string(ORIGIN_SYNC_PATH).ok()?;
    let events_pos = raw.find("\"recent_events\"")?;
    let tail = &raw[events_pos..];
    // Find the last `"message": "..."` inside recent_events
    let msg_key = "\"message\":";
    let mut latest_msg: Option<String> = None;
    let mut search_from = 0usize;
    while let Some(rel) = tail[search_from..].find(msg_key) {
        let start = search_from + rel + msg_key.len();
        let after = tail[start..].trim_start();
        if let Some(stripped) = after.strip_prefix('"') {
            if let Some(end_q) = stripped.find('"') {
                let msg = &stripped[..end_q];
                let lower = msg.to_ascii_lowercase();
                if lower.contains("auto-updated")
                    || lower.contains("updated '")
                    || lower.contains("installed")
                {
                    latest_msg = Some(msg.to_string());
                }
                search_from = start + end_q + 2;
                continue;
            }
        }
        search_from = start;
    }
    latest_msg
}

fn poll_origin_sync(
    state: &SharedIslandState,
    last_mtime: &mut Option<SystemTime>,
    last_event_sig: &mut String,
    dedup: &mut NotificationDeduplicator,
) {
    let Ok(mtime) = fs::metadata(ORIGIN_SYNC_PATH).and_then(|m| m.modified()) else {
        return;
    };
    let changed = match *last_mtime {
        Some(prev) => mtime > prev,
        None => {
            *last_mtime = Some(mtime);
            false
        }
    };
    if !changed {
        return;
    }
    *last_mtime = Some(mtime);

    // Only notify when an actual mod was updated (never on routine 5-min 304 Not Modified checks!)
    if let Some(msg) = read_latest_origin_update_event() {
        if msg != *last_event_sig {
            *last_event_sig = msg.clone();
            if dedup.should_accept("Windhawk Rust", "Origin Mod Updated", &msg, now_ms()) {
                if let Ok(mut snap) = state.write() {
                    snap.push_notification(
                        "Windhawk Rust",
                        "Origin Mod Updated",
                        msg,
                        [34, 197, 94],
                        TOAST_TTL_MS,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{IslandSnapshot, MAX_NOTIFICATION_HISTORY};

    #[test]
    fn test_notification_dedup_within_4s() {
        let mut dedup = NotificationDeduplicator::new();
        assert!(dedup.should_accept("Discord", "New Message", "Hello!", 10_000));
        // Duplicate within 4s (even with different casing/whitespace) must be rejected.
        assert!(!dedup.should_accept(" discord ", "new message", "hello!", 12_500));
        // Different body is accepted immediately.
        assert!(dedup.should_accept("Discord", "New Message", "Second msg", 12_500));
        // Same notification after 4s window expires is accepted again.
        assert!(dedup.should_accept("Discord", "New Message", "Hello!", 14_001));
    }

    #[test]
    fn test_notification_history_cap_and_unread_count() {
        let mut snap = IslandSnapshot::default();
        for i in 0..25 {
            snap.push_notification(
                "App",
                format!("Title {}", i),
                format!("Body {}", i),
                [255, 107, 157],
                5000,
            );
        }
        assert_eq!(snap.notification_history.len(), MAX_NOTIFICATION_HISTORY);
        assert_eq!(snap.notification_history[0].title, "Title 24");
        assert_eq!(snap.unread_notifications, MAX_NOTIFICATION_HISTORY);
        assert_eq!(snap.toast_duration_ms, 5000);

        snap.mark_notifications_read();
        assert_eq!(snap.unread_notifications, 0);

        snap.dismiss_active_toast();
        assert!(snap.active_toast.is_none());

        snap.clear_notifications();
        assert!(snap.notification_history.is_empty());
        assert_eq!(snap.unread_notifications, 0);
    }
}
