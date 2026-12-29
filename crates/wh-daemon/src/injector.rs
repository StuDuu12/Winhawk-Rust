use crate::app_update::spawn_app_update_thread;
use crate::events::{
    create_permissive_event, is_engine_paused, signal_eject_all, to_wide_null, wait_any_handles,
    DualEvent, OwnedHandle, GLOBAL_RELOAD_EVENT, GLOBAL_STOP_EVENT, GLOBAL_UNLOAD_EVENT,
    LOCAL_RELOAD_EVENT, LOCAL_STOP_EVENT, LOCAL_UNLOAD_EVENT,
};
use crate::origin_sync::{create_shutdown_event, spawn_origin_sync_thread};
use crate::state::{
    now_rfc3339, trim_process_working_set, write_daemon_state, DaemonState, InjectedProcessEntry,
    LogRing, StandalonePaths,
};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    FreeLibrary, GetLastError, BOOL, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LUID, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES,
};
use windows_sys::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetCurrentProcess, GetExitCodeThread, GetProcessMitigationPolicy,
    GetProcessTimes, IsWow64Process, OpenProcess, OpenProcessToken, ProcessSignaturePolicy,
    QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_OPERATION,
    PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
const IMAGE_FILE_MACHINE_UNKNOWN: u16 = 0;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

/// Processes that must NEVER be injected under any circumstances (self, kernel, legacy host).
pub const ALWAYS_DENY_PROCESSES: &[&str] = &[
    "system",
    "[system process]",
    "system idle process",
    "idle",
    "registry",
    "memory compression",
    "secure system",
    "winhawk-rust.exe",
    "windhawkrust.exe",
    "windhawk-rust-daemon.exe",
    "windhawk.exe",
    "windhawk-x64-helper.exe",
];

/// Built-in safety denylist of critical Windows system processes.
/// Blocked unless `InjectIntoCriticalProcesses` is enabled (or `dwm.exe` is explicitly
/// named in a mod's include pattern without wildcards).
pub const CRITICAL_SYSTEM_PROCESSES: &[&str] = &[
    "csrss.exe",
    "smss.exe",
    "lsass.exe",
    "wininit.exe",
    "services.exe",
    "svchost.exe",
    "winlogon.exe",
    "fontdrvhost.exe",
    "lsaiso.exe",
    "dwm.exe",
    "audiodg.exe",
    "werfault.exe",
];

/// Built-in denylist for security/anti-cheat/incompatible host processes.
pub const INCOMPATIBLE_PROCESSES: &[&str] = &[
    "msmpeng.exe",
    "nissrv.exe",
    "securityhealthservice.exe",
    "smartscreen.exe",
    "vgc.exe",
    "vgtray.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "beservice.exe",
    "bedaisy.exe",
];

/// Built-in conservative game-guard / anti-cheat runtime denylist when `InjectIntoGames == false`.
pub const GAME_GUARD_PROCESSES: &[&str] = &[
    "riotclientservices.exe",
    "valorant-win64-shipping.exe",
    "fortniteclient-win64-shipping.exe",
    "r5apex.exe",
    "cs2.exe",
    "genshinimpact.exe",
];

/// Short-lived headless CLI & build toolchain processes skipped under pure wildcard `*` mods
/// (still injectable if a mod explicitly includes them by name without wildcards).
pub const HEADLESS_CLI_PROCESSES: &[&str] = &[
    "conhost.exe",
    "openconsole.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "git.exe",
    "cargo.exe",
    "rustc.exe",
    "rustup.exe",
    "clang.exe",
    "clang++.exe",
    "lld.exe",
    "ld.lld.exe",
    "llvm-dlltool.exe",
    "llvm-windres.exe",
    "sc.exe",
    "tasklist.exe",
    "taskkill.exe",
    "where.exe",
    "findstr.exe",
    "wmic.exe",
    "timeout.exe",
    "ping.exe",
];

/// Rule for a single installed mod read from `HKLM\SOFTWARE\WindhawkRust\Engine\Mods\<id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModRule {
    pub id: String,
    pub disabled: bool,
    pub library_file_name: String,
    pub architecture: String,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub custom_include: Vec<String>,
    pub custom_exclude: Vec<String>,
    pub include_exclude_custom_only: bool,
}

impl ModRule {
    pub fn effective_include(&self) -> Vec<&str> {
        if self.include_exclude_custom_only {
            self.custom_include.iter().map(|s| s.as_str()).collect()
        } else {
            self.include
                .iter()
                .chain(self.custom_include.iter())
                .map(|s| s.as_str())
                .collect()
        }
    }

    pub fn effective_exclude(&self) -> Vec<&str> {
        if self.include_exclude_custom_only {
            self.custom_exclude.iter().map(|s| s.as_str()).collect()
        } else {
            self.exclude
                .iter()
                .chain(self.custom_exclude.iter())
                .map(|s| s.as_str())
                .collect()
        }
    }

    /// Returns true if this mod explicitly targets `exe_name` (non-wildcard pattern match).
    pub fn explicitly_includes_exe(&self, exe_name: &str) -> bool {
        let target = exe_name.to_ascii_lowercase();
        self.effective_include().iter().any(|pat| {
            let p = pat.trim().to_ascii_lowercase();
            if p.contains('*') || p.contains('?') {
                return false;
            }
            let base = p.rsplit(['\\', '/']).next().unwrap_or(&p);
            base == target
        })
    }
}

/// Global engine rules + all active mod rules loaded from `HKLM\SOFTWARE\WindhawkRust`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineRules {
    pub safe_mode: bool,
    pub global_include: Vec<String>,
    pub global_exclude: Vec<String>,
    pub inject_into_critical_processes: bool,
    pub inject_into_games: bool,
    pub inject_into_incompatible_programs: bool,
    pub mods: Vec<ModRule>,
}

/// Split a Windhawk pipe-delimited pattern string (e.g. `"explorer.exe|ShellExperienceHost.exe"`).
pub fn split_patterns(raw: &str) -> Vec<String> {
    raw.split('|')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// Case-insensitive wildcard matcher supporting `*` (0+ chars) and `?` (1 char).
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

/// Match a single Windhawk process pattern against `(exe_name, exe_path)`.
/// - Patterns containing `\` or `/` match against the full `exe_path` (normalized to `\`).
/// - Bare patterns (e.g. `explorer.exe`, `*`, `Shell*.exe`) match against `exe_name`.
pub fn matches_process_pattern(pattern: &str, exe_name: &str, exe_path: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }
    if pat == "*" {
        return true;
    }
    if pat.contains('\\') || pat.contains('/') {
        let norm_pat = pat.replace('/', "\\");
        let norm_path = exe_path.replace('/', "\\");
        if norm_path.is_empty() {
            return false;
        }
        wildcard_match(&norm_pat, &norm_path)
    } else {
        wildcard_match(pat, exe_name)
    }
}

/// Decision result for whether the daemon should inject `windhawk.dll` into a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InjectionDecision {
    Inject { matched_mods: Vec<String> },
    Skip { reason: &'static str },
}

/// Evaluate all safety denylists, global include/exclude rules, and per-mod rules for a process.
pub fn evaluate_process(
    rules: &EngineRules,
    exe_name: &str,
    exe_path: &str,
) -> InjectionDecision {
    if rules.safe_mode {
        return InjectionDecision::Skip {
            reason: "safe_mode",
        };
    }

    let lower_name = exe_name.trim().to_ascii_lowercase();
    if lower_name.is_empty() {
        return InjectionDecision::Skip {
            reason: "empty_name",
        };
    }

    if ALWAYS_DENY_PROCESSES.contains(&lower_name.as_str()) {
        return InjectionDecision::Skip {
            reason: "always_denied",
        };
    }

    // Collect enabled mods matching this process.
    let mut matched_mods = Vec::new();
    let mut explicitly_targeted = false;
    let mut explicitly_targets_dwm = false;

    for m in &rules.mods {
        if m.disabled || m.library_file_name.trim().is_empty() {
            continue;
        }

        // Only consider x64-compatible mods for 64-bit injection (empty arch means 32+64).
        let arch = m.architecture.trim().to_ascii_lowercase();
        if !arch.is_empty() && !arch.contains("64") && !arch.contains("amd64") {
            continue;
        }

        let includes = m.effective_include();
        let excludes = m.effective_exclude();

        let included = includes
            .iter()
            .any(|p| matches_process_pattern(p, exe_name, exe_path));
        if !included {
            continue;
        }

        let excluded = excludes
            .iter()
            .any(|p| matches_process_pattern(p, exe_name, exe_path));
        if excluded {
            continue;
        }

        if m.explicitly_includes_exe(&lower_name) {
            explicitly_targeted = true;
            if lower_name == "dwm.exe" {
                explicitly_targets_dwm = true;
            }
        }

        matched_mods.push(m.id.clone());
    }

    // Avoid injecting short-lived headless CLI / build tools for pure wildcard `*` mods.
    if !explicitly_targeted && HEADLESS_CLI_PROCESSES.contains(&lower_name.as_str()) {
        return InjectionDecision::Skip {
            reason: "headless_cli_wildcard_skip",
        };
    }

    // Check critical system process denylist.
    if CRITICAL_SYSTEM_PROCESSES.contains(&lower_name.as_str()) {
        let allowed = if lower_name == "dwm.exe" {
            rules.inject_into_critical_processes || explicitly_targets_dwm
        } else {
            rules.inject_into_critical_processes
        };
        if !allowed {
            return InjectionDecision::Skip {
                reason: "critical_process_denylist",
            };
        }
    }

    // Check incompatible programs denylist.
    if !rules.inject_into_incompatible_programs
        && INCOMPATIBLE_PROCESSES.contains(&lower_name.as_str())
    {
        return InjectionDecision::Skip {
            reason: "incompatible_denylist",
        };
    }

    // Check games denylist.
    if !rules.inject_into_games && GAME_GUARD_PROCESSES.contains(&lower_name.as_str()) {
        return InjectionDecision::Skip {
            reason: "game_denylist",
        };
    }

    // Global engine exclude / include override.
    let globally_included = rules
        .global_include
        .iter()
        .any(|p| matches_process_pattern(p, exe_name, exe_path));
    let globally_excluded = rules
        .global_exclude
        .iter()
        .any(|p| matches_process_pattern(p, exe_name, exe_path));

    if globally_excluded && !globally_included {
        return InjectionDecision::Skip {
            reason: "global_exclude",
        };
    }

    if matched_mods.is_empty() {
        return InjectionDecision::Skip {
            reason: "no_matching_mod",
        };
    }

    InjectionDecision::Inject { matched_mods }
}

/// Read `EngineRules` from `HKLM\<registry_root>` (default `SOFTWARE\WindhawkRust`).
pub fn load_engine_rules(registry_root: &str) -> EngineRules {
    let mut rules = EngineRules::default();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);

    // App settings: SafeMode
    let app_settings_path = format!(r"{registry_root}\Settings");
    if let Ok(key) = hklm.open_subkey_with_flags(&app_settings_path, KEY_READ) {
        let safe_mode: u32 = key.get_value("SafeMode").unwrap_or(0);
        rules.safe_mode = safe_mode != 0;
    }

    // Engine settings: global Include/Exclude and critical/game/incompatible flags
    let engine_settings_path = format!(r"{registry_root}\Engine\Settings");
    if let Ok(key) = hklm.open_subkey_with_flags(&engine_settings_path, KEY_READ) {
        if let Ok(s) = key.get_value::<String, _>("Include") {
            rules.global_include = split_patterns(&s);
        }
        if let Ok(s) = key.get_value::<String, _>("Exclude") {
            rules.global_exclude = split_patterns(&s);
        }
        rules.inject_into_critical_processes =
            key.get_value::<u32, _>("InjectIntoCriticalProcesses").unwrap_or(0) != 0;
        rules.inject_into_games =
            key.get_value::<u32, _>("InjectIntoGames").unwrap_or(0) != 0;
        rules.inject_into_incompatible_programs = key
            .get_value::<u32, _>("InjectIntoIncompatiblePrograms")
            .unwrap_or(0)
            != 0;
    }

    // Per-mod rules under Engine\Mods\<id>
    let mods_path = format!(r"{registry_root}\Engine\Mods");
    if let Ok(mods_key) = hklm.open_subkey_with_flags(&mods_path, KEY_READ) {
        for mod_id in mods_key.enum_keys().flatten() {
            if let Ok(mkey) = mods_key.open_subkey_with_flags(&mod_id, KEY_READ) {
                let disabled = mkey.get_value::<u32, _>("Disabled").unwrap_or(0) != 0;
                let library_file_name: String =
                    mkey.get_value("LibraryFileName").unwrap_or_default();
                let architecture: String = mkey.get_value("Architecture").unwrap_or_default();
                let include = mkey
                    .get_value::<String, _>("Include")
                    .map(|s| split_patterns(&s))
                    .unwrap_or_default();
                let exclude = mkey
                    .get_value::<String, _>("Exclude")
                    .map(|s| split_patterns(&s))
                    .unwrap_or_default();
                let custom_include = mkey
                    .get_value::<String, _>("CustomInclude")
                    .map(|s| split_patterns(&s))
                    .unwrap_or_default();
                let custom_exclude = mkey
                    .get_value::<String, _>("CustomExclude")
                    .map(|s| split_patterns(&s))
                    .unwrap_or_default();
                let include_exclude_custom_only = mkey
                    .get_value::<u32, _>("IncludeExcludeCustomOnly")
                    .unwrap_or(0)
                    != 0;

                rules.mods.push(ModRule {
                    id: mod_id,
                    disabled,
                    library_file_name,
                    architecture,
                    include,
                    exclude,
                    custom_include,
                    custom_exclude,
                    include_exclude_custom_only,
                });
            }
        }
    }

    rules.mods.sort_by(|a, b| a.id.cmp(&b.id));
    rules
}

/// Enable `SeDebugPrivilege` on the current process token.
/// Returns `Ok(true)` if enabled, `Ok(false)` if unavailable (e.g. non-elevated user), or Err on API failure.
pub fn enable_debug_privilege() -> Result<bool> {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            let err = GetLastError();
            bail!("OpenProcessToken failed with Win32 error {err}");
        }
        let _guard = OwnedHandle::new(token);

        let priv_name = to_wide_null("SeDebugPrivilege");
        let mut luid: LUID = std::mem::zeroed();
        if LookupPrivilegeValueW(null(), priv_name.as_ptr(), &mut luid) == 0 {
            let err = GetLastError();
            bail!("LookupPrivilegeValueW(SeDebugPrivilege) failed with Win32 error {err}");
        }

        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };

        if AdjustTokenPrivileges(token, 0, &tp, 0, null_mut(), null_mut()) == 0 {
            let err = GetLastError();
            bail!("AdjustTokenPrivileges failed with Win32 error {err}");
        }

        let last_err = GetLastError();
        if last_err == ERROR_NOT_ALL_ASSIGNED {
            return Ok(false);
        }
        Ok(true)
    }
}

/// Snapshot entry for a currently running Windows process.
#[derive(Debug, Clone)]
pub struct ProcessSnapshotEntry {
    pub pid: u32,
    pub exe_name: String,
}

/// Fast Win32 process enumeration via `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)`.
pub fn enumerate_processes() -> Result<Vec<ProcessSnapshotEntry>> {
    let mut list = Vec::with_capacity(256);
    enumerate_processes_into(&mut list)?;
    Ok(list)
}

/// Enumerate running processes into a reusable scratch buffer to avoid repeated allocations.
pub fn enumerate_processes_into(out: &mut Vec<ProcessSnapshotEntry>) -> Result<()> {
    out.clear();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            let err = GetLastError();
            bail!("CreateToolhelp32Snapshot failed with Win32 error {err}");
        }
        let _guard = OwnedHandle::new(snap);

        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                if entry.th32ProcessID > 4 {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    out.push(ProcessSnapshotEntry {
                        pid: entry.th32ProcessID,
                        exe_name,
                    });
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// Cached identity for an already-inspected PID so steady-state polls perform zero
/// `OpenProcess`/`GetProcessTimes`/`IsWow64Process` calls and zero String allocations.
#[derive(Debug, Clone)]
pub struct SeenProcess {
    pub exe_name_utf16: Vec<u16>,
    pub next_retry: Option<Instant>,
}

impl SeenProcess {
    pub fn from_name(exe_name: &str, next_retry: Option<Instant>) -> Self {
        Self {
            exe_name_utf16: exe_name.encode_utf16().collect(),
            next_retry,
        }
    }

    pub fn matches_wide_ci(&self, wide: &[u16]) -> bool {
        if self.exe_name_utf16.len() != wide.len() {
            return false;
        }
        self.exe_name_utf16.iter().zip(wide.iter()).all(|(&a, &b)| {
            let la = if (b'A' as u16..=b'Z' as u16).contains(&a) {
                a + 32
            } else {
                a
            };
            let lb = if (b'A' as u16..=b'Z' as u16).contains(&b) {
                b + 32
            } else {
                b
            };
            la == lb
        })
    }
}

/// Filter a slice of snapshot entries against `seen_pids` (reusing `live_pids` and `out_new`).
/// Unchanged PIDs are skipped without allocating or invoking Win32 process queries;
/// exited PIDs are pruned from `seen_pids`.
pub fn diff_seen_pids(
    snapshot: &[(u32, &[u16])],
    seen_pids: &mut HashMap<u32, SeenProcess>,
    live_pids: &mut HashSet<u32>,
    out_new: &mut Vec<ProcessSnapshotEntry>,
    self_pid: u32,
    now: Instant,
) {
    live_pids.clear();
    out_new.clear();

    for &(pid, wide_name) in snapshot {
        if pid <= 4 || pid == self_pid {
            continue;
        }
        live_pids.insert(pid);
        if let Some(seen) = seen_pids.get(&pid) {
            if seen.matches_wide_ci(wide_name) && seen.next_retry.is_none_or(|t| now < t) {
                continue;
            }
        }
        out_new.push(ProcessSnapshotEntry {
            pid,
            exe_name: String::from_utf16_lossy(wide_name),
        });
    }

    seen_pids.retain(|pid, _| live_pids.contains(pid));
}

/// Single-pass zero-allocation steady-state process scan: only allocates `String`s and emits
/// entries for newly spawned PIDs, reused PIDs (name changed), or expired retry timers.
fn scan_new_processes_into(
    seen_pids: &mut HashMap<u32, SeenProcess>,
    live_pids: &mut HashSet<u32>,
    out_new: &mut Vec<ProcessSnapshotEntry>,
    self_pid: u32,
    now: Instant,
) -> Result<()> {
    live_pids.clear();
    out_new.clear();

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            let err = GetLastError();
            bail!("CreateToolhelp32Snapshot failed with Win32 error {err}");
        }
        let _guard = OwnedHandle::new(snap);

        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32ProcessID;
                if pid > 4 && pid != self_pid {
                    live_pids.insert(pid);
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let wide_name = &entry.szExeFile[..len];

                    let skip = seen_pids.get(&pid).is_some_and(|seen| {
                        seen.matches_wide_ci(wide_name) && seen.next_retry.is_none_or(|t| now < t)
                    });
                    if !skip {
                        out_new.push(ProcessSnapshotEntry {
                            pid,
                            exe_name: String::from_utf16_lossy(wide_name),
                        });
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
    }

    seen_pids.retain(|pid, _| live_pids.contains(pid));
    Ok(())
}

/// Query full image path of a process handle using a reusable UTF-16 scratch buffer.
pub fn query_process_image_path_with_buf(hproc: HANDLE, buf: &mut Vec<u16>) -> String {
    if buf.len() < 1024 {
        buf.resize(1024, 0);
    }
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len) };
    if ok != 0 && len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

/// Query full image path of a process handle via `QueryFullProcessImageNameW`.
pub fn query_process_image_path(hproc: HANDLE) -> String {
    let mut buf = vec![0u16; 1024];
    query_process_image_path_with_buf(hproc, &mut buf)
}

/// Query process creation timestamp as 100-ns ticks since 1601 (to distinguish reused PIDs).
pub fn query_process_creation_time(hproc: HANDLE) -> Option<u64> {
    let mut creation: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetProcessTimes(hproc, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok != 0 {
        Some(((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64))
    } else {
        None
    }
}

/// Returns true if the target process enforces Code Integrity Guard (`MicrosoftSignedOnly` or
/// `StoreSignedOnly`), which blocks loading unsigned third-party DLLs (e.g. Chrome/Edge sandboxes).
pub fn is_process_cig_protected(hproc: HANDLE) -> bool {
    let mut policy_flags: u32 = 0;
    let ok = unsafe {
        GetProcessMitigationPolicy(
            hproc,
            ProcessSignaturePolicy,
            (&mut policy_flags as *mut u32).cast::<c_void>(),
            std::mem::size_of::<u32>(),
        )
    };
    // Bit 0 = MicrosoftSignedOnly, Bit 1 = StoreSignedOnly
    ok != 0 && (policy_flags & 0x3) != 0
}

/// Query Windows session ID for a PID (Session 0 = isolated background Windows services).
pub fn query_process_session_id(pid: u32) -> Option<u32> {
    let mut session_id: u32 = 0;
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session_id) };
    if ok != 0 {
        Some(session_id)
    } else {
        None
    }
}

/// Verify whether the target process is native 64-bit (`x86_64`) matching our x64 engine DLL.
/// Uses `IsWow64Process2` when available, falling back to `IsWow64Process`.
pub fn is_process_x64(hproc: HANDLE) -> Result<bool> {
    type IsWow64Process2Fn = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> BOOL;

    unsafe {
        let k32 = GetModuleHandleW(to_wide_null("kernel32.dll").as_ptr());
        if !k32.is_null() {
            if let Some(proc_addr) = GetProcAddress(k32, b"IsWow64Process2\0".as_ptr()) {
                let func: IsWow64Process2Fn = std::mem::transmute(proc_addr);
                let mut process_machine: u16 = 0;
                let mut native_machine: u16 = 0;
                if func(hproc, &mut process_machine, &mut native_machine) != 0 {
                    // process_machine == IMAGE_FILE_MACHINE_UNKNOWN (0) means NOT under WOW64 (native arch).
                    return Ok(process_machine == IMAGE_FILE_MACHINE_UNKNOWN
                        && native_machine == IMAGE_FILE_MACHINE_AMD64);
                }
            }
        }

        // Fallback to IsWow64Process (on x64 Windows, is_wow64 == 0 => 64-bit native).
        let mut is_wow64: BOOL = 0;
        if IsWow64Process(hproc, &mut is_wow64) == 0 {
            let err = GetLastError();
            bail!("IsWow64Process failed with Win32 error {err}");
        }
        Ok(is_wow64 == 0)
    }
}

/// Return the remote base address of a loaded DLL in `pid`, if present.
pub fn find_loaded_dll_base_in_process(pid: u32, dll_path: &Path) -> Option<usize> {
    let target_path = strip_verbatim_prefix(dll_path).to_ascii_lowercase();
    let target_name = dll_path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return None;
        }
        let _guard = OwnedHandle::new(snap);

        let mut me: MODULEENTRY32W = std::mem::zeroed();
        me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;

        if Module32FirstW(snap, &mut me) != 0 {
            loop {
                let plen = me
                    .szExePath
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(me.szExePath.len());
                let mpath = String::from_utf16_lossy(&me.szExePath[..plen]).to_ascii_lowercase();

                let mlen = me
                    .szModule
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(me.szModule.len());
                let mname = String::from_utf16_lossy(&me.szModule[..mlen]).to_ascii_lowercase();

                if mpath == target_path || (!target_name.is_empty() && mname == target_name) {
                    return Some(me.modBaseAddr as usize);
                }

                if Module32NextW(snap, &mut me) == 0 {
                    break;
                }
            }
        }
    }
    None
}

/// Check if a DLL (by normalized full path or filename) is already loaded in `pid`.
pub fn is_dll_loaded_in_process(pid: u32, dll_path: &Path) -> bool {
    find_loaded_dll_base_in_process(pid, dll_path).is_some()
}

/// Best-effort remote invocation of `WhEngine_Init()` on an already-mapped `windhawk.dll`
/// (idempotent if already active; revives a dormant DLL whose worker exited on an earlier eject).
unsafe fn try_revive_remote_engine(
    hproc: HANDLE,
    remote_base: usize,
    local_dll_path: &str,
    timeout_ms: u32,
) {
    let wide = to_wide_null(local_dll_path);
    let local_mod = LoadLibraryExW(wide.as_ptr(), null_mut(), DONT_RESOLVE_DLL_REFERENCES);
    if local_mod.is_null() {
        return;
    }
    let init_fn = GetProcAddress(local_mod, b"WhEngine_Init\0".as_ptr());
    let local_base = local_mod as usize;
    let rva = init_fn.map(|f| (f as usize).saturating_sub(local_base));
    FreeLibrary(local_mod);

    if let Some(offset) = rva {
        if offset > 0 {
            let remote_fn_addr = remote_base.wrapping_add(offset);
            type ThreadStartFn = unsafe extern "system" fn(*mut c_void) -> u32;
            let start_routine: ThreadStartFn = std::mem::transmute(remote_fn_addr);
            let mut tid: u32 = 0;
            let hthread = CreateRemoteThread(
                hproc,
                null(),
                0,
                Some(start_routine),
                null_mut(),
                0,
                &mut tid,
            );
            if !hthread.is_null() {
                let _guard = OwnedHandle::new(hthread);
                let _ = WaitForSingleObject(hthread, timeout_ms.min(2_000));
            }
        }
    }
}

/// Strip Windows verbatim prefix `\\?\` if present (some DLL loaders and mods reject `\\?\`).
pub fn strip_verbatim_prefix(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        s.into_owned()
    }
}

/// Result of a single targeted injection attempt.
#[derive(Debug, Clone)]
pub struct InjectionOutcome {
    pub pid: u32,
    pub exe_name: String,
    pub exe_path: String,
    pub creation_time: u64,
    pub already_loaded: bool,
}

/// Inject `dll_path` into process `pid` via `OpenProcess` -> `VirtualAllocEx` ->
/// `WriteProcessMemory` (UTF-16 path) -> `CreateRemoteThread(LoadLibraryW)`.
pub fn inject_dll_into_pid(pid: u32, dll_path: &Path, timeout_ms: u32) -> Result<InjectionOutcome> {
    if pid == std::process::id() {
        bail!("Refusing to inject into self (PID {pid})");
    }
    if !dll_path.exists() {
        bail!("Engine DLL does not exist at {}", dll_path.display());
    }

    let canonical = std::fs::canonicalize(dll_path).unwrap_or_else(|_| dll_path.to_path_buf());
    let clean_dll_path = strip_verbatim_prefix(&canonical);

    unsafe {
        let access = PROCESS_CREATE_THREAD
            | PROCESS_QUERY_INFORMATION
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_VM_READ;
        let hproc = OpenProcess(access, 0, pid);
        if hproc.is_null() {
            let err = GetLastError();
            bail!("OpenProcess(PID {pid}) failed with Win32 error {err}");
        }
        let _proc_guard = OwnedHandle::new(hproc);

        let exe_path = query_process_image_path(hproc);
        let exe_name = Path::new(&exe_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("pid-{pid}"));
        let creation_time = query_process_creation_time(hproc).unwrap_or(0);

        // Verify x64 architecture before injecting x64 DLL.
        if !is_process_x64(hproc)? {
            bail!(
                "Target process {exe_name} (PID {pid}) is not 64-bit (WOW64/32-bit); skipping x64 engine DLL"
            );
        }

        // Skip Code Integrity Guard (MicrosoftSignedOnly / StoreSignedOnly) sandboxed processes
        // without allocating memory or spawning a doomed remote LoadLibraryW thread.
        if is_process_cig_protected(hproc) {
            bail!(
                "Target process {exe_name} (PID {pid}) enforces CIG/MicrosoftSignedOnly policy; skipping"
            );
        }

        // If our engine DLL is already loaded in the target, ensure its worker is alive
        // via idempotent `WhEngine_Init()` (recovers cleanly if previously ejected).
        if let Some(remote_base) =
            find_loaded_dll_base_in_process(pid, Path::new(&clean_dll_path))
        {
            try_revive_remote_engine(hproc, remote_base, &clean_dll_path, timeout_ms);
            return Ok(InjectionOutcome {
                pid,
                exe_name,
                exe_path,
                creation_time,
                already_loaded: true,
            });
        }

        let wide_path = to_wide_null(&clean_dll_path);
        let byte_len = wide_path.len() * std::mem::size_of::<u16>();

        let remote_mem = VirtualAllocEx(
            hproc,
            null(),
            byte_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_mem.is_null() {
            let err = GetLastError();
            bail!("VirtualAllocEx(PID {pid}) failed with Win32 error {err}");
        }

        let mut written: usize = 0;
        let write_ok = WriteProcessMemory(
            hproc,
            remote_mem,
            wide_path.as_ptr().cast::<c_void>(),
            byte_len,
            &mut written,
        );
        if write_ok == 0 || written != byte_len {
            let err = GetLastError();
            VirtualFreeEx(hproc, remote_mem, 0, MEM_RELEASE);
            bail!("WriteProcessMemory(PID {pid}) failed with Win32 error {err}");
        }

        let k32 = GetModuleHandleW(to_wide_null("kernel32.dll").as_ptr());
        if k32.is_null() {
            let err = GetLastError();
            VirtualFreeEx(hproc, remote_mem, 0, MEM_RELEASE);
            bail!("GetModuleHandleW(kernel32.dll) failed with Win32 error {err}");
        }

        let load_lib_raw = GetProcAddress(k32, b"LoadLibraryW\0".as_ptr())
            .ok_or_else(|| anyhow!("GetProcAddress(LoadLibraryW) returned NULL"))?;

        type ThreadStartFn = unsafe extern "system" fn(*mut c_void) -> u32;
        let start_routine: ThreadStartFn = std::mem::transmute(load_lib_raw);

        let mut tid: u32 = 0;
        let hthread = CreateRemoteThread(
            hproc,
            null(),
            0,
            Some(start_routine),
            remote_mem,
            0,
            &mut tid,
        );
        if hthread.is_null() {
            let err = GetLastError();
            VirtualFreeEx(hproc, remote_mem, 0, MEM_RELEASE);
            bail!("CreateRemoteThread(LoadLibraryW, PID {pid}) failed with Win32 error {err}");
        }
        let _thread_guard = OwnedHandle::new(hthread);

        let wait_res = WaitForSingleObject(hthread, timeout_ms);
        if wait_res == WAIT_TIMEOUT {
            // Do NOT free remote_mem if the remote thread is still running!
            bail!("Remote LoadLibraryW thread timed out after {timeout_ms}ms in {exe_name} (PID {pid})");
        }
        if wait_res != WAIT_OBJECT_0 {
            let err = GetLastError();
            bail!("WaitForSingleObject on remote thread failed: status={wait_res}, err={err}");
        }

        let mut exit_code: u32 = 0;
        let _ = GetExitCodeThread(hthread, &mut exit_code);
        VirtualFreeEx(hproc, remote_mem, 0, MEM_RELEASE);

        // Verify LoadLibraryW succeeded: on x64, exit_code is low 32 bits of HMODULE
        // (could theoretically be 0 if aligned on 4GB boundary, so double-check loaded modules).
        let loaded = exit_code != 0 || is_dll_loaded_in_process(pid, Path::new(&clean_dll_path));
        if !loaded {
            bail!(
                "LoadLibraryW returned NULL in {exe_name} (PID {pid}) for {}",
                clean_dll_path
            );
        }

        Ok(InjectionOutcome {
            pid,
            exe_name,
            exe_path,
            creation_time,
            already_loaded: false,
        })
    }
}

/// Inspect a process's path and creation time with minimal access (`PROCESS_QUERY_LIMITED_INFORMATION`),
/// reusing `path_buf` to avoid repeated heap allocations.
fn peek_process_identity(pid: u32, path_buf: &mut Vec<u16>) -> (String, u64) {
    unsafe {
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hproc.is_null() {
            return (String::new(), 0);
        }
        let _guard = OwnedHandle::new(hproc);
        let path = query_process_image_path_with_buf(hproc, path_buf);
        let ctime = query_process_creation_time(hproc).unwrap_or(0);
        (path, ctime)
    }
}

#[derive(Debug, Clone)]
struct TrackedProcess {
    creation_time: u64,
    entry: InjectedProcessEntry,
}

/// Default wait timeout for `CreateRemoteThread(LoadLibraryW)` (3s so suspended Windows 11 UWP
/// apps like `ShellExperienceHost.exe` never stall the scan loop for 10 seconds).
pub const DEFAULT_INJECT_TIMEOUT_MS: u32 = 3_000;

const STATE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(2);
const IDLE_TRIM_INTERVAL: Duration = Duration::from_secs(60);

/// Configuration for running the continuous injector daemon loop.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub paths: StandalonePaths,
    pub dll_override: Option<PathBuf>,
    pub mode: String,
    pub poll_interval: Duration,
    pub rules_refresh_interval: Duration,
    pub echo_stderr: bool,
    pub run_once: bool,
}

impl DaemonConfig {
    pub fn foreground(paths: StandalonePaths) -> Self {
        Self {
            paths,
            dll_override: None,
            mode: "foreground".to_string(),
            poll_interval: Duration::from_millis(500),
            rules_refresh_interval: Duration::from_secs(5),
            echo_stderr: true,
            run_once: false,
        }
    }

    pub fn service(paths: StandalonePaths) -> Self {
        Self {
            paths,
            dll_override: None,
            mode: "service".to_string(),
            poll_interval: Duration::from_millis(500),
            rules_refresh_interval: Duration::from_secs(5),
            echo_stderr: false,
            run_once: false,
        }
    }
}

/// What the daemon will load, or why it loads nothing. Logged on every change, because an idle daemon
/// otherwise looks the same as a broken one.
fn describe_injection_state(rules: &EngineRules, dll: &Path, dll_exists: bool, paused: bool) -> String {
    let active: Vec<&str> =
        rules.mods.iter().filter(|m| !m.disabled).map(|m| m.id.as_str()).collect();
    if rules.safe_mode {
        "No mods are loaded: safe mode is on".to_string()
    } else if paused {
        "No mods are loaded: the engine is paused".to_string()
    } else if !dll_exists {
        format!("No mods are loaded: engine DLL not found at {}", dll.display())
    } else if active.is_empty() {
        format!("No mods are loaded: none is enabled ({} installed)", rules.mods.len())
    } else {
        format!("Enabled mods: [{}]", active.join(", "))
    }
}

/// Main injector daemon loop. Runs until `stop_flag` becomes true or `StopEvent` is signaled.
/// On exit, cleanly signals global + local unload events so injected processes unload mods.
pub fn run_daemon_loop(config: DaemonConfig, stop_flag: Arc<AtomicBool>) -> Result<()> {
    let self_pid = std::process::id();
    let engine_dll = config
        .paths
        .resolve_engine_dll(config.dll_override.as_deref());

    let mut logs = LogRing::new(Some(config.paths.log_file_path.clone()), config.echo_stderr);
    logs.info(format!(
        "WindhawkRust daemon starting (mode={}, pid={}, dll={}, reg=HKLM\\{})",
        config.mode,
        self_pid,
        engine_dll.display(),
        config.paths.registry_root
    ));

    match enable_debug_privilege() {
        Ok(true) => logs.info("SeDebugPrivilege enabled on daemon token"),
        Ok(false) => logs.warn(
            "SeDebugPrivilege not assigned (running non-elevated; can only inject same-user processes)",
        ),
        Err(e) => logs.warn(format!("Could not enable SeDebugPrivilege: {e}")),
    }

    // Create permissive named IPC events so injected user processes & tray app can communicate.
    let _unload_global = create_permissive_event(GLOBAL_UNLOAD_EVENT, true, false).ok();
    let _unload_local = create_permissive_event(LOCAL_UNLOAD_EVENT, true, false).ok();
    let reload_event = DualEvent::create_or_open(GLOBAL_RELOAD_EVENT, LOCAL_RELOAD_EVENT, true, false);
    let stop_event = DualEvent::create_or_open(GLOBAL_STOP_EVENT, LOCAL_STOP_EVENT, true, false);
    // Make sure stale stop event isn't already signaled from an older run.
    stop_event.reset();

    // Spawn low-priority 24/7 Realtime Origin Sync thread (0.00% CPU kernel-blocked sleep).
    let origin_sync_handle = if !config.run_once {
        create_shutdown_event().map(|ev| {
            let jh = spawn_origin_sync_thread(config.paths.clone(), ev.clone());
            (ev, jh)
        })
    } else {
        None
    };

    let app_update_handle = if config.mode == "service" {
        create_shutdown_event().map(|ev| (ev.clone(), spawn_app_update_thread(ev)))
    } else {
        None
    };

    // Pre-build wait handle array for 0% CPU kernel-blocked waiting.
    let mut wait_handles: Vec<HANDLE> = Vec::with_capacity(4);
    stop_event.push_handles(&mut wait_handles);
    reload_event.push_handles(&mut wait_handles);

    let mut state = DaemonState::new(&config.mode, &engine_dll);
    let mut rules = load_engine_rules(&config.paths.registry_root);
    let mut last_rules_refresh = Instant::now();
    let mut last_state_write = Instant::now() - STATE_HEARTBEAT_INTERVAL;
    let mut last_trim = Instant::now();
    let mut startup_trimmed = false;

    // Reusable scratch collections & PID cache to prevent per-tick allocations and syscalls.
    let mut injected: HashMap<u32, TrackedProcess> = HashMap::new();
    let mut seen_pids: HashMap<u32, SeenProcess> = HashMap::with_capacity(256);
    let mut live_pids: HashSet<u32> = HashSet::with_capacity(256);
    let mut new_procs_buf: Vec<ProcessSnapshotEntry> = Vec::with_capacity(32);
    let mut path_scratch: Vec<u16> = vec![0u16; 1024];

    let mut state_dirty = true;
    let mut was_paused = false;
    let mut last_description = String::new();
    let mut reported_failures: HashSet<String> = HashSet::new();

    loop {
        if stop_flag.load(Ordering::SeqCst) || stop_event.is_signaled() {
            logs.info("Shutdown signal received");
            break;
        }

        // Check reload trigger or periodic rules refresh.
        let reload_signaled = reload_event.is_signaled();
        if reload_signaled || last_rules_refresh.elapsed() >= config.rules_refresh_interval {
            let new_rules = load_engine_rules(&config.paths.registry_root);
            last_rules_refresh = Instant::now();

            let rules_changed = new_rules != rules;
            if reload_signaled {
                reload_event.reset();
                // Keep already-injected PIDs cached, drop skipped PIDs so all running apps re-evaluate.
                seen_pids.retain(|pid, _| injected.contains_key(pid));
                logs.info("Reload signal received; refreshing mod rules and re-scanning processes");
                state_dirty = true;
            } else if rules_changed {
                seen_pids.retain(|pid, _| injected.contains_key(pid));
                state_dirty = true;
            }

            rules = new_rules;
            let active_count = rules.mods.iter().filter(|m| !m.disabled).count();
            if state.active_mod_count != active_count || state.safe_mode != rules.safe_mode {
                state.active_mod_count = active_count;
                state.safe_mode = rules.safe_mode;
                state_dirty = true;
            }
        }

        let paused = is_engine_paused();
        if paused != was_paused {
            was_paused = paused;
            state.paused = paused;
            state_dirty = true;
            if paused {
                logs.info("Engine paused via control event");
            } else {
                logs.info("Engine resumed via control event");
                seen_pids.retain(|pid, _| injected.contains_key(pid));
            }
        }

        let desired_status = if rules.safe_mode {
            "safe_mode"
        } else if paused {
            "paused"
        } else {
            "running"
        };
        if state.status != desired_status {
            state.status = desired_status.to_string();
            state_dirty = true;
        }

        let dll_now = config
            .paths
            .resolve_engine_dll(config.dll_override.as_deref());
        let dll_exists = dll_now.exists();
        if state.engine_dll_exists != dll_exists {
            state.engine_dll_exists = dll_exists;
            state.engine_dll_path = dll_now.display().to_string();
            state_dirty = true;
        }

        let active_mod_count = rules.mods.iter().filter(|m| !m.disabled).count();
        state.active_mod_count = active_mod_count;
        let description = describe_injection_state(&rules, &dll_now, dll_exists, paused);
        if description != last_description {
            logs.info(&description);
            last_description = description;
            state_dirty = true;
        }
        let can_inject = !paused && !rules.safe_mode && dll_exists && active_mod_count > 0;

        // Only snapshot processes when actively watching for injections or pruning live injected PIDs.
        if can_inject || !injected.is_empty() {
            let now_inst = Instant::now();
            match scan_new_processes_into(
                &mut seen_pids,
                &mut live_pids,
                &mut new_procs_buf,
                self_pid,
                now_inst,
            ) {
                Ok(()) => {
                    let before_len = injected.len();
                    injected.retain(|pid, _| live_pids.contains(pid));
                    if injected.len() != before_len {
                        state_dirty = true;
                    }

                    if can_inject && !new_procs_buf.is_empty() {
                        for proc_entry in new_procs_buf.drain(..) {
                            let pid = proc_entry.pid;
                            let (exe_path, ctime) = peek_process_identity(pid, &mut path_scratch);

                            // If already injected with same creation time, keep cached without re-injecting.
                            if let Some(tr) = injected.get(&pid) {
                                if tr.creation_time == ctime {
                                    seen_pids.insert(
                                        pid,
                                        SeenProcess::from_name(&proc_entry.exe_name, None),
                                    );
                                    continue;
                                }
                            }

                            // Skip headless Session 0 Windows services unless InjectIntoCriticalProcesses
                            // is enabled or a mod explicitly names this executable without wildcards.
                            if !rules.inject_into_critical_processes
                                && query_process_session_id(pid) == Some(0)
                            {
                                let lower_exe = proc_entry.exe_name.to_ascii_lowercase();
                                let explicitly_named = rules.mods.iter().any(|m| {
                                    !m.disabled && m.explicitly_includes_exe(&lower_exe)
                                });
                                if !explicitly_named {
                                    seen_pids.insert(
                                        pid,
                                        SeenProcess::from_name(&proc_entry.exe_name, None),
                                    );
                                    continue;
                                }
                            }

                            match evaluate_process(&rules, &proc_entry.exe_name, &exe_path) {
                                InjectionDecision::Skip { .. } => {
                                    seen_pids.insert(
                                        pid,
                                        SeenProcess::from_name(&proc_entry.exe_name, None),
                                    );
                                }
                                InjectionDecision::Inject { matched_mods } => {
                                    match inject_dll_into_pid(
                                        pid,
                                        &dll_now,
                                        DEFAULT_INJECT_TIMEOUT_MS,
                                    ) {
                                        Ok(outcome) => {
                                            if !outcome.already_loaded {
                                                logs.info(format!(
                                                    "Injected windhawk.dll into {} (PID {}) for mods [{}]",
                                                    outcome.exe_name,
                                                    pid,
                                                    matched_mods.join(", ")
                                                ));
                                            }
                                            seen_pids.insert(
                                                pid,
                                                SeenProcess::from_name(&proc_entry.exe_name, None),
                                            );
                                            injected.insert(
                                                pid,
                                                TrackedProcess {
                                                    creation_time: outcome.creation_time,
                                                    entry: InjectedProcessEntry {
                                                        pid,
                                                        exe_name: outcome.exe_name,
                                                        exe_path: outcome.exe_path,
                                                        injected_at: now_rfc3339(),
                                                        matched_mods,
                                                    },
                                                },
                                            );
                                            state_dirty = true;
                                        }
                                        Err(e) => {
                                            let msg = e.to_string();
                                            let is_expected_skip = msg.contains("not 64-bit")
                                                || msg.contains("CIG/")
                                                || msg.contains("Win32 error 5")
                                                || msg.contains("Win32 error 87")
                                                || msg.contains("Win32 error 299")
                                                || msg.contains("LoadLibraryW returned NULL")
                                                || msg.contains("Refusing");
                                            let retry = if is_expected_skip {
                                                None
                                            } else {
                                                Some(Instant::now() + Duration::from_secs(30))
                                            };
                                            seen_pids.insert(
                                                pid,
                                                SeenProcess::from_name(&proc_entry.exe_name, retry),
                                            );
                                            // Skips are normal for mods that target every process, but
                                            // not for a program that a mod names. Report those once.
                                            let lower_exe = proc_entry.exe_name.to_ascii_lowercase();
                                            let report_skip = is_expected_skip
                                                && rules.mods.iter().any(|m| {
                                                    !m.disabled && m.explicitly_includes_exe(&lower_exe)
                                                })
                                                && reported_failures.insert(lower_exe);
                                            if !is_expected_skip || report_skip {
                                                logs.warn(format!(
                                                    "Failed to inject {} (PID {}): {}",
                                                    proc_entry.exe_name, pid, msg
                                                ));
                                                state_dirty = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    logs.error(format!("Process enumeration failed: {e}"));
                    state_dirty = true;
                }
            }
        }

        // Persist daemon_state.json ONLY when changed or on a gentle 15-second heartbeat.
        if state_dirty || last_state_write.elapsed() >= STATE_HEARTBEAT_INTERVAL {
            state.updated_at = now_rfc3339();
            state.active_mod_count = active_mod_count;
            let mut list: Vec<InjectedProcessEntry> =
                injected.values().map(|v| v.entry.clone()).collect();
            list.sort_by(|a, b| a.exe_name.cmp(&b.exe_name).then(a.pid.cmp(&b.pid)));
            state.injected_processes = list;
            state.recent_logs = logs.snapshot();

            if let Err(e) = write_daemon_state(&config.paths.state_file_path, &state) {
                if config.echo_stderr {
                    eprintln!("Warning: failed to write daemon_state.json: {e}");
                }
            }
            last_state_write = Instant::now();
            state_dirty = false;
        }

        // Trim working-set RAM after initial startup scan and periodically when idle.
        if !startup_trimmed {
            trim_process_working_set();
            startup_trimmed = true;
            last_trim = Instant::now();
        } else if last_trim.elapsed() >= IDLE_TRIM_INTERVAL {
            trim_process_working_set();
            last_trim = Instant::now();
        }

        if config.run_once {
            break;
        }

        // Smooth event-driven wait: 500ms when watching active mods, 2000ms when paused/idle
        // (0 mods or SafeMode), waking immediately on StopEvent or ReloadEvent.
        let target_wait = if can_inject {
            config.poll_interval
        } else {
            IDLE_POLL_INTERVAL.max(config.poll_interval)
        };
        let slice = Duration::from_millis(250);
        let mut waited = Duration::ZERO;
        while waited < target_wait {
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let chunk = slice.min(target_wait - waited);
            if wait_any_handles(&wait_handles, chunk) {
                break;
            }
            waited += chunk;
        }
    }

    // Stop the background Origin Sync thread instantaneously before exiting.
    for (ev, jh) in app_update_handle.into_iter().chain(origin_sync_handle) {
        let _ = ev.set();
        let _ = jh.join();
    }

    // Clean shutdown: signal all injected processes to unload mods if we actually injected any.
    if !config.run_once {
        logs.info("Signaling WindhawkRust unload event before exit");
        match signal_eject_all(Duration::from_millis(1200)) {
            Ok(events) => logs.info(format!("Unload signaled on: {}", events.join(", "))),
            Err(e) => logs.warn(format!("Failed signaling unload event: {e}")),
        }
    }

    state.status = "stopped".to_string();
    state.updated_at = now_rfc3339();
    state.injected_processes.clear();
    state.recent_logs = logs.snapshot();
    let _ = write_daemon_state(&config.paths.state_file_path, &state);

    Ok(())
}

/// Write a registry DWORD under `HKLM\<registry_root>\<subkey>\<value>`.
pub fn write_registry_dword(registry_root: &str, subkey: &str, name: &str, val: u32) -> Result<()> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let full = format!(r"{registry_root}\{subkey}");
    let (key, _) = hklm
        .create_subkey(&full)
        .with_context(|| format!("Failed to open/create HKLM\\{full} (Administrator required)"))?;
    key.set_value(name, &val)
        .with_context(|| format!("Failed to set {name} in HKLM\\{full}"))?;
    Ok(())
}

/// Bump `SettingsChangeTime` on all enabled mods under `HKLM\<registry_root>\Engine\Mods\*`
/// to trigger hot reload in injected engine DLLs.
pub fn bump_all_mods_reload_timestamp(registry_root: &str) -> Result<usize> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mods_path = format!(r"{registry_root}\Engine\Mods");
    let mods_key = hklm
        .open_subkey_with_flags(&mods_path, KEY_READ)
        .with_context(|| format!("Failed to open HKLM\\{mods_path}"))?;

    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(1);

    let mut count = 0usize;
    for mod_id in mods_key.enum_keys().flatten() {
        let full = format!(r"{mods_path}\{mod_id}");
        if let Ok((mkey, _)) = hklm.create_subkey(&full) {
            if mkey.set_value("SettingsChangeTime", &now_ts).is_ok() {
                count += 1;
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mod(id: &str, include: &str, exclude: &str) -> ModRule {
        ModRule {
            id: id.to_string(),
            disabled: false,
            library_file_name: format!("{id}_1.0_123456.dll"),
            architecture: "x86-64".to_string(),
            include: split_patterns(include),
            exclude: split_patterns(exclude),
            ..Default::default()
        }
    }

    #[test]
    fn test_wildcard_and_pipe_pattern_matching() {
        assert!(wildcard_match("*", "explorer.exe"));
        assert!(wildcard_match("explorer.exe", "EXPLORER.EXE"));
        assert!(wildcard_match("Shell*.exe", "ShellExperienceHost.exe"));
        assert!(wildcard_match("app_?.exe", "app_1.exe"));
        assert!(!wildcard_match("app_?.exe", "app_12.exe"));

        assert!(matches_process_pattern(
            r"C:\Windows\explorer.exe",
            "explorer.exe",
            r"C:\Windows\explorer.exe"
        ));
        assert!(!matches_process_pattern(
            r"C:\Other\explorer.exe",
            "explorer.exe",
            r"C:\Windows\explorer.exe"
        ));

        let parts = split_patterns("explorer.exe | ShellExperienceHost.exe | SndVol.exe |");
        assert_eq!(
            parts,
            vec!["explorer.exe", "ShellExperienceHost.exe", "SndVol.exe"]
        );
    }

    #[test]
    fn test_mod_include_exclude_and_disabled() {
        let mut disabled_mod = sample_mod("disabled-mod", "notepad.exe", "");
        disabled_mod.disabled = true;

        let rules = EngineRules {
            mods: vec![
                sample_mod("taskbar-dock", "explorer.exe", ""),
                sample_mod(
                    "volume-ctrl",
                    "explorer.exe|ShellExperienceHost.exe|SndVol.exe",
                    "SndVol.exe",
                ),
                sample_mod("global-files", "*", "notepad.exe"),
                disabled_mod,
            ],
            ..Default::default()
        };

        assert_eq!(
            evaluate_process(&rules, "explorer.exe", r"C:\Windows\explorer.exe"),
            InjectionDecision::Inject {
                matched_mods: vec![
                    "taskbar-dock".to_string(),
                    "volume-ctrl".to_string(),
                    "global-files".to_string(),
                ]
            }
        );

        // SndVol.exe excluded by volume-ctrl, still matched by global-files (*).
        assert_eq!(
            evaluate_process(&rules, "SndVol.exe", r"C:\Windows\System32\SndVol.exe"),
            InjectionDecision::Inject {
                matched_mods: vec!["global-files".to_string()]
            }
        );

        // notepad.exe excluded by global-files, and disabled-mod is disabled.
        assert_eq!(
            evaluate_process(&rules, "notepad.exe", r"C:\Windows\notepad.exe"),
            InjectionDecision::Skip {
                reason: "no_matching_mod"
            }
        );
    }

    #[test]
    fn test_critical_process_denylist_and_dwm_explicit_rule() {
        let wildcard_rules = EngineRules {
            inject_into_critical_processes: false,
            mods: vec![sample_mod("all-apps", "*", "")],
            ..Default::default()
        };

        for critical in [
            "csrss.exe",
            "smss.exe",
            "lsass.exe",
            "wininit.exe",
            "services.exe",
            "svchost.exe",
            "dwm.exe",
        ] {
            assert_eq!(
                evaluate_process(&wildcard_rules, critical, ""),
                InjectionDecision::Skip {
                    reason: "critical_process_denylist"
                },
                "expected {critical} to be blocked under wildcard *"
            );
        }

        // Self / Windhawk processes are ALWAYS blocked even when InjectIntoCriticalProcesses=1.
        let force_critical = EngineRules {
            inject_into_critical_processes: true,
            mods: vec![sample_mod("all-apps", "*", "")],
            ..Default::default()
        };
        for self_proc in ["winhawk-rust.exe", "windhawk-rust-daemon.exe", "windhawk.exe"] {
            assert_eq!(
                evaluate_process(&force_critical, self_proc, ""),
                InjectionDecision::Skip {
                    reason: "always_denied"
                }
            );
        }
        assert_eq!(
            evaluate_process(&force_critical, "svchost.exe", ""),
            InjectionDecision::Inject {
                matched_mods: vec!["all-apps".to_string()]
            }
        );

        // dwm.exe IS allowed if explicitly named in a mod's Include list (not wildcard).
        let dwm_explicit = EngineRules {
            inject_into_critical_processes: false,
            mods: vec![sample_mod("dwm-blur", "dwm.exe", "")],
            ..Default::default()
        };
        assert_eq!(
            evaluate_process(&dwm_explicit, "dwm.exe", r"C:\Windows\System32\dwm.exe"),
            InjectionDecision::Inject {
                matched_mods: vec!["dwm-blur".to_string()]
            }
        );
    }

    #[test]
    fn test_global_exclude_and_safe_mode() {
        let rules = EngineRules {
            safe_mode: false,
            global_include: vec!["explorer.exe".to_string()],
            global_exclude: vec!["explorer.exe".to_string(), "calc.exe".to_string()],
            mods: vec![sample_mod("all-apps", "*", "")],
            ..Default::default()
        };

        // Global include overrides global exclude for explorer.exe.
        assert_eq!(
            evaluate_process(&rules, "explorer.exe", ""),
            InjectionDecision::Inject {
                matched_mods: vec!["all-apps".to_string()]
            }
        );
        // calc.exe is blocked by global exclude.
        assert_eq!(
            evaluate_process(&rules, "calc.exe", ""),
            InjectionDecision::Skip {
                reason: "global_exclude"
            }
        );

        // Safe mode blocks everything.
        let mut safe_rules = rules;
        safe_rules.safe_mode = true;
        assert_eq!(
            evaluate_process(&safe_rules, "explorer.exe", ""),
            InjectionDecision::Skip {
                reason: "safe_mode"
            }
        );
    }

    #[test]
    fn test_custom_only_override() {
        let mut m = sample_mod("custom-mod", "explorer.exe", "");
        m.custom_include = vec!["notepad.exe".to_string()];
        m.include_exclude_custom_only = true;

        let rules = EngineRules {
            mods: vec![m],
            ..Default::default()
        };

        assert_eq!(
            evaluate_process(&rules, "explorer.exe", ""),
            InjectionDecision::Skip {
                reason: "no_matching_mod"
            }
        );
        assert_eq!(
            evaluate_process(&rules, "notepad.exe", ""),
            InjectionDecision::Inject {
                matched_mods: vec!["custom-mod".to_string()]
            }
        );
    }

    #[test]
    fn test_live_process_snapshot_and_x64_detection() {
        let procs = enumerate_processes().expect("enumerate_processes should succeed");
        let my_pid = std::process::id();
        assert!(
            procs.iter().any(|p| p.pid == my_pid),
            "current process PID {my_pid} should appear in snapshot"
        );
        let is_64 = is_process_x64(unsafe { GetCurrentProcess() })
            .expect("is_process_x64 on current process should succeed");
        assert!(is_64, "test binary runs as x86_64");
    }

    #[test]
    fn test_seen_pids_cache_skips_unchanged_detects_new_reuse_and_prunes() {
        let mut seen = HashMap::new();
        let mut live = HashSet::new();
        let mut out = Vec::new();
        let now = Instant::now();

        let explorer: Vec<u16> = "explorer.exe".encode_utf16().collect();
        let explorer_upper: Vec<u16> = "EXPLORER.EXE".encode_utf16().collect();
        let notepad: Vec<u16> = "notepad.exe".encode_utf16().collect();
        let calc: Vec<u16> = "calc.exe".encode_utf16().collect();

        // Tick 1: two new processes appear.
        diff_seen_pids(
            &[(100, &explorer), (200, &notepad)],
            &mut seen,
            &mut live,
            &mut out,
            999,
            now,
        );
        assert_eq!(out.len(), 2);
        seen.insert(100, SeenProcess::from_name("explorer.exe", None));
        seen.insert(200, SeenProcess::from_name("notepad.exe", None));

        // Tick 2: same PIDs (case-insensitive exe name) -> 0 candidates to inspect!
        diff_seen_pids(
            &[(100, &explorer_upper), (200, &notepad)],
            &mut seen,
            &mut live,
            &mut out,
            999,
            now,
        );
        assert!(out.is_empty(), "unchanged PIDs must be skipped");

        // Tick 3: PID 200 exits, PID 300 spawns, PID 100 reused by calc.exe -> 2 candidates, 200 pruned.
        diff_seen_pids(
            &[(100, &calc), (300, &notepad)],
            &mut seen,
            &mut live,
            &mut out,
            999,
            now,
        );
        assert_eq!(out.len(), 2);
        assert!(!seen.contains_key(&200), "exited PID 200 must be pruned");
    }

    #[test]
    fn test_headless_cli_skipped_on_wildcard_but_allowed_when_explicit() {
        let wildcard = EngineRules {
            mods: vec![sample_mod("all-apps", "*", "")],
            ..Default::default()
        };
        assert_eq!(
            evaluate_process(&wildcard, "powershell.exe", ""),
            InjectionDecision::Skip {
                reason: "headless_cli_wildcard_skip"
            }
        );

        let explicit = EngineRules {
            mods: vec![sample_mod("ps-mod", "powershell.exe", "")],
            ..Default::default()
        };
        assert_eq!(
            evaluate_process(&explicit, "powershell.exe", ""),
            InjectionDecision::Inject {
                matched_mods: vec!["ps-mod".to_string()]
            }
        );
    }

    #[test]
    fn injection_state_names_the_reason() {
        let dll = Path::new(r"C:\x\windhawk.dll");
        let mut rules = EngineRules::default();
        let describe = |r: &EngineRules, exists, paused| describe_injection_state(r, dll, exists, paused);
        assert!(describe(&rules, true, false).contains("none is enabled (0 installed)"));
        rules.mods.push(ModRule { id: "a".into(), ..Default::default() });
        rules.mods.push(ModRule { id: "b".into(), disabled: true, ..Default::default() });
        assert_eq!(describe(&rules, true, false), "Enabled mods: [a]");
        assert!(describe(&rules, false, false).contains(r"not found at C:\x\windhawk.dll"));
        assert!(describe(&rules, true, true).contains("paused"));
        rules.safe_mode = true;
        assert!(describe(&rules, true, false).contains("safe mode"));
    }
}
