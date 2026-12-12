use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::NetworkManagement::IpHelper::{GetIfTable, MIB_IFTABLE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};

use crate::state::{now_ms, SharedIslandState};

const MIB_IF_TYPE_LOOPBACK: u32 = 24;
const CF_UNICODETEXT: u32 = 13;

#[link(name = "user32")]
extern "system" {
    fn GetClipboardSequenceNumber() -> u32;
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn GetClipboardData(u_format: u32) -> *mut c_void;
    fn CloseClipboard() -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysInfoCommand {
    SetMasterVolume(u8),
    ToggleMasterMute,
    Shutdown,
}

/// Spawns the lightweight Win32 telemetry, clipboard preview, & Core Audio master volume worker thread.
pub fn spawn_sysinfo_worker(
    state: SharedIslandState,
    rx: mpsc::Receiver<SysInfoCommand>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("island-sysinfo".to_string())
        .spawn(move || {
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            run_sysinfo_loop(&state, &rx);
            if com_ok {
                unsafe {
                    CoUninitialize();
                }
            }
        })
        .expect("failed to spawn island-sysinfo thread")
}

fn run_sysinfo_loop(state: &SharedIslandState, rx: &mpsc::Receiver<SysInfoCommand>) {
    let mut endpoint = get_default_endpoint_volume();
    let mut last_endpoint_retry = Instant::now();

    let mut prev_vol: Option<(u8, bool)> = None;
    let mut prev_charging: Option<bool> = None;
    let mut prev_cpu = read_cpu_times();
    let mut prev_net = read_net_totals();
    let mut last_clip_seq: u32 = 0;
    let mut last_slow_poll = Instant::now() - Duration::from_secs(5);

    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(SysInfoCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(cmd) => apply_volume_command(&mut endpoint, cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        while let Ok(cmd) = rx.try_recv() {
            if cmd == SysInfoCommand::Shutdown {
                return;
            }
            apply_volume_command(&mut endpoint, cmd);
        }

        if endpoint.is_none() && last_endpoint_retry.elapsed() >= Duration::from_secs(3) {
            last_endpoint_retry = Instant::now();
            endpoint = get_default_endpoint_volume();
        }

        // Fast poll (250ms): Master Volume & Mute so Volume HUD pops instantaneously.
        if let Some(ref ep) = endpoint {
            if let Some((vol_pct, muted)) = read_endpoint_volume(ep) {
                let changed_from_prev = prev_vol.map(|p| p != (vol_pct, muted)).unwrap_or(false);
                prev_vol = Some((vol_pct, muted));

                if let Ok(mut snap) = state.write() {
                    let mut dirty = false;
                    if snap.sysinfo.volume_percent != vol_pct {
                        snap.sysinfo.volume_percent = vol_pct;
                        dirty = true;
                    }
                    if snap.sysinfo.is_muted != muted {
                        snap.sysinfo.is_muted = muted;
                        dirty = true;
                    }
                    if changed_from_prev {
                        snap.sysinfo.volume_changed_at_ms = now_ms();
                        dirty = true;
                    }
                    if dirty {
                        snap.bump_revision();
                    }
                }
            } else {
                endpoint = None;
            }
        }

        // Zero-cost clipboard sequence check — only opens clipboard when content actually changed.
        let clip_seq = unsafe { GetClipboardSequenceNumber() };
        if clip_seq != 0 && clip_seq != last_clip_seq {
            last_clip_seq = clip_seq;
            if let Some(snippet) = read_clipboard_text_snippet() {
                if let Ok(mut snap) = state.write() {
                    if snap.clipboard_preview != snippet {
                        snap.clipboard_preview = snippet;
                        snap.bump_revision();
                    }
                }
            }
        }

        // Slow poll (1.5s): Battery, CPU % + sparkline ring, RAM %/GB, Network Down/Up KB/s.
        let elapsed = last_slow_poll.elapsed();
        if elapsed >= Duration::from_millis(1500) {
            let enabled = state
                .read()
                .map(|s| s.settings.enable_system_hud)
                .unwrap_or(true);
            let dt_secs = elapsed.as_secs_f32().max(0.1);
            last_slow_poll = Instant::now();

            if enabled {
                let (battery_percent, is_charging) = read_battery_status();
                let (ram_percent, ram_used_gb, ram_total_gb) = read_ram_info();

                let cur_cpu = read_cpu_times();
                let cpu_percent = match (prev_cpu, cur_cpu) {
                    (Some(p), Some(c)) => compute_cpu_percent(p, c),
                    _ => 0.0,
                };
                prev_cpu = cur_cpu;

                let cur_net = read_net_totals();
                let (net_down_kbps, net_up_kbps) = match (prev_net, cur_net) {
                    (Some((p_in, p_out)), Some((c_in, c_out))) => {
                        let d_in = c_in.wrapping_sub(p_in) as f32 / 1024.0 / dt_secs;
                        let d_out = c_out.wrapping_sub(p_out) as f32 / 1024.0 / dt_secs;
                        (d_in.max(0.0), d_out.max(0.0))
                    }
                    _ => (0.0, 0.0),
                };
                prev_net = cur_net;

                if let Ok(mut snap) = state.write() {
                    let charging_changed = prev_charging
                        .map(|was| was != is_charging)
                        .unwrap_or(false);
                    prev_charging = Some(is_charging);

                    snap.sysinfo.battery_percent = battery_percent;
                    snap.sysinfo.is_charging = is_charging;
                    snap.sysinfo.cpu_percent = cpu_percent;
                    snap.sysinfo.push_cpu_sample(cpu_percent);
                    snap.sysinfo.ram_percent = ram_percent;
                    snap.sysinfo.ram_used_gb = ram_used_gb;
                    snap.sysinfo.ram_total_gb = ram_total_gb;
                    snap.sysinfo.net_down_kbps = net_down_kbps;
                    snap.sysinfo.net_up_kbps = net_up_kbps;

                    if charging_changed && snap.settings.enable_notifications {
                        let pct = battery_percent.unwrap_or(0);
                        let (title, body, color) = if is_charging {
                            (
                                format!("Đang sạc pin • {pct}%"),
                                "Đã kết nối nguồn sạc AC".to_string(),
                                [52, 211, 153],
                            )
                        } else {
                            (
                                format!("Đang dùng pin • {pct}%"),
                                "Đã rút nguồn sạc AC".to_string(),
                                [251, 191, 36],
                            )
                        };
                        snap.push_notification("Power", title, body, color, 3200);
                    }
                    snap.bump_revision();
                }
            }
        }
    }
}

/// Sanitizes raw clipboard text into a clean single-line preview (max 60 Unicode chars).
pub fn sanitize_clipboard_snippet(raw: &str) -> String {
    let mut out = String::new();
    let mut last_was_space = false;
    let mut count = 0usize;

    for ch in raw.chars() {
        let normalized = if ch.is_whitespace() || ch.is_control() {
            ' '
        } else {
            ch
        };
        if normalized == ' ' {
            if out.is_empty() || last_was_space {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        if count >= 60 {
            out.push('…');
            break;
        }
        out.push(normalized);
        count += 1;
    }
    out.trim_end().to_string()
}

fn read_clipboard_text_snippet() -> Option<String> {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if !handle.is_null() {
            let ptr = GlobalLock(handle) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                // Cap scan at 256 UTF-16 code units — we only need the first 60 chars.
                while len < 256 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text = String::from_utf16_lossy(slice);
                GlobalUnlock(handle);
                let snippet = sanitize_clipboard_snippet(&text);
                if snippet.is_empty() {
                    None
                } else {
                    Some(snippet)
                }
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        result
    }
}

fn apply_volume_command(endpoint: &mut Option<IAudioEndpointVolume>, cmd: SysInfoCommand) {
    if endpoint.is_none() {
        *endpoint = get_default_endpoint_volume();
    }
    let Some(ref ep) = endpoint else {
        return;
    };
    unsafe {
        match cmd {
            SysInfoCommand::SetMasterVolume(pct) => {
                let scalar = (pct.min(100) as f32) / 100.0;
                let _ = ep.SetMasterVolumeLevelScalar(scalar, std::ptr::null());
                if pct > 0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
            SysInfoCommand::ToggleMasterMute => {
                if let Ok(muted) = ep.GetMute() {
                    let _ = ep.SetMute(!muted.as_bool(), std::ptr::null());
                }
            }
            SysInfoCommand::Shutdown => {}
        }
    }
}

/// Standalone helper to set Windows master volume (0..=100) from any thread.
#[allow(dead_code)]
pub fn set_master_volume(percent: u8) -> bool {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let ok = if let Some(ep) = get_default_endpoint_volume() {
        let scalar = (percent.min(100) as f32) / 100.0;
        unsafe { ep.SetMasterVolumeLevelScalar(scalar, std::ptr::null()).is_ok() }
    } else {
        false
    };
    if com_ok {
        unsafe {
            CoUninitialize();
        }
    }
    ok
}

/// Standalone helper to toggle Windows master mute from any thread.
#[allow(dead_code)]
pub fn toggle_master_mute() -> bool {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let ok = if let Some(ep) = get_default_endpoint_volume() {
        unsafe {
            if let Ok(muted) = ep.GetMute() {
                ep.SetMute(!muted.as_bool(), std::ptr::null()).is_ok()
            } else {
                false
            }
        }
    } else {
        false
    };
    if com_ok {
        unsafe {
            CoUninitialize();
        }
    }
    ok
}

fn get_default_endpoint_volume() -> Option<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

fn read_endpoint_volume(ep: &IAudioEndpointVolume) -> Option<(u8, bool)> {
    unsafe {
        let scalar = ep.GetMasterVolumeLevelScalar().ok()?;
        let muted = ep.GetMute().ok()?.as_bool();
        let pct = (scalar.clamp(0.0, 1.0) * 100.0).round() as u8;
        Some((pct, muted))
    }
}

fn read_battery_status() -> (Option<u8>, bool) {
    let mut status = SYSTEM_POWER_STATUS::default();
    let ok = unsafe { GetSystemPowerStatus(&mut status).is_ok() };
    if !ok {
        return (None, false);
    }
    let pct = if status.BatteryLifePercent <= 100 {
        Some(status.BatteryLifePercent)
    } else {
        None
    };
    let charging = status.ACLineStatus == 1;
    (pct, charging)
}

fn read_ram_info() -> (f32, f32, f32) {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem).is_ok() } {
        let gb = 1024.0 * 1024.0 * 1024.0_f64;
        let total_gb = (mem.ullTotalPhys as f64 / gb) as f32;
        let used_bytes = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys);
        let used_gb = (used_bytes as f64 / gb) as f32;
        (mem.dwMemoryLoad as f32, used_gb, total_gb)
    } else {
        (0.0, 0.0, 0.0)
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_cpu_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
    }
    Some((
        filetime_to_u64(idle),
        filetime_to_u64(kernel),
        filetime_to_u64(user),
    ))
}

fn compute_cpu_percent(prev: (u64, u64, u64), cur: (u64, u64, u64)) -> f32 {
    let d_idle = cur.0.saturating_sub(prev.0);
    let d_kernel = cur.1.saturating_sub(prev.1);
    let d_user = cur.2.saturating_sub(prev.2);
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(d_idle);
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

fn read_net_totals() -> Option<(u64, u64)> {
    unsafe {
        let mut size: u32 = 0;
        let _ = GetIfTable(None, &mut size, false);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let table_ptr = buf.as_mut_ptr() as *mut MIB_IFTABLE;
        let ret = GetIfTable(Some(table_ptr), &mut size, false);
        if ret != 0 {
            return None;
        }
        let num_entries = (*table_ptr).dwNumEntries as usize;
        let rows_ptr = (*table_ptr).table.as_ptr();
        let mut total_in: u64 = 0;
        let mut total_out: u64 = 0;
        for i in 0..num_entries {
            let row = &*rows_ptr.add(i);
            if row.dwType == MIB_IF_TYPE_LOOPBACK {
                continue;
            }
            total_in = total_in.wrapping_add(row.dwInOctets as u64);
            total_out = total_out.wrapping_add(row.dwOutOctets as u64);
        }
        Some((total_in, total_out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{SystemTelemetry, MAX_CPU_HISTORY_SAMPLES};

    #[test]
    fn test_cpu_sparkline_ring_caps_at_24_samples() {
        let mut tel = SystemTelemetry::default();
        for i in 0..40 {
            tel.push_cpu_sample(i as f32 * 3.0);
        }
        assert_eq!(tel.cpu_history.len(), MAX_CPU_HISTORY_SAMPLES);
        // Oldest kept sample is i=16 (48.0), newest is i=39 (clamped to 100.0).
        assert_eq!(tel.cpu_history[0], 48.0);
        assert_eq!(*tel.cpu_history.last().unwrap(), 100.0);
    }

    #[test]
    fn test_sanitize_clipboard_snippet() {
        assert_eq!(
            sanitize_clipboard_snippet("  hello\r\n\tworld   from  rust "),
            "hello world from rust"
        );
        let long = "a".repeat(80);
        let s = sanitize_clipboard_snippet(&long);
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), 61);
    }
}
