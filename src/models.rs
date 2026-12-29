use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Runtime mode: Standalone pure-Rust WindhawkRust vs Legacy original Windhawk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RuntimeMode {
    #[default]
    Standalone,
    Legacy,
}

impl RuntimeMode {
    pub fn label(&self) -> &'static str {
        match self {
            RuntimeMode::Standalone => "Standalone (Pure Rust)",
            RuntimeMode::Legacy => "Legacy (Original Windhawk)",
        }
    }

    pub fn is_standalone(&self) -> bool {
        matches!(self, RuntimeMode::Standalone)
    }

    pub fn service_name(&self) -> &'static str {
        match self {
            RuntimeMode::Standalone => "WindhawkRust",
            RuntimeMode::Legacy => "Windhawk",
        }
    }
}

/// Paths and configuration discovered from `windhawk.ini` / Standalone defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindhawkPaths {
    pub mode: RuntimeMode,
    pub install_dir: PathBuf,
    pub app_data_dir: PathBuf,
    pub compiler_path: PathBuf,
    pub compiler_exe: PathBuf,
    pub include_dir: PathBuf,
    pub engine_path: PathBuf,
    pub mods_source_dir: PathBuf,
    pub engine_mods_dir: PathBuf,
    pub daemon_exe: PathBuf,
    pub daemon_state_path: PathBuf,
    pub engine_log_path: PathBuf,
    pub registry_root: String,
    pub portable: bool,
    pub app_version: String,
}

impl Default for WindhawkPaths {
    fn default() -> Self {
        let install_dir = PathBuf::from(r"C:\Program Files\Windhawk");
        let app_data_dir = PathBuf::from(r"C:\ProgramData\Windhawk");
        Self {
            mode: RuntimeMode::Legacy,
            compiler_path: install_dir.join("Compiler"),
            compiler_exe: install_dir.join("Compiler").join("bin").join("clang++.exe"),
            include_dir: install_dir.join("Compiler").join("include"),
            engine_path: install_dir.join("Engine").join("1.7.3"),
            mods_source_dir: app_data_dir.join("ModsSource"),
            engine_mods_dir: app_data_dir.join("Engine").join("Mods"),
            daemon_exe: PathBuf::from(r"C:\ProgramData\WindhawkRust\windhawk-rust-daemon.exe"),
            daemon_state_path: PathBuf::from(r"C:\ProgramData\WindhawkRust\Engine\daemon_state.json"),
            engine_log_path: PathBuf::from(r"C:\ProgramData\WindhawkRust\Engine\engine.log"),
            install_dir,
            app_data_dir,
            registry_root: r"SOFTWARE\Windhawk".to_string(),
            portable: false,
            app_version: "1.7.3".to_string(),
        }
    }
}

/// Metadata parsed from `// ==WindhawkMod==` or from the online catalog.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub github: Option<String>,
    pub twitter: Option<String>,
    pub homepage: Option<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub architecture: Vec<String>,
    pub compiler_options: Option<String>,
    pub license: Option<String>,
    pub donate_url: Option<String>,
}

/// Option entry for a dropdown/select setting.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SettingOption {
    pub value: String,
    pub label: String,
}

/// Typed schema for a single Windhawk mod setting.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SettingKind {
    Bool { default: bool },
    Int { default: i64 },
    String { default: String },
    Select { default: String, options: Vec<SettingOption> },
    StringArray { default: Vec<String> },
    IntArray { default: Vec<i64> },
    Object { fields: Vec<SettingSchema> },
    ObjectArray {
        item_fields: Vec<SettingSchema>,
        /// Default entries, one schema list per entry.
        #[serde(default)]
        default: Vec<Vec<SettingSchema>>,
    },
}

/// Definition of a setting item parsed from `// ==WindhawkModSettings==`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingSchema {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: SettingKind,
}

/// Result of parsing a `.wh.cpp` source file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedModSource {
    pub metadata: ModMetadata,
    pub readme: String,
    pub settings_schema: Vec<SettingSchema>,
    pub raw_settings_yaml: String,
}

/// Registry-backed setting value stored under `Engine\Mods\<id>\Settings`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SettingValue {
    String(String),
    Dword(u32),
}

impl SettingValue {
    pub fn as_bool(&self) -> bool {
        match self {
            SettingValue::Dword(v) => *v != 0,
            SettingValue::String(s) => matches!(s.trim().to_lowercase().as_str(), "1" | "true" | "yes"),
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            SettingValue::Dword(v) => (*v as i32) as i64,
            SettingValue::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        }
    }

    pub fn as_str(&self) -> String {
        match self {
            SettingValue::String(s) => s.clone(),
            SettingValue::Dword(v) => v.to_string(),
        }
    }

    pub fn type_label(&self) -> &'static str {
        match self {
            SettingValue::String(_) => "REG_SZ",
            SettingValue::Dword(_) => "REG_DWORD",
        }
    }
}

/// An installed Windhawk mod discovered from Registry + `ModsSource`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstalledMod {
    pub id: String,
    pub metadata: ModMetadata,
    pub disabled: bool,
    pub is_custom: bool,
    pub origin_protected: bool,
    pub origin_source_hash: Option<String>,
    pub library_file_name: String,
    pub version: String,
    pub latest_version: Option<String>,
    pub architecture: String,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub custom_include: Vec<String>,
    pub custom_exclude: Vec<String>,
    pub include_exclude_custom_only: bool,
    pub logging_enabled: bool,
    pub debug_logging_enabled: bool,
    pub settings_change_time: u32,
    pub settings: BTreeMap<String, SettingValue>,
    pub settings_schema: Vec<SettingSchema>,
    pub readme: String,
    pub source_path: Option<PathBuf>,
}

/// Starter C++23 templates for Custom Mod Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ModTemplate {
    #[default]
    Minimal,
    FunctionHook,
    WindowSubclass,
}

impl ModTemplate {
    pub fn label(&self) -> &'static str {
        match self {
            ModTemplate::Minimal => "Minimal (Settings & Log)",
            ModTemplate::FunctionHook => "Function Hook (Wh_SetFunctionHook)",
            ModTemplate::WindowSubclass => "Window Subclass (Taskbar / Win32)",
        }
    }

    pub fn all() -> &'static [ModTemplate] {
        &[
            ModTemplate::Minimal,
            ModTemplate::FunctionHook,
            ModTemplate::WindowSubclass,
        ]
    }
}

/// Pending official mod update discovered from Origin (`https://mods.windhawk.net/catalog.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OriginModUpdate {
    pub mod_id: String,
    pub installed_version: String,
    pub origin_version: String,
}

/// Event entry logged by Realtime Origin Sync.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OriginSyncEvent {
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

/// Persistent configuration & state for Realtime Origin Sync (`C:\ProgramData\WindhawkRust\origin_sync.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OriginSyncConfig {
    pub enabled: bool,
    pub auto_update_official_mods: bool,
    pub sync_api_headers: bool,
    pub check_interval_secs: u64,
    pub last_check_at: Option<String>,
    pub last_etag: Option<String>,
    pub origin_app_version: Option<String>,
    pub pending_updates: Vec<OriginModUpdate>,
    pub recent_events: Vec<OriginSyncEvent>,
}

impl Default for OriginSyncConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_update_official_mods: true,
            sync_api_headers: true,
            check_interval_secs: 300,
            last_check_at: None,
            last_etag: None,
            origin_app_version: None,
            pending_updates: Vec::new(),
            recent_events: Vec::new(),
        }
    }
}

/// Result returned by `origin_sync::check_origin_updates`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OriginCheckReport {
    pub not_modified: bool,
    pub origin_app_version: Option<String>,
    pub catalog_mod_count: usize,
    pub pending_updates: Vec<OriginModUpdate>,
    pub checked_at: String,
}

impl InstalledMod {
    pub fn is_enabled(&self) -> bool {
        !self.disabled
    }

    pub fn display_name(&self) -> &str {
        if !self.metadata.name.is_empty() {
            &self.metadata.name
        } else {
            &self.id
        }
    }

    pub fn has_update(&self) -> bool {
        match &self.latest_version {
            Some(latest) if !latest.is_empty() && !self.version.is_empty() => {
                latest != &self.version
            }
            _ => false,
        }
    }
}

/// A mod entry from the online Windhawk catalog (`https://mods.windhawk.net/catalog.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogMod {
    pub id: String,
    pub featured: bool,
    pub metadata: ModMetadata,
    pub users: u64,
    /// Raw rating on 0..10 scale from catalog.json (divide by 2.0 for 5-star scale).
    pub rating: f64,
    pub rating_users: u64,
    pub rating_breakdown: Vec<u64>,
    pub published_ms: u64,
    pub updated_ms: u64,
    pub default_sorting: f64,
    pub trending_sorting: f64,
}

impl CatalogMod {
    pub fn display_name(&self) -> &str {
        if !self.metadata.name.is_empty() {
            &self.metadata.name
        } else {
            &self.id
        }
    }

    /// Rating normalized to a 0.0..5.0 star scale.
    pub fn stars(&self) -> f64 {
        self.rating / 2.0
    }
}

/// Full online catalog response.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogData {
    pub app_version: String,
    pub mods: Vec<CatalogMod>,
    pub fetched_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogSort {
    #[default]
    Popular,
    Rating,
    Trending,
    Newest,
    RecentlyUpdated,
    Name,
}

impl CatalogSort {
    pub fn label(&self) -> &'static str {
        match self {
            CatalogSort::Popular => "Popular",
            CatalogSort::Rating => "Top Rated",
            CatalogSort::Trending => "Trending",
            CatalogSort::Newest => "Newest",
            CatalogSort::RecentlyUpdated => "Recently Updated",
            CatalogSort::Name => "Name (A-Z)",
        }
    }

    pub fn all() -> &'static [CatalogSort] {
        &[
            CatalogSort::Popular,
            CatalogSort::Rating,
            CatalogSort::Trending,
            CatalogSort::Newest,
            CatalogSort::RecentlyUpdated,
            CatalogSort::Name,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogFilter {
    #[default]
    All,
    Installed,
    NotInstalled,
    Featured,
}

impl CatalogFilter {
    pub fn label(&self) -> &'static str {
        match self {
            CatalogFilter::All => "All Mods",
            CatalogFilter::Installed => "Installed",
            CatalogFilter::NotInstalled => "Not Installed",
            CatalogFilter::Featured => "Featured",
        }
    }
}

/// Result of compiling a `.wh.cpp` mod with Windhawk's Clang compiler.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompileResult {
    pub success: bool,
    pub mod_id: String,
    pub architectures: Vec<String>,
    pub output_files: Vec<PathBuf>,
    pub command_lines: Vec<String>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub dry_run: bool,
}

/// Information about a running Windows process.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub exe_path: String,
    pub memory_mb: f64,
}

/// Windhawk application-level settings (`HKLM\SOFTWARE\Windhawk\Settings`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppSettings {
    pub language: String,
    pub logging_verbosity: u32,
    pub hide_tray_icon: bool,
    pub always_compile_mods_locally: bool,
    pub dont_auto_show_toolkit: bool,
    pub disable_toolkit_hotkey: bool,
    pub mod_tasks_dialog_delay: u32,
    pub safe_mode: bool,
    /// Standalone only: stop the service from installing new Windhawk Rust releases.
    #[serde(default)]
    pub disable_app_auto_update: bool,
}

/// Windhawk engine-level settings (`HKLM\SOFTWARE\Windhawk\Engine\Settings`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineSettings {
    pub logging_verbosity: u32,
    pub include: String,
    pub exclude: String,
    pub thread_attach_exempt: String,
    pub inject_into_critical_processes: bool,
    pub inject_into_incompatible_programs: bool,
    pub inject_into_games: bool,
}

/// Information about a process injected by the standalone Rust daemon.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InjectedProcessInfo {
    pub pid: u32,
    #[serde(alias = "exe_name")]
    pub name: String,
    pub exe_path: String,
    pub injected_at: String,
    #[serde(alias = "matched_mods")]
    pub mods: Vec<String>,
}

/// Structured log entry written by `windhawk-rust-daemon.exe`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonLogEntry {
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

impl DaemonLogEntry {
    pub fn format_line(&self) -> String {
        if self.timestamp.is_empty() && self.level.is_empty() {
            self.message.clone()
        } else {
            format!("[{}] [{}] {}", self.timestamp, self.level, self.message)
        }
    }
}

/// Live state written by `windhawk-rust-daemon.exe` to `daemon_state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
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
    pub injected_processes: Vec<InjectedProcessInfo>,
    pub recent_logs: Vec<DaemonLogEntry>,
}

impl DaemonState {
    pub fn is_paused(&self) -> bool {
        self.paused || self.status.eq_ignore_ascii_case("paused")
    }
}

/// Overall Windhawk engine, service, and environment status.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineStatus {
    pub service_status: String,
    pub service_running: bool,
    pub standalone_service_status: String,
    pub standalone_service_running: bool,
    pub legacy_service_status: String,
    pub legacy_service_running: bool,
    pub standalone_migrated: bool,
    pub legacy_present: bool,
    pub rust_engine_dll_present: bool,
    pub rust_engine_lib_present: bool,
    pub compiler_ready: bool,
    pub daemon_exe_present: bool,
    pub daemon_state: Option<DaemonState>,
    pub recent_logs: Vec<String>,
    pub windhawk_processes: Vec<ProcessInfo>,
    pub is_admin: bool,
    pub paths: WindhawkPaths,
    pub app_settings: AppSettings,
    pub engine_settings: EngineSettings,
}
