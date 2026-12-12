//! Engine runtime configuration (`engine.ini` + environment variable overrides + standalone defaults).

use std::env;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

pub const DEFAULT_REG_KEY: &str = r"HKLM\SOFTWARE\WindhawkRust\Engine";
pub const DEFAULT_APPDATA_PATH: &str = r"%ProgramData%\WindhawkRust\Engine";
pub const DEFAULT_ONLINE_SYMBOL_CACHE_URL: &str =
    "https://ramensoftware.github.io/windhawk-mod-symbol-cache";
pub const DEFAULT_SYMBOL_SERVER: &str = "https://msdl.microsoft.com/download/symbols";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegRoot {
    pub hive: usize, // stored as usize for Send+Sync (cast to HKEY on use)
    pub subkey: String,
}

impl RegRoot {
    pub fn parse(spec: &str) -> Self {
        let trimmed = spec.trim().trim_start_matches('\\');
        let (hive, rest) = if let Some(r) = strip_prefix_ci(trimmed, r"HKLM\") {
            (HKEY_LOCAL_MACHINE, r)
        } else if let Some(r) = strip_prefix_ci(trimmed, r"HKEY_LOCAL_MACHINE\") {
            (HKEY_LOCAL_MACHINE, r)
        } else if let Some(r) = strip_prefix_ci(trimmed, r"HKCU\") {
            (HKEY_CURRENT_USER, r)
        } else if let Some(r) = strip_prefix_ci(trimmed, r"HKEY_CURRENT_USER\") {
            (HKEY_CURRENT_USER, r)
        } else {
            (HKEY_LOCAL_MACHINE, trimmed)
        };
        Self {
            hive: hive as usize,
            subkey: rest.trim_matches('\\').to_string(),
        }
    }

    pub fn hkey(&self) -> HKEY {
        self.hive as HKEY
    }

    pub fn child(&self, rel: &str) -> String {
        let rel = rel.trim_matches('\\');
        if self.subkey.is_empty() {
            rel.to_string()
        } else if rel.is_empty() {
            self.subkey.clone()
        } else {
            format!(r"{}\{}", self.subkey, rel)
        }
    }

    pub fn is_hklm(&self) -> bool {
        self.hive == HKEY_LOCAL_MACHINE as usize
    }
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub reg_root: RegRoot,
    pub app_data_path: PathBuf,
    pub dll_dir: Option<PathBuf>,
}

impl EngineConfig {
    /// Load configuration with precedence:
    /// 1. Env vars (`WINDHAWK_RUST_REG_KEY`, `WINDHAWK_RUST_APPDATA_PATH`)
    /// 2. `engine.ini` next to `windhawk.dll` or in its parent directory
    /// 3. Standalone defaults (`HKLM\SOFTWARE\WindhawkRust\Engine`, `%ProgramData%\WindhawkRust\Engine`)
    pub fn load() -> Self {
        let dll_dir = current_dll_dir();
        let mut reg_key = DEFAULT_REG_KEY.to_string();
        let mut app_data = DEFAULT_APPDATA_PATH.to_string();

        if let Some(ref dir) = dll_dir {
            let candidates = [
                dir.join("engine.ini"),
                dir.parent()
                    .map(|p| p.join("engine.ini"))
                    .unwrap_or_else(|| dir.join("engine.ini")),
            ];
            for ini in &candidates {
                if let Ok(content) = fs::read_to_string(ini) {
                    let (ini_reg, ini_data) = parse_engine_ini(&content);
                    if let Some(r) = ini_reg {
                        reg_key = r;
                    }
                    if let Some(d) = ini_data {
                        app_data = d;
                    }
                    break;
                }
            }
        }

        if let Ok(env_reg) = env::var("WINDHAWK_RUST_REG_KEY") {
            if !env_reg.trim().is_empty() {
                reg_key = env_reg;
            }
        }
        if let Ok(env_data) = env::var("WINDHAWK_RUST_APPDATA_PATH") {
            if !env_data.trim().is_empty() {
                app_data = env_data;
            }
        }

        let expanded_app_data = expand_env_vars(&app_data);
        Self {
            reg_root: RegRoot::parse(&reg_key),
            app_data_path: PathBuf::from(expanded_app_data),
            dll_dir,
        }
    }

    pub fn mods_dir(&self) -> PathBuf {
        self.app_data_path.join("Mods").join("64")
    }

    pub fn mods_writable_dir(&self, mod_id: &str) -> PathBuf {
        self.app_data_path.join("ModsWritable").join(mod_id)
    }

    pub fn symbol_cache_dir(&self) -> PathBuf {
        self.app_data_path.join("SymbolCache")
    }

    pub fn log_file_path(&self) -> PathBuf {
        self.app_data_path.join("engine.log")
    }
}

pub fn parse_engine_ini(content: &str) -> (Option<String>, Option<String>) {
    let mut in_storage = false;
    let mut reg_key = None;
    let mut app_data = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = &line[1..line.len() - 1];
            in_storage = section.eq_ignore_ascii_case("Storage");
            continue;
        }
        if !in_storage {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("RegistryKey") && !v.is_empty() {
                reg_key = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("AppDataPath") && !v.is_empty() {
                app_data = Some(v.to_string());
            }
        }
    }
    (reg_key, app_data)
}

pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var_name = &after[..end];
            if !var_name.is_empty() {
                if let Ok(val) = env::var(var_name) {
                    out.push_str(&val);
                } else {
                    // Fallback for ProgramData on Windows if env var missing
                    if var_name.eq_ignore_ascii_case("ProgramData") {
                        out.push_str(r"C:\ProgramData");
                    } else {
                        out.push('%');
                        out.push_str(var_name);
                        out.push('%');
                    }
                }
            } else {
                out.push('%');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// Get the directory containing the currently executing `windhawk.dll` (or test binary).
pub fn current_dll_dir() -> Option<PathBuf> {
    unsafe {
        let mut hmod: HMODULE = std::ptr::null_mut();
        let ok = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            current_dll_dir as *const c_void as *const u16,
            &mut hmod,
        );
        if ok == 0 || hmod.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let len = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        path.parent().map(Path::to_path_buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_engine_ini_and_reg_root() {
        let ini = r#"
[Storage]
Portable=0
AppDataPath=%ProgramData%\WindhawkRust\Engine
RegistryKey=HKCU\SOFTWARE\WindhawkRustTest\Engine
"#;
        let (reg, data) = parse_engine_ini(ini);
        assert_eq!(
            reg.as_deref(),
            Some(r"HKCU\SOFTWARE\WindhawkRustTest\Engine")
        );
        assert_eq!(
            data.as_deref(),
            Some(r"%ProgramData%\WindhawkRust\Engine")
        );

        let root = RegRoot::parse(reg.as_deref().unwrap());
        assert_eq!(root.hive, HKEY_CURRENT_USER as usize);
        assert_eq!(root.subkey, r"SOFTWARE\WindhawkRustTest\Engine");
        assert_eq!(
            root.child(r"Mods\my-mod\Settings"),
            r"SOFTWARE\WindhawkRustTest\Engine\Mods\my-mod\Settings"
        );
    }

    #[test]
    fn test_expand_env_vars() {
        let expanded = expand_env_vars(r"%ProgramData%\WindhawkRust\Engine");
        assert!(
            !expanded.contains("%ProgramData%"),
            "expanded path was: {}",
            expanded
        );
        assert!(expanded.ends_with(r"WindhawkRust\Engine"));
    }
}
