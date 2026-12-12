use std::collections::HashSet;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_FLAG_SECURE,
};

use crate::state::{MediaPlaybackStatus, SharedIslandState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    Shutdown,
}

/// Spawns the dedicated MTA background thread that polls Windows GSMTC
/// and handles media transport commands from the Dynamic Island UI.
pub fn spawn_media_worker(
    state: SharedIslandState,
    rx: mpsc::Receiver<MediaCommand>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("island-media".to_string())
        .spawn(move || {
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            run_media_loop(&state, &rx);
            if com_ok {
                unsafe {
                    CoUninitialize();
                }
            }
        })
        .expect("failed to spawn island-media thread")
}

fn run_media_loop(state: &SharedIslandState, rx: &mpsc::Receiver<MediaCommand>) {
    let mut manager: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    let mut last_manager_try = Instant::now() - Duration::from_secs(10);
    let mut last_track_key = String::new();
    let mut last_raw_pos_secs: f64 = 0.0;
    let mut last_pos_instant = Instant::now();
    let mut has_thumb_for_track = false;
    let mut gsmtc_thumb_retries: u8 = 0;
    let mut online_queried_tracks: HashSet<String> = HashSet::new();

    loop {
        // Process commands immediately, otherwise wake up every 350ms to poll GSMTC.
        match rx.recv_timeout(Duration::from_millis(350)) {
            Ok(MediaCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(cmd) => {
                if let Some(mgr) = manager.as_ref() {
                    if let Some(session) = pick_active_session(mgr) {
                        execute_media_command(&session, cmd);
                    }
                }
                // Drain any queued commands before polling.
                while let Ok(next_cmd) = rx.try_recv() {
                    if next_cmd == MediaCommand::Shutdown {
                        return;
                    }
                    if let Some(mgr) = manager.as_ref() {
                        if let Some(session) = pick_active_session(mgr) {
                            execute_media_command(&session, next_cmd);
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        let enabled = state
            .read()
            .map(|s| s.settings.enable_media)
            .unwrap_or(true);
        if !enabled {
            if let Ok(mut snap) = state.write() {
                if snap.media.active {
                    snap.media.active = false;
                    snap.media.status = MediaPlaybackStatus::Stopped;
                    snap.bump_revision();
                }
            }
            continue;
        }

        if manager.is_none() && last_manager_try.elapsed() >= Duration::from_secs(3) {
            last_manager_try = Instant::now();
            manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .ok()
                .and_then(|op| op.get().ok());
        }

        let Some(mgr) = manager.as_ref() else {
            continue;
        };

        let Some(session) = pick_active_session(mgr) else {
            if let Ok(mut snap) = state.write() {
                if snap.media.active {
                    snap.media.active = false;
                    snap.media.status = MediaPlaybackStatus::Stopped;
                    snap.media.is_ad = false;
                    snap.bump_revision();
                }
            }
            last_track_key.clear();
            continue;
        };

        let source_app = session
            .SourceAppUserModelId()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();

        let status = session
            .GetPlaybackInfo()
            .and_then(|info| info.PlaybackStatus())
            .map(map_playback_status)
            .unwrap_or(MediaPlaybackStatus::Stopped);

        let Ok(props) = session
            .TryGetMediaPropertiesAsync()
            .and_then(|op| op.get())
        else {
            continue;
        };

        let title = props.Title().map(|s| s.to_string_lossy()).unwrap_or_default();
        let artist = props
            .Artist()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let album = props
            .AlbumTitle()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();

        let (raw_pos, duration_secs) = read_timeline(&session);
        let track_key = format!("{}|{}|{}|{}", source_app, title, artist, album);
        let track_changed = track_key != last_track_key;

        if track_changed || (raw_pos - last_raw_pos_secs).abs() > 0.25 {
            last_raw_pos_secs = raw_pos;
            last_pos_instant = Instant::now();
        }

        let position_secs = if status == MediaPlaybackStatus::Playing && duration_secs > 0.0 {
            (last_raw_pos_secs + last_pos_instant.elapsed().as_secs_f64()).min(duration_secs)
        } else {
            raw_pos.clamp(0.0, duration_secs.max(0.0))
        };

        let mut new_thumb = None;
        if track_changed {
            last_track_key = track_key.clone();
            has_thumb_for_track = false;
            gsmtc_thumb_retries = 0;
            new_thumb = decode_thumbnail(&props);
            if new_thumb.is_some() {
                has_thumb_for_track = true;
            }
        } else if !has_thumb_for_track && !title.is_empty() && gsmtc_thumb_retries < 8 {
            // Stage 2: Retry late-arriving GSMTC thumbnail (Chrome/YouTube/Spotify often attach art 300-800ms after title)
            gsmtc_thumb_retries += 1;
            if let Some(t) = decode_thumbnail(&props) {
                has_thumb_for_track = true;
                new_thumb = Some(t);
            } else if gsmtc_thumb_retries == 4 && online_queried_tracks.insert(track_key.clone()) {
                // Stage 3: Online Thumbnail Catcher (iTunes + Deezer fallback via lightweight WinHTTP)
                if online_queried_tracks.len() > 64 {
                    online_queried_tracks.clear();
                    online_queried_tracks.insert(track_key.clone());
                }
                spawn_online_thumbnail_fetch(
                    state.clone(),
                    title.clone(),
                    artist.clone(),
                );
            }
        }

        let is_ad = crate::adblock::is_spotify_ad(&source_app, &title, &artist, &album);

        if let Ok(mut snap) = state.write() {
            let mut changed = false;
            let active_now = !title.is_empty() || status == MediaPlaybackStatus::Playing;

            if snap.media.active != active_now {
                snap.media.active = active_now;
                changed = true;
            }
            if snap.media.title != title {
                snap.media.title = title;
                changed = true;
            }
            if snap.media.artist != artist {
                snap.media.artist = artist;
                changed = true;
            }
            if snap.media.album != album {
                snap.media.album = album;
                changed = true;
            }
            if snap.media.source_app != source_app {
                snap.media.source_app = source_app;
                changed = true;
            }
            if snap.media.status != status {
                snap.media.status = status;
                changed = true;
            }
            if snap.media.is_ad != is_ad {
                snap.media.is_ad = is_ad;
                changed = true;
            }
            if (snap.media.duration_secs - duration_secs).abs() > 0.25 {
                snap.media.duration_secs = duration_secs;
                changed = true;
            }
            if (snap.media.position_secs - position_secs).abs() > 0.25 {
                snap.media.position_secs = position_secs;
                changed = true;
            }

            if track_changed {
                if let Some((rgba, w, h, accent)) = new_thumb {
                    snap.media.thumbnail_rgba = Some(rgba);
                    snap.media.thumbnail_width = w;
                    snap.media.thumbnail_height = h;
                    snap.media.thumbnail_id = snap.media.thumbnail_id.wrapping_add(1);
                    snap.media.accent_color = accent;
                } else {
                    snap.media.thumbnail_rgba = None;
                    snap.media.thumbnail_width = 0;
                    snap.media.thumbnail_height = 0;
                    snap.media.thumbnail_id = snap.media.thumbnail_id.wrapping_add(1);
                    snap.media.accent_color = default_accent_for_app(&snap.media.source_app);
                }
                changed = true;
            } else if let Some((rgba, w, h, accent)) = new_thumb {
                // Late-arriving GSMTC thumbnail caught!
                snap.media.thumbnail_rgba = Some(rgba);
                snap.media.thumbnail_width = w;
                snap.media.thumbnail_height = h;
                snap.media.thumbnail_id = snap.media.thumbnail_id.wrapping_add(1);
                snap.media.accent_color = accent;
                changed = true;
            }

            if changed {
                snap.bump_revision();
            }
        }
    }
}

fn pick_active_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    if let Ok(current) = mgr.GetCurrentSession() {
        let is_playing = current
            .GetPlaybackInfo()
            .and_then(|i| i.PlaybackStatus())
            .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
            .unwrap_or(false);
        if is_playing {
            return Some(current);
        }
        // Check if another session is actively playing (e.g., Spotify while Chrome is paused).
        if let Ok(sessions) = mgr.GetSessions() {
            let count = sessions.Size().unwrap_or(0);
            for idx in 0..count {
                if let Ok(sess) = sessions.GetAt(idx) {
                    let playing = sess
                        .GetPlaybackInfo()
                        .and_then(|i| i.PlaybackStatus())
                        .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                        .unwrap_or(false);
                    if playing {
                        return Some(sess);
                    }
                }
            }
        }
        return Some(current);
    }

    let sessions = mgr.GetSessions().ok()?;
    if sessions.Size().unwrap_or(0) > 0 {
        sessions.GetAt(0).ok()
    } else {
        None
    }
}

fn execute_media_command(
    session: &GlobalSystemMediaTransportControlsSession,
    cmd: MediaCommand,
) {
    match cmd {
        MediaCommand::PlayPause => {
            let _ = session.TryTogglePlayPauseAsync().and_then(|op| op.get());
        }
        MediaCommand::Next => {
            let _ = session.TrySkipNextAsync().and_then(|op| op.get());
        }
        MediaCommand::Previous => {
            let _ = session.TrySkipPreviousAsync().and_then(|op| op.get());
        }
        MediaCommand::Shutdown => {}
    }
}

fn map_playback_status(
    status: GlobalSystemMediaTransportControlsSessionPlaybackStatus,
) -> MediaPlaybackStatus {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => {
            MediaPlaybackStatus::Playing
        }
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => {
            MediaPlaybackStatus::Paused
        }
        _ => MediaPlaybackStatus::Stopped,
    }
}

fn read_timeline(session: &GlobalSystemMediaTransportControlsSession) -> (f64, f64) {
    let Ok(tl) = session.GetTimelineProperties() else {
        return (0.0, 0.0);
    };
    let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
    let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
    let pos = tl.Position().map(|t| t.Duration).unwrap_or(0);

    let duration_secs = ((end - start).max(0) as f64) / 10_000_000.0;
    let position_secs = ((pos - start).max(0) as f64) / 10_000_000.0;
    (position_secs, duration_secs)
}

fn decode_thumbnail(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<(Vec<u8>, u32, u32, [u8; 3])> {
    let thumb_ref = props.Thumbnail().ok()?;
    let stream = thumb_ref.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }
    let size_u32 = size as u32;
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    reader.LoadAsync(size_u32).ok()?.get().ok()?;
    let mut bytes = vec![0u8; size_u32 as usize];
    reader.ReadBytes(&mut bytes).ok()?;

    let img = image::load_from_memory(&bytes).ok()?;
    let resized = img.resize_exact(96, 96, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8();
    let accent = extract_dominant_accent(rgba.as_raw());
    Some((rgba.into_raw(), 96, 96, accent))
}

/// Extracts a vibrant dominant RGB accent color from RGBA8 thumbnail bytes.
pub fn extract_dominant_accent(rgba: &[u8]) -> [u8; 3] {
    let mut r_sum: u64 = 0;
    let mut g_sum: u64 = 0;
    let mut b_sum: u64 = 0;
    let mut weight_sum: u64 = 0;

    let mut fallback_r: u64 = 0;
    let mut fallback_g: u64 = 0;
    let mut fallback_b: u64 = 0;
    let mut fallback_count: u64 = 0;

    for chunk in rgba.chunks_exact(4).step_by(4) {
        let (r, g, b, a) = (chunk[0], chunk[1], chunk[2], chunk[3]);
        if a < 128 {
            continue;
        }
        fallback_r += r as u64;
        fallback_g += g as u64;
        fallback_b += b as u64;
        fallback_count += 1;

        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let sat = max_c.saturating_sub(min_c);
        // Prefer colorful, mid-bright pixels over pure black/white/gray.
        if sat >= 32 && max_c >= 50 && min_c <= 215 {
            let w = (sat as u64) + 1;
            r_sum += (r as u64) * w;
            g_sum += (g as u64) * w;
            b_sum += (b as u64) * w;
            weight_sum += w;
        }
    }

    if weight_sum > 0 {
        [
            (r_sum / weight_sum) as u8,
            (g_sum / weight_sum) as u8,
            (b_sum / weight_sum) as u8,
        ]
    } else if fallback_count > 0 {
        [
            ((fallback_r / fallback_count) as u8).max(70),
            ((fallback_g / fallback_count) as u8).max(70),
            ((fallback_b / fallback_count) as u8).max(90),
        ]
    } else {
        [29, 185, 84]
    }
}

fn default_accent_for_app(source_app: &str) -> [u8; 3] {
    let lower = source_app.to_ascii_lowercase();
    if lower.contains("spotify") {
        [29, 185, 84] // Spotify green
    } else if lower.contains("chrome") || lower.contains("brave") || lower.contains("edge") {
        [239, 68, 68] // YouTube/browser red
    } else {
        [99, 102, 241] // Indigo default
    }
}

/// Spawns a lightweight one-shot background thread to catch album artwork online
/// (iTunes Search API -> Deezer fallback) when Windows GSMTC does not provide a thumbnail.
fn spawn_online_thumbnail_fetch(state: SharedIslandState, title: String, artist: String) {
    let query_raw = if artist.is_empty() {
        title.clone()
    } else {
        format!("{title} {artist}")
    };
    let query_clean = query_raw.trim().to_string();
    if query_clean.len() < 2 {
        return;
    }

    let _ = thread::Builder::new()
        .name("island-thumb-fetch".to_string())
        .spawn(move || {
            let Some((rgba, w, h, accent)) = fetch_online_artwork(&query_clean) else {
                return;
            };
            // Only apply if the same track is still active and still missing a thumbnail.
            if let Ok(mut snap) = state.write() {
                if snap.media.title == title && snap.media.thumbnail_rgba.is_none() {
                    snap.media.thumbnail_rgba = Some(rgba);
                    snap.media.thumbnail_width = w;
                    snap.media.thumbnail_height = h;
                    snap.media.thumbnail_id = snap.media.thumbnail_id.wrapping_add(1);
                    snap.media.accent_color = accent;
                    snap.bump_revision();
                }
            }
        });
}

fn fetch_online_artwork(query: &str) -> Option<(Vec<u8>, u32, u32, [u8; 3])> {
    let encoded = url_encode_query(query);

    // 1. iTunes Search API (fast, high-res 300x300 cover art, no API key required)
    let itunes_path = format!("/search?term={encoded}&media=music&limit=1");
    if let Some(json_bytes) = winhttp_get_https("itunes.apple.com", &itunes_path, 256 * 1024) {
        if let Ok(json_str) = std::str::from_utf8(&json_bytes) {
            if let Some(url) = extract_json_string_field(json_str, "artworkUrl100") {
                let hi_res = url.replace("100x100bb", "300x300bb");
                if let Some((host, path)) = split_https_url(&hi_res) {
                    if let Some(img_bytes) = winhttp_get_https(host, path, 2 * 1024 * 1024) {
                        if let Some(decoded) = decode_image_bytes_to_96(&img_bytes) {
                            return Some(decoded);
                        }
                    }
                }
            }
        }
    }

    // 2. Deezer Search API fallback
    let deezer_path = format!("/search?q={encoded}&limit=1");
    if let Some(json_bytes) = winhttp_get_https("api.deezer.com", &deezer_path, 256 * 1024) {
        if let Ok(json_str) = std::str::from_utf8(&json_bytes) {
            if let Some(url) = extract_json_string_field(json_str, "cover_medium") {
                let unescaped = url.replace("\\/", "/");
                if let Some((host, path)) = split_https_url(&unescaped) {
                    if let Some(img_bytes) = winhttp_get_https(host, path, 2 * 1024 * 1024) {
                        if let Some(decoded) = decode_image_bytes_to_96(&img_bytes) {
                            return Some(decoded);
                        }
                    }
                }
            }
        }
    }

    None
}

fn decode_image_bytes_to_96(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, [u8; 3])> {
    let img = image::load_from_memory(bytes).ok()?;
    let resized = img.resize_to_fill(96, 96, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8();
    let accent = extract_dominant_accent(rgba.as_raw());
    Some((rgba.into_raw(), 96, 96, accent))
}

fn split_https_url(url: &str) -> Option<(&str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let slash = rest.find('/')?;
    Some((&rest[..slash], &rest[slash..]))
}

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let after_key = &json[pos + needle.len()..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start();
    let stripped = after_colon.strip_prefix('"')?;
    let end = stripped.find('"')?;
    Some(stripped[..end].to_string())
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn winhttp_get_https(host: &str, path: &str, max_bytes: usize) -> Option<Vec<u8>> {
    unsafe {
        let ua = wide_null("WindhawkRustIsland/1.1");
        let h_session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            null(),
            null(),
            0,
        );
        if h_session.is_null() {
            return None;
        }
        let host_w = wide_null(host);
        let h_connect = WinHttpConnect(h_session, host_w.as_ptr(), 443, 0);
        if h_connect.is_null() {
            WinHttpCloseHandle(h_session);
            return None;
        }
        let verb = wide_null("GET");
        let path_w = wide_null(path);
        let h_request = WinHttpOpenRequest(
            h_connect,
            verb.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_request.is_null() {
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return None;
        }
        let mut body = Vec::new();
        let ok = WinHttpSendRequest(h_request, null(), 0, null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(h_request, null_mut()) != 0;
        if ok {
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(h_request, &mut avail) == 0 || avail == 0 {
                    break;
                }
                if body.len().saturating_add(avail as usize) > max_bytes {
                    break;
                }
                let start = body.len();
                body.resize(start + avail as usize, 0);
                let mut read: u32 = 0;
                if WinHttpReadData(
                    h_request,
                    body[start..].as_mut_ptr().cast::<c_void>(),
                    avail,
                    &mut read,
                ) == 0
                    || read == 0
                {
                    body.truncate(start);
                    break;
                }
                body.truncate(start + read as usize);
            }
        }
        WinHttpCloseHandle(h_request);
        WinHttpCloseHandle(h_connect);
        WinHttpCloseHandle(h_session);
        if ok && !body.is_empty() {
            Some(body)
        } else {
            None
        }
    }
}
