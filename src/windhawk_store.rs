use crate::catalog::fetch_mod_source;
use crate::compiler::compile_mod;
use crate::mod_parser::{parse_mod_source, populate_defaults};
use crate::models::{
    AppSettings, CompileResult, EngineSettings, InstalledMod, ModMetadata, ModTemplate,
    RuntimeMode, SettingSchema, SettingValue, WindhawkPaths,
};
use crate::origin_sync::compute_source_hash;
use anyhow::{anyhow, Context, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use winreg::enums::{
    HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_CREATE_SUB_KEY, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
};
use winreg::RegKey;

pub const STANDALONE_APP_DATA_DIR: &str = r"C:\ProgramData\WindhawkRust";
pub const STANDALONE_REGISTRY_ROOT: &str = r"SOFTWARE\WindhawkRust";

fn unix_timestamp_u32() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

fn expand_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    for var in ["ProgramData", "ProgramFiles", "LOCALAPPDATA", "APPDATA"] {
        let token = format!("%{}%", var);
        if out.to_lowercase().contains(&token.to_lowercase()) {
            if let Ok(val) = std::env::var(var) {
                // Case-insensitive replace
                let lower = out.to_lowercase();
                if let Some(pos) = lower.find(&token.to_lowercase()) {
                    out.replace_range(pos..pos + token.len(), &val);
                }
            }
        }
    }
    out
}

/// The compiler runs as administrator or SYSTEM, so it must be where normal users cannot replace it:
/// our own `Compiler` folder or Program Files. Links are resolved, and `Compiler` may not be one.
fn is_protected_compiler(exe: &Path, app_data_dir: &Path) -> bool {
    let Ok(exe) = exe.canonicalize() else {
        return false;
    };
    app_data_dir
        .canonicalize()
        .is_ok_and(|dir| exe.starts_with(dir.join("Compiler")))
        || Path::new(r"C:\Program Files")
            .canonicalize()
            .is_ok_and(|dir| exe.starts_with(dir))
}

/// Locate `clang++.exe` in the standalone `Compiler` folder, or on `PATH` / in LLVM's default folder when
/// that is inside Program Files. Returns the standalone path if none exists.
pub fn find_standalone_clang() -> PathBuf {
    let base = Path::new(STANDALONE_APP_DATA_DIR);
    let bundled = base.join("Compiler").join("bin").join("clang++.exe");
    let mut candidates = vec![bundled.clone()];
    if let Some(path_var) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path_var).map(|dir| dir.join("clang++.exe")));
    }
    candidates.push(PathBuf::from(r"C:\Program Files\LLVM\bin\clang++.exe"));
    candidates
        .into_iter()
        .find(|exe| is_protected_compiler(exe, base))
        .unwrap_or(bundled)
}

/// Written by `wh-engine` into `windhawk.dll`, followed by `<version>;`.
const ENGINE_VERSION_MARKER: &[u8] = b"WINDHAWK_RUST_ENGINE_VERSION=";

/// Version of a `windhawk.dll` on disk; `None` for a missing file or a build older than the marker.
fn engine_dll_version(path: &Path) -> Option<(u32, u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    let start = bytes
        .windows(ENGINE_VERSION_MARKER.len())
        .position(|w| w == ENGINE_VERSION_MARKER)?
        + ENGINE_VERSION_MARKER.len();
    let len = bytes[start..].iter().take(32).position(|&b| b == b';')?;
    let version = std::str::from_utf8(&bytes[start..start + len]).ok()?;
    Some(crate::self_update::parse_semver(version))
}

/// Replace `dst` with `src` even while `dst` is loaded by running processes: Windows allows
/// renaming a mapped DLL/EXE but not overwriting it. Restores the old file if the copy fails.
fn replace_in_use_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !dst.exists() {
        return std::fs::copy(src, dst).map(|_| ());
    }
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut old_name = dst.as_os_str().to_owned();
    old_name.push(format!(".{millis}.old"));
    let old = PathBuf::from(old_name);
    std::fs::rename(dst, &old)?;
    if let Err(e) = std::fs::copy(src, dst) {
        let _ = std::fs::remove_file(dst);
        let _ = std::fs::rename(&old, dst);
        return Err(e);
    }
    // Fails while a process still has the old file loaded; it is then left behind.
    let _ = std::fs::remove_file(&old);
    Ok(())
}

/// Copy release files into the standalone install. Missing files are always copied; existing ones
/// are replaced only when the bundled engine is newer, because a folder updated by the
/// self-updater still holds the previous `windhawk.dll`. `copies` must list the engine DLL last:
/// its version marks the upgrade as complete, so an interrupted one is retried on next launch.
/// Returns true if an existing engine was replaced.
fn deploy_bundled_files(copies: &[(PathBuf, PathBuf)]) -> std::io::Result<bool> {
    let Some((dll_src, dll_dst)) = copies.last() else {
        return Ok(false);
    };
    let had_engine = dll_dst.exists();
    let upgrade = engine_dll_version(dll_src) > engine_dll_version(dll_dst);
    for (src, dst) in copies {
        if src.is_file() && src != dst && (upgrade || !dst.exists()) {
            replace_in_use_file(src, dst)?;
        }
    }
    Ok(upgrade && had_engine)
}

/// Keep `ProgramData\WindhawkRust\WindhawkRust.exe` at least as new as the running app: the service
/// runs it to auto-update, and older copies of the app hand over to it.
fn deploy_app_exe(current_exe: &Path, base: &Path) -> Result<()> {
    let installed_exe = base.join("WindhawkRust.exe");
    let (key, _) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .create_subkey(format!(r"{}\Settings", STANDALONE_REGISTRY_ROOT))?;
    let installed: String = key.get_value("InstalledAppVersion").unwrap_or_default();
    let version = env!("CARGO_PKG_VERSION");
    if installed_exe.exists() && !crate::self_update::is_newer_version(&installed, version) {
        return Ok(());
    }
    if current_exe != installed_exe {
        replace_in_use_file(current_exe, &installed_exe)?;
    }
    key.set_value("InstalledAppVersion", &version)?;
    Ok(())
}

/// Earlier versions registered the daemon of the extracted ZIP folder as the service, which updates
/// never reach. Point the service to the installed daemon. Returns true if it was changed.
fn repoint_service_to_installed_daemon(base: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let daemon = base.join("windhawk-rust-daemon.exe");
    let image_path: std::io::Result<String> = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Services\WindhawkRust", KEY_READ)
        .and_then(|key| key.get_value("ImagePath"));
    let Ok(image_path) = image_path else {
        return false; // Service not installed.
    };
    let expected = format!("\"{}\" --service", daemon.display());
    if image_path.eq_ignore_ascii_case(&expected) || !daemon.is_file() {
        return false;
    }
    std::process::Command::new("sc.exe")
        .args(["config", "WindhawkRust", "binPath=", &expected])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Auto-bootstrap `C:\ProgramData\WindhawkRust` and `HKLM\SOFTWARE\WindhawkRust` on a fresh
/// Windows machine so Windhawk Rust runs 100% standalone without original Windhawk installed.
/// Returns true if the engine or the service registration changed, so the service needs a restart.
pub fn bootstrap_standalone_environment() -> bool {
    let mut restart_service = false;
    let base = PathBuf::from(STANDALONE_APP_DATA_DIR);
    let logs_dir = base.join("Logs");
    let _ = std::fs::create_dir_all(base.join("Engine").join("64"));
    let _ = std::fs::create_dir_all(base.join("Engine").join("Mods").join("64"));
    let _ = std::fs::create_dir_all(base.join("ModsSource"));
    let _ = std::fs::create_dir_all(base.join("Include"));
    let _ = std::fs::create_dir_all(&logs_dir);

    // Before the copies below, so they land in a folder other users cannot change.
    if let Err(e) = crate::install_acl::secure_install_dir(&base) {
        crate::self_update::append_log(&format!("Failed to restrict the install folder: {e}"));
    }

    // Copy sibling binaries from extracted release ZIP into C:\ProgramData\WindhawkRust if missing or older
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let engine_64 = base.join("Engine").join("64");
            let copies = [
                ("windhawk-rust-daemon.exe", &base),
                ("windhawk-rust-island.exe", &base),
                ("windhawk.lib", &engine_64),
                ("windhawk.dll", &engine_64),
            ]
            .map(|(name, dst_dir)| (dir.join(name), dst_dir.join(name)));
            restart_service = deploy_bundled_files(&copies).unwrap_or(false);
            let _ = deploy_app_exe(&cur, &base);
            restart_service |= repoint_service_to_installed_daemon(&base);
            let island_src = dir.join("mods").join("local-dynamic-island.wh.cpp");
            let island_dst = base.join("ModsSource").join("local-dynamic-island.wh.cpp");
            if island_src.is_file() && !island_dst.exists() {
                let _ = std::fs::copy(&island_src, &island_dst);
            }
        }
    }

    // Initialize HKLM\SOFTWARE\WindhawkRust\Engine\Mods and Settings if we have admin rights
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let _ = hklm.create_subkey(format!(r"{}\Engine\Mods", STANDALONE_REGISTRY_ROOT));
    let _ = hklm.create_subkey(format!(r"{}\Engine\Settings", STANDALONE_REGISTRY_ROOT));
    let _ = hklm.create_subkey(format!(r"{}\Settings", STANDALONE_REGISTRY_ROOT));

    repair_missing_settings(&discover_standalone_paths());
    restart_service
}

/// Locate `windhawk-rust-daemon.exe` in `ProgramData\WindhawkRust`, next to current exe, or in workspace
/// `target/`. The installed copy comes first: it registers itself as the service and gets the updates.
pub fn find_daemon_exe() -> PathBuf {
    let mut candidates =
        vec![PathBuf::from(STANDALONE_APP_DATA_DIR).join("windhawk-rust-daemon.exe")];
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            candidates.push(dir.join("windhawk-rust-daemon.exe"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target").join("release").join("windhawk-rust-daemon.exe"));
        candidates.push(cwd.join("target").join("debug").join("windhawk-rust-daemon.exe"));
    }

    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(STANDALONE_APP_DATA_DIR).join("windhawk-rust-daemon.exe"))
}

/// Returns true if Standalone `WindhawkRust` has been fully migrated (both registry
/// `HKLM\SOFTWARE\WindhawkRust\Engine\Mods` AND standalone `ModsSource` directory exist).
pub fn is_standalone_migrated() -> bool {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let reg_ok = hklm
        .open_subkey_with_flags(format!(r"{}\Engine\Mods", STANDALONE_REGISTRY_ROOT), KEY_READ)
        .is_ok();
    let mods_dir = PathBuf::from(STANDALONE_APP_DATA_DIR).join("ModsSource");
    let has_sources = std::fs::read_dir(&mods_dir)
        .map(|mut rd| rd.any(|e| e.is_ok()))
        .unwrap_or(false);
    reg_ok && has_sources
}

/// Returns true if original Windhawk is installed on this machine.
pub fn has_legacy_windhawk() -> bool {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    Path::new(r"C:\Program Files\Windhawk").exists()
        || hklm
            .open_subkey_with_flags(r"SOFTWARE\Windhawk", KEY_READ)
            .is_ok()
}

/// Discover paths for a specific `RuntimeMode` (`Standalone` or `Legacy`).
pub fn discover_paths_for_mode(mode: RuntimeMode) -> WindhawkPaths {
    match mode {
        RuntimeMode::Standalone => discover_standalone_paths(),
        RuntimeMode::Legacy => discover_legacy_paths(),
    }
}

/// Build standalone `WindhawkRust` paths (`C:\ProgramData\WindhawkRust`, `HKLM\SOFTWARE\WindhawkRust`).
pub fn discover_standalone_paths() -> WindhawkPaths {
    let app_data_dir = PathBuf::from(STANDALONE_APP_DATA_DIR);
    let engine_path = app_data_dir.join("Engine");
    let include_dir = app_data_dir.join("Include");
    let compiler_exe = find_standalone_clang();
    let compiler_path = compiler_exe
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| app_data_dir.join("Compiler"));
    let daemon_exe = find_daemon_exe();

    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| app_data_dir.clone());

    WindhawkPaths {
        mode: RuntimeMode::Standalone,
        install_dir,
        compiler_path,
        compiler_exe,
        include_dir,
        mods_source_dir: app_data_dir.join("ModsSource"),
        engine_mods_dir: engine_path.join("Mods"),
        daemon_state_path: engine_path.join("daemon_state.json"),
        engine_log_path: engine_path.join("engine.log"),
        engine_path,
        daemon_exe,
        app_data_dir,
        registry_root: STANDALONE_REGISTRY_ROOT.to_string(),
        portable: false,
        app_version: format!("Rust {}", env!("CARGO_PKG_VERSION")),
    }
}

/// Discover legacy Windhawk paths from `C:\Program Files\Windhawk\windhawk.ini` with sensible defaults.
pub fn discover_legacy_paths() -> WindhawkPaths {
    let mut paths = WindhawkPaths::default();
    paths.mode = RuntimeMode::Legacy;
    paths.daemon_exe = find_daemon_exe();
    let ini_path = paths.install_dir.join("windhawk.ini");

    if let Ok(content) = std::fs::read_to_string(&ini_path) {
        let mut in_storage = false;
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_storage = line.eq_ignore_ascii_case("[Storage]");
                continue;
            }
            if !in_storage {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                match key {
                    "Portable" => paths.portable = val == "1",
                    "CompilerPath" => {
                        let p = PathBuf::from(expand_env_vars(val));
                        paths.compiler_path = if p.is_absolute() {
                            p
                        } else {
                            paths.install_dir.join(p)
                        };
                    }
                    "EnginePath" => {
                        let p = PathBuf::from(expand_env_vars(val));
                        paths.engine_path = if p.is_absolute() {
                            p
                        } else {
                            paths.install_dir.join(p)
                        };
                    }
                    "AppDataPath" => {
                        let p = PathBuf::from(expand_env_vars(val));
                        paths.app_data_dir = if p.is_absolute() {
                            p
                        } else {
                            paths.install_dir.join(p)
                        };
                    }
                    "RegistryKey" => {
                        let cleaned = val
                            .strip_prefix(r"HKLM\")
                            .or_else(|| val.strip_prefix(r"HKEY_LOCAL_MACHINE\"))
                            .unwrap_or(val);
                        if !cleaned.is_empty() {
                            paths.registry_root = cleaned.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    paths.compiler_exe = paths.compiler_path.join("bin").join("clang++.exe");
    paths.include_dir = paths.compiler_path.join("include");
    paths.mods_source_dir = paths.app_data_dir.join("ModsSource");
    paths.engine_mods_dir = paths.app_data_dir.join("Engine").join("Mods");

    // Extract app version from userprofile.json if available.
    if let Ok(profile) = read_user_profile(&paths) {
        if let Some(ver) = profile
            .get("app")
            .and_then(|a| a.get("version"))
            .and_then(|v| v.as_str())
        {
            paths.app_version = ver.to_string();
        }
    }

    paths
}

/// Auto-discover Windhawk paths: uses Standalone mode if `WindhawkRust` is migrated (or `WH_RUST_MODE=standalone`),
/// Always defaults to Standalone pure-Rust mode (zero dependency on original Windhawk!).
/// Only switches to Legacy mode if `WH_RUST_MODE=legacy` is explicitly requested.
pub fn discover_paths() -> WindhawkPaths {
    if let Ok(env_mode) = std::env::var("WH_RUST_MODE") {
        match env_mode.trim().to_lowercase().as_str() {
            "standalone" | "rust" => return discover_standalone_paths(),
            "legacy" | "original" => return discover_legacy_paths(),
            _ => {}
        }
    }

    discover_standalone_paths()
}

fn read_user_profile(paths: &WindhawkPaths) -> Result<serde_json::Value> {
    let path = paths.app_data_dir.join("userprofile.json");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read {}", path.display()))?;
    serde_json::from_str(&text).context("Failed to parse userprofile.json")
}

fn latest_versions_from_profile(paths: &WindhawkPaths) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(profile) = read_user_profile(paths) {
        if let Some(mods) = profile.get("mods").and_then(|m| m.as_object()) {
            for (id, entry) in mods {
                if let Some(lv) = entry.get("latestVersion").and_then(|v| v.as_str()) {
                    map.insert(id.clone(), lv.to_string());
                }
            }
        }
    }
    map
}

/// Returns true if the current process has Administrator write access to `HKLM\SOFTWARE`.
pub fn is_elevated(paths: &WindhawkPaths) -> bool {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    hklm.open_subkey_with_flags(&paths.registry_root, KEY_WRITE)
        .is_ok()
        || hklm
            .open_subkey_with_flags("SOFTWARE", KEY_CREATE_SUB_KEY)
            .is_ok()
}

fn wrap_reg_write_err(err: std::io::Error, context_msg: &str) -> anyhow::Error {
    if err.raw_os_error() == Some(5) {
        anyhow!(
            "{}: Access denied (Administrator privileges required to modify HKLM\\SOFTWARE\\Windhawk). Click 'Restart as Admin' in the top bar.",
            context_msg
        )
    } else {
        anyhow!("{}: {}", context_msg, err)
    }
}

fn split_pipe_list(s: &str) -> Vec<String> {
    s.split('|')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect()
}

fn read_reg_string(key: &RegKey, name: &str) -> String {
    key.get_value::<String, _>(name).unwrap_or_default()
}

fn read_reg_u32(key: &RegKey, name: &str) -> u32 {
    key.get_value::<u32, _>(name).unwrap_or(0)
}

/// List all installed Windhawk mods from `HKLM\SOFTWARE\Windhawk\Engine\Mods\*`
/// enriched with metadata, README, and YAML settings schema from `ModsSource\*.wh.cpp`.
pub fn list_installed_mods(paths: &WindhawkPaths) -> Result<Vec<InstalledMod>> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mods_key_path = format!(r"{}\Engine\Mods", paths.registry_root);
    let mods_key = hklm
        .open_subkey_with_flags(&mods_key_path, KEY_READ)
        .with_context(|| format!("Failed to open HKLM\\{}", mods_key_path))?;

    let latest_versions = latest_versions_from_profile(paths);
    let mut installed = Vec::new();

    for subkey_name in mods_key.enum_keys().flatten() {
        let Ok(mod_key) = mods_key.open_subkey_with_flags(&subkey_name, KEY_READ) else {
            continue;
        };

        let library_file_name = read_reg_string(&mod_key, "LibraryFileName");
        let disabled = read_reg_u32(&mod_key, "Disabled") != 0;
        let version = read_reg_string(&mod_key, "Version");
        let architecture = read_reg_string(&mod_key, "Architecture");
        let include = split_pipe_list(&read_reg_string(&mod_key, "Include"));
        let exclude = split_pipe_list(&read_reg_string(&mod_key, "Exclude"));
        let custom_include = split_pipe_list(&read_reg_string(&mod_key, "CustomInclude"));
        let custom_exclude = split_pipe_list(&read_reg_string(&mod_key, "CustomExclude"));
        let include_exclude_custom_only = read_reg_u32(&mod_key, "IncludeExcludeCustomOnly") != 0;
        let logging_enabled = read_reg_u32(&mod_key, "LoggingEnabled") != 0;
        let debug_logging_enabled = read_reg_u32(&mod_key, "DebugLoggingEnabled") != 0;
        let settings_change_time = read_reg_u32(&mod_key, "SettingsChangeTime");
        let is_custom = subkey_name.starts_with("local-");
        let reg_origin_protected = read_reg_u32(&mod_key, "OriginProtected") != 0;
        let origin_protected = reg_origin_protected || is_custom;
        let origin_source_hash = {
            let h = read_reg_string(&mod_key, "OriginSourceHash");
            if h.is_empty() { None } else { Some(h) }
        };

        // Read flat settings under `Settings` subkey.
        let mut settings = BTreeMap::new();
        if let Ok(settings_key) = mod_key.open_subkey_with_flags("Settings", KEY_READ) {
            for (val_name, reg_val) in settings_key.enum_values().flatten() {
                match reg_val.vtype {
                    REG_DWORD => {
                        if reg_val.bytes.len() >= 4 {
                            let v = u32::from_le_bytes([
                                reg_val.bytes[0],
                                reg_val.bytes[1],
                                reg_val.bytes[2],
                                reg_val.bytes[3],
                            ]);
                            settings.insert(val_name, SettingValue::Dword(v));
                        }
                    }
                    REG_SZ => {
                        if let Ok(s) = settings_key.get_value::<String, _>(&val_name) {
                            settings.insert(val_name, SettingValue::String(s));
                        }
                    }
                    _ => {
                        if let Ok(s) = settings_key.get_value::<String, _>(&val_name) {
                            settings.insert(val_name, SettingValue::String(s));
                        }
                    }
                }
            }
        }

        // Load & parse `.wh.cpp` source if present.
        let src_path = paths.mods_source_dir.join(format!("{}.wh.cpp", subkey_name));
        let (metadata, readme, settings_schema, source_path) = if src_path.exists() {
            if let Ok(src_text) = std::fs::read_to_string(&src_path) {
                let parsed = parse_mod_source(&src_text);
                let mut meta = parsed.metadata;
                if meta.id.is_empty() {
                    meta.id = subkey_name.clone();
                }
                if meta.name.is_empty() {
                    meta.name = subkey_name.clone();
                }
                if meta.version.is_empty() {
                    meta.version = version.clone();
                }
                (meta, parsed.readme, parsed.settings_schema, Some(src_path))
            } else {
                (
                    fallback_metadata(&subkey_name, &version, &include, &exclude),
                    String::new(),
                    Vec::new(),
                    Some(src_path),
                )
            }
        } else {
            (
                fallback_metadata(&subkey_name, &version, &include, &exclude),
                String::new(),
                Vec::new(),
                None,
            )
        };

        let effective_version = if !version.is_empty() {
            version
        } else {
            metadata.version.clone()
        };

        installed.push(InstalledMod {
            id: subkey_name.clone(),
            metadata,
            disabled,
            is_custom,
            origin_protected,
            origin_source_hash,
            library_file_name,
            version: effective_version,
            latest_version: latest_versions.get(&subkey_name).cloned(),
            architecture,
            include,
            exclude,
            custom_include,
            custom_exclude,
            include_exclude_custom_only,
            logging_enabled,
            debug_logging_enabled,
            settings_change_time,
            settings,
            settings_schema,
            readme,
            source_path,
        });
    }

    installed.sort_by(|a, b| {
        a.display_name()
            .to_lowercase()
            .cmp(&b.display_name().to_lowercase())
    });
    installed.shrink_to_fit();

    Ok(installed)
}

fn fallback_metadata(
    id: &str,
    version: &str,
    include: &[String],
    exclude: &[String],
) -> ModMetadata {
    ModMetadata {
        id: id.to_string(),
        name: id.to_string(),
        version: version.to_string(),
        include: include.to_vec(),
        exclude: exclude.to_vec(),
        ..Default::default()
    }
}

/// Read the `.wh.cpp` source file of an installed mod.
pub fn read_mod_source(paths: &WindhawkPaths, mod_id: &str) -> Result<String> {
    let path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read mod source at {}", path.display()))
}

/// Internal helper: write `.wh.cpp` to `ModsSource` without altering `OriginProtected`.
fn save_mod_source_raw(paths: &WindhawkPaths, mod_id: &str, source: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(&paths.mods_source_dir).with_context(|| {
        format!(
            "Failed to create ModsSource dir {}",
            paths.mods_source_dir.display()
        )
    })?;
    let path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    std::fs::write(&path, source)
        .with_context(|| format!("Failed to write mod source to {}", path.display()))?;
    Ok(path)
}

/// Save a `.wh.cpp` source file manually edited by the user, and automatically mark
/// `OriginProtected = 1` in registry so Realtime Origin Sync never overwrites user edits.
pub fn save_mod_source(paths: &WindhawkPaths, mod_id: &str, source: &str) -> Result<PathBuf> {
    let path = save_mod_source_raw(paths, mod_id, source)?;
    let _ = set_mod_origin_protected(paths, mod_id, true);
    Ok(path)
}

/// Set or clear `OriginProtected` (`REG_DWORD`) on a mod's registry key.
pub fn set_mod_origin_protected(
    paths: &WindhawkPaths,
    mod_id: &str,
    protected: bool,
) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Engine\Mods\{}", paths.registry_root, mod_id);
    let key = hklm
        .open_subkey_with_flags(&key_path, KEY_WRITE)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to set OriginProtected for '{}'", mod_id)))?;
    key.set_value("OriginProtected", &(if protected { 1u32 } else { 0u32 }))
        .map_err(|e| wrap_reg_write_err(e, "Failed to write OriginProtected"))?;
    Ok(())
}

/// Store `OriginSourceHash` (`REG_SZ`) on a mod's registry key.
pub fn set_mod_origin_source_hash(paths: &WindhawkPaths, mod_id: &str, hash: &str) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Engine\Mods\{}", paths.registry_root, mod_id);
    let key = hklm
        .open_subkey_with_flags(&key_path, KEY_WRITE)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to set OriginSourceHash for '{}'", mod_id)))?;
    key.set_value("OriginSourceHash", &hash)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write OriginSourceHash"))?;
    Ok(())
}

/// Sanitize a user-supplied custom mod ID and ensure it starts with `local-`.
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

/// Generate a compiling C++23 `.wh.cpp` starter source for Custom Mod Studio.
pub fn generate_custom_mod_source(
    id: &str,
    name: &str,
    description: &str,
    author: &str,
    include_processes: &[String],
    template: ModTemplate,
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

    let includes_block = if include_processes.is_empty() {
        "// @include         explorer.exe".to_string()
    } else {
        include_processes
            .iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| format!("// @include         {}", p.trim()))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let (compiler_opts, body) = match template {
        ModTemplate::Minimal => (
            "-luser32",
            r#"#include <windhawk_utils.h>

struct {
    bool enabled;
    int delayMs;
} g_settings;

void LoadSettings() {
    g_settings.enabled = Wh_GetIntSetting(L"enabled");
    g_settings.delayMs = Wh_GetIntSetting(L"delayMs");
}

BOOL Wh_ModInit() {
    Wh_Log(L"Custom mod initialized");
    LoadSettings();
    return TRUE;
}

void Wh_ModSettingsChanged() {
    Wh_Log(L"Settings changed");
    LoadSettings();
}

void Wh_ModUninit() {
    Wh_Log(L"Custom mod uninitialized");
}
"#,
        ),
        ModTemplate::FunctionHook => (
            "-luser32",
            r#"#include <windhawk_utils.h>

struct {
    bool enabled;
    int delayMs;
} g_settings;

using SetWindowTextW_t = decltype(&SetWindowTextW);
SetWindowTextW_t SetWindowTextW_Original = nullptr;

BOOL WINAPI SetWindowTextW_Hook(HWND hWnd, LPCWSTR lpString) {
    if (g_settings.enabled && lpString) {
        Wh_Log(L"SetWindowTextW: %s", lpString);
    }
    return SetWindowTextW_Original(hWnd, lpString);
}

void LoadSettings() {
    g_settings.enabled = Wh_GetIntSetting(L"enabled");
    g_settings.delayMs = Wh_GetIntSetting(L"delayMs");
}

BOOL Wh_ModInit() {
    Wh_Log(L"FunctionHook mod init");
    LoadSettings();
    Wh_SetFunctionHook(
        (void*)SetWindowTextW,
        (void*)SetWindowTextW_Hook,
        (void**)&SetWindowTextW_Original
    );
    return TRUE;
}

void Wh_ModSettingsChanged() {
    LoadSettings();
}

void Wh_ModUninit() {
    Wh_Log(L"FunctionHook mod uninit");
}
"#,
        ),
        ModTemplate::WindowSubclass => (
            "-lcomctl32 -luser32",
            r#"#include <commctrl.h>
#include <windhawk_utils.h>

struct {
    bool enabled;
    int delayMs;
} g_settings;

HWND g_subclassedWnd = nullptr;

LRESULT CALLBACK CustomSubclassProc(
    HWND hWnd,
    UINT uMsg,
    WPARAM wParam,
    LPARAM lParam,
    DWORD_PTR dwRefData
) {
    if (g_settings.enabled && uMsg == WM_NCPAINT) {
        // Custom window message handling here
    }
    return DefSubclassProc(hWnd, uMsg, wParam, lParam);
}

void LoadSettings() {
    g_settings.enabled = Wh_GetIntSetting(L"enabled");
    g_settings.delayMs = Wh_GetIntSetting(L"delayMs");
}

BOOL Wh_ModInit() {
    Wh_Log(L"WindowSubclass mod init");
    LoadSettings();
    HWND hTaskbar = FindWindowW(L"Shell_TrayWnd", nullptr);
    if (hTaskbar && WindhawkUtils::SetWindowSubclassFromAnyThread(hTaskbar, CustomSubclassProc, 0)) {
        g_subclassedWnd = hTaskbar;
    }
    return TRUE;
}

void Wh_ModSettingsChanged() {
    LoadSettings();
}

void Wh_ModUninit() {
    if (g_subclassedWnd) {
        WindhawkUtils::RemoveWindowSubclassFromAnyThread(g_subclassedWnd, CustomSubclassProc);
        g_subclassedWnd = nullptr;
    }
    Wh_Log(L"WindowSubclass mod uninit");
}
"#,
        ),
    };

    format!(
        r#"// ==WindhawkMod==
// @id              {safe_id}
// @name            {safe_name}
// @description     {safe_desc}
// @version         0.1.0
// @author          {safe_author}
{includes_block}
// @architecture    x86-64
// @compilerOptions {compiler_opts}
// ==/WindhawkMod==

// ==WindhawkModReadme==
/*
# {safe_name}

{safe_desc}

Created with **Windhawk Rust Custom Mod Studio**. This mod is automatically marked as `OriginProtected` so Realtime Origin Sync will never overwrite it.
*/
// ==/WindhawkModReadme==

// ==WindhawkModSettings==
/*
- enabled: true
  $name: Enable Mod Behavior
  $description: Toggle the main custom mod logic on or off.
- delayMs: 100
  $name: Delay (ms)
  $description: Example numeric setting.
*/
// ==/WindhawkModSettings==

{body}"#
    )
}

/// Create a brand-new protected custom mod (`local-*`), save its `.wh.cpp`,
/// compile + install it, and set `OriginProtected = 1`. Returns the final sanitized mod ID.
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

    let compile_res = install_or_update_mod(paths, &final_id, &source)?;
    let _ = set_mod_origin_protected(paths, &final_id, true);

    if !compile_res.success {
        return Err(anyhow!(
            "Created '{}' source, but initial compilation failed:\n{}",
            final_id,
            compile_res.stderr
        ));
    }

    Ok(final_id)
}

/// Clone an existing official/installed mod into a protected custom mod (`local-*`) for free editing.
pub fn fork_mod_to_custom(
    paths: &WindhawkPaths,
    source_id: &str,
    new_id: &str,
    new_name: &str,
) -> Result<String> {
    let orig_source = read_mod_source(paths, source_id)?;
    let final_id = sanitize_custom_mod_id(new_id);
    let final_name = if new_name.trim().is_empty() {
        format!("{} (Custom)", source_id)
    } else {
        new_name.trim().to_string()
    };

    let mut rewritten = String::with_capacity(orig_source.len() + 64);
    let mut in_header = false;
    for line in orig_source.lines() {
        let trimmed = line.trim();
        if trimmed == "// ==WindhawkMod==" {
            in_header = true;
            rewritten.push_str(line);
            rewritten.push('\n');
            continue;
        }
        if trimmed == "// ==/WindhawkMod==" {
            in_header = false;
            rewritten.push_str(line);
            rewritten.push('\n');
            continue;
        }
        if in_header {
            if let Some(rest) = trimmed.strip_prefix("//") {
                let r = rest.trim();
                if r.starts_with("@id ") || r.starts_with("@id\t") {
                    rewritten.push_str(&format!("// @id              {}\n", final_id));
                    continue;
                }
                if r.starts_with("@name ") || r.starts_with("@name\t") {
                    rewritten.push_str(&format!("// @name            {}\n", final_name));
                    continue;
                }
            }
        }
        rewritten.push_str(line);
        rewritten.push('\n');
    }

    let compile_res = install_or_update_mod(paths, &final_id, &rewritten)?;
    let _ = set_mod_origin_protected(paths, &final_id, true);

    if !compile_res.success {
        return Err(anyhow!(
            "Forked '{}' to '{}', but compilation failed:\n{}",
            source_id,
            final_id,
            compile_res.stderr
        ));
    }

    Ok(final_id)
}

/// Reset a locally modified official mod back to upstream Origin:
/// re-downloads official `.wh.cpp`, compiles + deploys it, clears `OriginProtected = 0`,
/// and records `OriginSourceHash`.
pub fn reset_mod_to_origin(paths: &WindhawkPaths, mod_id: &str) -> Result<CompileResult> {
    if mod_id.starts_with("local-") {
        return Err(anyhow!(
            "Cannot reset custom local mod '{}' to Origin",
            mod_id
        ));
    }
    let source = fetch_mod_source(mod_id)?;
    let hash = compute_source_hash(&source);
    let compile_res = install_or_update_mod(paths, mod_id, &source)?;
    if compile_res.success {
        let _ = set_mod_origin_protected(paths, mod_id, false);
        let _ = set_mod_origin_source_hash(paths, mod_id, &hash);
    }
    Ok(compile_res)
}

/// Enable or disable an installed mod in `HKLM\SOFTWARE\Windhawk\Engine\Mods\<mod_id>`.
pub fn set_mod_enabled(paths: &WindhawkPaths, mod_id: &str, enabled: bool) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Engine\Mods\{}", paths.registry_root, mod_id);
    let key = hklm
        .open_subkey_with_flags(&key_path, KEY_WRITE)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to toggle mod '{}'", mod_id)))?;

    let disabled_val: u32 = if enabled { 0 } else { 1 };
    key.set_value("Disabled", &disabled_val)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write Disabled value"))?;
    crate::engine::signal_reload_event();
    Ok(())
}

/// Bump SettingsChangeTime strictly monotonically so Windhawk engine always live-reloads
/// even when it changes twice within the same second.
fn bump_settings_change_time(mod_key: &RegKey) -> Result<()> {
    let prev: u32 = mod_key.get_value("SettingsChangeTime").unwrap_or(0);
    let now = unix_timestamp_u32().max(prev.saturating_add(1));
    mod_key
        .set_value("SettingsChangeTime", &now)
        .map_err(|e| wrap_reg_write_err(e, "Failed to bump SettingsChangeTime"))
}

fn write_setting(settings_key: &RegKey, name: &str, value: &SettingValue) -> Result<()> {
    match value {
        SettingValue::String(s) => settings_key.set_value(name, s),
        SettingValue::Dword(d) => settings_key.set_value(name, d),
    }
    .map_err(|e| wrap_reg_write_err(e, &format!("Failed to write setting '{}'", name)))
}

/// `list[0].child` -> `Some("list")`; `None` for settings outside arrays.
fn array_base(name: &str) -> Option<&str> {
    name.find('[').map(|i| &name[..i])
}

/// Write the schema defaults a mod has no value for: the engine returns 0 / "" for missing values,
/// so mods rely on them being in the registry. Existing values are never changed.
/// Returns the number of values written.
///
/// An array without values may have been emptied by the user, so arrays are filled only once; the
/// ones already handled are listed in `SeededArrays` on the mod key. Without that list (mods
/// installed before it existed) a missing plain setting means defaults were never written.
fn fill_missing_settings(mod_key: &RegKey, schema: &[SettingSchema]) -> Result<usize> {
    let (settings_key, _) = mod_key
        .create_subkey("Settings")
        .map_err(|e| wrap_reg_write_err(e, "Failed to open/create Settings subkey"))?;
    let existing: HashSet<String> = settings_key.enum_values().flatten().map(|(n, _)| n).collect();
    let mut defaults = BTreeMap::new();
    populate_defaults("", schema, &mut defaults);

    let seeded: Option<Vec<String>> = mod_key.get_value("SeededArrays").ok();
    let never_filled = existing.is_empty()
        || defaults
            .keys()
            .any(|k| array_base(k).is_none() && !existing.contains(k));
    let has_values = |base: &str| existing.iter().any(|k| array_base(k) == Some(base));

    let mut written = 0;
    for (name, value) in &defaults {
        let missing = match array_base(name) {
            None => !existing.contains(name),
            Some(base) => {
                !has_values(base)
                    && match &seeded {
                        Some(list) => !list.iter().any(|b| b == base),
                        None => never_filled,
                    }
            }
        };
        if missing {
            write_setting(&settings_key, name, value)?;
            written += 1;
        }
    }

    let mut now_seeded: Vec<String> = seeded.clone().unwrap_or_default();
    for base in defaults.keys().filter_map(|k| array_base(k)) {
        if !now_seeded.iter().any(|b| b == base) {
            now_seeded.push(base.to_string());
        }
    }
    if !now_seeded.is_empty() && seeded.as_ref() != Some(&now_seeded) {
        mod_key
            .set_value("SeededArrays", &now_seeded)
            .map_err(|e| wrap_reg_write_err(e, "Failed to write SeededArrays"))?;
    }
    Ok(written)
}

/// Fill in defaults for mods installed by versions that left `Settings` empty, or updated by the
/// daemon's Origin Sync, which does not know the settings schema.
fn repair_missing_settings(paths: &WindhawkPaths) {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(mods_key) =
        hklm.open_subkey_with_flags(format!(r"{}\Engine\Mods", paths.registry_root), KEY_READ)
    else {
        return;
    };
    let mut any_written = false;
    for mod_id in mods_key.enum_keys().flatten() {
        let Ok(source) = read_mod_source(paths, &mod_id) else {
            continue;
        };
        let Ok(mod_key) = mods_key.open_subkey_with_flags(&mod_id, KEY_ALL_ACCESS) else {
            continue;
        };
        let schema = parse_mod_source(&source).settings_schema;
        if fill_missing_settings(&mod_key, &schema).unwrap_or(0) > 0 {
            any_written |= bump_settings_change_time(&mod_key).is_ok();
        }
    }
    if any_written {
        crate::engine::signal_reload_event();
    }
}

/// Save mod settings into `HKLM\SOFTWARE\Windhawk\Engine\Mods\<mod_id>\Settings`
/// and bump `SettingsChangeTime` so Windhawk live-reloads the mod.
pub fn save_mod_settings(
    paths: &WindhawkPaths,
    mod_id: &str,
    settings: &BTreeMap<String, SettingValue>,
) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mod_key_path = format!(r"{}\Engine\Mods\{}", paths.registry_root, mod_id);
    let mod_key = hklm
        .open_subkey_with_flags(&mod_key_path, KEY_ALL_ACCESS)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to open mod key '{}'", mod_id)))?;

    let (settings_key, _) = mod_key
        .create_subkey("Settings")
        .map_err(|e| wrap_reg_write_err(e, "Failed to open/create Settings subkey"))?;

    // Remove keys that are no longer in `settings`.
    let existing_names: Vec<String> = settings_key
        .enum_values()
        .flatten()
        .map(|(n, _)| n)
        .collect();
    for old_name in existing_names {
        if !settings.contains_key(&old_name) {
            let _ = settings_key.delete_value(&old_name);
        }
    }

    // Write current settings.
    for (k, v) in settings {
        write_setting(&settings_key, k, v)?;
    }

    bump_settings_change_time(&mod_key)?;

    crate::engine::signal_reload_event();
    Ok(())
}

/// Save mod-specific advanced options (logging flags, custom include/exclude process overrides).
pub fn save_mod_advanced(
    paths: &WindhawkPaths,
    mod_id: &str,
    logging_enabled: bool,
    debug_logging_enabled: bool,
    custom_include: &[String],
    custom_exclude: &[String],
    custom_only: bool,
) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mod_key_path = format!(r"{}\Engine\Mods\{}", paths.registry_root, mod_id);
    let mod_key = hklm
        .open_subkey_with_flags(&mod_key_path, KEY_WRITE)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to update advanced options for '{}'", mod_id)))?;

    mod_key
        .set_value("LoggingEnabled", &(if logging_enabled { 1u32 } else { 0u32 }))
        .map_err(|e| wrap_reg_write_err(e, "Failed to write LoggingEnabled"))?;
    mod_key
        .set_value(
            "DebugLoggingEnabled",
            &(if debug_logging_enabled { 1u32 } else { 0u32 }),
        )
        .map_err(|e| wrap_reg_write_err(e, "Failed to write DebugLoggingEnabled"))?;
    mod_key
        .set_value("CustomInclude", &custom_include.join("|"))
        .map_err(|e| wrap_reg_write_err(e, "Failed to write CustomInclude"))?;
    mod_key
        .set_value("CustomExclude", &custom_exclude.join("|"))
        .map_err(|e| wrap_reg_write_err(e, "Failed to write CustomExclude"))?;
    mod_key
        .set_value(
            "IncludeExcludeCustomOnly",
            &(if custom_only { 1u32 } else { 0u32 }),
        )
        .map_err(|e| wrap_reg_write_err(e, "Failed to write IncludeExcludeCustomOnly"))?;

    let now = unix_timestamp_u32();
    mod_key
        .set_value("SettingsChangeTime", &now)
        .map_err(|e| wrap_reg_write_err(e, "Failed to bump SettingsChangeTime"))?;

    crate::engine::signal_reload_event();
    Ok(())
}

/// Install or update a mod: save `.wh.cpp`, compile with Windhawk's Clang compiler,
/// and register the compiled DLL + metadata in `HKLM\SOFTWARE\Windhawk\Engine\Mods\<mod_id>`.
pub fn install_or_update_mod(
    paths: &WindhawkPaths,
    mod_id: &str,
    source: &str,
) -> Result<CompileResult> {
    let parsed = parse_mod_source(source);
    let effective_id = if !mod_id.is_empty() {
        mod_id.to_string()
    } else if !parsed.metadata.id.is_empty() {
        parsed.metadata.id.clone()
    } else {
        return Err(anyhow!("Mod ID is empty"));
    };

    // Save source file first (without marking OriginProtected, since this is also used by Origin updates).
    save_mod_source_raw(paths, &effective_id, source)?;

    // Compile to real Engine\Mods\{arch}\<dll>.
    let compile_res = compile_mod(paths, &effective_id, source, false)?;
    if !compile_res.success {
        return Ok(compile_res);
    }

    let dll_name = compile_res
        .output_files
        .first()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mod_key_path = format!(r"{}\Engine\Mods\{}", paths.registry_root, effective_id);
    let (mod_key, _) = hklm
        .create_subkey(&mod_key_path)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to register mod '{}'", effective_id)))?;

    // Before the values below make the engine load the mod, so its first init sees the defaults.
    fill_missing_settings(&mod_key, &parsed.settings_schema)?;

    // Preserve existing Disabled state if updating; default to 0 (enabled) for fresh install.
    let existing_disabled: Option<u32> = mod_key.get_value("Disabled").ok();
    if existing_disabled.is_none() {
        mod_key
            .set_value("Disabled", &0u32)
            .map_err(|e| wrap_reg_write_err(e, "Failed to set Disabled"))?;
    }

    mod_key
        .set_value("LibraryFileName", &dll_name)
        .map_err(|e| wrap_reg_write_err(e, "Failed to set LibraryFileName"))?;
    mod_key
        .set_value("Version", &parsed.metadata.version)
        .map_err(|e| wrap_reg_write_err(e, "Failed to set Version"))?;
    mod_key
        .set_value("Architecture", &parsed.metadata.architecture.join("|"))
        .map_err(|e| wrap_reg_write_err(e, "Failed to set Architecture"))?;
    mod_key
        .set_value("Include", &parsed.metadata.include.join("|"))
        .map_err(|e| wrap_reg_write_err(e, "Failed to set Include"))?;
    mod_key
        .set_value("Exclude", &parsed.metadata.exclude.join("|"))
        .map_err(|e| wrap_reg_write_err(e, "Failed to set Exclude"))?;

    let now = unix_timestamp_u32();
    mod_key
        .set_value("SettingsChangeTime", &now)
        .map_err(|e| wrap_reg_write_err(e, "Failed to set SettingsChangeTime"))?;

    crate::engine::signal_reload_event();
    Ok(compile_res)
}

/// Uninstall a mod: remove its registry entry, `.wh.cpp` source, and compiled DLLs.
pub fn uninstall_mod(paths: &WindhawkPaths, mod_id: &str) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mods_key_path = format!(r"{}\Engine\Mods", paths.registry_root);
    let mods_key = hklm
        .open_subkey_with_flags(&mods_key_path, KEY_ALL_ACCESS)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to uninstall mod '{}'", mod_id)))?;

    mods_key
        .delete_subkey_all(mod_id)
        .map_err(|e| wrap_reg_write_err(e, &format!("Failed to delete registry key for '{}'", mod_id)))?;

    let src_path = paths.mods_source_dir.join(format!("{}.wh.cpp", mod_id));
    if src_path.exists() {
        let _ = std::fs::remove_file(&src_path);
    }

    // Best-effort cleanup of compiled DLLs (active DLLs may be locked by injected processes).
    let prefix = format!("{}_", mod_id);
    for arch in ["32", "64", "arm64"] {
        let dir = paths.engine_mods_dir.join(arch);
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with(&prefix) && name.ends_with(".dll") {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    Ok(())
}

/// Read Windhawk application settings from `HKLM\SOFTWARE\Windhawk\Settings`.
pub fn read_app_settings(paths: &WindhawkPaths) -> AppSettings {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Settings", paths.registry_root);
    let Ok(key) = hklm.open_subkey_with_flags(&key_path, KEY_READ) else {
        return AppSettings::default();
    };

    AppSettings {
        language: read_reg_string(&key, "Language"),
        logging_verbosity: read_reg_u32(&key, "LoggingVerbosity"),
        hide_tray_icon: read_reg_u32(&key, "HideTrayIcon") != 0,
        always_compile_mods_locally: read_reg_u32(&key, "AlwaysCompileModsLocally") != 0,
        dont_auto_show_toolkit: read_reg_u32(&key, "DontAutoShowToolkit") != 0,
        disable_toolkit_hotkey: read_reg_u32(&key, "DisableToolkitHotkey") != 0,
        mod_tasks_dialog_delay: read_reg_u32(&key, "ModTasksDialogDelay"),
        safe_mode: read_reg_u32(&key, "SafeMode") != 0,
        disable_app_auto_update: read_reg_u32(&key, "DisableAppAutoUpdate") != 0,
    }
}

/// Save Windhawk application settings to `HKLM\SOFTWARE\Windhawk\Settings`.
pub fn save_app_settings(paths: &WindhawkPaths, s: &AppSettings) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Settings", paths.registry_root);
    let (key, _) = hklm
        .create_subkey(&key_path)
        .map_err(|e| wrap_reg_write_err(e, "Failed to open Windhawk Settings key"))?;

    key.set_value("Language", &s.language)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write Language"))?;
    key.set_value("LoggingVerbosity", &s.logging_verbosity)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write LoggingVerbosity"))?;
    key.set_value("HideTrayIcon", &(if s.hide_tray_icon { 1u32 } else { 0u32 }))
        .map_err(|e| wrap_reg_write_err(e, "Failed to write HideTrayIcon"))?;
    key.set_value(
        "AlwaysCompileModsLocally",
        &(if s.always_compile_mods_locally { 1u32 } else { 0u32 }),
    )
    .map_err(|e| wrap_reg_write_err(e, "Failed to write AlwaysCompileModsLocally"))?;
    key.set_value(
        "DontAutoShowToolkit",
        &(if s.dont_auto_show_toolkit { 1u32 } else { 0u32 }),
    )
    .map_err(|e| wrap_reg_write_err(e, "Failed to write DontAutoShowToolkit"))?;
    key.set_value(
        "DisableToolkitHotkey",
        &(if s.disable_toolkit_hotkey { 1u32 } else { 0u32 }),
    )
    .map_err(|e| wrap_reg_write_err(e, "Failed to write DisableToolkitHotkey"))?;
    key.set_value("ModTasksDialogDelay", &s.mod_tasks_dialog_delay)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write ModTasksDialogDelay"))?;
    key.set_value("SafeMode", &(if s.safe_mode { 1u32 } else { 0u32 }))
        .map_err(|e| wrap_reg_write_err(e, "Failed to write SafeMode"))?;
    if paths.mode.is_standalone() {
        key.set_value("DisableAppAutoUpdate", &u32::from(s.disable_app_auto_update))
            .map_err(|e| wrap_reg_write_err(e, "Failed to write DisableAppAutoUpdate"))?;
    }

    Ok(())
}

/// Read Windhawk engine settings from `HKLM\SOFTWARE\Windhawk\Engine\Settings`.
pub fn read_engine_settings(paths: &WindhawkPaths) -> EngineSettings {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Engine\Settings", paths.registry_root);
    let Ok(key) = hklm.open_subkey_with_flags(&key_path, KEY_READ) else {
        return EngineSettings::default();
    };

    EngineSettings {
        logging_verbosity: read_reg_u32(&key, "LoggingVerbosity"),
        include: read_reg_string(&key, "Include"),
        exclude: read_reg_string(&key, "Exclude"),
        thread_attach_exempt: read_reg_string(&key, "ThreadAttachExempt"),
        inject_into_critical_processes: read_reg_u32(&key, "InjectIntoCriticalProcesses") != 0,
        inject_into_incompatible_programs: read_reg_u32(&key, "InjectIntoIncompatiblePrograms") != 0,
        inject_into_games: read_reg_u32(&key, "InjectIntoGames") != 0,
    }
}

/// Save Windhawk engine settings to `HKLM\SOFTWARE\Windhawk\Engine\Settings`.
pub fn save_engine_settings(paths: &WindhawkPaths, s: &EngineSettings) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key_path = format!(r"{}\Engine\Settings", paths.registry_root);
    let (key, _) = hklm
        .create_subkey(&key_path)
        .map_err(|e| wrap_reg_write_err(e, "Failed to open Engine Settings key"))?;

    key.set_value("LoggingVerbosity", &s.logging_verbosity)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write Engine LoggingVerbosity"))?;
    key.set_value("Include", &s.include)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write Engine Include"))?;
    key.set_value("Exclude", &s.exclude)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write Engine Exclude"))?;
    key.set_value("ThreadAttachExempt", &s.thread_attach_exempt)
        .map_err(|e| wrap_reg_write_err(e, "Failed to write ThreadAttachExempt"))?;
    key.set_value(
        "InjectIntoCriticalProcesses",
        &(if s.inject_into_critical_processes { 1u32 } else { 0u32 }),
    )
    .map_err(|e| wrap_reg_write_err(e, "Failed to write InjectIntoCriticalProcesses"))?;
    key.set_value(
        "InjectIntoIncompatiblePrograms",
        &(if s.inject_into_incompatible_programs { 1u32 } else { 0u32 }),
    )
    .map_err(|e| wrap_reg_write_err(e, "Failed to write InjectIntoIncompatiblePrograms"))?;
    key.set_value(
        "InjectIntoGames",
        &(if s.inject_into_games { 1u32 } else { 0u32 }),
    )
    .map_err(|e| wrap_reg_write_err(e, "Failed to write InjectIntoGames"))?;

    Ok(())
}

/// Helper to check whether a directory exists (useful for diagnostics).
pub fn path_exists(p: &Path) -> bool {
    p.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::HKEY_CURRENT_USER;

    fn schema(yaml: &str) -> Vec<SettingSchema> {
        crate::mod_parser::parse_settings_yaml(yaml).unwrap()
    }

    #[test]
    fn fill_missing_settings_keeps_user_values_and_emptied_arrays() {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let path = format!(r"SOFTWARE\WindhawkRustFillTest_{}", std::process::id());
        let (mod_key, _) = hkcu.create_subkey(&path).unwrap();
        let v1 = schema("- size: 10\n- mode: fast\n- tags: [a, b]\n");
        let get = |name: &str| -> Option<String> {
            let key = mod_key.open_subkey("Settings").unwrap();
            key.get_value::<String, _>(name)
                .or_else(|_| key.get_value::<u32, _>(name).map(|v| v.to_string()))
                .ok()
        };

        // Installed by an old version: Settings holds only the one value the user saved.
        let (settings, _) = mod_key.create_subkey("Settings").unwrap();
        settings.set_value("size", &99u32).unwrap();
        assert_eq!(fill_missing_settings(&mod_key, &v1).unwrap(), 3);
        assert_eq!(get("size").as_deref(), Some("99"));
        assert_eq!(get("mode").as_deref(), Some("fast"));
        assert_eq!(get("tags[1]").as_deref(), Some("b"));
        assert_eq!(fill_missing_settings(&mod_key, &v1).unwrap(), 0);

        // User empties the array; an update then adds one plain setting and one array.
        settings.delete_value("tags[0]").unwrap();
        settings.delete_value("tags[1]").unwrap();
        let v2 = schema("- size: 10\n- mode: fast\n- tags: [a, b]\n- extra: 1\n- items:\n  - - target: x\n");
        assert_eq!(fill_missing_settings(&mod_key, &v2).unwrap(), 2);
        assert_eq!(get("tags[0]"), None);
        assert_eq!(get("extra").as_deref(), Some("1"));
        assert_eq!(get("items[0].target").as_deref(), Some("x"));

        // Migrated mod: every plain setting present, no list, empty array stays empty.
        mod_key.delete_value("SeededArrays").unwrap();
        assert_eq!(fill_missing_settings(&mod_key, &v2).unwrap(), 0);
        assert_eq!(get("tags[0]"), None);

        hkcu.delete_subkey_all(&path).unwrap();
    }

    #[test]
    fn deploy_replaces_only_older_engine() {
        let dir = std::env::temp_dir().join(format!("wh_deploy_test_{}", std::process::id()));
        let (src, dst) = (dir.join("zip"), dir.join("installed"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let copies = ["windhawk-rust-daemon.exe", "windhawk.dll"].map(|n| (src.join(n), dst.join(n)));
        let engine = |v: &str| format!("MZ..WINDHAWK_RUST_ENGINE_VERSION={v};..");
        let put = |dir: &Path, daemon: &str, dll: &str| {
            std::fs::write(dir.join("windhawk-rust-daemon.exe"), daemon).unwrap();
            std::fs::write(dir.join("windhawk.dll"), dll).unwrap();
        };
        let daemon = || std::fs::read_to_string(dst.join("windhawk-rust-daemon.exe")).unwrap();

        put(&src, "new", &engine("0.3.10"));
        assert!(!deploy_bundled_files(&copies).unwrap(), "fresh install replaces nothing");
        assert_eq!(daemon(), "new");

        put(&dst, "old", "MZ no marker");
        assert!(deploy_bundled_files(&copies).unwrap());
        assert_eq!(daemon(), "new");
        assert_eq!(engine_dll_version(&dst.join("windhawk.dll")), Some((0, 3, 10)));

        put(&dst, "installed", &engine("0.3.10"));
        assert!(!deploy_bundled_files(&copies).unwrap(), "same version");
        put(&src, "stale", "MZ no marker");
        assert!(!deploy_bundled_files(&copies).unwrap(), "never downgrade");
        assert_eq!(daemon(), "installed");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
