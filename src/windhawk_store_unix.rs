//! Cross-platform (macOS / Linux / Ubuntu) JSON-backed store for Windhawk Rust.
//! Replaces Windows Registry (`HKLM\SOFTWARE\WindhawkRust`) with `~/.config/windhawk-rust/`
//! and drives the native cross-platform Dynamic Island (`windhawk-rust-island`) live.

use crate::mod_parser::parse_mod_source;
use crate::models::{
    AppSettings, CompileResult, EngineSettings, InstalledMod, ModMetadata, ModTemplate,
    RuntimeMode, SettingValue, WindhawkPaths,
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const STANDALONE_APP_DATA_DIR: &str = ".config/windhawk-rust";
pub const STANDALONE_REGISTRY_ROOT: &str = "unix://windhawk-rust";

const EMBEDDED_ISLAND_MOD: &str = include_str!("../mods/local-dynamic-island.wh.cpp");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UnixModRecord {
    pub disabled: bool,
    pub version: String,
    pub settings: BTreeMap<String, SettingValue>,
    pub settings_change_time: u32,
    pub logging_enabled: bool,
    pub debug_logging_enabled: bool,
    pub custom_include: Vec<String>,
    pub custom_exclude: Vec<String>,
    pub include_exclude_custom_only: bool,
    pub origin_protected: bool,
    pub origin_source_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UnixStoreData {
    pub mods: BTreeMap<String, UnixModRecord>,
    pub app_settings: AppSettings,
    pub engine_settings: EngineSettings,
}

fn unix_timestamp_u32() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

fn config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("windhawk-rust");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".config").join("windhawk-rust")
}

fn store_json_path(paths: &WindhawkPaths) -> PathBuf {
    paths.app_data_dir.join("store.json")
}

fn island_settings_json_path(paths: &WindhawkPaths) -> PathBuf {
    paths.app_data_dir.join("island_settings.json")
}

fn ensure_default_island_mod(paths: &WindhawkPaths, store: &mut UnixStoreData) {
    let _ = std::fs::create_dir_all(&paths.mods_source_dir);
    let src_path = paths.mods_source_dir.join("local-dynamic-island.wh.cpp");
    if !src_path.exists() {
        let _ = std::fs::write(&src_path, EMBEDDED_ISLAND_MOD);
    }
    if !store.mods.contains_key("local-dynamic-island") {
        let mut settings = BTreeMap::new();
        settings.insert(
            "styleTheme".to_string(),
            SettingValue::String("apple_oled".to_string()),
        );
        settings.insert(
            "notchShape".to_string(),
            SettingValue::String("macbook_notch".to_string()),
        );
        settings.insert(
            "accentMode".to_string(),
            SettingValue::String("album".to_string()),
        );
        settings.insert(
            "idleMode".to_string(),
            SettingValue::String("stealth".to_string()),
        );
        settings.insert("enableMedia".to_string(), SettingValue::Dword(1));
        settings.insert("enableNotifications".to_string(), SettingValue::Dword(1));
        settings.insert("enableSystemHud".to_string(), SettingValue::Dword(1));
        settings.insert("enablePomodoro".to_string(), SettingValue::Dword(1));
        settings.insert("autoHideFullscreen".to_string(), SettingValue::Dword(1));

        store.mods.insert(
            "local-dynamic-island".to_string(),
            UnixModRecord {
                disabled: false,
                version: "1.1.0".to_string(),
                settings,
                settings_change_time: unix_timestamp_u32(),
                origin_protected: true,
                ..Default::default()
            },
        );
    }
}

fn load_store(paths: &WindhawkPaths) -> UnixStoreData {
    let _ = std::fs::create_dir_all(&paths.app_data_dir);
    let path = store_json_path(paths);
    let mut store: UnixStoreData = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let had_island = store.mods.contains_key("local-dynamic-island");
    ensure_default_island_mod(paths, &mut store);
    if !had_island {
        let _ = save_store(paths, &store);
        if let Some(rec) = store.mods.get("local-dynamic-island") {
            let _ = write_island_settings_json(paths, &rec.settings);
        }
    }
    store
}

fn save_store(paths: &WindhawkPaths, store: &UnixStoreData) -> Result<()> {
    std::fs::create_dir_all(&paths.app_data_dir)?;
    let text = serde_json::to_string_pretty(store)?;
    std::fs::write(store_json_path(paths), text)?;
    Ok(())
}

fn write_island_settings_json(
    paths: &WindhawkPaths,
    settings: &BTreeMap<String, SettingValue>,
) -> Result<()> {
    let mut map = serde_json::Map::new();
    for (k, v) in settings {
        match v {
            SettingValue::String(s) => {
                map.insert(k.clone(), serde_json::Value::String(s.clone()));
            }
            SettingValue::Dword(d) => {
                map.insert(k.clone(), serde_json::Value::Number((*d).into()));
            }
        }
    }
    std::fs::create_dir_all(&paths.app_data_dir)?;
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(map))?;
    std::fs::write(island_settings_json_path(paths), text)?;
    Ok(())
}

fn find_island_binary() -> Option<PathBuf> {
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sibling = dir.join("windhawk-rust-island");
            if sibling.exists() {
                return Some(sibling);
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("windhawk-rust-island");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn find_standalone_clang() -> PathBuf {
    PathBuf::from("clang++")
}

pub fn bootstrap_standalone_environment() -> bool {
    let paths = discover_standalone_paths();
    let _ = load_store(&paths);
    false
}

pub fn find_daemon_exe() -> PathBuf {
    find_island_binary().unwrap_or_else(|| PathBuf::from("windhawk-rust-island"))
}

pub fn is_standalone_migrated() -> bool {
    true
}

pub fn has_legacy_windhawk() -> bool {
    false
}

pub fn discover_paths_for_mode(_mode: RuntimeMode) -> WindhawkPaths {
    discover_standalone_paths()
}

pub fn discover_standalone_paths() -> WindhawkPaths {
    let base = config_dir();
    let _ = std::fs::create_dir_all(base.join("ModsSource"));
    WindhawkPaths {
        mode: RuntimeMode::Standalone,
        install_dir: base.clone(),
        app_data_dir: base.clone(),
        compiler_path: base.join("Compiler"),
        compiler_exe: find_standalone_clang(),
        include_dir: base.join("Include"),
        engine_path: base.join("Engine"),
        mods_source_dir: base.join("ModsSource"),
        engine_mods_dir: base.join("Engine").join("Mods"),
        daemon_exe: find_daemon_exe(),
        daemon_state_path: base.join("Engine").join("daemon_state.json"),
        engine_log_path: base.join("Engine").join("engine.log"),
        registry_root: STANDALONE_REGISTRY_ROOT.to_string(),
        portable: false,
        app_version: "0.2.0".to_string(),
    }
}

pub fn discover_legacy_paths() -> WindhawkPaths {
    discover_standalone_paths()
}

pub fn discover_paths() -> WindhawkPaths {
    discover_standalone_paths()
}

pub fn is_elevated(_paths: &WindhawkPaths) -> bool {
    true
}

pub fn list_installed_mods(paths: &WindhawkPaths) -> Result<Vec<InstalledMod>> {
    let store = load_store(paths);
    let mut out = Vec::new();
    for (mod_id, rec) in &store.mods {
        let src_path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
        let (metadata, readme, settings_schema, source_path) = if src_path.exists() {
            if let Ok(raw) = std::fs::read_to_string(&src_path) {
                let parsed = parse_mod_source(&raw);
                let mut meta = parsed.metadata;
                if meta.id.is_empty() {
                    meta.id = mod_id.clone();
                }
                if meta.name.is_empty() {
                    meta.name = mod_id.clone();
                }
                (meta, parsed.readme, parsed.settings_schema, Some(src_path))
            } else {
                (
                    ModMetadata {
                        id: mod_id.clone(),
                        name: mod_id.clone(),
                        ..Default::default()
                    },
                    String::new(),
                    Vec::new(),
                    Some(src_path),
                )
            }
        } else {
            (
                ModMetadata {
                    id: mod_id.clone(),
                    name: mod_id.clone(),
                    ..Default::default()
                },
                String::new(),
                Vec::new(),
                None,
            )
        };

        out.push(InstalledMod {
            id: mod_id.clone(),
            library_file_name: format!("{}.native", mod_id),
            disabled: rec.disabled,
            version: if rec.version.is_empty() {
                metadata.version.clone()
            } else {
                rec.version.clone()
            },
            latest_version: None,
            architecture: std::env::consts::ARCH.to_string(),
            include: metadata.include.clone(),
            exclude: metadata.exclude.clone(),
            custom_include: rec.custom_include.clone(),
            custom_exclude: rec.custom_exclude.clone(),
            include_exclude_custom_only: rec.include_exclude_custom_only,
            logging_enabled: rec.logging_enabled,
            debug_logging_enabled: rec.debug_logging_enabled,
            settings_change_time: rec.settings_change_time,
            settings: rec.settings.clone(),
            metadata,
            readme,
            settings_schema,
            source_path,
            is_custom: mod_id.starts_with("local-"),
            origin_protected: rec.origin_protected || mod_id.starts_with("local-"),
            origin_source_hash: rec.origin_source_hash.clone(),
        });
    }
    Ok(out)
}

pub fn read_mod_source(paths: &WindhawkPaths, mod_id: &str) -> Result<String> {
    let path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read mod source at {}", path.display()))
}

pub fn save_mod_source(paths: &WindhawkPaths, mod_id: &str, source: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(&paths.mods_source_dir)?;
    let path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    std::fs::write(&path, source)?;
    let _ = set_mod_origin_protected(paths, mod_id, true);
    Ok(path)
}

pub fn set_mod_origin_protected(
    paths: &WindhawkPaths,
    mod_id: &str,
    protected: bool,
) -> Result<()> {
    let mut store = load_store(paths);
    if let Some(rec) = store.mods.get_mut(mod_id) {
        rec.origin_protected = protected;
        save_store(paths, &store)?;
    }
    Ok(())
}

pub fn set_mod_origin_source_hash(paths: &WindhawkPaths, mod_id: &str, hash: &str) -> Result<()> {
    let mut store = load_store(paths);
    if let Some(rec) = store.mods.get_mut(mod_id) {
        rec.origin_source_hash = Some(hash.to_string());
        save_store(paths, &store)?;
    }
    Ok(())
}

pub fn sanitize_custom_mod_id(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace()) && !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    let base = if slug.is_empty() {
        "custom-mod".to_string()
    } else {
        slug
    };
    if base.starts_with("local-") {
        base
    } else {
        format!("local-{}", base)
    }
}

pub fn generate_custom_mod_source(
    id: &str,
    name: &str,
    description: &str,
    author: &str,
    _include_processes: &[String],
    _template: ModTemplate,
) -> String {
    let safe_id = sanitize_custom_mod_id(id);
    let safe_name = if name.trim().is_empty() {
        safe_id.clone()
    } else {
        name.trim().to_string()
    };
    let safe_desc = if description.trim().is_empty() {
        "Custom Windhawk Rust mod".to_string()
    } else {
        description.trim().to_string()
    };
    let safe_author = if author.trim().is_empty() {
        "Local User".to_string()
    } else {
        author.trim().to_string()
    };
    format!(
        "// ==WindhawkMod==\n// @id              {safe_id}\n// @name            {safe_name}\n// @description     {safe_desc}\n// @version         1.0.0\n// @author          {safe_author}\n// ==/WindhawkMod==\n"
    )
}

pub fn create_custom_mod(
    paths: &WindhawkPaths,
    id: &str,
    name: &str,
    description: &str,
    author: &str,
    include_processes: &[String],
    template: ModTemplate,
) -> Result<String> {
    let final_id = sanitize_custom_mod_id(id);
    let source =
        generate_custom_mod_source(&final_id, name, description, author, include_processes, template);
    let _ = install_or_update_mod(paths, &final_id, &source)?;
    Ok(final_id)
}

pub fn fork_mod_to_custom(
    paths: &WindhawkPaths,
    source_id: &str,
    new_id: &str,
    _new_name: &str,
) -> Result<String> {
    let orig = read_mod_source(paths, source_id)?;
    let final_id = sanitize_custom_mod_id(new_id);
    let _ = install_or_update_mod(paths, &final_id, &orig)?;
    Ok(final_id)
}

pub fn reset_mod_to_origin(_paths: &WindhawkPaths, mod_id: &str) -> Result<CompileResult> {
    Err(anyhow!(
        "Origin C++ DLL compilation for '{}' is Windows-only; Dynamic Island works natively on macOS & Linux.",
        mod_id
    ))
}

pub fn set_mod_enabled(paths: &WindhawkPaths, mod_id: &str, enabled: bool) -> Result<()> {
    let mut store = load_store(paths);
    if let Some(rec) = store.mods.get_mut(mod_id) {
        rec.disabled = !enabled;
        save_store(paths, &store)?;
    }
    if mod_id == "local-dynamic-island" {
        if enabled {
            if let Some(bin) = find_island_binary() {
                let _ = Command::new(bin).spawn();
            }
        } else {
            let _ = Command::new("pkill")
                .args(["-f", "windhawk-rust-island"])
                .output();
        }
    }
    Ok(())
}

pub fn save_mod_settings(
    paths: &WindhawkPaths,
    mod_id: &str,
    settings: &BTreeMap<String, SettingValue>,
) -> Result<()> {
    let mut store = load_store(paths);
    let rec = store.mods.entry(mod_id.to_string()).or_default();
    rec.settings = settings.clone();
    rec.settings_change_time = unix_timestamp_u32().max(rec.settings_change_time.saturating_add(1));
    save_store(paths, &store)?;
    if mod_id == "local-dynamic-island" {
        write_island_settings_json(paths, settings)?;
    }
    Ok(())
}

pub fn save_mod_advanced(
    paths: &WindhawkPaths,
    mod_id: &str,
    logging_enabled: bool,
    debug_logging_enabled: bool,
    custom_include: &[String],
    custom_exclude: &[String],
    custom_only: bool,
) -> Result<()> {
    let mut store = load_store(paths);
    let rec = store.mods.entry(mod_id.to_string()).or_default();
    rec.logging_enabled = logging_enabled;
    rec.debug_logging_enabled = debug_logging_enabled;
    rec.custom_include = custom_include.to_vec();
    rec.custom_exclude = custom_exclude.to_vec();
    rec.include_exclude_custom_only = custom_only;
    save_store(paths, &store)?;
    Ok(())
}

pub fn install_or_update_mod(
    paths: &WindhawkPaths,
    mod_id: &str,
    source: &str,
) -> Result<CompileResult> {
    std::fs::create_dir_all(&paths.mods_source_dir)?;
    let path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    std::fs::write(&path, source)?;
    let parsed = parse_mod_source(source);
    let mut store = load_store(paths);
    let rec = store.mods.entry(mod_id.to_string()).or_default();
    rec.version = parsed.metadata.version;
    rec.settings_change_time = unix_timestamp_u32();
    save_store(paths, &store)?;
    Ok(CompileResult {
        success: true,
        mod_id: mod_id.to_string(),
        architectures: vec![std::env::consts::ARCH.to_string()],
        output_files: vec![path],
        command_lines: vec!["unix-store".to_string()],
        stdout: "Saved cross-platform mod definition cleanly.".to_string(),
        stderr: String::new(),
        duration_ms: 1,
        dry_run: false,
    })
}

pub fn uninstall_mod(paths: &WindhawkPaths, mod_id: &str) -> Result<()> {
    let mut store = load_store(paths);
    store.mods.remove(mod_id);
    save_store(paths, &store)?;
    let path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    let _ = std::fs::remove_file(path);
    Ok(())
}

pub fn read_app_settings(paths: &WindhawkPaths) -> AppSettings {
    load_store(paths).app_settings
}

pub fn save_app_settings(paths: &WindhawkPaths, s: &AppSettings) -> Result<()> {
    let mut store = load_store(paths);
    store.app_settings = s.clone();
    save_store(paths, &store)
}

pub fn read_engine_settings(paths: &WindhawkPaths) -> EngineSettings {
    load_store(paths).engine_settings
}

pub fn save_engine_settings(paths: &WindhawkPaths, s: &EngineSettings) -> Result<()> {
    let mut store = load_store(paths);
    store.engine_settings = s.clone();
    save_store(paths, &store)
}

pub fn path_exists(p: &Path) -> bool {
    p.exists()
}
