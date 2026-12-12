use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{Interface, PWSTR, VARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, TreeScope_Descendants,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_InvokePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};

use crate::state::{MediaPlaybackStatus, SharedIslandState};

pub const HOSTS_PATH: &str = r"C:\Windows\System32\drivers\etc\hosts";
pub const HOSTS_START_MARKER: &str = "# >>> WindhawkRust AdShield START <<<";
pub const HOSTS_END_MARKER: &str = "# >>> WindhawkRust AdShield END <<<";
pub const DEFAULT_EXTENSION_DIR: &str = r"C:\ProgramData\WindhawkRust\Extensions\adshield";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Verified 100% safe Spotify & YouTube/Google ad/telemetry domains.
/// NEVER includes playback/API domains (`spclient.wg.spotify.com`, `*.googlevideo.com`, etc.).
pub const SAFE_ADBLOCK_DOMAINS: &[&str] = &[
    // Spotify safe ad & telemetry endpoints
    "ads-fa.spotify.com",
    "adeventtracker.spotify.com",
    "log.spotify.com",
    "crashdump.spotify.com",
    "analytics.spotify.com",
    "pixel.spotify.com",
    // YouTube / Google safe ad & telemetry endpoints
    "ad.youtube.com",
    "ads.youtube.com",
    "doubleclick.net",
    "adclick.g.doubleclick.net",
    "googleads.g.doubleclick.net",
    "pubads.g.doubleclick.net",
    "securepubads.g.doubleclick.net",
    "pagead2.googlesyndication.com",
    "video-ad-stats.googlesyndication.com",
    "tpc.googlesyndication.com",
    "www.googleadservices.com",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdBlockCommand {
    SetSpotifyEnabled(bool),
    SetYoutubeEnabled(bool),
    ApplyHostsShield(bool),
    GenerateExtension,
    Shutdown,
}

/// Pure heuristic for detecting Spotify ad playback from GSMTC metadata.
pub fn is_spotify_ad(source_app: &str, title: &str, artist: &str, album: &str) -> bool {
    if !source_app.to_ascii_lowercase().contains("spotify") {
        return false;
    }
    let t = title.trim();
    let t_lower = t.to_ascii_lowercase();
    if t_lower == "advertisement"
        || t_lower == "spotify"
        || t_lower == "quảng cáo"
        || t_lower == "sponsored"
        || t_lower.starts_with("advertisement ")
    {
        return true;
    }
    artist.trim().is_empty() && album.trim().is_empty() && !t.is_empty()
}

/// Pure heuristic for detecting YouTube ad playback from browser GSMTC metadata.
pub fn is_youtube_ad_metadata(source_app: &str, title: &str, artist: &str) -> bool {
    let app = source_app.to_ascii_lowercase();
    let is_browser = app.contains("chrome")
        || app.contains("brave")
        || app.contains("msedge")
        || app.contains("edge")
        || app.contains("firefox")
        || app.contains("opera")
        || app.contains("vivaldi");
    if !is_browser {
        return false;
    }
    let t = title.trim().to_ascii_lowercase();
    let a = artist.trim().to_ascii_lowercase();
    t == "advertisement"
        || t.starts_with("ad ·")
        || t.starts_with("ad:")
        || t == "quảng cáo"
        || (t.contains("youtube") && a == "advertisement")
}

/// Spawns the background AdShield worker thread (Spotify Core Audio ad-mute,
/// YouTube UIA auto-skip + ad-mute, managed hosts shield, and MV3 extension generator).
pub fn spawn_adblock_worker(
    state: SharedIslandState,
    rx: mpsc::Receiver<AdBlockCommand>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("island-adblock".to_string())
        .spawn(move || {
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            run_adblock_loop(&state, &rx);
            if com_ok {
                unsafe {
                    CoUninitialize();
                }
            }
        })
        .expect("failed to spawn island-adblock thread")
}

fn run_adblock_loop(state: &SharedIslandState, rx: &mpsc::Receiver<AdBlockCommand>) {
    // Ensure companion MV3 browser extension is generated on startup (best effort).
    let ext_dir = PathBuf::from(DEFAULT_EXTENSION_DIR);
    let ext_ok = generate_adshield_extension(&ext_dir).is_ok();
    let hosts_active = is_hosts_adblock_active(Path::new(HOSTS_PATH));
    if let Ok(mut snap) = state.write() {
        snap.adblock.extension_installed = ext_ok;
        snap.adblock.extension_path = DEFAULT_EXTENSION_DIR.to_string();
        snap.adblock.hosts_shield_enabled = hosts_active;
        snap.bump_revision();
    }

    let mut spotify_muted_by_us = false;
    let mut browser_muted_by_us: Option<String> = None;
    let mut last_yt_skip_attempt = Instant::now() - Duration::from_secs(5);
    let mut last_yt_skip_toast = Instant::now() - Duration::from_secs(10);

    loop {
        match rx.recv_timeout(Duration::from_millis(450)) {
            Ok(AdBlockCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(cmd) => handle_command(state, cmd, &mut spotify_muted_by_us, &mut browser_muted_by_us),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        // Drain any additional queued commands.
        while let Ok(cmd) = rx.try_recv() {
            if cmd == AdBlockCommand::Shutdown {
                cleanup_mutes(&mut spotify_muted_by_us, &mut browser_muted_by_us);
                return;
            }
            handle_command(state, cmd, &mut spotify_muted_by_us, &mut browser_muted_by_us);
        }

        let (spotify_enabled, youtube_enabled, media_active, media_playing, source_app, title, artist, album) = {
            let Ok(snap) = state.read() else {
                continue;
            };
            (
                snap.settings.enable_spotify_adblock,
                snap.settings.enable_youtube_adblock,
                snap.media.active,
                snap.media.status == MediaPlaybackStatus::Playing,
                snap.media.source_app.clone(),
                snap.media.title.clone(),
                snap.media.artist.clone(),
                snap.media.album.clone(),
            )
        };

        // 1. Spotify Real-Time Audio Ad-Mute & Auto-Unmute
        if spotify_enabled {
            let gsmtc_ad = media_playing && is_spotify_ad(&source_app, &title, &artist, &album);
            let win_ad = if !gsmtc_ad && source_app.to_ascii_lowercase().contains("spotify") {
                has_spotify_ad_window()
            } else {
                false
            };
            let is_ad_now = gsmtc_ad || win_ad;

            if is_ad_now && !spotify_muted_by_us {
                if set_process_audio_mute("spotify.exe", true) {
                    spotify_muted_by_us = true;
                    if let Ok(mut snap) = state.write() {
                        snap.adblock.spotify_ad_muted = true;
                        snap.adblock.ads_blocked_count =
                            snap.adblock.ads_blocked_count.saturating_add(1);
                        let count = snap.adblock.ads_blocked_count;
                        snap.adblock.last_ad_event = Some("Spotify Ad Muted ✓".to_string());
                        snap.push_toast(
                            "AdShield",
                            "Spotify Ad Muted ✓",
                            format!("Spotify audio muted · Blocked: {}", count),
                            [34, 197, 94],
                            3500,
                        );
                    }
                }
            } else if !is_ad_now && spotify_muted_by_us {
                let _ = set_process_audio_mute("spotify.exe", false);
                spotify_muted_by_us = false;
                if let Ok(mut snap) = state.write() {
                    snap.adblock.spotify_ad_muted = false;
                    snap.bump_revision();
                }
            }
        } else if spotify_muted_by_us {
            let _ = set_process_audio_mute("spotify.exe", false);
            spotify_muted_by_us = false;
            if let Ok(mut snap) = state.write() {
                snap.adblock.spotify_ad_muted = false;
                snap.bump_revision();
            }
        }

        // 2. YouTube Real-Time Ad Auto-Mute & Instant Skip
        if youtube_enabled {
            let yt_meta_ad =
                media_active && media_playing && is_youtube_ad_metadata(&source_app, &title, &artist);

            if yt_meta_ad && browser_muted_by_us.is_none() {
                let exe = extract_browser_exe_hint(&source_app);
                if set_process_audio_mute(&exe, true) {
                    browser_muted_by_us = Some(exe);
                    if let Ok(mut snap) = state.write() {
                        snap.adblock.youtube_ad_active = true;
                        snap.bump_revision();
                    }
                }
            } else if !yt_meta_ad {
                if let Some(exe) = browser_muted_by_us.take() {
                    let _ = set_process_audio_mute(&exe, false);
                    if let Ok(mut snap) = state.write() {
                        snap.adblock.youtube_ad_active = false;
                        snap.bump_revision();
                    }
                }
            }

            // Lightweight UIA skip-button clicker — only runs if a YouTube browser window is foreground
            // and at most once per second so idle CPU remains 0%.
            if last_yt_skip_attempt.elapsed() >= Duration::from_secs(1) {
                last_yt_skip_attempt = Instant::now();
                if let Some(hwnd) = foreground_youtube_browser_window() {
                    if try_click_youtube_skip_button(hwnd) {
                        if last_yt_skip_toast.elapsed() >= Duration::from_secs(3) {
                            last_yt_skip_toast = Instant::now();
                            if let Ok(mut snap) = state.write() {
                                snap.adblock.ads_blocked_count =
                                    snap.adblock.ads_blocked_count.saturating_add(1);
                                let count = snap.adblock.ads_blocked_count;
                                snap.adblock.last_ad_event = Some("YouTube Ad Skipped ✓".to_string());
                                snap.push_toast(
                                    "AdShield",
                                    "YouTube Ad Skipped ✓",
                                    format!("Auto-clicked Skip · Blocked: {}", count),
                                    [34, 197, 94],
                                    3500,
                                );
                            }
                        }
                    }
                }
            }
        } else if let Some(exe) = browser_muted_by_us.take() {
            let _ = set_process_audio_mute(&exe, false);
            if let Ok(mut snap) = state.write() {
                snap.adblock.youtube_ad_active = false;
                snap.bump_revision();
            }
        }
    }

    cleanup_mutes(&mut spotify_muted_by_us, &mut browser_muted_by_us);
}

fn cleanup_mutes(spotify_muted_by_us: &mut bool, browser_muted_by_us: &mut Option<String>) {
    if *spotify_muted_by_us {
        let _ = set_process_audio_mute("spotify.exe", false);
        *spotify_muted_by_us = false;
    }
    if let Some(exe) = browser_muted_by_us.take() {
        let _ = set_process_audio_mute(&exe, false);
    }
}

fn handle_command(
    state: &SharedIslandState,
    cmd: AdBlockCommand,
    spotify_muted_by_us: &mut bool,
    browser_muted_by_us: &mut Option<String>,
) {
    match cmd {
        AdBlockCommand::SetSpotifyEnabled(enabled) => {
            if !enabled && *spotify_muted_by_us {
                let _ = set_process_audio_mute("spotify.exe", false);
                *spotify_muted_by_us = false;
            }
            if let Ok(mut snap) = state.write() {
                snap.settings.enable_spotify_adblock = enabled;
                if !enabled {
                    snap.adblock.spotify_ad_muted = false;
                }
                snap.bump_revision();
            }
        }
        AdBlockCommand::SetYoutubeEnabled(enabled) => {
            if !enabled {
                if let Some(exe) = browser_muted_by_us.take() {
                    let _ = set_process_audio_mute(&exe, false);
                }
            }
            if let Ok(mut snap) = state.write() {
                snap.settings.enable_youtube_adblock = enabled;
                if !enabled {
                    snap.adblock.youtube_ad_active = false;
                }
                snap.bump_revision();
            }
        }
        AdBlockCommand::ApplyHostsShield(enabled) => match apply_hosts_adblock(enabled) {
            Ok(()) => {
                if let Ok(mut snap) = state.write() {
                    snap.settings.enable_hosts_adblock = enabled;
                    snap.adblock.hosts_shield_enabled = enabled;
                    snap.adblock.hosts_shield_error = None;
                    let msg = if enabled {
                        "Hosts AdShield Enabled ✓"
                    } else {
                        "Hosts AdShield Disabled"
                    };
                    snap.push_toast("AdShield", msg, "DNS cache flushed", [34, 197, 94], 3000);
                }
            }
            Err(err) => {
                if let Ok(mut snap) = state.write() {
                    snap.adblock.hosts_shield_error = Some(err);
                    snap.bump_revision();
                }
            }
        },
        AdBlockCommand::GenerateExtension => {
            let dir = PathBuf::from(DEFAULT_EXTENSION_DIR);
            match generate_adshield_extension(&dir) {
                Ok(()) => {
                    if let Ok(mut snap) = state.write() {
                        snap.adblock.extension_installed = true;
                        snap.adblock.extension_path = DEFAULT_EXTENSION_DIR.to_string();
                        snap.push_toast(
                            "AdShield MV3",
                            "Extension Ready ✓",
                            DEFAULT_EXTENSION_DIR,
                            [34, 197, 94],
                            3500,
                        );
                    }
                }
                Err(err) => {
                    if let Ok(mut snap) = state.write() {
                        snap.push_toast(
                            "AdShield MV3",
                            "Extension Error",
                            err,
                            [239, 68, 68],
                            3500,
                        );
                    }
                }
            }
        }
        AdBlockCommand::Shutdown => {}
    }
}

fn extract_browser_exe_hint(source_app: &str) -> String {
    let lower = source_app.to_ascii_lowercase();
    for exe in [
        "chrome.exe",
        "brave.exe",
        "msedge.exe",
        "firefox.exe",
        "opera.exe",
        "vivaldi.exe",
    ] {
        let stem = exe.trim_end_matches(".exe");
        if lower.contains(stem) {
            return exe.to_string();
        }
    }
    "chrome.exe".to_string()
}

/// Uses Windows Core Audio (`IAudioSessionManager2` -> `ISimpleAudioVolume`) to mute or unmute
/// ONLY audio sessions belonging to processes whose executable name contains `exe_substr`.
pub fn set_process_audio_mute(exe_substr: &str, mute: bool) -> bool {
    let needle = exe_substr.to_ascii_lowercase();
    let mut touched = false;

    unsafe {
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return false;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return false;
        };
        let Ok(mgr): windows::core::Result<IAudioSessionManager2> =
            device.Activate(CLSCTX_ALL, None)
        else {
            return false;
        };
        let Ok(sessions) = mgr.GetSessionEnumerator() else {
            return false;
        };
        let count = sessions.GetCount().unwrap_or(0);

        for i in 0..count {
            let Ok(ctrl) = sessions.GetSession(i) else {
                continue;
            };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = ctrl2.GetProcessId() else {
                continue;
            };
            if pid == 0 {
                continue;
            }
            if let Some(exe_name) = query_process_exe_name(pid) {
                if exe_name.to_ascii_lowercase().contains(&needle) {
                    if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                        if vol.SetMute(BOOL::from(mute), std::ptr::null()).is_ok() {
                            touched = true;
                        }
                    }
                }
            }
        }
    }

    touched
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
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let name = full.rsplit('\\').next().unwrap_or(&full);
        Some(name.to_string())
    }
}

/// Checks if any visible `Spotify.exe` top-level window currently has title `"Advertisement"` / `"Quảng cáo"`.
fn has_spotify_ad_window() -> bool {
    struct SearchCtx {
        found: bool,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut title_buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&title_buf[..len as usize]);
        let t = title.trim().to_ascii_lowercase();
        if t == "advertisement" || t == "quảng cáo" {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if let Some(exe) = query_process_exe_name(pid) {
                if exe.to_ascii_lowercase().contains("spotify") {
                    let ctx = &mut *(lparam.0 as *mut SearchCtx);
                    ctx.found = true;
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    let mut ctx = SearchCtx { found: false };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut SearchCtx as isize));
    }
    ctx.found
}

/// Returns the foreground window handle if it is a browser currently viewing YouTube.
fn foreground_youtube_browser_window() -> Option<HWND> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut title_buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        if len <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&title_buf[..len as usize]);
        if !title.to_ascii_lowercase().contains("youtube") {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let exe = query_process_exe_name(pid)?.to_ascii_lowercase();
        if exe.contains("chrome")
            || exe.contains("brave")
            || exe.contains("msedge")
            || exe.contains("firefox")
            || exe.contains("opera")
            || exe.contains("vivaldi")
        {
            Some(hwnd)
        } else {
            None
        }
    }
}

/// Uses lightweight Windows UI Automation to find and invoke a visible YouTube Skip Ad button.
fn try_click_youtube_skip_button(hwnd: HWND) -> bool {
    unsafe {
        let Ok(uia): windows::core::Result<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(root) = uia.ElementFromHandle(hwnd) else {
            return false;
        };
        let btn_variant = VARIANT::from(UIA_ButtonControlTypeId.0);
        let Ok(cond) = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &btn_variant) else {
            return false;
        };
        let Ok(buttons) = root.FindAll(TreeScope_Descendants, &cond) else {
            return false;
        };
        let count = buttons.Length().unwrap_or(0).min(120);
        for i in 0..count {
            let Ok(el) = buttons.GetElement(i) else {
                continue;
            };
            let Ok(name_bstr) = el.CurrentName() else {
                continue;
            };
            let name = name_bstr.to_string().trim().to_ascii_lowercase();
            let is_skip = name == "skip"
                || name == "skip ad"
                || name == "skip ads"
                || name.starts_with("skip ad")
                || name == "bỏ qua"
                || name.starts_with("bỏ qua quảng cáo");
            if is_skip {
                if let Ok(pattern_unk) = el.GetCurrentPattern(UIA_InvokePatternId) {
                    if let Ok(invoke) = pattern_unk.cast::<IUIAutomationInvokePattern>() {
                        if invoke.Invoke().is_ok() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Checks whether the managed AdShield section is currently present in `path`.
pub fn is_hosts_adblock_active(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|s| s.contains(HOSTS_START_MARKER) && s.contains(HOSTS_END_MARKER))
        .unwrap_or(false)
}

/// Pure, idempotent hosts-file content transformer.
/// Preserves all user lines outside the WindhawkRust AdShield markers.
pub fn update_hosts_content(existing: &str, enabled: bool) -> String {
    let mut kept_lines: Vec<&str> = Vec::new();
    let mut inside_block = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed == HOSTS_START_MARKER {
            inside_block = true;
            continue;
        }
        if trimmed == HOSTS_END_MARKER {
            inside_block = false;
            continue;
        }
        if !inside_block {
            kept_lines.push(line);
        }
    }

    // Trim trailing blank lines to keep the file tidy across repeated toggles.
    while kept_lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        kept_lines.pop();
    }

    let mut out = kept_lines.join("\r\n");
    if !out.is_empty() {
        out.push_str("\r\n");
    }

    if enabled {
        if !out.is_empty() {
            out.push_str("\r\n");
        }
        out.push_str(HOSTS_START_MARKER);
        out.push_str("\r\n");
        for domain in SAFE_ADBLOCK_DOMAINS {
            out.push_str("0.0.0.0 ");
            out.push_str(domain);
            out.push_str("\r\n");
        }
        out.push_str(HOSTS_END_MARKER);
        out.push_str("\r\n");
    }

    out
}

/// Applies or removes the safe managed AdShield hosts section at `path`.
pub fn apply_hosts_adblock_at(path: &Path, enabled: bool, flush_dns: bool) -> Result<(), String> {
    let existing = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Cannot read hosts file: {}", e)),
    };

    let updated = update_hosts_content(&existing, enabled);
    if updated == existing {
        return Ok(());
    }

    fs::write(path, updated).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "Administrator privileges required to edit hosts file".to_string()
        } else {
            format!("Failed to write hosts file: {}", e)
        }
    })?;

    if flush_dns {
        let _ = Command::new("ipconfig")
            .arg("/flushdns")
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    Ok(())
}

/// Applies or removes the safe managed AdShield section in Windows `hosts` and flushes DNS.
pub fn apply_hosts_adblock(enabled: bool) -> Result<(), String> {
    apply_hosts_adblock_at(Path::new(HOSTS_PATH), enabled, true)
}

/// Generates a ready-to-load Chrome/Brave/Edge MV3 companion AdShield extension into `target_dir`.
pub fn generate_adshield_extension(target_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(target_dir)
        .map_err(|e| format!("Failed to create extension directory: {}", e))?;

    let manifest = r#"{
  "manifest_version": 3,
  "name": "Windhawk Rust AdShield (Spotify & YouTube)",
  "version": "1.0.0",
  "description": "Lightweight Cốc Cốc-style ad shield for YouTube & Spotify Web powered by Windhawk Rust Dynamic Island.",
  "permissions": ["declarativeNetRequest"],
  "host_permissions": [
    "*://*.youtube.com/*",
    "*://open.spotify.com/*",
    "*://*.doubleclick.net/*",
    "*://*.googlesyndication.com/*"
  ],
  "declarative_net_request": {
    "rule_resources": [
      {
        "id": "adshield_rules",
        "enabled": true,
        "path": "rules.json"
      }
    ]
  },
  "content_scripts": [
    {
      "matches": ["*://*.youtube.com/*", "*://open.spotify.com/*"],
      "js": ["content.js"],
      "run_at": "document_idle"
    }
  ]
}
"#;

    let rules = r#"[
  {
    "id": 1,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||doubleclick.net",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 2,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||googleads.g.doubleclick.net",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 3,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||pagead2.googlesyndication.com",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 4,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||video-ad-stats.googlesyndication.com",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 5,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||s.youtube.com/api/stats/ads",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 6,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||youtube.com/pagead/",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 7,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||youtube.com/ptracking",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 8,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||adeventtracker.spotify.com",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  },
  {
    "id": 9,
    "priority": 1,
    "action": { "type": "block" },
    "condition": {
      "urlFilter": "||ads-fa.spotify.com",
      "resourceTypes": ["script", "xmlhttprequest", "sub_frame", "image", "ping"]
    }
  }
]
"#;

    let content_js = r##"(() => {
  "use strict";
  const host = location.hostname;

  if (host.includes("youtube.com")) {
    const style = document.createElement("style");
    style.textContent = [
      "ytd-ad-slot-renderer",
      "ytd-in-feed-ad-layout-renderer",
      "#player-ads",
      ".ytp-ad-overlay-container",
      "ytd-banner-promo-renderer",
      "ytd-promoted-sparkles-web-renderer"
    ].join(",") + " { display: none !important; }";
    (document.head || document.documentElement).appendChild(style);

    let savedMuted = null;
    let savedRate = null;

    const SKIP_SELECTORS = [
      ".ytp-skip-ad-button",
      ".ytp-ad-skip-button-modern",
      ".ytp-ad-skip-button",
      'button[aria-label^="Skip"]',
      'button[aria-label^="Bỏ qua"]'
    ];

    const handleYouTubeAds = () => {
      const player = document.querySelector(".html5-video-player");
      const video = document.querySelector("video.html5-main-video");
      const isAd = !!(player && (player.classList.contains("ad-showing") || player.classList.contains("ad-interrupting")));

      if (isAd && video) {
        if (savedMuted === null) savedMuted = video.muted;
        if (savedRate === null) savedRate = video.playbackRate || 1;
        video.muted = true;
        try { video.playbackRate = 16; } catch (_) {}
        if (Number.isFinite(video.duration) && video.duration > 0.2) {
          video.currentTime = Math.max(video.currentTime, video.duration - 0.1);
        }
        for (const sel of SKIP_SELECTORS) {
          const btn = document.querySelector(sel);
          if (btn && btn.offsetParent !== null) {
            btn.click();
            break;
          }
        }
      } else if (!isAd && video && savedMuted !== null) {
        video.muted = savedMuted;
        try { video.playbackRate = savedRate || 1; } catch (_) {}
        savedMuted = null;
        savedRate = null;
      }
    };

    const obs = new MutationObserver(handleYouTubeAds);
    obs.observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });
    setInterval(handleYouTubeAds, 250);
  }

  if (host.includes("open.spotify.com")) {
    let spotifyAdMuted = false;
    const handleSpotifyWebAds = () => {
      const adBadge = document.querySelector('[data-testid="context-item-info-ad-subtitle"]');
      const isAd = !!adBadge || /^(Advertisement|Spotify\s*[–-])/i.test(document.title || "");
      const mediaEls = document.querySelectorAll("audio, video");
      if (isAd && !spotifyAdMuted) {
        mediaEls.forEach((el) => { el.muted = true; });
        spotifyAdMuted = true;
      } else if (!isAd && spotifyAdMuted) {
        mediaEls.forEach((el) => { el.muted = false; });
        spotifyAdMuted = false;
      }
    };
    setInterval(handleSpotifyWebAds, 400);
  }
})();
"##;

    let readme = r#"Windhawk Rust AdShield — Companion MV3 Browser Extension
========================================================

English:
1. Open chrome://extensions (or brave://extensions / edge://extensions).
2. Enable "Developer mode" (top right).
3. Click "Load unpacked" and select this folder:
   C:\ProgramData\WindhawkRust\Extensions\adshield

Tiếng Việt:
1. Mở chrome://extensions (hoặc brave://extensions / edge://extensions).
2. Bật "Chế độ dành cho nhà phát triển" (Developer mode).
3. Chọn "Tải tiện ích đã giải nén" (Load unpacked) và trỏ vào thư mục này.
"#;

    fs::write(target_dir.join("manifest.json"), manifest)
        .map_err(|e| format!("Failed to write manifest.json: {}", e))?;
    fs::write(target_dir.join("rules.json"), rules)
        .map_err(|e| format!("Failed to write rules.json: {}", e))?;
    fs::write(target_dir.join("content.js"), content_js)
        .map_err(|e| format!("Failed to write content.js: {}", e))?;
    fs::write(target_dir.join("README.txt"), readme)
        .map_err(|e| format!("Failed to write README.txt: {}", e))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("wh_island_test_{}_{}", name, nanos))
    }

    #[test]
    fn test_spotify_ad_heuristics() {
        assert!(is_spotify_ad("Spotify.exe", "Advertisement", "", ""));
        assert!(is_spotify_ad("SpotifyAB.SpotifyMusic", "Spotify", "", ""));
        assert!(is_spotify_ad("Spotify.exe", "Quảng cáo", "", ""));
        assert!(is_spotify_ad("Spotify.exe", "Promo Audio", "", ""));

        // Normal songs must never be flagged as ads.
        assert!(!is_spotify_ad("Spotify.exe", "Blinding Lights", "The Weeknd", "After Hours"));
        assert!(!is_spotify_ad("Spotify.exe", "Nơi Này Có Anh", "Sơn Tùng M-TP", ""));
        // Non-Spotify apps must not trigger Spotify ad detection.
        assert!(!is_spotify_ad("chrome.exe", "Advertisement", "", ""));
    }

    #[test]
    fn test_hosts_adblock_idempotent_enable_disable() {
        let temp_hosts = unique_temp_path("hosts");
        let original = "# User hosts\r\n127.0.0.1 localhost\r\n192.168.1.10 dev.local\r\n";
        fs::write(&temp_hosts, original).unwrap();

        // Enable once
        apply_hosts_adblock_at(&temp_hosts, true, false).unwrap();
        let after_enable = fs::read_to_string(&temp_hosts).unwrap();
        assert!(after_enable.contains("127.0.0.1 localhost"));
        assert!(after_enable.contains("192.168.1.10 dev.local"));
        assert!(after_enable.contains(HOSTS_START_MARKER));
        assert!(after_enable.contains(HOSTS_END_MARKER));
        assert!(after_enable.contains("0.0.0.0 ads-fa.spotify.com"));
        assert!(after_enable.contains("0.0.0.0 doubleclick.net"));

        // Safety check: NEVER block Spotify playback/API or YouTube video streams.
        for forbidden in [
            "spclient.wg.spotify.com",
            "desktop.spotify.com",
            "apresolve.spotify.com",
            "api.spotify.com",
            "googlevideo.com",
            "youtubei.googleapis.com",
        ] {
            assert!(!after_enable.contains(forbidden), "forbidden domain found: {}", forbidden);
        }

        // Enable a second time — must be strictly idempotent (only 1 marker block).
        apply_hosts_adblock_at(&temp_hosts, true, false).unwrap();
        let after_second_enable = fs::read_to_string(&temp_hosts).unwrap();
        assert_eq!(after_enable, after_second_enable);
        assert_eq!(after_second_enable.matches(HOSTS_START_MARKER).count(), 1);

        // Disable — must cleanly remove ONLY our managed block and preserve user entries.
        apply_hosts_adblock_at(&temp_hosts, false, false).unwrap();
        let after_disable = fs::read_to_string(&temp_hosts).unwrap();
        assert!(!after_disable.contains(HOSTS_START_MARKER));
        assert!(!after_disable.contains("ads-fa.spotify.com"));
        assert!(after_disable.contains("127.0.0.1 localhost"));
        assert!(after_disable.contains("192.168.1.10 dev.local"));

        let _ = fs::remove_file(&temp_hosts);
    }

    #[test]
    fn test_generate_mv3_extension_in_temp_dir() {
        let temp_dir = unique_temp_path("mv3_ext");
        generate_adshield_extension(&temp_dir).unwrap();

        let manifest_str = fs::read_to_string(temp_dir.join("manifest.json")).unwrap();
        let rules_str = fs::read_to_string(temp_dir.join("rules.json")).unwrap();
        let content_str = fs::read_to_string(temp_dir.join("content.js")).unwrap();

        let manifest_json: serde_json::Value = serde_json::from_str(&manifest_str).unwrap();
        assert_eq!(manifest_json["manifest_version"], 3);

        let rules_json: serde_json::Value = serde_json::from_str(&rules_str).unwrap();
        assert!(rules_json.as_array().unwrap().len() >= 9);
        assert!(!rules_str.contains("googlevideo.com"));
        assert!(!rules_str.contains("\"media\""));

        assert!(content_str.contains(".ytp-skip-ad-button"));
        assert!(content_str.contains("open.spotify.com"));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
