//! Registry storage, settings (`va_list`), local values, mod storage path, and logging.

use crate::abi::{pcwstr_to_string, to_wide_null, VaList, PCWSTR, PWSTR};
use crate::config::{EngineConfig, RegRoot};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{
    BOOL, ERROR_ACCESS_DENIED, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FALSE, TRUE,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_READ,
    KEY_SET_VALUE, KEY_WOW64_64KEY, KEY_WRITE, REG_BINARY, REG_DWORD, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SZ,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

extern "C" {
    fn _vscwprintf(format: *const u16, argptr: *mut c_void) -> i32;
    fn _vsnwprintf(buffer: *mut u16, count: usize, format: *const u16, argptr: *mut c_void) -> i32;
    fn malloc(size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
}

static EMPTY_WSTR: [u16; 1] = [0];
static LOG_FILE_LOCK: Mutex<()> = Mutex::new(());

/// Per-mod runtime context pointed to by the mod DLL's exported `InternalWhModPtr`.
pub struct ModContext {
    pub mod_id: String,
    pub config: EngineConfig,
    pub logging_enabled: AtomicBool,
    pub debug_logging_enabled: AtomicBool,
    pub global_logging_verbosity: AtomicU32,
}

impl ModContext {
    pub fn new(mod_id: String, config: EngineConfig) -> Self {
        let ctx = Self {
            mod_id,
            config,
            logging_enabled: AtomicBool::new(false),
            debug_logging_enabled: AtomicBool::new(false),
            global_logging_verbosity: AtomicU32::new(0),
        };
        ctx.refresh_logging_flags();
        ctx
    }

    pub fn refresh_logging_flags(&self) {
        let mod_subkey = self.config.reg_root.child(&format!(r"Mods\{}", self.mod_id));
        let log_en =
            reg_read_dword(self.config.reg_root.hkey(), &mod_subkey, "LoggingEnabled").unwrap_or(0)
                != 0;
        let dbg_en = reg_read_dword(
            self.config.reg_root.hkey(),
            &mod_subkey,
            "DebugLoggingEnabled",
        )
        .unwrap_or(0)
            != 0;
        let eng_subkey = self.config.reg_root.child("Settings");
        let verbosity = reg_read_dword(
            self.config.reg_root.hkey(),
            &eng_subkey,
            "LoggingVerbosity",
        )
        .unwrap_or(0);

        self.logging_enabled.store(log_en, Ordering::Relaxed);
        self.debug_logging_enabled.store(dbg_en, Ordering::Relaxed);
        self.global_logging_verbosity
            .store(verbosity, Ordering::Relaxed);
    }

    pub fn is_log_enabled(&self) -> bool {
        self.logging_enabled.load(Ordering::Relaxed)
            || self.debug_logging_enabled.load(Ordering::Relaxed)
            || self.global_logging_verbosity.load(Ordering::Relaxed) > 0
    }

    pub fn settings_subkey(&self) -> String {
        self.config
            .reg_root
            .child(&format!(r"Mods\{}\Settings", self.mod_id))
    }

    pub fn local_storage_subkey(&self) -> String {
        self.config
            .reg_root
            .child(&format!(r"ModsWritable\{}\LocalStorage", self.mod_id))
    }

    pub fn symbol_cache_subkey(&self) -> String {
        self.config
            .reg_root
            .child(&format!(r"ModsWritable\{}\SymbolCache", self.mod_id))
    }

    pub fn storage_dir(&self) -> PathBuf {
        self.config.mods_writable_dir(&self.mod_id)
    }

    pub fn reg_root(&self) -> &RegRoot {
        &self.config.reg_root
    }
}

/// Safely cast an opaque `void* mod` pointer from C ABI back to `&ModContext`.
pub unsafe fn mod_ctx<'a>(mod_ptr: *mut c_void) -> Option<&'a ModContext> {
    if mod_ptr.is_null() {
        None
    } else {
        Some(&*(mod_ptr as *const ModContext))
    }
}

// ============================================================================
// Low-level Win32 Registry Helpers (zero external crate overhead, UTF-16 native)
// ============================================================================

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

fn open_reg_key(root: HKEY, subkey: &str, access: u32) -> Result<RegKeyGuard, u32> {
    let sub_w = to_wide_null(subkey);
    let mut out: HKEY = null_mut();
    let status = unsafe { RegOpenKeyExW(root, sub_w.as_ptr(), 0, access | KEY_WOW64_64KEY, &mut out) };
    if status == ERROR_SUCCESS {
        Ok(RegKeyGuard(out))
    } else {
        Err(status)
    }
}

fn create_reg_key(root: HKEY, subkey: &str, access: u32) -> Result<RegKeyGuard, u32> {
    let sub_w = to_wide_null(subkey);
    let mut out: HKEY = null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            root,
            sub_w.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            access | KEY_WOW64_64KEY,
            null(),
            &mut out,
            null_mut(),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(RegKeyGuard(out))
    } else {
        Err(status)
    }
}

pub fn reg_read_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let key = open_reg_key(root, subkey, KEY_QUERY_VALUE).ok()?;
    let val_w = to_wide_null(value_name);
    let mut ty: u32 = 0;
    let mut size: u32 = 0;
    let st = unsafe {
        RegQueryValueExW(
            key.0,
            val_w.as_ptr(),
            null(),
            &mut ty,
            null_mut(),
            &mut size,
        )
    };
    if st != ERROR_SUCCESS || size == 0 {
        return None;
    }

    match ty {
        REG_DWORD if size >= 4 => {
            let mut val: u32 = 0;
            let mut sz = 4u32;
            let st2 = unsafe {
                RegQueryValueExW(
                    key.0,
                    val_w.as_ptr(),
                    null(),
                    &mut ty,
                    &mut val as *mut u32 as *mut u8,
                    &mut sz,
                )
            };
            if st2 == ERROR_SUCCESS {
                Some(val)
            } else {
                None
            }
        }
        REG_QWORD if size >= 8 => {
            let mut val: u64 = 0;
            let mut sz = 8u32;
            let st2 = unsafe {
                RegQueryValueExW(
                    key.0,
                    val_w.as_ptr(),
                    null(),
                    &mut ty,
                    &mut val as *mut u64 as *mut u8,
                    &mut sz,
                )
            };
            if st2 == ERROR_SUCCESS {
                Some(val as u32)
            } else {
                None
            }
        }
        REG_SZ | REG_EXPAND_SZ => {
            let s = reg_read_string(root, subkey, value_name)?;
            s.trim().parse::<i32>().ok().map(|v| v as u32)
        }
        _ => None,
    }
}

pub fn reg_read_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let key = open_reg_key(root, subkey, KEY_QUERY_VALUE).ok()?;
    let val_w = to_wide_null(value_name);
    let mut ty: u32 = 0;
    let mut size: u32 = 0;
    let st = unsafe {
        RegQueryValueExW(
            key.0,
            val_w.as_ptr(),
            null(),
            &mut ty,
            null_mut(),
            &mut size,
        )
    };
    if st != ERROR_SUCCESS {
        return None;
    }
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        return None;
    }
    if size == 0 {
        return Some(String::new());
    }
    let wlen = (size as usize + 1) / 2;
    let mut buf = vec![0u16; wlen + 1];
    let mut actual_size = (buf.len() * 2) as u32;
    let st2 = unsafe {
        RegQueryValueExW(
            key.0,
            val_w.as_ptr(),
            null(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut actual_size,
        )
    };
    if st2 != ERROR_SUCCESS {
        return None;
    }
    let chars = (actual_size as usize) / 2;
    let slice = &buf[..chars];
    let trimmed = match slice.iter().position(|&c| c == 0) {
        Some(pos) => &slice[..pos],
        None => slice,
    };
    Some(String::from_utf16_lossy(trimmed))
}

pub fn reg_read_binary(root: HKEY, subkey: &str, value_name: &str) -> Option<Vec<u8>> {
    let key = open_reg_key(root, subkey, KEY_QUERY_VALUE).ok()?;
    let val_w = to_wide_null(value_name);
    let mut ty: u32 = 0;
    let mut size: u32 = 0;
    let st = unsafe {
        RegQueryValueExW(
            key.0,
            val_w.as_ptr(),
            null(),
            &mut ty,
            null_mut(),
            &mut size,
        )
    };
    if st != ERROR_SUCCESS {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if size > 0 {
        let mut actual_size = size;
        let st2 = unsafe {
            RegQueryValueExW(
                key.0,
                val_w.as_ptr(),
                null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut actual_size,
            )
        };
        if st2 != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(actual_size as usize);
    }
    Some(buf)
}

pub fn reg_write_dword(root: HKEY, subkey: &str, value_name: &str, value: u32) -> Result<(), u32> {
    let key = create_reg_key(root, subkey, KEY_SET_VALUE)?;
    let val_w = to_wide_null(value_name);
    let st = unsafe {
        RegSetValueExW(
            key.0,
            val_w.as_ptr(),
            0,
            REG_DWORD,
            &value as *const u32 as *const u8,
            4,
        )
    };
    if st == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(st)
    }
}

pub fn reg_write_string(root: HKEY, subkey: &str, value_name: &str, value: &str) -> Result<(), u32> {
    let key = create_reg_key(root, subkey, KEY_SET_VALUE)?;
    let val_w = to_wide_null(value_name);
    let data_w = to_wide_null(value);
    let st = unsafe {
        RegSetValueExW(
            key.0,
            val_w.as_ptr(),
            0,
            REG_SZ,
            data_w.as_ptr() as *const u8,
            (data_w.len() * 2) as u32,
        )
    };
    if st == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(st)
    }
}

pub fn reg_write_binary(
    root: HKEY,
    subkey: &str,
    value_name: &str,
    data: &[u8],
) -> Result<(), u32> {
    let key = create_reg_key(root, subkey, KEY_SET_VALUE)?;
    let val_w = to_wide_null(value_name);
    let st = unsafe {
        RegSetValueExW(
            key.0,
            val_w.as_ptr(),
            0,
            REG_BINARY,
            data.as_ptr(),
            data.len() as u32,
        )
    };
    if st == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(st)
    }
}

pub fn reg_delete_value(root: HKEY, subkey: &str, value_name: &str) -> Result<(), u32> {
    let key = open_reg_key(root, subkey, KEY_WRITE)?;
    let val_w = to_wide_null(value_name);
    let st = unsafe { RegDeleteValueW(key.0, val_w.as_ptr()) };
    if st == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(st)
    }
}

pub fn reg_enum_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let Ok(key) = open_reg_key(root, subkey, KEY_READ | KEY_ENUMERATE_SUB_KEYS) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut idx = 0u32;
    let mut buf = vec![0u16; 512];
    loop {
        let mut len = buf.len() as u32;
        let st = unsafe {
            RegEnumKeyExW(
                key.0,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if st == ERROR_NO_MORE_ITEMS {
            break;
        }
        if st == ERROR_SUCCESS {
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        } else if st != ERROR_MORE_DATA {
            break;
        }
        idx += 1;
    }
    names
}

/// Writable registry helpers with transparent HKCU fallback if HKLM\ModsWritable returns ACCESS_DENIED.
pub fn writable_read_dword(root: &RegRoot, subkey: &str, name: &str) -> Option<u32> {
    reg_read_dword(root.hkey(), subkey, name).or_else(|| {
        if root.is_hklm() {
            reg_read_dword(HKEY_CURRENT_USER, subkey, name)
        } else {
            None
        }
    })
}

pub fn writable_read_string(root: &RegRoot, subkey: &str, name: &str) -> Option<String> {
    reg_read_string(root.hkey(), subkey, name).or_else(|| {
        if root.is_hklm() {
            reg_read_string(HKEY_CURRENT_USER, subkey, name)
        } else {
            None
        }
    })
}

pub fn writable_read_binary(root: &RegRoot, subkey: &str, name: &str) -> Option<Vec<u8>> {
    reg_read_binary(root.hkey(), subkey, name).or_else(|| {
        if root.is_hklm() {
            reg_read_binary(HKEY_CURRENT_USER, subkey, name)
        } else {
            None
        }
    })
}

pub fn writable_write_dword(root: &RegRoot, subkey: &str, name: &str, val: u32) -> bool {
    match reg_write_dword(root.hkey(), subkey, name, val) {
        Ok(()) => true,
        Err(ERROR_ACCESS_DENIED) if root.is_hklm() => {
            reg_write_dword(HKEY_CURRENT_USER, subkey, name, val).is_ok()
        }
        Err(_) => false,
    }
}

pub fn writable_write_string(root: &RegRoot, subkey: &str, name: &str, val: &str) -> bool {
    match reg_write_string(root.hkey(), subkey, name, val) {
        Ok(()) => true,
        Err(ERROR_ACCESS_DENIED) if root.is_hklm() => {
            reg_write_string(HKEY_CURRENT_USER, subkey, name, val).is_ok()
        }
        Err(_) => false,
    }
}

pub fn writable_write_binary(root: &RegRoot, subkey: &str, name: &str, val: &[u8]) -> bool {
    match reg_write_binary(root.hkey(), subkey, name, val) {
        Ok(()) => true,
        Err(ERROR_ACCESS_DENIED) if root.is_hklm() => {
            reg_write_binary(HKEY_CURRENT_USER, subkey, name, val).is_ok()
        }
        Err(_) => false,
    }
}

pub fn writable_delete_value(root: &RegRoot, subkey: &str, name: &str) -> bool {
    match reg_delete_value(root.hkey(), subkey, name) {
        Ok(()) => true,
        Err(ERROR_ACCESS_DENIED) if root.is_hklm() => {
            reg_delete_value(HKEY_CURRENT_USER, subkey, name).is_ok()
        }
        Err(_) => false,
    }
}

// ============================================================================
// va_list Wide Formatting + Heap String Allocation
// ============================================================================

/// Format a wide printf format string with a C `va_list` (using MSVCRT `_vscwprintf`/`_vsnwprintf`).
pub unsafe fn format_wide_va(format: PCWSTR, args: VaList) -> String {
    if format.is_null() {
        return String::new();
    }
    let mut raw_len = 0usize;
    let mut has_percent = false;
    while *format.add(raw_len) != 0 {
        if *format.add(raw_len) == b'%' as u16 {
            has_percent = true;
        }
        raw_len += 1;
    }
    if !has_percent || args.is_null() {
        let slice = std::slice::from_raw_parts(format, raw_len);
        return String::from_utf16_lossy(slice);
    }

    let needed = _vscwprintf(format, args);
    if needed <= 0 {
        if needed == 0 {
            return String::new();
        }
        let slice = std::slice::from_raw_parts(format, raw_len);
        return String::from_utf16_lossy(slice);
    }

    let cap = (needed as usize) + 1;
    let mut buf = vec![0u16; cap];
    let written = _vsnwprintf(buf.as_mut_ptr(), cap, format, args);
    if written < 0 {
        let slice = std::slice::from_raw_parts(format, raw_len);
        return String::from_utf16_lossy(slice);
    }
    let final_len = (written as usize).min(cap - 1);
    String::from_utf16_lossy(&buf[..final_len])
}

/// Allocate a null-terminated UTF-16 string via C `malloc` for `Wh_GetStringSetting`.
pub unsafe fn alloc_wide_setting(s: &str) -> PCWSTR {
    if s.is_empty() {
        return EMPTY_WSTR.as_ptr();
    }
    let wide = to_wide_null(s);
    let byte_len = wide.len() * 2;
    let ptr = malloc(byte_len) as *mut u16;
    if ptr.is_null() {
        return EMPTY_WSTR.as_ptr();
    }
    copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
    ptr as PCWSTR
}

/// Free a string previously returned by `alloc_wide_setting`.
pub unsafe fn free_wide_setting(ptr: PCWSTR) {
    if ptr.is_null() || ptr == EMPTY_WSTR.as_ptr() {
        return;
    }
    free(ptr as *mut c_void);
}

// ============================================================================
// Engine Logging
// ============================================================================

pub fn append_engine_log(log_path: &PathBuf, source: &str, message: &str) {
    let pid = unsafe { GetCurrentProcessId() };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{}][pid={}][{}] {}\n", ts, pid, source, message);

    // Output to Windows debugger (DebugView / WinDbg)
    let wide = to_wide_null(&line);
    unsafe { OutputDebugStringW(wide.as_ptr()) };

    // Append to engine.log (best-effort)
    if let Ok(_guard) = LOG_FILE_LOCK.lock() {
        if let Some(parent) = log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

// ============================================================================
// InternalWh_* Storage / Settings / Logging Implementations
// ============================================================================

pub unsafe fn is_log_enabled(mod_ptr: *mut c_void) -> BOOL {
    match mod_ctx(mod_ptr) {
        Some(ctx) if ctx.is_log_enabled() => TRUE,
        _ => FALSE,
    }
}

pub unsafe fn log_message(mod_ptr: *mut c_void, format: PCWSTR, args: VaList) {
    let formatted = format_wide_va(format, args);
    if let Some(ctx) = mod_ctx(mod_ptr) {
        append_engine_log(&ctx.config.log_file_path(), &ctx.mod_id, &formatted);
    } else {
        let cfg = EngineConfig::load();
        append_engine_log(&cfg.log_file_path(), "engine", &formatted);
    }
}

pub unsafe fn get_int_value(mod_ptr: *mut c_void, value_name: PCWSTR, default_value: i32) -> i32 {
    let (Some(ctx), Some(name)) = (mod_ctx(mod_ptr), pcwstr_to_string(value_name)) else {
        return default_value;
    };
    writable_read_dword(ctx.reg_root(), &ctx.local_storage_subkey(), &name)
        .map(|v| v as i32)
        .unwrap_or(default_value)
}

pub unsafe fn set_int_value(mod_ptr: *mut c_void, value_name: PCWSTR, value: i32) -> BOOL {
    let (Some(ctx), Some(name)) = (mod_ctx(mod_ptr), pcwstr_to_string(value_name)) else {
        return FALSE;
    };
    if writable_write_dword(ctx.reg_root(), &ctx.local_storage_subkey(), &name, value as u32) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn get_string_value(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    string_buffer: PWSTR,
    buffer_chars: usize,
) -> usize {
    let clear_buf = || {
        if !string_buffer.is_null() && buffer_chars > 0 {
            *string_buffer = 0;
        }
    };
    let (Some(ctx), Some(name)) = (mod_ctx(mod_ptr), pcwstr_to_string(value_name)) else {
        clear_buf();
        return 0;
    };
    let Some(val) = writable_read_string(ctx.reg_root(), &ctx.local_storage_subkey(), &name) else {
        clear_buf();
        return 0;
    };
    let wide: Vec<u16> = val.encode_utf16().collect();
    if string_buffer.is_null() || wide.len() + 1 > buffer_chars {
        clear_buf();
        return 0;
    }
    copy_nonoverlapping(wide.as_ptr(), string_buffer, wide.len());
    *string_buffer.add(wide.len()) = 0;
    wide.len()
}

pub unsafe fn set_string_value(mod_ptr: *mut c_void, value_name: PCWSTR, value: PCWSTR) -> BOOL {
    let (Some(ctx), Some(name), Some(val)) = (
        mod_ctx(mod_ptr),
        pcwstr_to_string(value_name),
        pcwstr_to_string(value),
    ) else {
        return FALSE;
    };
    if writable_write_string(ctx.reg_root(), &ctx.local_storage_subkey(), &name, &val) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn get_binary_value(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    buffer: *mut c_void,
    buffer_size: usize,
) -> usize {
    let (Some(ctx), Some(name)) = (mod_ctx(mod_ptr), pcwstr_to_string(value_name)) else {
        return 0;
    };
    let Some(data) = writable_read_binary(ctx.reg_root(), &ctx.local_storage_subkey(), &name) else {
        return 0;
    };
    if buffer.is_null() || data.len() > buffer_size {
        return 0;
    }
    if !data.is_empty() {
        copy_nonoverlapping(data.as_ptr(), buffer as *mut u8, data.len());
    }
    data.len()
}

pub unsafe fn set_binary_value(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    buffer: *const c_void,
    buffer_size: usize,
) -> BOOL {
    let (Some(ctx), Some(name)) = (mod_ctx(mod_ptr), pcwstr_to_string(value_name)) else {
        return FALSE;
    };
    let slice = if buffer_size == 0 || buffer.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(buffer as *const u8, buffer_size)
    };
    if writable_write_binary(ctx.reg_root(), &ctx.local_storage_subkey(), &name, slice) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn delete_value(mod_ptr: *mut c_void, value_name: PCWSTR) -> BOOL {
    let (Some(ctx), Some(name)) = (mod_ctx(mod_ptr), pcwstr_to_string(value_name)) else {
        return FALSE;
    };
    if writable_delete_value(ctx.reg_root(), &ctx.local_storage_subkey(), &name) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn get_mod_storage_path(
    mod_ptr: *mut c_void,
    path_buffer: PWSTR,
    buffer_chars: usize,
) -> usize {
    let clear_buf = || {
        if !path_buffer.is_null() && buffer_chars > 0 {
            *path_buffer = 0;
        }
    };
    let Some(ctx) = mod_ctx(mod_ptr) else {
        clear_buf();
        return 0;
    };
    let dir = ctx.storage_dir();
    let _ = fs::create_dir_all(&dir);
    let path_str = dir.to_string_lossy();
    let wide: Vec<u16> = path_str.encode_utf16().collect();
    if path_buffer.is_null() || wide.len() + 1 > buffer_chars {
        clear_buf();
        return 0;
    }
    copy_nonoverlapping(wide.as_ptr(), path_buffer, wide.len());
    *path_buffer.add(wide.len()) = 0;
    wide.len()
}

pub unsafe fn get_int_setting(mod_ptr: *mut c_void, value_name: PCWSTR, args: VaList) -> i32 {
    let Some(ctx) = mod_ctx(mod_ptr) else {
        return 0;
    };
    let key_name = format_wide_va(value_name, args);
    if key_name.is_empty() {
        return 0;
    }
    reg_read_dword(ctx.reg_root().hkey(), &ctx.settings_subkey(), &key_name)
        .map(|v| v as i32)
        .unwrap_or(0)
}

pub unsafe fn get_string_setting(mod_ptr: *mut c_void, value_name: PCWSTR, args: VaList) -> PCWSTR {
    let Some(ctx) = mod_ctx(mod_ptr) else {
        return EMPTY_WSTR.as_ptr();
    };
    let key_name = format_wide_va(value_name, args);
    if key_name.is_empty() {
        return EMPTY_WSTR.as_ptr();
    }
    match reg_read_string(ctx.reg_root().hkey(), &ctx.settings_subkey(), &key_name) {
        Some(s) => alloc_wide_setting(&s),
        None => EMPTY_WSTR.as_ptr(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_va_list_formatting_and_registry_storage() {
        let unique = format!(
            r"HKCU\SOFTWARE\WindhawkRustUnitTest_{}\Engine",
            unsafe { GetCurrentProcessId() }
        );
        let temp_dir = env::temp_dir().join(format!(
            "wh_engine_test_{}",
            unsafe { GetCurrentProcessId() }
        ));
        let cfg = EngineConfig {
            reg_root: RegRoot::parse(&unique),
            app_data_path: temp_dir.clone(),
            dll_dir: None,
        };
        let ctx = Box::new(ModContext::new("unit-test-mod".to_string(), cfg));
        let ctx_ptr = Box::into_raw(ctx) as *mut c_void;

        unsafe {
            // Seed settings under HKCU\...\Mods\unit-test-mod\Settings
            let c = mod_ctx(ctx_ptr).unwrap();
            reg_write_dword(c.reg_root().hkey(), &c.settings_subkey(), "Items[3].Count", 42)
                .unwrap();
            reg_write_string(
                c.reg_root().hkey(),
                &c.settings_subkey(),
                "Items[3].Label",
                "hello-windhawk",
            )
            .unwrap();

            // Test va_list formatting for GetIntSetting & GetStringSetting!
            let fmt_int = to_wide_null("Items[%d].Count");
            let mut va_int: [u64; 2] = [3, 0];
            assert_eq!(
                get_int_setting(ctx_ptr, fmt_int.as_ptr(), va_int.as_mut_ptr() as VaList),
                42
            );

            let fmt_str = to_wide_null("Items[%d].Label");
            let mut va_str: [u64; 2] = [3, 0];
            let s_ptr =
                get_string_setting(ctx_ptr, fmt_str.as_ptr(), va_str.as_mut_ptr() as VaList);
            assert_eq!(pcwstr_to_string(s_ptr).as_deref(), Some("hello-windhawk"));
            free_wide_setting(s_ptr);

            // Missing setting returns empty string
            let missing_w = to_wide_null("DoesNotExist");
            let empty_ptr = get_string_setting(ctx_ptr, missing_w.as_ptr(), null_mut());
            assert_eq!(pcwstr_to_string(empty_ptr).as_deref(), Some(""));
            free_wide_setting(empty_ptr);

            // Local storage round-trip: int, string, binary, delete
            let k_int = to_wide_null("myInt");
            assert_eq!(set_int_value(ctx_ptr, k_int.as_ptr(), 9876), TRUE);
            assert_eq!(get_int_value(ctx_ptr, k_int.as_ptr(), -1), 9876);
            assert_eq!(delete_value(ctx_ptr, k_int.as_ptr()), TRUE);
            assert_eq!(get_int_value(ctx_ptr, k_int.as_ptr(), -1), -1);

            let k_str = to_wide_null("myStr");
            let v_str = to_wide_null("RustEngine");
            assert_eq!(set_string_value(ctx_ptr, k_str.as_ptr(), v_str.as_ptr()), TRUE);
            let mut out_w = vec![0u16; 64];
            let n = get_string_value(ctx_ptr, k_str.as_ptr(), out_w.as_mut_ptr(), out_w.len());
            assert_eq!(n, "RustEngine".len());
            assert_eq!(
                String::from_utf16_lossy(&out_w[..n]),
                "RustEngine"
            );

            let k_bin = to_wide_null("myBin");
            let payload: [u8; 5] = [0xDE, 0xAD, 0xBE, 0xEF, 0x42];
            assert_eq!(
                set_binary_value(
                    ctx_ptr,
                    k_bin.as_ptr(),
                    payload.as_ptr() as *const c_void,
                    payload.len()
                ),
                TRUE
            );
            let mut read_bin = [0u8; 16];
            let bn = get_binary_value(
                ctx_ptr,
                k_bin.as_ptr(),
                read_bin.as_mut_ptr() as *mut c_void,
                read_bin.len(),
            );
            assert_eq!(bn, 5);
            assert_eq!(&read_bin[..5], &payload);

            // Mod storage path
            let mut path_buf = vec![0u16; 512];
            let pn = get_mod_storage_path(ctx_ptr, path_buf.as_mut_ptr(), path_buf.len());
            assert!(pn > 0);
            let dir_str = String::from_utf16_lossy(&path_buf[..pn]);
            assert!(PathBuf::from(&dir_str).exists());

            // Test va_list with %d and %S (narrow ASCII string like __FUNCTION__)
            let func_name = b"TestFunction\0";
            let log_fmt = to_wide_null("[%d:%S]: value=%d");
            let mut va_log: [u64; 3] = [123, func_name.as_ptr() as u64, 77];
            let formatted = format_wide_va(log_fmt.as_ptr(), va_log.as_mut_ptr() as VaList);
            assert_eq!(formatted, "[123:TestFunction]: value=77");

            // Clean up
            let _ = Box::from_raw(ctx_ptr as *mut ModContext);
        }
        let test_root_subkey = to_wide_null(&format!(
            r"SOFTWARE\WindhawkRustUnitTest_{}",
            unsafe { GetCurrentProcessId() }
        ));
        unsafe {
            windows_sys::Win32::System::Registry::RegDeleteTreeW(
                HKEY_CURRENT_USER,
                test_root_subkey.as_ptr(),
            );
        }
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
