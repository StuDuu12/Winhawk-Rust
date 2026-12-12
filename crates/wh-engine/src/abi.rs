//! Exact C ABI definitions matching Windhawk's `windhawk_api.h` and `windhawk_api_internal.h`.
//! All structs use `#[repr(C)]` and match x86-64 Windows layout byte-for-byte.

#![allow(non_camel_case_types, non_snake_case)]

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{BOOL, HANDLE, HMODULE};

pub type PCWSTR = *const u16;
pub type PWSTR = *mut u16;
pub type VaList = *mut c_void;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_FIND_SYMBOL_OPTIONS {
    pub options_size: usize,
    pub symbol_server: PCWSTR,
    pub no_undecorated_symbols: BOOL,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_FIND_SYMBOL {
    pub address: *mut c_void,
    pub symbol: PCWSTR,
    pub symbol_decorated: PCWSTR,
}

/// Legacy pre-v1.0 `WH_FIND_SYMBOL` (only `address` and `symbol`).
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_FIND_SYMBOL_V1 {
    pub address: *mut c_void,
    pub symbol: PCWSTR,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_SYMBOL_STRING {
    /// Pointer to UTF-16 code units. NOT guaranteed to be null-terminated! Always use `length`.
    pub string: PCWSTR,
    pub length: usize,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_SYMBOL_HOOK {
    pub symbols: *const WH_SYMBOL_STRING,
    pub symbols_count: usize,
    pub p_original_function: *mut *mut c_void,
    pub hook_function: *mut c_void,
    pub optional: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_HOOK_SYMBOLS_OPTIONS {
    pub options_size: usize,
    pub symbol_server: PCWSTR,
    pub no_undecorated_symbols: BOOL,
    pub online_cache_url: PCWSTR,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_DISASM_RESULT {
    pub length: usize,
    pub text: [u8; 96],
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_GET_URL_CONTENT_OPTIONS {
    pub options_size: usize,
    pub target_file_path: PCWSTR,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct WH_URL_CONTENT {
    pub data: *const u8,
    pub length: usize,
    pub status_code: i32,
}

/// Helper: convert a null-terminated UTF-16 `PCWSTR` into a Rust `String`.
/// Returns `None` if `ptr` is null.
pub unsafe fn pcwstr_to_string(ptr: PCWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    Some(String::from_utf16_lossy(slice))
}

/// Helper: encode a Rust `&str` as a null-terminated UTF-16 `Vec<u16>`.
pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Helper: read a `WH_SYMBOL_STRING` safely using its explicit `length` (not null-terminated).
pub unsafe fn symbol_string_to_string(sym: &WH_SYMBOL_STRING) -> Option<String> {
    if sym.string.is_null() || sym.length == 0 {
        return None;
    }
    let slice = std::slice::from_raw_parts(sym.string, sym.length);
    Some(String::from_utf16_lossy(slice))
}

// Re-export Win32 handle types for convenience
pub type WhHandle = HANDLE;
pub type WhModule = HMODULE;

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn test_abi_struct_sizes_x64() {
        assert_eq!(size_of::<WH_FIND_SYMBOL_OPTIONS>(), 24);
        assert_eq!(size_of::<WH_FIND_SYMBOL>(), 24);
        assert_eq!(size_of::<WH_FIND_SYMBOL_V1>(), 16);
        assert_eq!(size_of::<WH_SYMBOL_STRING>(), 16);
        assert_eq!(size_of::<WH_SYMBOL_HOOK>(), 40);
        assert_eq!(size_of::<WH_HOOK_SYMBOLS_OPTIONS>(), 32);
        assert_eq!(size_of::<WH_DISASM_RESULT>(), 104);
        assert_eq!(size_of::<WH_GET_URL_CONTENT_OPTIONS>(), 16);
        assert_eq!(size_of::<WH_URL_CONTENT>(), 24);
    }
}
