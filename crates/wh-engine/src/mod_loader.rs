//! Windhawk Mod Loader, C++ ABI Binder (`InternalWhModPtr` + Itanium `_Z...v` lifecycle callbacks),
//! process filter matching (`Include`/`Exclude`), and live reload/unload watcher thread.

use crate::abi::to_wide_null;
use crate::config::EngineConfig;
use crate::hooking;
use crate::storage::{
    append_engine_log, reg_enum_subkeys, reg_read_dword, reg_read_string, ModContext,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, FreeLibrary, BOOL, ERROR_SUCCESS, FALSE, HANDLE, HMODULE, TRUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_DIRECTORY_ENTRY_IMPORT, IMAGE_NT_HEADERS64,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GetProcAddress, LoadLibraryExW,
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    LOAD_WITH_ALTERED_SEARCH_PATH,
};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, KEY_NOTIFY, KEY_WOW64_64KEY,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
};
use windows_sys::Win32::System::SystemServices::{
    IMAGE_DOS_HEADER, IMAGE_DOS_SIGNATURE, IMAGE_NT_SIGNATURE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};

const SYNCHRONIZE: u32 = 0x0010_0000;

/// Read from the DLL file by the app (`engine_dll_version` in `windhawk_store.rs`).
static ENGINE_VERSION_TAG: &str =
    concat!("WINDHAWK_RUST_ENGINE_VERSION=", env!("CARGO_PKG_VERSION"), ";");

type FnModInit = unsafe extern "C" fn() -> BOOL;
type FnModVoid = unsafe extern "C" fn();
type FnModSettingsChangedEx = unsafe extern "C" fn(*mut BOOL) -> BOOL;

/// The two `Wh_ModSettingsChanged` signatures of the Windhawk mod API.
#[derive(Clone, Copy)]
enum SettingsChangedFn {
    /// `void Wh_ModSettingsChanged()`
    Plain(FnModVoid),
    /// `BOOL Wh_ModSettingsChanged(BOOL* bReload)`
    Ex(FnModSettingsChangedEx),
}

/// What to do with a mod after its settings callback ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterSettingsChange {
    Keep,
    Reload,
    Unload,
}

impl SettingsChangedFn {
    unsafe fn call(self) -> AfterSettingsChange {
        match self {
            Self::Plain(cb) => {
                cb();
                AfterSettingsChange::Keep
            }
            Self::Ex(cb) => {
                let mut reload: BOOL = FALSE;
                if cb(&mut reload) == FALSE {
                    AfterSettingsChange::Unload
                } else if reload != FALSE {
                    AfterSettingsChange::Reload
                } else {
                    AfterSettingsChange::Keep
                }
            }
        }
    }
}

pub const GLOBAL_UNLOAD_EVENT: &str = r"Global\WindhawkRustUnloadEvent";
pub const LOCAL_UNLOAD_EVENT: &str = r"Local\WindhawkRustUnloadEvent";
pub const GLOBAL_RELOAD_EVENT: &str = r"Global\WindhawkRustReloadEvent";
pub const LOCAL_RELOAD_EVENT: &str = r"Local\WindhawkRustReloadEvent";

struct ModCallbacks {
    init: Option<FnModInit>,
    after_init: Option<FnModVoid>,
    before_uninit: Option<FnModVoid>,
    uninit: Option<FnModVoid>,
    settings_changed: Option<SettingsChangedFn>,
}

pub struct LoadedMod {
    pub mod_id: String,
    pub library_file_name: String,
    pub settings_change_time: u32,
    hmodule: usize,      // HMODULE stored as usize for Send
    ctx_ptr: usize,      // Box<ModContext> raw ptr stored as usize for Send
    callbacks: ModCallbacks,
}

#[derive(Debug, Clone)]
struct ConfiguredMod {
    mod_id: String,
    library_file_name: String,
    disabled: bool,
    include: String,
    exclude: String,
    settings_change_time: u32,
}

static ENGINE_INITIALIZED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_EVENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static WORKER_HANDLE: OnceLock<Mutex<Option<JoinHandle<()>>>> = OnceLock::new();
static LOADED_MODS: OnceLock<Mutex<HashMap<String, LoadedMod>>> = OnceLock::new();

fn worker_handle() -> &'static Mutex<Option<JoinHandle<()>>> {
    WORKER_HANDLE.get_or_init(|| Mutex::new(None))
}

/// Mods that returned FALSE from `Wh_ModSettingsChanged`, with the DLL name and settings time they
/// refused. They stay unloaded until either changes or the mod is disabled.
static REFUSED_MODS: Mutex<BTreeMap<String, (String, u32)>> = Mutex::new(BTreeMap::new());

fn loaded_mods() -> &'static Mutex<HashMap<String, LoadedMod>> {
    LOADED_MODS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Case-insensitive wildcard matcher supporting `*` and `?`.
pub fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let t: Vec<char> = text.chars().flat_map(|c| c.to_lowercase()).collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Check if a pipe-delimited pattern list (`explorer.exe|ShellHost.exe|*`) matches the process path/name.
pub fn matches_pattern_list(list: &str, exe_name: &str, exe_full_path: &str) -> bool {
    for raw in list.split('|') {
        let pat = raw.trim();
        if pat.is_empty() {
            continue;
        }
        let target = if pat.contains('\\') || pat.contains('/') {
            exe_full_path
        } else {
            exe_name
        };
        if wildcard_match_ci(pat, target) {
            return true;
        }
    }
    false
}

/// Check if a mod's Include/Exclude rules match the current process.
pub fn mod_matches_process(
    include: &str,
    exclude: &str,
    exe_name: &str,
    exe_full_path: &str,
) -> bool {
    if include.trim().is_empty() {
        return false;
    }
    if !matches_pattern_list(include, exe_name, exe_full_path) {
        return false;
    }
    if !exclude.trim().is_empty() && matches_pattern_list(exclude, exe_name, exe_full_path) {
        return false;
    }
    true
}

fn current_process_exe() -> (String, String) {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return (String::new(), String::new());
    }
    let full = String::from_utf16_lossy(&buf[..len]);
    let name = Path::new(&full)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    (name, full)
}

unsafe fn resolve_symbol_any(hmod: HMODULE, names: &[&CStr]) -> Option<*mut c_void> {
    for name in names {
        let p = GetProcAddress(hmod, name.as_ptr() as *const u8);
        if let Some(func) = p {
            return Some(func as *mut c_void);
        }
    }
    None
}

unsafe fn resolve_mod_callbacks(hmod: HMODULE) -> ModCallbacks {
    let init = resolve_symbol_any(
        hmod,
        &[
            CStr::from_bytes_with_nul_unchecked(b"_Z10Wh_ModInitv\0"),
            CStr::from_bytes_with_nul_unchecked(b"Wh_ModInit\0"),
        ],
    )
    .map(|p| std::mem::transmute::<*mut c_void, FnModInit>(p));

    let after_init = resolve_symbol_any(
        hmod,
        &[
            CStr::from_bytes_with_nul_unchecked(b"_Z15Wh_ModAfterInitv\0"),
            CStr::from_bytes_with_nul_unchecked(b"Wh_ModAfterInit\0"),
        ],
    )
    .map(|p| std::mem::transmute::<*mut c_void, FnModVoid>(p));

    let before_uninit = resolve_symbol_any(
        hmod,
        &[
            CStr::from_bytes_with_nul_unchecked(b"_Z18Wh_ModBeforeUninitv\0"),
            CStr::from_bytes_with_nul_unchecked(b"Wh_ModBeforeUninit\0"),
        ],
    )
    .map(|p| std::mem::transmute::<*mut c_void, FnModVoid>(p));

    let uninit = resolve_symbol_any(
        hmod,
        &[
            CStr::from_bytes_with_nul_unchecked(b"_Z12Wh_ModUninitv\0"),
            CStr::from_bytes_with_nul_unchecked(b"Wh_ModUninit\0"),
        ],
    )
    .map(|p| std::mem::transmute::<*mut c_void, FnModVoid>(p));

    // Same lookup order as original Windhawk: the `BOOL*` overload wins when both exist.
    let settings_changed = resolve_symbol_any(
        hmod,
        &[CStr::from_bytes_with_nul_unchecked(b"_Z21Wh_ModSettingsChangedPi\0")],
    )
    .map(|p| {
        SettingsChangedFn::Ex(std::mem::transmute::<*mut c_void, FnModSettingsChangedEx>(p))
    })
    .or_else(|| {
        resolve_symbol_any(
            hmod,
            &[
                CStr::from_bytes_with_nul_unchecked(b"_Z21Wh_ModSettingsChangedv\0"),
                CStr::from_bytes_with_nul_unchecked(b"Wh_ModSettingsChanged\0"),
            ],
        )
        .map(|p| SettingsChangedFn::Plain(std::mem::transmute::<*mut c_void, FnModVoid>(p)))
    });

    ModCallbacks {
        init,
        after_init,
        before_uninit,
        uninit,
        settings_changed,
    }
}

fn resolve_mod_dll_path(config: &EngineConfig, library_file_name: &str) -> PathBuf {
    let p = PathBuf::from(library_file_name);
    if p.is_absolute() && p.is_file() {
        return p;
    }
    let primary = config.mods_dir().join(library_file_name);
    if primary.is_file() {
        return primary;
    }
    if let Some(ref dll_dir) = config.dll_dir {
        let sibling = dll_dir.join(library_file_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    primary
}

#[repr(C)]
struct ImageImportDescriptor {
    original_first_thunk: u32,
    time_date_stamp: u32,
    forwarder_chain: u32,
    name: u32,
    first_thunk: u32,
}

/// Ensure a loaded mod DLL's `windhawk.dll` IAT entries bind to *our* pure-Rust `windhawk.dll`
/// instance (so even if original Windhawk's `windhawk.dll` is concurrently loaded in the same
/// process during side-by-side testing, the mod calls our Rust C ABI exports cleanly).
unsafe fn rebind_mod_windhawk_iat(mod_hmodule: HMODULE) {
    let mut my_hmod: HMODULE = null_mut();
    if GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        rebind_mod_windhawk_iat as *const c_void as *const u16,
        &mut my_hmod,
    ) == 0
        || my_hmod.is_null()
    {
        return;
    }

    let base = mod_hmodule as usize;
    let dos = &*(base as *const IMAGE_DOS_HEADER);
    if dos.e_magic != IMAGE_DOS_SIGNATURE || dos.e_lfanew <= 0 {
        return;
    }
    let nt = &*((base + dos.e_lfanew as usize) as *const IMAGE_NT_HEADERS64);
    if nt.Signature != IMAGE_NT_SIGNATURE || nt.OptionalHeader.Magic != 0x20B {
        return;
    }
    let imp_dd = nt.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT as usize];
    if imp_dd.VirtualAddress == 0 {
        return;
    }

    let mut desc_ptr = (base + imp_dd.VirtualAddress as usize) as *const ImageImportDescriptor;
    loop {
        let desc = &*desc_ptr;
        if desc.name == 0 && desc.first_thunk == 0 {
            break;
        }
        let dll_name = CStr::from_ptr((base + desc.name as usize) as *const i8)
            .to_str()
            .unwrap_or("");
        if dll_name.eq_ignore_ascii_case("windhawk.dll") && desc.first_thunk != 0 {
            let int_rva = if desc.original_first_thunk != 0 {
                desc.original_first_thunk
            } else {
                desc.first_thunk
            };
            let int_ptr = (base + int_rva as usize) as *const u64;
            let iat_ptr = (base + desc.first_thunk as usize) as *mut usize;
            let mut idx = 0usize;
            loop {
                let thunk = *int_ptr.add(idx);
                if thunk == 0 {
                    break;
                }
                // Skip import-by-ordinal (bit 63 set on PE32+)
                if (thunk & (1u64 << 63)) == 0 {
                    // IMAGE_IMPORT_BY_NAME: u16 Hint + null-terminated ASCII Name
                    let name_ptr = (base + (thunk as usize) + 2) as *const u8;
                    if let Some(target_fn) = GetProcAddress(my_hmod, name_ptr) {
                        let desired = target_fn as usize;
                        let slot = iat_ptr.add(idx);
                        if *slot != desired {
                            let mut old_prot: u32 = 0;
                            if VirtualProtect(
                                slot as *const c_void,
                                std::mem::size_of::<usize>(),
                                PAGE_READWRITE,
                                &mut old_prot,
                            ) != 0
                            {
                                *slot = desired;
                                let mut tmp: u32 = 0;
                                VirtualProtect(
                                    slot as *const c_void,
                                    std::mem::size_of::<usize>(),
                                    old_prot,
                                    &mut tmp,
                                );
                            }
                        }
                    }
                }
                idx += 1;
            }
        }
        desc_ptr = desc_ptr.add(1);
    }
}

/// Load a single compiled Windhawk mod DLL, bind `InternalWhModPtr`, run `Wh_ModInit`,
/// auto-apply hook operations, and run `Wh_ModAfterInit`.
pub unsafe fn load_single_mod_dll(
    mod_id: &str,
    dll_path: &Path,
    library_file_name: &str,
    settings_change_time: u32,
    config: EngineConfig,
) -> Result<LoadedMod, String> {
    if !dll_path.is_file() {
        return Err(format!("Mod DLL not found: {}", dll_path.display()));
    }

    let path_w = to_wide_null(&dll_path.to_string_lossy());
    let hmod = LoadLibraryExW(path_w.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
    if hmod.is_null() {
        return Err(format!(
            "LoadLibraryExW failed for {}",
            dll_path.display()
        ));
    }

    // Ensure the mod DLL's `windhawk.dll` imports resolve to *this* engine DLL instance.
    rebind_mod_windhawk_iat(hmod);

    let log_path = config.log_file_path();
    let ctx = Box::new(ModContext::new(mod_id.to_string(), config));
    let ctx_ptr = Box::into_raw(ctx) as *mut c_void;

    // Bind `InternalWhModPtr` BEFORE calling `Wh_ModInit`!
    let mod_ptr_sym = GetProcAddress(hmod, b"InternalWhModPtr\0".as_ptr());
    if let Some(sym_addr) = mod_ptr_sym {
        let slot = sym_addr as *mut *mut c_void;
        *slot = ctx_ptr;
    } else {
        append_engine_log(
            &log_path,
            mod_id,
            "Warning: InternalWhModPtr export not found in mod DLL",
        );
    }

    let callbacks = resolve_mod_callbacks(hmod);

    // 1. Wh_ModInit()
    if let Some(init_fn) = callbacks.init {
        let ok = init_fn();
        if ok == FALSE {
            append_engine_log(&log_path, mod_id, "Wh_ModInit returned FALSE; rolling back");
            hooking::remove_all_hooks_for_mod(ctx_ptr);
            let _ = hooking::apply_hook_operations();
            FreeLibrary(hmod);
            let _ = Box::from_raw(ctx_ptr as *mut ModContext);
            return Err(format!("Wh_ModInit returned FALSE for {}", mod_id));
        }
    }

    // 2. Auto-apply all hooks registered during Wh_ModInit()
    if hooking::apply_hook_operations() == FALSE {
        append_engine_log(
            &log_path,
            mod_id,
            "Warning: Wh_ApplyHookOperations reported partial failure after Wh_ModInit",
        );
    }

    // 3. Wh_ModAfterInit()
    if let Some(after_init_fn) = callbacks.after_init {
        after_init_fn();
    }

    append_engine_log(
        &log_path,
        mod_id,
        &format!("Loaded mod cleanly from {}", dll_path.display()),
    );

    Ok(LoadedMod {
        mod_id: mod_id.to_string(),
        library_file_name: library_file_name.to_string(),
        settings_change_time,
        hmodule: hmod as usize,
        ctx_ptr: ctx_ptr as usize,
        callbacks,
    })
}

/// Cleanly unload a loaded mod following Windhawk's exact teardown sequence.
pub unsafe fn unload_single_mod(loaded: LoadedMod) {
    let ctx_ptr = loaded.ctx_ptr as *mut c_void;
    let hmod = loaded.hmodule as HMODULE;
    let log_path = (&*(ctx_ptr as *const ModContext)).config.log_file_path();

    // 1. Wh_ModBeforeUninit()
    if let Some(before_uninit) = loaded.callbacks.before_uninit {
        before_uninit();
    }

    // 2. Remove all hooks owned by this mod & apply hook restoration
    hooking::remove_all_hooks_for_mod(ctx_ptr);
    let _ = hooking::apply_hook_operations();

    // 3. Wh_ModUninit()
    if let Some(uninit) = loaded.callbacks.uninit {
        uninit();
    }

    // 4. FreeLibrary & drop ModContext
    FreeLibrary(hmod);
    let _ = Box::from_raw(ctx_ptr as *mut ModContext);

    append_engine_log(&log_path, &loaded.mod_id, "Unloaded mod cleanly");
}

fn read_configured_mods(config: &EngineConfig) -> Vec<ConfiguredMod> {
    let mods_root = config.reg_root.child("Mods");
    let mod_ids = reg_enum_subkeys(config.reg_root.hkey(), &mods_root);
    let mut out = Vec::new();
    for mod_id in mod_ids {
        let sub = format!(r"{}\{}", mods_root, mod_id);
        let disabled = reg_read_dword(config.reg_root.hkey(), &sub, "Disabled").unwrap_or(0) != 0;
        let library_file_name =
            reg_read_string(config.reg_root.hkey(), &sub, "LibraryFileName").unwrap_or_default();
        let include = reg_read_string(config.reg_root.hkey(), &sub, "Include").unwrap_or_default();
        let exclude = reg_read_string(config.reg_root.hkey(), &sub, "Exclude").unwrap_or_default();
        let settings_change_time =
            reg_read_dword(config.reg_root.hkey(), &sub, "SettingsChangeTime").unwrap_or(0);

        out.push(ConfiguredMod {
            mod_id,
            library_file_name,
            disabled,
            include,
            exclude,
            settings_change_time,
        });
    }
    out
}

fn is_safe_mode_enabled(config: &EngineConfig) -> bool {
    // Check both `<RegRoot>\Settings\SafeMode` and parent app `<Parent>\Settings\SafeMode`
    let eng_settings = config.reg_root.child("Settings");
    if reg_read_dword(config.reg_root.hkey(), &eng_settings, "SafeMode").unwrap_or(0) != 0 {
        return true;
    }
    if let Some(parent_subkey) = config.reg_root.subkey.rsplit_once('\\').map(|(p, _)| p) {
        let app_settings = format!(r"{}\Settings", parent_subkey);
        if reg_read_dword(config.reg_root.hkey(), &app_settings, "SafeMode").unwrap_or(0) != 0 {
            return true;
        }
    }
    false
}

/// Reconcile configured mods in registry against currently loaded mods in this process.
fn reconcile_mods(config: &EngineConfig, exe_name: &str, exe_full_path: &str) {
    if is_safe_mode_enabled(config) {
        unload_all_mods();
        return;
    }

    // Check global engine Include/Exclude filters if configured
    let eng_settings = config.reg_root.child("Settings");
    let global_exclude =
        reg_read_string(config.reg_root.hkey(), &eng_settings, "Exclude").unwrap_or_default();
    if !global_exclude.trim().is_empty()
        && matches_pattern_list(&global_exclude, exe_name, exe_full_path)
    {
        unload_all_mods();
        return;
    }

    let configured = read_configured_mods(config);
    let mut desired: HashMap<String, ConfiguredMod> = HashMap::new();
    for m in configured {
        if !m.disabled
            && !m.library_file_name.is_empty()
            && mod_matches_process(&m.include, &m.exclude, exe_name, exe_full_path)
        {
            desired.insert(m.mod_id.clone(), m);
        }
    }

    if let Ok(mut refused) = REFUSED_MODS.lock() {
        refused.retain(|id, (dll, time)| {
            desired
                .get(id)
                .is_some_and(|m| m.library_file_name == *dll && m.settings_change_time == *time)
        });
        desired.retain(|id, _| !refused.contains_key(id));
    }

    let mut to_unload: Vec<LoadedMod> = Vec::new();
    let mut to_notify_settings: Vec<(ConfiguredMod, SettingsChangedFn)> = Vec::new();
    let mut to_load: Vec<ConfiguredMod> = Vec::new();

    if let Ok(mut map) = loaded_mods().lock() {
        let existing_ids: Vec<String> = map.keys().cloned().collect();
        let mut keep_ids: HashSet<String> = HashSet::new();

        for id in existing_ids {
            match desired.get(&id) {
                None => {
                    if let Some(loaded) = map.remove(&id) {
                        to_unload.push(loaded);
                    }
                }
                Some(cfg_mod) => {
                    let cur = map.get_mut(&id).unwrap();
                    if cur.library_file_name != cfg_mod.library_file_name {
                        // DLL changed (recompiled/updated) -> unload & reload
                        if let Some(loaded) = map.remove(&id) {
                            to_unload.push(loaded);
                        }
                        to_load.push(cfg_mod.clone());
                    } else {
                        keep_ids.insert(id.clone());
                        if cur.settings_change_time != cfg_mod.settings_change_time {
                            cur.settings_change_time = cfg_mod.settings_change_time;
                            unsafe {
                                let ctx = &*(cur.ctx_ptr as *const ModContext);
                                ctx.refresh_logging_flags();
                            }
                            if let Some(cb) = cur.callbacks.settings_changed {
                                to_notify_settings.push((cfg_mod.clone(), cb));
                            }
                        }
                    }
                }
            }
        }

        for (id, cfg_mod) in &desired {
            if !keep_ids.contains(id) && !to_load.iter().any(|m| &m.mod_id == id) {
                to_load.push(cfg_mod.clone());
            }
        }
    }

    // Run teardown / callbacks / loads OUTSIDE the mutex lock to avoid deadlocks!
    for loaded in to_unload {
        unsafe { unload_single_mod(loaded) };
    }

    for (cfg_mod, cb) in to_notify_settings {
        let after = unsafe { cb.call() };
        if after == AfterSettingsChange::Keep {
            continue;
        }
        let removed = loaded_mods()
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&cfg_mod.mod_id));
        if let Some(loaded) = removed {
            unsafe { unload_single_mod(loaded) };
            if after == AfterSettingsChange::Reload {
                to_load.push(cfg_mod);
            } else if let Ok(mut refused) = REFUSED_MODS.lock() {
                refused.insert(
                    cfg_mod.mod_id,
                    (cfg_mod.library_file_name, cfg_mod.settings_change_time),
                );
            }
        }
    }

    for cfg_mod in to_load {
        let dll_path = resolve_mod_dll_path(config, &cfg_mod.library_file_name);
        match unsafe {
            load_single_mod_dll(
                &cfg_mod.mod_id,
                &dll_path,
                &cfg_mod.library_file_name,
                cfg_mod.settings_change_time,
                config.clone(),
            )
        } {
            Ok(loaded) => {
                if let Ok(mut map) = loaded_mods().lock() {
                    map.insert(loaded.mod_id.clone(), loaded);
                }
            }
            Err(err) => {
                append_engine_log(&config.log_file_path(), &cfg_mod.mod_id, &err);
            }
        }
    }
}

/// Unload all currently loaded mods cleanly.
pub fn unload_all_mods() {
    let drained: Vec<LoadedMod> = if let Ok(mut map) = loaded_mods().lock() {
        map.drain().map(|(_, v)| v).collect()
    } else {
        Vec::new()
    };
    for loaded in drained {
        unsafe { unload_single_mod(loaded) };
    }
}

/// Kernel-blocking registry subtree watcher backed by `RegNotifyChangeKeyValue` (0% idle CPU).
struct RegWatcher {
    root: HKEY,
    subkey: String,
    watch_subtree: BOOL,
    filter: u32,
    key: HKEY,
    event: HANDLE,
    armed: bool,
}

impl RegWatcher {
    unsafe fn new(root: HKEY, subkey: String, watch_subtree: bool, filter: u32) -> Self {
        let event = CreateEventW(null(), FALSE, FALSE, null());
        let mut w = Self {
            root,
            subkey,
            watch_subtree: if watch_subtree { TRUE } else { FALSE },
            filter,
            key: null_mut(),
            event,
            armed: false,
        };
        w.ensure_armed();
        w
    }

    unsafe fn ensure_armed(&mut self) -> bool {
        if self.event.is_null() {
            return false;
        }
        if self.key.is_null() {
            let sub_w = to_wide_null(&self.subkey);
            let mut h: HKEY = null_mut();
            let st = RegOpenKeyExW(
                self.root,
                sub_w.as_ptr(),
                0,
                KEY_NOTIFY | KEY_WOW64_64KEY,
                &mut h,
            );
            if st != ERROR_SUCCESS || h.is_null() {
                self.armed = false;
                return false;
            }
            self.key = h;
        }
        if !self.armed {
            let st = RegNotifyChangeKeyValue(
                self.key,
                self.watch_subtree,
                self.filter,
                self.event,
                TRUE,
            );
            if st == ERROR_SUCCESS {
                self.armed = true;
            } else {
                // Key may have been deleted & recreated; close so next attempt re-opens cleanly.
                RegCloseKey(self.key);
                self.key = null_mut();
                self.armed = false;
            }
        }
        self.armed
    }

    fn event_if_armed(&self) -> Option<HANDLE> {
        if self.armed && !self.event.is_null() {
            Some(self.event)
        } else {
            None
        }
    }

    unsafe fn rearm(&mut self) {
        self.armed = false;
        self.ensure_armed();
    }
}

impl Drop for RegWatcher {
    fn drop(&mut self) {
        unsafe {
            if !self.key.is_null() {
                RegCloseKey(self.key);
                self.key = null_mut();
            }
            if !self.event.is_null() {
                CloseHandle(self.event);
                self.event = null_mut();
            }
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum WaitKind {
    Shutdown,
    LocalUnload,
    GlobalUnload,
    LocalReload,
    GlobalReload,
    RegMods,
    RegSettings,
}

/// Spawn the background engine worker & kernel-blocking watcher thread (0.00% idle CPU).
/// Run the engine worker loop synchronously on the current thread.
///
/// Returns `true` if exited due to a remote unload event (`Global|Local\WindhawkRustUnloadEvent`),
/// signaling that a `DllMain`-spawned Win32 thread should call `FreeLibraryAndExitThread` to
/// cleanly unmap `windhawk.dll` from the target process (preventing zombie DLLs after service restarts).
pub fn run_engine_worker_blocking() -> bool {
    if ENGINE_INITIALIZED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);

    let shutdown_ev = unsafe { CreateEventW(null(), TRUE, FALSE, null()) };
    SHUTDOWN_EVENT.store(shutdown_ev as usize, Ordering::SeqCst);

    let mut unloaded_by_event = false;
    {
        let config = EngineConfig::load();
        let (exe_name, exe_full_path) = current_process_exe();
        append_engine_log(
            &config.log_file_path(),
            "engine",
            &format!(
                "Windhawk Rust engine initialized in '{}' (reg={}) {}",
                exe_name,
                config.reg_root.subkey,
                // black_box keeps the tag as one contiguous string in the DLL.
                std::hint::black_box(ENGINE_VERSION_TAG)
            ),
        );

        // Create/open local unload and reload events
        let local_unload_w = to_wide_null(LOCAL_UNLOAD_EVENT);
        let local_unload =
            unsafe { CreateEventW(null(), TRUE, FALSE, local_unload_w.as_ptr()) };
        let local_reload_w = to_wide_null(LOCAL_RELOAD_EVENT);
        let local_reload =
            unsafe { CreateEventW(null(), FALSE, FALSE, local_reload_w.as_ptr()) };

        let global_unload_w = to_wide_null(GLOBAL_UNLOAD_EVENT);
        let global_reload_w = to_wide_null(GLOBAL_RELOAD_EVENT);
        let mut global_unload: HANDLE =
            unsafe { OpenEventW(SYNCHRONIZE, FALSE, global_unload_w.as_ptr()) };
        let mut global_reload: HANDLE =
            unsafe { OpenEventW(SYNCHRONIZE, FALSE, global_reload_w.as_ptr()) };

        // Kernel-blocking registry watchers (Mods subtree + Engine Settings)
        let mut reg_mods = unsafe {
            RegWatcher::new(
                config.reg_root.hkey(),
                config.reg_root.child("Mods"),
                true,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
            )
        };
        let mut reg_settings = unsafe {
            RegWatcher::new(
                config.reg_root.hkey(),
                config.reg_root.child("Settings"),
                false,
                REG_NOTIFY_CHANGE_LAST_SET,
            )
        };

        // Initial scan & mod load (after arming watchers so no concurrent edits are missed!)
        reconcile_mods(&config, &exe_name, &exe_full_path);

        // Event-driven kernel-blocking watcher loop (0.00% idle CPU)
        while !SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
            unsafe {
                if global_unload.is_null() {
                    global_unload = OpenEventW(SYNCHRONIZE, FALSE, global_unload_w.as_ptr());
                }
                if global_reload.is_null() {
                    global_reload = OpenEventW(SYNCHRONIZE, FALSE, global_reload_w.as_ptr());
                }
                reg_mods.ensure_armed();
                reg_settings.ensure_armed();

                let mut handles = [null_mut(); 7];
                let mut kinds = [WaitKind::Shutdown; 7];
                let mut count = 0usize;

                if !shutdown_ev.is_null() {
                    handles[count] = shutdown_ev;
                    kinds[count] = WaitKind::Shutdown;
                    count += 1;
                }
                if !local_unload.is_null() {
                    handles[count] = local_unload;
                    kinds[count] = WaitKind::LocalUnload;
                    count += 1;
                }
                if !global_unload.is_null() {
                    handles[count] = global_unload;
                    kinds[count] = WaitKind::GlobalUnload;
                    count += 1;
                }
                if !local_reload.is_null() {
                    handles[count] = local_reload;
                    kinds[count] = WaitKind::LocalReload;
                    count += 1;
                }
                if !global_reload.is_null() {
                    handles[count] = global_reload;
                    kinds[count] = WaitKind::GlobalReload;
                    count += 1;
                }
                if let Some(ev) = reg_mods.event_if_armed() {
                    handles[count] = ev;
                    kinds[count] = WaitKind::RegMods;
                    count += 1;
                }
                if let Some(ev) = reg_settings.event_if_armed() {
                    handles[count] = ev;
                    kinds[count] = WaitKind::RegSettings;
                    count += 1;
                }

                // Block with INFINITE when global unload & registry watcher are active (0% CPU).
                // If daemon hasn't created global events yet (e.g. standalone test), check every 5s
                // only to attach handles without polling the registry.
                let timeout = if !global_unload.is_null() && reg_mods.event_if_armed().is_some() {
                    INFINITE
                } else {
                    5_000
                };

                let w = if count > 0 {
                    WaitForMultipleObjects(count as u32, handles.as_ptr(), FALSE, timeout)
                } else {
                    thread::sleep(Duration::from_millis(1_000));
                    WAIT_TIMEOUT
                };

                if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                    break;
                }
                if w == WAIT_TIMEOUT {
                    // Only loop around to lazily attach missing global events or newly created keys.
                    continue;
                }
                if w >= WAIT_OBJECT_0 && ((w - WAIT_OBJECT_0) as usize) < count {
                    let fired = kinds[(w - WAIT_OBJECT_0) as usize];
                    match fired {
                        WaitKind::Shutdown => {
                            append_engine_log(
                                &config.log_file_path(),
                                "engine",
                                "Unload/shutdown signaled; unloading all mods cleanly",
                            );
                            break;
                        }
                        WaitKind::LocalUnload | WaitKind::GlobalUnload => {
                            append_engine_log(
                                &config.log_file_path(),
                                "engine",
                                "Unload/shutdown signaled; unloading all mods and self-ejecting DLL cleanly",
                            );
                            unloaded_by_event = true;
                            break;
                        }
                        WaitKind::RegMods => {
                            // Brief debounce to coalesce multi-value setting saves, then re-arm BEFORE reading!
                            thread::sleep(Duration::from_millis(30));
                            reg_mods.rearm();
                            if !SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                                reconcile_mods(&config, &exe_name, &exe_full_path);
                            }
                        }
                        WaitKind::RegSettings => {
                            thread::sleep(Duration::from_millis(30));
                            reg_settings.rearm();
                            if !SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                                reconcile_mods(&config, &exe_name, &exe_full_path);
                            }
                        }
                        WaitKind::LocalReload | WaitKind::GlobalReload => {
                            reconcile_mods(&config, &exe_name, &exe_full_path);
                            // Avoid tight-spinning if manual-reset global reload stays signaled briefly
                            if fired == WaitKind::GlobalReload {
                                thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                } else {
                    // WAIT_FAILED: avoid spinning
                    thread::sleep(Duration::from_millis(1_000));
                }
            }
        }

        drop(reg_mods);
        drop(reg_settings);
        unload_all_mods();
        unsafe {
            if !local_unload.is_null() {
                CloseHandle(local_unload);
            }
            if !local_reload.is_null() {
                CloseHandle(local_reload);
            }
            if !global_unload.is_null() {
                CloseHandle(global_unload);
            }
            if !global_reload.is_null() {
                CloseHandle(global_reload);
            }
        }
    }

    let old_ev = SHUTDOWN_EVENT.swap(0, Ordering::SeqCst) as HANDLE;
    if !old_ev.is_null() {
        unsafe { CloseHandle(old_ev) };
    }
    ENGINE_INITIALIZED.store(false, Ordering::SeqCst);
    unloaded_by_event
}

/// Start the engine worker in a background Rust thread (used by `WhEngine_Init` and tests).
pub fn start_engine_worker() {
    if ENGINE_INITIALIZED.load(Ordering::SeqCst) {
        return;
    }
    if let Ok(handle) = thread::Builder::new()
        .name("wh-engine-worker".to_string())
        .spawn(|| {
            let _ = run_engine_worker_blocking();
        })
    {
        if let Ok(mut guard) = worker_handle().lock() {
            *guard = Some(handle);
        }
    }
}

/// Non-blocking shutdown signal safe to call from `DllMain(DLL_PROCESS_DETACH)` under loader lock.
pub fn signal_shutdown_nonblocking() {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
    let ev = SHUTDOWN_EVENT.load(Ordering::SeqCst) as HANDLE;
    if !ev.is_null() {
        unsafe { SetEvent(ev) };
    }
}

/// Request immediate engine shutdown, wake & join the worker thread, and cleanly unload all mods.
pub fn shutdown_engine() {
    signal_shutdown_nonblocking();
    let handle_opt = worker_handle().lock().ok().and_then(|mut g| g.take());
    if let Some(handle) = handle_opt {
        if handle.thread().id() != thread::current().id() {
            let _ = handle.join();
        }
    }
    unload_all_mods();
    let old_ev = SHUTDOWN_EVENT.swap(0, Ordering::SeqCst) as HANDLE;
    if !old_ev.is_null() {
        unsafe { CloseHandle(old_ev) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wildcard_and_process_matching() {
        assert!(wildcard_match_ci("explorer.exe", "EXPLORER.EXE"));
        assert!(wildcard_match_ci("*", "anything.exe"));
        assert!(wildcard_match_ci("Search*.exe", "SearchHost.exe"));
        assert!(!wildcard_match_ci("Search*.exe", "explorer.exe"));
        assert!(wildcard_match_ci("foo?.exe", "foo1.exe"));
        assert!(!wildcard_match_ci("foo?.exe", "foo12.exe"));

        assert!(mod_matches_process(
            "explorer.exe|ShellExperienceHost.exe|SndVol.exe",
            "",
            "ShellExperienceHost.exe",
            r"C:\Windows\SystemApps\ShellExperienceHost.exe"
        ));
        assert!(!mod_matches_process(
            "*",
            "notepad.exe|calc.exe",
            "notepad.exe",
            r"C:\Windows\System32\notepad.exe"
        ));
        assert!(mod_matches_process(
            r"C:\Windows\*",
            "",
            "explorer.exe",
            r"C:\Windows\explorer.exe"
        ));
    }
}
