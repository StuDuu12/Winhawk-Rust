use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

pub const DEFAULT_APPDATA_DIR: &str = r"C:\ProgramData\WindhawkRust";
pub const DEFAULT_REGISTRY_ROOT: &str = r"SOFTWARE\WindhawkRust";
pub const LEGACY_INSTALL_DIR: &str = r"C:\Program Files\Windhawk";
pub const LEGACY_APPDATA_DIR: &str = r"C:\ProgramData\Windhawk";
pub const LEGACY_REGISTRY_ROOT: &str = r"SOFTWARE\Windhawk";
pub const SERVICE_NAME: &str = "WindhawkRust";

const MAX_RECENT_LOGS: usize = 64;

/// Ask Windows to trim unused pages from this process's working set to minimize RAM footprint.
pub fn trim_process_working_set() {
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Standalone directory & registry layout for Windhawk Rust.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StandalonePaths {
    pub app_data_dir: PathBuf,
    pub engine_dir: PathBuf,
    pub engine_64_dir: PathBuf,
    pub engine_dll_path: PathBuf,
    pub engine_lib_path: PathBuf,
    pub engine_mods_dir: PathBuf,
    pub engine_mods_64_dir: PathBuf,
    pub mods_source_dir: PathBuf,
    pub include_dir: PathBuf,
    pub state_file_path: PathBuf,
    pub log_file_path: PathBuf,
    pub origin_sync_path: PathBuf,
    pub registry_root: String,
}

impl StandalonePaths {
    pub fn from_root(app_data_dir: PathBuf, registry_root: String) -> Self {
        let engine_dir = app_data_dir.join("Engine");
        let engine_64_dir = engine_dir.join("64");
        let engine_dll_path = engine_64_dir.join("windhawk.dll");
        let engine_lib_path = engine_64_dir.join("windhawk.lib");
        let engine_mods_dir = engine_dir.join("Mods");
        let engine_mods_64_dir = engine_mods_dir.join("64");
        let mods_source_dir = app_data_dir.join("ModsSource");
        let include_dir = app_data_dir.join("Include");
        let state_file_path = engine_dir.join("daemon_state.json");
        let log_file_path = engine_dir.join("daemon.log");
        let origin_sync_path = app_data_dir.join("origin_sync.json");

        Self {
            app_data_dir,
            engine_dir,
            engine_64_dir,
            engine_dll_path,
            engine_lib_path,
            engine_mods_dir,
            engine_mods_64_dir,
            mods_source_dir,
            include_dir,
            state_file_path,
            log_file_path,
            origin_sync_path,
            registry_root,
        }
    }

    /// Resolve standalone paths using environment overrides (`WINDHAWK_RUST_APPDATA`,
    /// `WINDHAWK_RUST_REG_ROOT`) or standard `%ProgramData%\WindhawkRust` + `SOFTWARE\WindhawkRust`.
    pub fn discover() -> Self {
        let app_data_dir = std::env::var_os("WINDHAWK_RUST_APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("ProgramData")
                    .map(|pd| PathBuf::from(pd).join("WindhawkRust"))
                    .unwrap_or_else(|| PathBuf::from(DEFAULT_APPDATA_DIR))
            });

        let registry_root = std::env::var("WINDHAWK_RUST_REG_ROOT")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_REGISTRY_ROOT.to_string());

        Self::from_root(app_data_dir, registry_root)
    }

    /// Find the best available `windhawk.dll` path (explicit override -> standalone Engine\64 -> exe dir).
    pub fn resolve_engine_dll(&self, explicit_override: Option<&Path>) -> PathBuf {
        if let Some(p) = explicit_override {
            return p.to_path_buf();
        }
        if self.engine_dll_path.exists() {
            return self.engine_dll_path.clone();
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidates = [
                    dir.join("Engine").join("64").join("windhawk.dll"),
                    dir.join("windhawk.dll"),
                ];
                for c in candidates {
                    if c.exists() {
                        return c;
                    }
                }
            }
        }
        self.engine_dll_path.clone()
    }
}

impl Default for StandalonePaths {
    fn default() -> Self {
        Self::discover()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InjectedProcessEntry {
    pub pid: u32,
    pub exe_name: String,
    pub exe_path: String,
    pub injected_at: String,
    pub matched_mods: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonLogEntry {
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonState {
    pub daemon_pid: u32,
    pub mode: String,
    pub status: String,
    pub safe_mode: bool,
    pub paused: bool,
    pub engine_dll_path: String,
    pub engine_dll_exists: bool,
    pub started_at: String,
    pub updated_at: String,
    pub active_mod_count: usize,
    pub injected_processes: Vec<InjectedProcessEntry>,
    pub recent_logs: Vec<DaemonLogEntry>,
}

impl DaemonState {
    pub fn new(mode: &str, engine_dll_path: &Path) -> Self {
        let now = now_rfc3339();
        Self {
            daemon_pid: std::process::id(),
            mode: mode.to_string(),
            status: "running".to_string(),
            safe_mode: false,
            paused: false,
            engine_dll_path: engine_dll_path.display().to_string(),
            engine_dll_exists: engine_dll_path.exists(),
            started_at: now.clone(),
            updated_at: now,
            active_mod_count: 0,
            injected_processes: Vec::new(),
            recent_logs: Vec::new(),
        }
    }
}

pub fn now_rfc3339() -> String {
    let now: DateTime<Utc> = Utc::now();
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Rolling in-memory log buffer that also optionally appends to `daemon.log`.
pub struct LogRing {
    entries: VecDeque<DaemonLogEntry>,
    log_file: Option<PathBuf>,
    echo_stderr: bool,
}

impl LogRing {
    pub fn new(log_file: Option<PathBuf>, echo_stderr: bool) -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_RECENT_LOGS),
            log_file,
            echo_stderr,
        }
    }

    pub fn push(&mut self, level: &str, message: impl Into<String>) {
        let msg = message.into();
        let ts = now_rfc3339();
        if self.echo_stderr {
            eprintln!("[{ts}] [{level}] {msg}");
        }
        if let Some(path) = &self.log_file {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                use std::io::Write;
                let _ = writeln!(f, "[{ts}] [{level}] {msg}");
            }
        }
        if self.entries.len() >= MAX_RECENT_LOGS {
            self.entries.pop_front();
        }
        self.entries.push_back(DaemonLogEntry {
            timestamp: ts,
            level: level.to_string(),
            message: msg,
        });
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.push("info", message);
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        self.push("warn", message);
    }

    pub fn error(&mut self, message: impl Into<String>) {
        self.push("error", message);
    }

    pub fn snapshot(&self) -> Vec<DaemonLogEntry> {
        self.entries.iter().cloned().collect()
    }
}

/// Atomically persist `daemon_state.json` (write temp file + rename, with direct fallback).
pub fn write_daemon_state(path: &Path, state: &DaemonState) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(state).context("Failed to serialize DaemonState")?;
    let tmp_path = path.with_extension("json.tmp");

    if std::fs::write(&tmp_path, &json).is_ok() {
        if std::fs::rename(&tmp_path, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp_path);
    }

    std::fs::write(path, json)
        .with_context(|| format!("Failed to write state file {}", path.display()))?;
    Ok(())
}

/// Read the latest `daemon_state.json` if present and valid.
pub fn read_daemon_state(path: &Path) -> Option<DaemonState> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_daemon_state_roundtrip_atomic_write() {
        let tmp = std::env::temp_dir().join(format!(
            "wh_daemon_state_test_{}.json",
            std::process::id()
        ));
        let mut state = DaemonState::new("foreground", Path::new(r"C:\ProgramData\WindhawkRust\Engine\64\windhawk.dll"));
        state.active_mod_count = 7;
        state.injected_processes.push(InjectedProcessEntry {
            pid: 4242,
            exe_name: "explorer.exe".to_string(),
            exe_path: r"C:\Windows\explorer.exe".to_string(),
            injected_at: now_rfc3339(),
            matched_mods: vec!["taskbar-dock-animation".to_string()],
        });
        state.recent_logs.push(DaemonLogEntry {
            timestamp: now_rfc3339(),
            level: "info".to_string(),
            message: "Injected explorer.exe".to_string(),
        });

        write_daemon_state(&tmp, &state).expect("write_daemon_state");
        let loaded = read_daemon_state(&tmp).expect("read_daemon_state");
        assert_eq!(loaded.daemon_pid, state.daemon_pid);
        assert_eq!(loaded.active_mod_count, 7);
        assert_eq!(loaded.injected_processes.len(), 1);
        assert_eq!(loaded.injected_processes[0].exe_name, "explorer.exe");
        assert_eq!(loaded.recent_logs.len(), 1);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_trim_process_working_set_safe() {
        trim_process_working_set();
    }
}
