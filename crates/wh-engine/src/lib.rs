//! Pure-Rust Windhawk Engine DLL (`windhawk.dll`)
//!
//! Exports all 23 active `InternalWh_*` C ABI functions (plus 4 legacy symbol enumeration aliases)
//! matching Windhawk's `windhawk_api.h` + `windhawk_api_internal.h` binary ABI on Windows x64.

#![allow(non_snake_case)]

pub mod abi;
pub mod config;
pub mod disasm;
pub mod hooking;
pub mod http;
pub mod mod_loader;
pub mod storage;
pub mod symbols;

use abi::{
    VaList, WH_DISASM_RESULT, WH_FIND_SYMBOL, WH_FIND_SYMBOL_OPTIONS, WH_FIND_SYMBOL_V1,
    WH_GET_URL_CONTENT_OPTIONS, WH_HOOK_SYMBOLS_OPTIONS, WH_SYMBOL_HOOK, WH_URL_CONTENT, PCWSTR,
    PWSTR,
};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{BOOL, HANDLE, HMODULE, TRUE};
#[cfg(not(test))]
use windows_sys::Win32::Foundation::HINSTANCE;
#[cfg(not(test))]
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
#[cfg(not(test))]
use windows_sys::Win32::System::Threading::CreateThread;

// ============================================================================
// Minimal, loader-lock-safe DllMain (NEVER run heavy work or LoadLibrary here!)
// ============================================================================

#[cfg(not(test))]
unsafe extern "system" fn engine_bootstrap_thread(param: *mut c_void) -> u32 {
    let hinst = param as HMODULE;
    let should_self_eject = mod_loader::run_engine_worker_blocking();
    if should_self_eject && !hinst.is_null() {
        // All Rust locals and mod DLLs are already dropped & unloaded;
        // cleanly unmap windhawk.dll from the host process so subsequent restarts
        // can inject fresh DLL builds and re-run DllMain(DLL_PROCESS_ATTACH).
        windows_sys::Win32::System::LibraryLoader::FreeLibraryAndExitThread(hinst, 0);
    }
    0
}

#[cfg(not(test))]
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst_dll: HINSTANCE,
    fdw_reason: u32,
    lpv_reserved: *mut c_void,
) -> BOOL {
    match fdw_reason {
        DLL_PROCESS_ATTACH => {
            // Spawn a lightweight OS thread so ALL initialization, registry reads,
            // and mod LoadLibrary calls happen strictly OUTSIDE the OS loader lock!
            let h = CreateThread(
                null_mut(),
                0,
                Some(engine_bootstrap_thread),
                hinst_dll as *mut c_void,
                0,
                null_mut(),
            );
            if !h.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(h);
            }
            TRUE
        }
        DLL_PROCESS_DETACH => {
            // Only signal shutdown on explicit FreeLibrary (lpv_reserved == NULL).
            // Never join threads or call FreeLibrary under the OS loader lock!
            if lpv_reserved.is_null() {
                mod_loader::signal_shutdown_nonblocking();
            }
            TRUE
        }
        _ => TRUE,
    }
}

// ============================================================================
// Engine Control Exports (for injector / tests)
// ============================================================================

#[no_mangle]
pub extern "C" fn WhEngine_Init() -> BOOL {
    mod_loader::start_engine_worker();
    TRUE
}

#[no_mangle]
pub extern "C" fn WhEngine_Shutdown() -> BOOL {
    mod_loader::shutdown_engine();
    TRUE
}

// ============================================================================
// Windhawk C ABI Exports (ALL 23 functions from `windhawk_api_internal.h`)
// ============================================================================

#[no_mangle]
pub unsafe extern "C" fn InternalWh_IsLogEnabled(mod_ptr: *mut c_void) -> BOOL {
    storage::is_log_enabled(mod_ptr)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_Log(mod_ptr: *mut c_void, format: PCWSTR, args: VaList) {
    storage::log_message(mod_ptr, format, args);
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetIntValue(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    default_value: i32,
) -> i32 {
    storage::get_int_value(mod_ptr, value_name, default_value)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_SetIntValue(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    value: i32,
) -> BOOL {
    storage::set_int_value(mod_ptr, value_name, value)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetStringValue(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    string_buffer: PWSTR,
    buffer_chars: usize,
) -> usize {
    storage::get_string_value(mod_ptr, value_name, string_buffer, buffer_chars)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_SetStringValue(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    value: PCWSTR,
) -> BOOL {
    storage::set_string_value(mod_ptr, value_name, value)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetBinaryValue(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    buffer: *mut c_void,
    buffer_size: usize,
) -> usize {
    storage::get_binary_value(mod_ptr, value_name, buffer, buffer_size)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_SetBinaryValue(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    buffer: *const c_void,
    buffer_size: usize,
) -> BOOL {
    storage::set_binary_value(mod_ptr, value_name, buffer, buffer_size)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_DeleteValue(mod_ptr: *mut c_void, value_name: PCWSTR) -> BOOL {
    storage::delete_value(mod_ptr, value_name)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetModStoragePath(
    mod_ptr: *mut c_void,
    path_buffer: PWSTR,
    buffer_chars: usize,
) -> usize {
    storage::get_mod_storage_path(mod_ptr, path_buffer, buffer_chars)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetIntSetting(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    args: VaList,
) -> i32 {
    storage::get_int_setting(mod_ptr, value_name, args)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetStringSetting(
    mod_ptr: *mut c_void,
    value_name: PCWSTR,
    args: VaList,
) -> PCWSTR {
    storage::get_string_setting(mod_ptr, value_name, args)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FreeStringSetting(_mod_ptr: *mut c_void, string: PCWSTR) {
    storage::free_wide_setting(string);
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_SetFunctionHook(
    mod_ptr: *mut c_void,
    target_function: *mut c_void,
    hook_function: *mut c_void,
    original_function: *mut *mut c_void,
) -> BOOL {
    hooking::set_function_hook(mod_ptr, target_function, hook_function, original_function)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_RemoveFunctionHook(
    mod_ptr: *mut c_void,
    target_function: *mut c_void,
) -> BOOL {
    hooking::remove_function_hook(mod_ptr, target_function)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_ApplyHookOperations(_mod_ptr: *mut c_void) -> BOOL {
    hooking::apply_hook_operations()
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindFirstSymbol4(
    mod_ptr: *mut c_void,
    h_module: HMODULE,
    options: *const WH_FIND_SYMBOL_OPTIONS,
    find_data: *mut WH_FIND_SYMBOL,
) -> HANDLE {
    symbols::find_first_symbol4(mod_ptr, h_module, options, find_data)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindNextSymbol2(
    _mod_ptr: *mut c_void,
    sym_search: HANDLE,
    find_data: *mut WH_FIND_SYMBOL,
) -> BOOL {
    symbols::find_next_symbol2(sym_search, find_data)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindCloseSymbol(_mod_ptr: *mut c_void, sym_search: HANDLE) {
    symbols::find_close_symbol(sym_search);
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_HookSymbols(
    mod_ptr: *mut c_void,
    module: HMODULE,
    symbol_hooks: *const WH_SYMBOL_HOOK,
    symbol_hooks_count: usize,
    options: *const WH_HOOK_SYMBOLS_OPTIONS,
) -> BOOL {
    symbols::hook_symbols(mod_ptr, module, symbol_hooks, symbol_hooks_count, options)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_Disasm(
    _mod_ptr: *mut c_void,
    address: *mut c_void,
    result: *mut WH_DISASM_RESULT,
) -> BOOL {
    disasm::disasm_one(address, result)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_GetUrlContent(
    _mod_ptr: *mut c_void,
    url: PCWSTR,
    options: *const WH_GET_URL_CONTENT_OPTIONS,
) -> *const WH_URL_CONTENT {
    http::get_url_content(url, options)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FreeUrlContent(
    _mod_ptr: *mut c_void,
    content: *const WH_URL_CONTENT,
) {
    http::free_url_content(content);
}

// ============================================================================
// Legacy Pre-v1.4 Symbol Enumeration Compatibility Exports
// ============================================================================

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindFirstSymbol(
    mod_ptr: *mut c_void,
    h_module: HMODULE,
    symbol_server: PCWSTR,
    find_data: *mut WH_FIND_SYMBOL_V1,
) -> HANDLE {
    if find_data.is_null() {
        return null_mut();
    }
    let opts = WH_FIND_SYMBOL_OPTIONS {
        options_size: std::mem::size_of::<WH_FIND_SYMBOL_OPTIONS>(),
        symbol_server,
        no_undecorated_symbols: 0,
    };
    let mut full = WH_FIND_SYMBOL {
        address: null_mut(),
        symbol: std::ptr::null(),
        symbol_decorated: std::ptr::null(),
    };
    let h = symbols::find_first_symbol4(mod_ptr, h_module, &opts, &mut full);
    if !h.is_null() {
        (*find_data).address = full.address;
        (*find_data).symbol = full.symbol;
    }
    h
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindFirstSymbol2(
    mod_ptr: *mut c_void,
    h_module: HMODULE,
    symbol_server: PCWSTR,
    find_data: *mut WH_FIND_SYMBOL,
) -> HANDLE {
    let opts = WH_FIND_SYMBOL_OPTIONS {
        options_size: std::mem::size_of::<WH_FIND_SYMBOL_OPTIONS>(),
        symbol_server,
        no_undecorated_symbols: 0,
    };
    symbols::find_first_symbol4(mod_ptr, h_module, &opts, find_data)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindFirstSymbol3(
    mod_ptr: *mut c_void,
    h_module: HMODULE,
    symbol_server: PCWSTR,
    find_data: *mut WH_FIND_SYMBOL,
) -> HANDLE {
    InternalWh_FindFirstSymbol2(mod_ptr, h_module, symbol_server, find_data)
}

#[no_mangle]
pub unsafe extern "C" fn InternalWh_FindNextSymbol(
    _mod_ptr: *mut c_void,
    sym_search: HANDLE,
    find_data: *mut WH_FIND_SYMBOL_V1,
) -> BOOL {
    symbols::find_next_symbol_v1(sym_search, find_data)
}
