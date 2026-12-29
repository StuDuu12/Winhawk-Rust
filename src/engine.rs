use crate::compiler::resolve_clang_exe;
use crate::models::{DaemonState, EngineStatus, ProcessInfo, RuntimeMode, WindhawkPaths};
use crate::windhawk_store::{
    discover_standalone_paths,
    has_legacy_windhawk, is_elevated, is_standalone_migrated, read_app_settings,
    read_engine_settings, STANDALONE_APP_DATA_DIR,
};
use anyhow::{bail, Context, Result};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Query any Windows service status via `sc.exe query <service_name>`.
pub fn query_service(service_name: &str) -> (String, bool) {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = service_name;
        return ("Cross-Platform Mode".to_string(), true);
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("sc.exe");
        cmd.args(["query", service_name]);
        let output = hide_window(&mut cmd).output();

        let Ok(out) = output else {
            return ("Unknown".to_string(), false);
        };

        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            return ("Not Installed".to_string(), false);
        }

        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("STATE") {
                if trimmed.contains("RUNNING") {
                    return ("Running".to_string(), true);
                } else if trimmed.contains("STOPPED") {
                    return ("Stopped".to_string(), false);
                } else if trimmed.contains("START_PENDING") {
                    return ("Starting".to_string(), false);
                } else if trimmed.contains("STOP_PENDING") {
                    return ("Stopping".to_string(), false);
                } else if trimmed.contains("PAUSED") {
                    return ("Paused".to_string(), false);
                }
            }
        }

        ("Unknown".to_string(), false)
    }
}

/// Query the legacy Windows `Windhawk` service status.
pub fn query_windhawk_service() -> (String, bool) {
    query_service("Windhawk")
}

/// Query the standalone `WindhawkRust` Windows service status.
pub fn query_standalone_service() -> (String, bool) {
    query_service("WindhawkRust")
}

/// Parse CSV fields from a `tasklist /FO CSV /NH` output line.
fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    current.push('"');
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                fields.push(std::mem::take(&mut current));
            }
            other => current.push(other),
        }
    }
    fields.push(current);
    fields
}

fn parse_memory_mb(mem_field: &str) -> f64 {
    let digits: String = mem_field.chars().filter(|c| c.is_ascii_digit()).collect();
    let kb: f64 = digits.parse().unwrap_or(0.0);
    kb / 1024.0
}

/// List all running processes (Windows `tasklist` or Unix `ps`).
pub fn list_running_processes() -> Vec<ProcessInfo> {
    #[cfg(not(target_os = "windows"))]
    {
        let Ok(out) = Command::new("ps").args(["-eo", "pid,rss,comm"]).output() else {
            return Vec::new();
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut procs = Vec::new();
        for line in stdout.lines().skip(1) {
            let mut parts = line.split_whitespace();
            if let (Some(pid_s), Some(rss_s), Some(comm)) = (parts.next(), parts.next(), parts.next()) {
                let pid = pid_s.parse::<u32>().unwrap_or(0);
                let kb = rss_s.parse::<f64>().unwrap_or(0.0);
                procs.push(ProcessInfo {
                    pid,
                    name: comm.to_string(),
                    exe_path: String::new(),
                    memory_mb: kb / 1024.0,
                });
            }
        }
        return procs;
    }
    #[cfg(target_os = "windows")]
    {
    let mut cmd = Command::new("tasklist.exe");
    cmd.args(["/FO", "CSV", "/NH"]);
    let output = hide_window(&mut cmd).output();

    let Ok(out) = output else {
        return Vec::new();
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut procs = Vec::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('"') {
            continue;
        }
        let cols = parse_csv_line(trimmed);
        if cols.len() >= 5 {
            let name = cols[0].clone();
            let pid: u32 = cols[1].trim().parse().unwrap_or(0);
            let memory_mb = parse_memory_mb(&cols[4]);
            if pid > 0 {
                procs.push(ProcessInfo {
                    pid,
                    name,
                    exe_path: String::new(),
                    memory_mb,
                });
            }
        }
    }

    procs.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    procs
    }
}

/// List running Windhawk / WindhawkRust processes (`*windhawk*` or `*winhawk*`).
pub fn list_windhawk_processes() -> Vec<ProcessInfo> {
    let mut procs: Vec<ProcessInfo> = list_running_processes()
        .into_iter()
        .filter(|p| {
            let low = p.name.to_lowercase();
            low.contains("windhawk") || low.contains("winhawk")
        })
        .collect();
    procs.sort_by_key(|p| p.pid);
    procs
}

/// Read live daemon state JSON written by `windhawk-rust-daemon.exe`.
pub fn read_daemon_state(paths: &WindhawkPaths) -> Option<DaemonState> {
    let state_path = if paths.daemon_state_path.exists() {
        paths.daemon_state_path.clone()
    } else {
        PathBuf::from(STANDALONE_APP_DATA_DIR)
            .join("Engine")
            .join("daemon_state.json")
    };
    let text = std::fs::read_to_string(state_path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Read the last `max_lines` of `daemon.log` and `engine.log`.
pub fn read_engine_logs(paths: &WindhawkPaths, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let candidates = [
        PathBuf::from(STANDALONE_APP_DATA_DIR)
            .join("Engine")
            .join("daemon.log"),
        paths.engine_log_path.clone(),
        PathBuf::from(STANDALONE_APP_DATA_DIR)
            .join("Engine")
            .join("engine.log"),
    ];

    for log_path in candidates {
        if let Ok(content) = std::fs::read_to_string(&log_path) {
            for l in content.lines() {
                lines.push(l.to_string());
            }
            if !lines.is_empty() {
                break;
            }
        }
    }

    if lines.len() > max_lines {
        let start = lines.len() - max_lines;
        lines.drain(0..start);
    }
    lines
}

fn is_daemon_alive(pid: u32, processes: &[ProcessInfo]) -> bool {
    processes
        .iter()
        .any(|p| p.pid == pid && p.name.eq_ignore_ascii_case("windhawk-rust-daemon.exe"))
}

/// Collect full Windhawk / WindhawkRust engine, service, daemon, process, admin, and settings status.
pub fn get_engine_status(paths: &WindhawkPaths) -> EngineStatus {
    let (standalone_service_status, standalone_service_running) = query_standalone_service();
    let (legacy_service_status, legacy_service_running) = query_windhawk_service();

    let windhawk_processes = list_windhawk_processes();
    // The file stays behind when the daemon stops, and then must not count as a running engine.
    let daemon_state =
        read_daemon_state(paths).filter(|s| is_daemon_alive(s.daemon_pid, &windhawk_processes));
    let daemon_running = daemon_state
        .as_ref()
        .map(|s| s.daemon_pid > 0 && !s.is_paused() && !s.status.eq_ignore_ascii_case("stopped"))
        .unwrap_or(false);

    let (service_status, service_running) = match paths.mode {
        RuntimeMode::Standalone => {
            if standalone_service_running {
                (standalone_service_status.clone(), true)
            } else if daemon_running {
                ("Running (Daemon)".to_string(), true)
            } else {
                (standalone_service_status.clone(), false)
            }
        }
        RuntimeMode::Legacy => (legacy_service_status.clone(), legacy_service_running),
    };

    let is_admin = is_elevated(paths);
    let app_settings = read_app_settings(paths);
    let engine_settings = read_engine_settings(paths);

    let standalone_engine_dir = PathBuf::from(STANDALONE_APP_DATA_DIR)
        .join("Engine")
        .join("64");
    let rust_engine_dll_present = standalone_engine_dir.join("windhawk.dll").exists()
        || paths.engine_path.join("64").join("windhawk.dll").exists();
    let rust_engine_lib_present = standalone_engine_dir.join("windhawk.lib").exists()
        || paths.engine_path.join("64").join("windhawk.lib").exists();

    let compiler_ready = resolve_clang_exe(paths).exists();
    let daemon_exe_present = paths.daemon_exe.exists();

    let mut recent_logs: Vec<String> = daemon_state
        .as_ref()
        .map(|ds| ds.recent_logs.iter().map(|e| e.format_line()).collect())
        .unwrap_or_default();
    if recent_logs.is_empty() {
        recent_logs = read_engine_logs(paths, 80);
    }

    EngineStatus {
        service_status,
        service_running,
        standalone_service_status,
        standalone_service_running,
        legacy_service_status,
        legacy_service_running,
        standalone_migrated: is_standalone_migrated(),
        legacy_present: has_legacy_windhawk(),
        rust_engine_dll_present,
        rust_engine_lib_present,
        compiler_ready,
        daemon_exe_present,
        daemon_state,
        recent_logs,
        windhawk_processes,
        is_admin,
        paths: paths.clone(),
        app_settings,
        engine_settings,
    }
}

/// Run a synchronous CLI command on `windhawk-rust-daemon.exe` and return combined output.
pub fn run_daemon_command(paths: &WindhawkPaths, args: &[&str]) -> Result<String> {
    if !paths.daemon_exe.exists() {
        bail!(
            "windhawk-rust-daemon.exe not found at {}",
            paths.daemon_exe.display()
        );
    }

    let mut cmd = Command::new(&paths.daemon_exe);
    cmd.args(args);
    let output = hide_window(&mut cmd)
        .output()
        .with_context(|| format!("Failed to run {} {:?}", paths.daemon_exe.display(), args))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let combined = match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("{}\n{}", stdout, stderr),
        (false, true) => stdout,
        (true, false) => stderr,
        (true, true) => String::new(),
    };

    if !output.status.success() {
        bail!(
            "Daemon command {:?} failed ({}): {}",
            args,
            output.status,
            combined
        );
    }

    Ok(combined)
}

/// Run 1-click migration from legacy Windhawk into Standalone `WindhawkRust`.
pub fn migrate_from_legacy(paths: &WindhawkPaths) -> Result<String> {
    run_daemon_command(paths, &["--migrate"])
}

/// Install and start the standalone `WindhawkRust` Windows Service.
pub fn install_and_start_standalone_service(paths: &WindhawkPaths) -> Result<String> {
    let mut out = String::new();
    let install_res = run_daemon_command(paths, &["--install-service"]);
    if let Ok(s) = install_res {
        if !s.is_empty() {
            out.push_str(&s);
            out.push('\n');
        }
    }
    let start_out = run_daemon_command(paths, &["--start-service"])?;
    out.push_str(&start_out);
    Ok(out.trim().to_string())
}

/// Exists once the app has set up the service by itself.
const SERVICE_SET_UP_MARKER: &str = "service_set_up";

fn should_set_up_service(status: &str, original_running: bool, already_done: bool) -> bool {
    status == "Not Installed" && !original_running && !already_done
}

/// True on a new install: without the service no mod is ever loaded. Only once, so the user can
/// uninstall the service, and not next to a running original Windhawk, which may load the same mods.
pub fn needs_service_setup(paths: &WindhawkPaths) -> bool {
    paths.mode.is_standalone()
        && should_set_up_service(
            &query_standalone_service().0,
            query_windhawk_service().1,
            paths.app_data_dir.join(SERVICE_SET_UP_MARKER).exists(),
        )
}

pub fn set_up_service(paths: &WindhawkPaths) -> Result<String> {
    let out = install_and_start_standalone_service(paths)?;
    let _ = std::fs::write(paths.app_data_dir.join(SERVICE_SET_UP_MARKER), "");
    Ok(out)
}

/// Stop the standalone `WindhawkRust` Windows Service (and eject injected mods).
pub fn stop_standalone_service(paths: &WindhawkPaths) -> Result<String> {
    let _ = run_daemon_command(paths, &["--eject-all"]);
    run_daemon_command(paths, &["--stop-service"])
}

/// Restart the standalone service so running processes switch to a newly deployed engine.
pub fn restart_standalone_service_if_running() -> Result<String> {
    if !query_standalone_service().1 {
        return Ok("Engine files updated.".to_string());
    }
    let paths = discover_standalone_paths();
    stop_standalone_service(&paths)?;
    run_daemon_command(&paths, &["--start-service"])
}

/// Uninstall the standalone `WindhawkRust` Windows Service.
pub fn uninstall_standalone_service(paths: &WindhawkPaths) -> Result<String> {
    let _ = run_daemon_command(paths, &["--eject-all"]);
    run_daemon_command(paths, &["--uninstall-service"])
}

/// Signal all processes injected by the standalone Rust engine to unload mods cleanly.
pub fn eject_all_standalone_mods(paths: &WindhawkPaths) -> Result<String> {
    run_daemon_command(paths, &["--eject-all"])
}

/// Launch the standalone system tray icon (`windhawk-rust-daemon.exe --tray`).
pub fn launch_daemon_tray(paths: &WindhawkPaths) -> Result<()> {
    if !paths.daemon_exe.exists() {
        bail!(
            "windhawk-rust-daemon.exe not found at {}",
            paths.daemon_exe.display()
        );
    }
    let mut cmd = Command::new(&paths.daemon_exe);
    cmd.arg("--tray");
    hide_window(&mut cmd)
        .spawn()
        .with_context(|| format!("Failed to launch {} --tray", paths.daemon_exe.display()))?;
    Ok(())
}

/// Launch the standalone injector daemon in foreground mode (`windhawk-rust-daemon.exe --run`).
pub fn launch_daemon_foreground(paths: &WindhawkPaths) -> Result<()> {
    if !paths.daemon_exe.exists() {
        bail!(
            "windhawk-rust-daemon.exe not found at {}",
            paths.daemon_exe.display()
        );
    }
    let mut cmd = Command::new(&paths.daemon_exe);
    cmd.arg("--run");
    hide_window(&mut cmd)
        .spawn()
        .with_context(|| format!("Failed to launch {} --run", paths.daemon_exe.display()))?;
    Ok(())
}

/// Stop the original legacy `Windhawk` Windows service + tray so Standalone mode can run solo.
pub fn stop_legacy_windhawk_service() -> Result<String> {
    let legacy_exe = PathBuf::from(r"C:\Program Files\Windhawk\windhawk.exe");
    if legacy_exe.exists() {
        let mut cmd = Command::new(&legacy_exe);
        cmd.args(["-exit", "-wait"]);
        let _ = hide_window(&mut cmd).output();
    }

    let mut sc_cmd = Command::new("sc.exe");
    sc_cmd.args(["stop", "Windhawk"]);
    let output = hide_window(&mut sc_cmd)
        .output()
        .context("Failed to execute sc.exe stop Windhawk")?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() && !stdout.contains("1062") {
        // 1062 = service already stopped
        bail!(
            "Failed to stop legacy Windhawk service (Administrator required): {} {}",
            stdout,
            stderr
        );
    }
    Ok(if stdout.is_empty() {
        "Legacy Windhawk service stopped.".to_string()
    } else {
        stdout
    })
}

/// Start the original legacy `Windhawk` Windows service.
pub fn start_legacy_windhawk_service() -> Result<String> {
    let mut sc_cmd = Command::new("sc.exe");
    sc_cmd.args(["start", "Windhawk"]);
    let output = hide_window(&mut sc_cmd)
        .output()
        .context("Failed to execute sc.exe start Windhawk")?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() && !stdout.contains("1056") {
        // 1056 = already running
        bail!(
            "Failed to start legacy Windhawk service (Administrator required): {} {}",
            stdout,
            stderr
        );
    }
    Ok(if stdout.is_empty() {
        "Legacy Windhawk service started.".to_string()
    } else {
        stdout
    })
}

/// Trigger a safe restart of Windhawk (or Standalone WindhawkRust service).
pub fn restart_windhawk(paths: &WindhawkPaths, tray_only: bool) -> Result<()> {
    if paths.mode == RuntimeMode::Standalone {
        let _ = stop_standalone_service(paths);
        install_and_start_standalone_service(paths)?;
        if tray_only {
            let _ = launch_daemon_tray(paths);
        }
        return Ok(());
    }

    let exe = paths.install_dir.join("windhawk.exe");
    if !exe.exists() {
        bail!("windhawk.exe not found at {}", exe.display());
    }

    let mut cmd = Command::new(&exe);
    cmd.arg("-restart");
    if tray_only {
        cmd.arg("-tray-only");
    }
    cmd.spawn()
        .with_context(|| format!("Failed to launch {}", exe.display()))?;
    Ok(())
}

/// Notify the running Windhawk tray/engine that app settings changed.
pub fn notify_app_settings_changed(paths: &WindhawkPaths) -> Result<()> {
    if paths.mode == RuntimeMode::Standalone {
        // Standalone engine reads registry live; no separate CLI notification required.
        return Ok(());
    }
    let exe = paths.install_dir.join("windhawk.exe");
    if !exe.exists() {
        bail!("windhawk.exe not found at {}", exe.display());
    }
    let mut cmd = Command::new(&exe);
    cmd.arg("-app-settings-changed");
    hide_window(&mut cmd)
        .spawn()
        .with_context(|| format!("Failed to notify {}", exe.display()))?;
    Ok(())
}

/// Launch Windhawk in Safe Mode (`windhawk.exe -safe-mode` or eject all in Standalone).
pub fn launch_windhawk_safe_mode(paths: &WindhawkPaths) -> Result<()> {
    if paths.mode == RuntimeMode::Standalone {
        let _ = eject_all_standalone_mods(paths);
        return Ok(());
    }
    let exe = paths.install_dir.join("windhawk.exe");
    if !exe.exists() {
        bail!("windhawk.exe not found at {}", exe.display());
    }
    Command::new(&exe)
        .arg("-safe-mode")
        .spawn()
        .with_context(|| format!("Failed to launch {} -safe-mode", exe.display()))?;
    Ok(())
}

/// Signal `Global\WindhawkRustReloadEvent` and `Local\WindhawkRustReloadEvent`
/// so the standalone Rust daemon and injected engines reload mods immediately.
pub fn signal_reload_event() {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenEventW(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                lp_name: *const u16,
            ) -> *mut core::ffi::c_void;
            fn SetEvent(h_event: *mut core::ffi::c_void) -> i32;
            fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
        }
        const EVENT_MODIFY_STATE: u32 = 0x0002;
        for name in [
            "Global\\WindhawkRustReloadEvent\0",
            "Local\\WindhawkRustReloadEvent\0",
        ] {
            let wide: Vec<u16> = name.encode_utf16().collect();
            unsafe {
                let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
                if !h.is_null() {
                    let _ = SetEvent(h);
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

/// Trim the current process's working set RAM on Windows using
/// `SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)`.
///
/// Safe to call when the UI is minimized or idle (rate-limit in the caller so it
/// does not run repeatedly during active interaction).
pub fn trim_process_working_set() {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
            fn SetProcessWorkingSetSize(
                h_process: *mut core::ffi::c_void,
                dw_minimum_working_set_size: usize,
                dw_maximum_working_set_size: usize,
            ) -> i32;
        }
        unsafe {
            let proc_handle = GetCurrentProcess();
            let _ = SetProcessWorkingSetSize(proc_handle, usize::MAX, usize::MAX);
        }
    }
}

/// Relaunch the current `winhawk-rust.exe` with Administrator privileges via Windows UAC.
pub fn relaunch_as_admin() -> Result<()> {
    #[cfg(not(target_os = "windows"))]
    {
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe().context("Failed to locate current executable")?;
        let exe_str = exe.to_string_lossy().replace('\'', "''");
        let script = format!("Start-Process -FilePath '{}' -Verb RunAs", exe_str);
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]);
        hide_window(&mut cmd)
            .spawn()
            .context("Failed to request UAC elevation")?;
        Ok(())
    }
}

#[cfg(test)]
mod service_setup_tests {
    use super::{is_daemon_alive, should_set_up_service};
    use crate::models::ProcessInfo;

    #[test]
    fn leftover_daemon_state_is_not_a_running_engine() {
        let process = |pid, name: &str| ProcessInfo {
            pid,
            name: name.to_string(),
            exe_path: String::new(),
            memory_mb: 0.0,
        };
        let processes = [process(7, "windhawk-rust-daemon.exe"), process(8, "WindhawkRust.exe")];
        assert!(is_daemon_alive(7, &processes));
        assert!(!is_daemon_alive(8, &processes), "PID reused by another program");
        assert!(!is_daemon_alive(9, &processes));
    }

    #[test]
    fn service_is_set_up_only_on_a_new_install() {
        assert!(should_set_up_service("Not Installed", false, false));
        assert!(!should_set_up_service("Not Installed", false, true), "user uninstalled it");
        assert!(!should_set_up_service("Not Installed", true, false), "original Windhawk runs");
        for status in ["Stopped", "Running", "Unknown", "Cross-Platform Mode"] {
            assert!(!should_set_up_service(status, false, false), "{status}");
        }
    }
}
