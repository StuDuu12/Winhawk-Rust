use crate::events::{signal_reload_all, to_wide_null, OwnedHandle};
use crate::migrator::detect_clang_compiler;
use crate::state::{now_rfc3339, trim_process_working_set, StandalonePaths, LEGACY_INSTALL_DIR};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{GetLastError, WAIT_OBJECT_0};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, URL_COMPONENTS,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_ETAG,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetThreadPriority, WaitForSingleObject,
    THREAD_PRIORITY_BELOW_NORMAL,
};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

pub const ORIGIN_CATALOG_URL: &str = "https://mods.windhawk.net/catalog.json";
pub const ORIGIN_MOD_SOURCE_BASE_URL: &str = "https://mods.windhawk.net/mods";
const MAX_RECENT_SYNC_EVENTS: usize = 40;
const MIN_CHECK_INTERVAL_SECS: u64 = 30;
const STARTUP_GRACE_MS: u32 = 15_000;
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn default_true() -> bool {
    true
}

fn default_check_interval_secs() -> u64 {
    300
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OriginModUpdate {
    pub mod_id: String,
    pub installed_version: String,
    pub origin_version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OriginSyncEvent {
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

/// Shared configuration & state persisted at `C:\ProgramData\WindhawkRust\origin_sync.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OriginSyncConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_update_official_mods: bool,
    #[serde(default = "default_true")]
    pub sync_api_headers: bool,
    #[serde(default = "default_check_interval_secs")]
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
            check_interval_secs: default_check_interval_secs(),
            last_check_at: None,
            last_etag: None,
            origin_app_version: None,
            pending_updates: Vec::new(),
            recent_events: Vec::new(),
        }
    }
}

impl OriginSyncConfig {
    pub fn push_event(&mut self, level: &str, message: impl Into<String>) {
        self.recent_events.push(OriginSyncEvent {
            timestamp: now_rfc3339(),
            level: level.to_string(),
            message: message.into(),
        });
        if self.recent_events.len() > MAX_RECENT_SYNC_EVENTS {
            let excess = self.recent_events.len() - MAX_RECENT_SYNC_EVENTS;
            self.recent_events.drain(0..excess);
        }
    }
}

/// Summary returned by a single origin sync cycle.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncCycleReport {
    pub skipped_disabled: bool,
    pub not_modified: bool,
    pub http_status: u32,
    pub etag: Option<String>,
    pub origin_app_version: Option<String>,
    pub pending_updates: Vec<OriginModUpdate>,
    pub updated_mods: Vec<String>,
    pub failed_mods: Vec<(String, String)>,
}

/// Load `origin_sync.json` or return defaults if absent/unreadable.
pub fn load_origin_sync_config(path: &Path) -> OriginSyncConfig {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Atomically persist `origin_sync.json` (write temp file + rename, with direct fallback).
pub fn save_origin_sync_config(path: &Path, cfg: &OriginSyncConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(cfg).context("Failed to serialize OriginSyncConfig")?;
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(path, json)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(())
}

/// Deterministic FNV-1a 64-bit hex hash (zero extra crate overhead).
pub fn fnv1a_64_hex(data: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Compare two dotted version strings (e.g. `1.8` vs `1.8.1`, `1.7` vs `1.11.2`).
/// Returns `true` if `origin` is strictly newer than `installed` (or differs when non-numeric).
pub fn is_newer_version(installed: &str, origin: &str) -> bool {
    let inst = installed.trim().trim_start_matches(['v', 'V']);
    let orig = origin.trim().trim_start_matches(['v', 'V']);
    if orig.is_empty() || inst == orig {
        return false;
    }
    if inst.is_empty() {
        return true;
    }

    let parse_nums = |s: &str| -> Option<Vec<u64>> {
        let mut out = Vec::new();
        for part in s.split('.') {
            if part.is_empty() {
                return None;
            }
            out.push(part.parse::<u64>().ok()?);
        }
        Some(out)
    };

    if let (Some(a), Some(b)) = (parse_nums(inst), parse_nums(orig)) {
        let len = a.len().max(b.len());
        for i in 0..len {
            let av = *a.get(i).unwrap_or(&0);
            let bv = *b.get(i).unwrap_or(&0);
            if bv != av {
                return bv > av;
            }
        }
        false
    } else {
        inst != orig
    }
}

/// Returns true only for unmodified official mods (custom `local-*` or `OriginProtected == 1` are never touched).
pub fn is_mod_eligible_for_origin_sync(
    mod_id: &str,
    origin_protected: bool,
    in_official_catalog: bool,
) -> bool {
    if !in_official_catalog || origin_protected {
        return false;
    }
    !mod_id.to_ascii_lowercase().starts_with("local-")
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct WinHttpResponse {
    pub status_code: u32,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

/// Perform a lightweight native WinHTTP GET request with optional `If-None-Match` ETag header.
/// Returns immediately with an empty body on `304 Not Modified` (zero allocations).
pub fn winhttp_get(
    url: &str,
    if_none_match: Option<&str>,
    timeout_ms: i32,
) -> Result<WinHttpResponse> {
    let url_w = to_wide_null(url);
    let url_chars = url_w.len().saturating_sub(1);

    let mut host_buf = vec![0u16; 512];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 2048];

    let mut comps: URL_COMPONENTS = unsafe { zeroed() };
    comps.dwStructSize = size_of::<URL_COMPONENTS>() as u32;
    comps.lpszHostName = host_buf.as_mut_ptr();
    comps.dwHostNameLength = host_buf.len() as u32;
    comps.lpszUrlPath = path_buf.as_mut_ptr();
    comps.dwUrlPathLength = path_buf.len() as u32;
    comps.lpszExtraInfo = extra_buf.as_mut_ptr();
    comps.dwExtraInfoLength = extra_buf.len() as u32;

    if unsafe { WinHttpCrackUrl(url_w.as_ptr(), url_chars as u32, 0, &mut comps) } == 0 {
        let err = unsafe { GetLastError() };
        bail!("WinHttpCrackUrl failed for '{url}': Win32 error {err}");
    }

    let is_https = comps.nScheme == 2;
    let port = comps.nPort;
    let host_len = comps.dwHostNameLength as usize;
    let path_len = comps.dwUrlPathLength as usize;
    let extra_len = comps.dwExtraInfoLength as usize;

    let mut host_w = Vec::with_capacity(host_len + 1);
    host_w.extend_from_slice(&host_buf[..host_len]);
    host_w.push(0);

    let mut full_path_w = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        full_path_w.push(b'/' as u16);
    } else {
        full_path_w.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        full_path_w.extend_from_slice(&extra_buf[..extra_len]);
    }
    full_path_w.push(0);

    let ua_w = to_wide_null("WindhawkRustDaemon/1.0");
    let mut h_session = unsafe {
        WinHttpOpen(
            ua_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    };
    if h_session.is_null() {
        h_session = unsafe {
            WinHttpOpen(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                null(),
                null(),
                0,
            )
        };
    }
    if h_session.is_null() {
        let err = unsafe { GetLastError() };
        bail!("WinHttpOpen failed: Win32 error {err}");
    }
    let session = WinHttpHandle(h_session);

    unsafe {
        WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms * 2);
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&policy as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
    }

    let h_connect = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) };
    if h_connect.is_null() {
        let err = unsafe { GetLastError() };
        bail!("WinHttpConnect failed for '{url}': Win32 error {err}");
    }
    let connect = WinHttpHandle(h_connect);

    let verb_w = to_wide_null("GET");
    let flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
    let h_request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            full_path_w.as_ptr(),
            null(),
            null(),
            null(),
            flags,
        )
    };
    if h_request.is_null() {
        let err = unsafe { GetLastError() };
        bail!("WinHttpOpenRequest failed for '{url}': Win32 error {err}");
    }
    let request = WinHttpHandle(h_request);

    unsafe {
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&policy as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
    }

    let extra_headers_w = if_none_match
        .filter(|e| !e.trim().is_empty())
        .map(|etag| to_wide_null(&format!("If-None-Match: {}\r\n", etag.trim())));

    let sent = if let Some(ref hdrs) = extra_headers_w {
        let len = hdrs.len().saturating_sub(1) as u32;
        unsafe { WinHttpSendRequest(request.0, hdrs.as_ptr(), len, null(), 0, 0, 0) }
    } else {
        unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) }
    };
    if sent == 0 {
        let err = unsafe { GetLastError() };
        bail!("WinHttpSendRequest failed for '{url}': Win32 error {err}");
    }

    if unsafe { WinHttpReceiveResponse(request.0, null_mut()) } == 0 {
        let err = unsafe { GetLastError() };
        bail!("WinHttpReceiveResponse failed for '{url}': Win32 error {err}");
    }

    let mut status_code: u32 = 0;
    let mut status_size = size_of::<u32>() as u32;
    let _ = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status_code as *mut u32).cast::<c_void>(),
            &mut status_size,
            null_mut(),
        )
    };

    let etag = query_response_header_string(request.0, WINHTTP_QUERY_ETAG);

    // 304 Not Modified: return immediately with 0 bytes allocated!
    if status_code == 304 {
        return Ok(WinHttpResponse {
            status_code,
            etag,
            body: Vec::new(),
        });
    }

    let mut body = Vec::new();
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) } == 0 {
            let err = unsafe { GetLastError() };
            bail!("WinHttpQueryDataAvailable failed: Win32 error {err}");
        }
        if avail == 0 {
            break;
        }
        let start = body.len();
        body.resize(start + avail as usize, 0);
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast::<c_void>(),
                avail,
                &mut read,
            )
        } == 0
        {
            let err = unsafe { GetLastError() };
            bail!("WinHttpReadData failed: Win32 error {err}");
        }
        body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }

    Ok(WinHttpResponse {
        status_code,
        etag,
        body,
    })
}

fn query_response_header_string(h_request: *mut c_void, query_flag: u32) -> Option<String> {
    let mut bytes_needed: u32 = 0;
    unsafe {
        WinHttpQueryHeaders(
            h_request,
            query_flag,
            null(),
            null_mut(),
            &mut bytes_needed,
            null_mut(),
        );
    }
    if bytes_needed == 0 || bytes_needed > 4096 {
        return None;
    }
    let mut buf = vec![0u16; (bytes_needed as usize / 2) + 1];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            h_request,
            query_flag,
            null(),
            buf.as_mut_ptr().cast::<c_void>(),
            &mut size,
            null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let val = String::from_utf16_lossy(&buf[..len]).trim().to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

/// Minimal catalog deserialization structs (ignores README/stats/ratings to minimize RAM).
#[derive(Deserialize)]
struct MinimalCatalog {
    #[serde(default)]
    app: MinimalCatalogApp,
    #[serde(default)]
    mods: HashMap<String, MinimalCatalogMod>,
}

#[derive(Default, Deserialize)]
struct MinimalCatalogApp {
    #[serde(default)]
    version: String,
}

#[derive(Default, Deserialize)]
struct MinimalCatalogMod {
    #[serde(default)]
    metadata: MinimalCatalogMeta,
}

#[derive(Default, Deserialize)]
struct MinimalCatalogMeta {
    #[serde(default)]
    version: String,
}

#[derive(Debug, Clone, Default)]
struct InstalledModRegInfo {
    id: String,
    version: String,
    library_file_name: String,
    origin_protected: bool,
}

fn read_installed_mods_from_registry(registry_root: &str) -> Vec<InstalledModRegInfo> {
    let mut out = Vec::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mods_path = format!(r"{registry_root}\Engine\Mods");
    let Ok(mods_key) = hklm.open_subkey_with_flags(&mods_path, KEY_READ) else {
        return out;
    };

    for mod_id in mods_key.enum_keys().flatten() {
        if let Ok(mkey) = mods_key.open_subkey_with_flags(&mod_id, KEY_READ) {
            let version: String = mkey.get_value("Version").unwrap_or_default();
            let library_file_name: String = mkey.get_value("LibraryFileName").unwrap_or_default();
            let origin_protected = mkey.get_value::<u32, _>("OriginProtected").unwrap_or(0) != 0;
            out.push(InstalledModRegInfo {
                id: mod_id,
                version,
                library_file_name,
                origin_protected,
            });
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Minimal header metadata parsed from `// ==WindhawkMod==` in a downloaded `.wh.cpp` source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedModHeader {
    pub version: String,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub architecture: Vec<String>,
    pub compiler_options: String,
}

pub fn parse_mod_header(source: &str) -> ParsedModHeader {
    let mut header = ParsedModHeader::default();
    let mut in_block = false;
    for raw_line in source.lines() {
        let line = raw_line.trim();
        if line == "// ==WindhawkMod==" {
            in_block = true;
            continue;
        }
        if line == "// ==/WindhawkMod==" {
            break;
        }
        if !in_block {
            continue;
        }
        let Some(body) = line.strip_prefix("//") else {
            continue;
        };
        let body = body.trim();
        if !body.starts_with('@') {
            continue;
        }
        let mut parts = body.splitn(2, char::is_whitespace);
        let key = parts.next().unwrap_or("").trim();
        let val = parts.next().unwrap_or("").trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "@version" => header.version = val.to_string(),
            "@include" => header.include.push(val.to_string()),
            "@exclude" => header.exclude.push(val.to_string()),
            "@architecture" => header.architecture.push(val.to_string()),
            "@compilerOptions" => header.compiler_options = val.to_string(),
            _ => {}
        }
    }
    header
}

/// Split shell-style compiler options string (e.g. `-lcomctl32 -lole32 "-DFOO=bar"`).
pub fn split_compiler_options(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn generate_6digit_suffix() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ (d.as_secs() as u32))
        .unwrap_or(123456);
    100_000 + (nanos % 900_000)
}

fn compile_and_deploy_official_mod(
    paths: &StandalonePaths,
    mod_id: &str,
    expected_version: &str,
    old_library_file: &str,
    source_code: &str,
) -> Result<String> {
    if !source_code.contains("// ==WindhawkMod==") {
        bail!("Downloaded source for '{mod_id}' is missing '// ==WindhawkMod==' header");
    }

    let (clang_opt, _) = detect_clang_compiler(&paths.app_data_dir, Path::new(LEGACY_INSTALL_DIR));
    let clang_exe = clang_opt.ok_or_else(|| {
        anyhow::anyhow!("clang++.exe not found in WindhawkRust\\Compiler or Program Files; open Windhawk Rust once to install it")
    })?;

    if !paths.engine_lib_path.exists() {
        bail!(
            "Rust windhawk.lib not found at {}",
            paths.engine_lib_path.display()
        );
    }

    let header = parse_mod_header(source_code);
    let version = if !header.version.is_empty() {
        header.version.clone()
    } else {
        expected_version.to_string()
    };

    let suffix = generate_6digit_suffix();
    let dll_name = format!("{mod_id}_{version}_{suffix}.dll");
    std::fs::create_dir_all(&paths.engine_mods_64_dir)?;
    let dll_out = paths.engine_mods_64_dir.join(&dll_name);

    let mut args: Vec<String> = vec![
        "-std=c++23".into(),
        "-O2".into(),
        "-shared".into(),
        "-DUNICODE".into(),
        "-D_UNICODE".into(),
        "-DWINVER=0x0A00".into(),
        "-D_WIN32_WINNT=0x0A00".into(),
        "-D_WIN32_IE=0x0A00".into(),
        "-DNTDDI_VERSION=0x0A000008".into(),
        "-D__USE_MINGW_ANSI_STDIO=0".into(),
        "-DWH_MOD".into(),
        format!("-DWH_MOD_ID=L\"{mod_id}\""),
        format!("-DWH_MOD_VERSION=L\"{version}\""),
        paths.engine_lib_path.to_string_lossy().into_owned(),
        "-x".into(),
        "c++".into(),
        "-".into(),
        "-idirafter".into(),
        paths.include_dir.to_string_lossy().into_owned(),
        "-include".into(),
        "windhawk_api.h".into(),
        "-target".into(),
        "x86_64-w64-mingw32".into(),
        "-Wl,--export-all-symbols".into(),
        "-static-libstdc++".into(),
        "-static-libgcc".into(),
        "-o".into(),
        dll_out.to_string_lossy().into_owned(),
    ];
    args.extend(split_compiler_options(&header.compiler_options));

    let mut child = Command::new(&clang_exe)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .with_context(|| format!("Failed to spawn {}", clang_exe.display()))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(source_code.as_bytes())
            .context("Failed to pipe .wh.cpp source to clang++")?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&dll_out);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let snippet: String = stderr.chars().take(400).collect();
        bail!("clang++ failed for '{mod_id}' (exit {}): {snippet}", output.status);
    }

    if !dll_out.exists() {
        bail!("clang++ succeeded but output DLL missing at {}", dll_out.display());
    }

    // 1. Save .wh.cpp source atomically
    std::fs::create_dir_all(&paths.mods_source_dir)?;
    let src_path = paths.mods_source_dir.join(format!("{mod_id}.wh.cpp"));
    let src_tmp = paths.mods_source_dir.join(format!("{mod_id}.wh.cpp.tmp"));
    if std::fs::write(&src_tmp, source_code).is_ok() {
        if std::fs::rename(&src_tmp, &src_path).is_err() {
            let _ = std::fs::remove_file(&src_tmp);
            std::fs::write(&src_path, source_code)?;
        }
    } else {
        std::fs::write(&src_path, source_code)?;
    }

    // 2. Atomically update registry metadata & bump SettingsChangeTime
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mod_reg_path = format!(r"{}\Engine\Mods\{mod_id}", paths.registry_root);
    let (mkey, _) = hklm
        .create_subkey(&mod_reg_path)
        .with_context(|| format!("Failed to open HKLM\\{mod_reg_path} (Admin required)"))?;

    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(1);
    let src_hash = fnv1a_64_hex(source_code.as_bytes());

    mkey.set_value("Version", &version)?;
    mkey.set_value("LibraryFileName", &dll_name)?;
    if !header.include.is_empty() {
        mkey.set_value("Include", &header.include.join("|"))?;
    }
    if !header.exclude.is_empty() {
        mkey.set_value("Exclude", &header.exclude.join("|"))?;
    }
    if !header.architecture.is_empty() {
        mkey.set_value("Architecture", &header.architecture.join("|"))?;
    }
    mkey.set_value("OriginSourceHash", &src_hash)?;
    mkey.set_value("SettingsChangeTime", &now_ts)?;

    // 3. Best-effort cleanup of old compiled DLL (safe to ignore if currently mapped in explorer.exe)
    if !old_library_file.is_empty() && old_library_file != dll_name {
        let _ = std::fs::remove_file(paths.engine_mods_64_dir.join(old_library_file));
    }

    Ok(version)
}

/// Execute one complete Realtime Origin Sync cycle (conditional WinHTTP ETag check, optional auto-update).
pub fn run_origin_sync_cycle(paths: &StandalonePaths, check_only: bool) -> Result<SyncCycleReport> {
    let mut cfg = load_origin_sync_config(&paths.origin_sync_path);
    let mut report = SyncCycleReport::default();

    if !cfg.enabled && !check_only {
        report.skipped_disabled = true;
        return Ok(report);
    }

    // If pending_updates is non-empty and auto-update is enabled, force a fresh catalog fetch
    // when ETag would otherwise short-circuit, OR still proceed to apply pending updates.
    let if_none_match = if cfg.auto_update_official_mods && !cfg.pending_updates.is_empty() && !check_only {
        None
    } else {
        cfg.last_etag.as_deref()
    };

    let resp = winhttp_get(ORIGIN_CATALOG_URL, if_none_match, 15_000)?;
    report.http_status = resp.status_code;
    report.etag = resp.etag.clone();
    cfg.last_check_at = Some(now_rfc3339());

    if resp.status_code == 304 {
        report.not_modified = true;
        report.origin_app_version = cfg.origin_app_version.clone();
        report.pending_updates = cfg.pending_updates.clone();
        let _ = save_origin_sync_config(&paths.origin_sync_path, &cfg);
        trim_process_working_set();
        return Ok(report);
    }

    if resp.status_code != 200 {
        cfg.push_event(
            "warn",
            format!("Origin catalog returned HTTP {}", resp.status_code),
        );
        let _ = save_origin_sync_config(&paths.origin_sync_path, &cfg);
        trim_process_working_set();
        bail!("Origin catalog returned HTTP {}", resp.status_code);
    }

    // Parse minimal catalog & drop raw JSON bytes immediately!
    let catalog: MinimalCatalog = {
        let parsed = serde_json::from_slice(&resp.body)
            .context("Failed to parse Origin catalog.json")?;
        drop(resp.body);
        parsed
    };

    if let Some(etag) = resp.etag {
        cfg.last_etag = Some(etag);
    }
    if !catalog.app.version.is_empty() {
        cfg.origin_app_version = Some(catalog.app.version.clone());
        report.origin_app_version = Some(catalog.app.version.clone());
    }

    // Check installed mods against catalog, skipping custom (`local-*`) & `OriginProtected == 1`.
    let installed = read_installed_mods_from_registry(&paths.registry_root);
    let mut outdated: Vec<(InstalledModRegInfo, String)> = Vec::new();
    let mut pending: Vec<OriginModUpdate> = Vec::new();

    for m in installed {
        let cat_entry = catalog.mods.get(&m.id);
        let in_catalog = cat_entry.is_some();
        if !is_mod_eligible_for_origin_sync(&m.id, m.origin_protected, in_catalog) {
            continue;
        }
        if let Some(entry) = cat_entry {
            let origin_ver = entry.metadata.version.trim();
            if is_newer_version(&m.version, origin_ver) {
                pending.push(OriginModUpdate {
                    mod_id: m.id.clone(),
                    installed_version: m.version.clone(),
                    origin_version: origin_ver.to_string(),
                });
                outdated.push((m, origin_ver.to_string()));
            }
        }
    }
    drop(catalog);

    if !check_only && cfg.auto_update_official_mods && !outdated.is_empty() {
        let mut any_reloaded = false;
        let mut remaining_pending = Vec::new();

        for (mod_info, origin_ver) in outdated {
            let url = format!("{}/{}.wh.cpp", ORIGIN_MOD_SOURCE_BASE_URL, mod_info.id);
            let update_res = (|| -> Result<String> {
                let src_resp = winhttp_get(&url, None, 15_000)?;
                if src_resp.status_code != 200 {
                    bail!("HTTP {} downloading {}", src_resp.status_code, url);
                }
                let src_text = String::from_utf8(src_resp.body)
                    .context("Downloaded .wh.cpp is not valid UTF-8")?;
                compile_and_deploy_official_mod(
                    paths,
                    &mod_info.id,
                    &origin_ver,
                    &mod_info.library_file_name,
                    &src_text,
                )
            })();

            match update_res {
                Ok(new_ver) => {
                    cfg.push_event(
                        "info",
                        format!(
                            "Auto-updated official mod '{}' {} -> {}",
                            mod_info.id, mod_info.version, new_ver
                        ),
                    );
                    report.updated_mods.push(mod_info.id);
                    any_reloaded = true;
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    cfg.push_event(
                        "error",
                        format!("Failed auto-updating '{}' to {}: {}", mod_info.id, origin_ver, msg),
                    );
                    report.failed_mods.push((mod_info.id.clone(), msg));
                    remaining_pending.push(OriginModUpdate {
                        mod_id: mod_info.id,
                        installed_version: mod_info.version,
                        origin_version: origin_ver,
                    });
                }
            }
        }

        cfg.pending_updates = remaining_pending;
        if any_reloaded {
            let _ = signal_reload_all();
        }
    } else {
        cfg.pending_updates = pending;
        if !cfg.pending_updates.is_empty() {
            cfg.push_event(
                "info",
                format!(
                    "Origin check found {} official mod update(s) available",
                    cfg.pending_updates.len()
                ),
            );
        }
    }

    report.pending_updates = cfg.pending_updates.clone();
    let _ = save_origin_sync_config(&paths.origin_sync_path, &cfg);
    trim_process_working_set();
    Ok(report)
}

/// Create an anonymous manual-reset Win32 event for instant 0%-CPU background thread shutdown.
pub fn create_shutdown_event() -> Option<Arc<OwnedHandle>> {
    let h = unsafe { CreateEventW(null(), 1, 0, null()) };
    OwnedHandle::new(h).map(Arc::new)
}

/// Spawn the low-priority 24/7 Realtime Origin Sync background thread inside the daemon.
/// Sleeps kernel-blocked on `WaitForSingleObject(shutdown_event, interval_ms)` (0.00% CPU).
pub fn spawn_origin_sync_thread(
    paths: StandalonePaths,
    shutdown_event: Arc<OwnedHandle>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }

        // Wait a short startup grace period so daemon startup stays instantaneous.
        if unsafe { WaitForSingleObject(shutdown_event.raw(), STARTUP_GRACE_MS) } == WAIT_OBJECT_0 {
            return;
        }

        loop {
            if shutdown_event.is_signaled() {
                break;
            }

            let cfg = load_origin_sync_config(&paths.origin_sync_path);
            let interval_secs = cfg.check_interval_secs.max(MIN_CHECK_INTERVAL_SECS);

            if cfg.enabled {
                let _ = run_origin_sync_cycle(&paths, false);
            }

            let wait_ms = Duration::from_secs(interval_secs)
                .as_millis()
                .min(u32::MAX as u128) as u32;
            let res = unsafe { WaitForSingleObject(shutdown_event.raw(), wait_ms) };
            if res == WAIT_OBJECT_0 {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_origin_sync_config_roundtrip_and_defaults() {
        let tmp = std::env::temp_dir().join(format!(
            "wh_daemon_origin_sync_test_{}.json",
            std::process::id()
        ));
        let mut cfg = OriginSyncConfig::default();
        assert!(cfg.enabled);
        assert!(cfg.auto_update_official_mods);
        assert!(cfg.sync_api_headers);
        assert_eq!(cfg.check_interval_secs, 300);

        cfg.last_etag = Some("\"abc123\"".to_string());
        cfg.origin_app_version = Some("1.7.3".to_string());
        cfg.pending_updates.push(OriginModUpdate {
            mod_id: "taskbar-clock-customization".to_string(),
            installed_version: "1.8".to_string(),
            origin_version: "1.8.1".to_string(),
        });
        cfg.push_event("info", "Checked Origin catalog");

        save_origin_sync_config(&tmp, &cfg).expect("save config");
        let loaded = load_origin_sync_config(&tmp);
        assert_eq!(loaded, cfg);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_version_comparison_and_protected_mod_filtering() {
        assert!(is_newer_version("1.8", "1.8.1"));
        assert!(is_newer_version("1.7", "1.11.2"));
        assert!(is_newer_version("1.5", "1.6"));
        assert!(!is_newer_version("1.9.2", "1.9.2"));
        assert!(!is_newer_version("2.0", "1.9.9"));
        assert!(!is_newer_version("1.8.0", "1.8"));

        assert!(is_mod_eligible_for_origin_sync(
            "taskbar-dock-animation",
            false,
            true
        ));
        assert!(!is_mod_eligible_for_origin_sync(
            "taskbar-dock-animation",
            true,
            true
        ));
        assert!(!is_mod_eligible_for_origin_sync(
            "local-my-mod",
            false,
            true
        ));
        assert!(!is_mod_eligible_for_origin_sync(
            "custom-private-mod",
            false,
            false
        ));
    }

    #[test]
    fn test_parse_mod_header_and_compiler_options() {
        let sample = r#"
// ==WindhawkMod==
// @id              taskbar-clock-customization
// @version         1.8.1
// @include         explorer.exe
// @include         ShellExperienceHost.exe
// @exclude         notepad.exe
// @architecture    x86-64
// @compilerOptions -lcomctl32 -lole32 "-DFOO=bar baz"
// ==/WindhawkMod==
"#;
        let h = parse_mod_header(sample);
        assert_eq!(h.version, "1.8.1");
        assert_eq!(h.include, vec!["explorer.exe", "ShellExperienceHost.exe"]);
        assert_eq!(h.exclude, vec!["notepad.exe"]);
        assert_eq!(h.architecture, vec!["x86-64"]);
        assert_eq!(
            split_compiler_options(&h.compiler_options),
            vec!["-lcomctl32", "-lole32", "-DFOO=bar baz"]
        );
    }

    #[test]
    fn test_fnv1a_source_hash_deterministic() {
        let h1 = fnv1a_64_hex(b"// ==WindhawkMod==\n");
        let h2 = fnv1a_64_hex(b"// ==WindhawkMod==\n");
        let h3 = fnv1a_64_hex(b"// modified\n");
        assert_eq!(h1.len(), 16);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[test]
    fn test_live_winhttp_conditional_etag_200_and_304() {
        let first = winhttp_get(ORIGIN_CATALOG_URL, None, 15_000)
            .expect("initial WinHTTP catalog GET should succeed");
        assert_eq!(first.status_code, 200);
        assert!(first.body.len() > 100_000, "catalog should be >100KB");

        if let Some(etag) = first.etag.as_deref() {
            let second = winhttp_get(ORIGIN_CATALOG_URL, Some(etag), 15_000)
                .expect("conditional WinHTTP GET with If-None-Match should succeed");
            assert_eq!(
                second.status_code, 304,
                "expected 304 Not Modified for matching ETag {etag}"
            );
            assert!(
                second.body.is_empty(),
                "304 response must return 0-byte body"
            );
        }
    }
}
