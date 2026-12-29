//! End-to-end integration tests for `wh-engine` (`windhawk.dll` + `windhawk.lib`).
//!
//! 1. Verifies WinHTTP + Windhawk online symbol cache fetch + real PDB download/parse.
//! 2. Compiles a real C++ Windhawk mod (`#include <windhawk_api.h>`, `#include <windhawk_utils.h>`)
//!    against our generated `windhawk.lib`, loads our real `windhawk.dll`, and verifies full
//!    end-to-end lifecycle: `DllMain` -> worker -> `InternalWhModPtr` -> `Wh_ModInit` ->
//!    `Wh_SetFunctionHook` + auto `Wh_ApplyHookOperations` -> `Wh_ModAfterInit` ->
//!    live `Wh_ModSettingsChanged` -> clean `Wh_ModBeforeUninit` + unhook rollback + `Wh_ModUninit`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::thread;
use std::time::Duration;
use windhawk::abi::{pcwstr_to_string, to_wide_null};
use windhawk::config::{EngineConfig, RegRoot};
use windhawk::http;
use windhawk::storage::{reg_read_dword, reg_read_string, reg_write_dword, reg_write_string};
use windhawk::symbols::{
    inspect_pe_module, parse_pdb_file, parse_symbol_cache_str, resolve_or_download_pdb,
};
use windows_sys::Win32::Foundation::{FreeLibrary, BOOL};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

/// Exported target function inside this test executable that the compiled C++ mod will hook!
#[no_mangle]
#[inline(never)]
pub extern "C" fn WhTestTargetAdd(a: i32, b: i32) -> i32 {
    // Enough prologue instructions for clean x64 hooking + volatile op so compiler won't fold
    let x = unsafe { std::ptr::read_volatile(&a) };
    let y = unsafe { std::ptr::read_volatile(&b) };
    x.wrapping_add(y)
}

fn find_clang_plus_plus() -> Option<PathBuf> {
    let candidates = [
        r"C:\ProgramData\WindhawkRust\Compiler\bin\clang++.exe",
        "clang++.exe",
        r"C:\Program Files\Windhawk\Compiler\bin\clang++.exe",
    ];
    for c in &candidates {
        if Command::new(c)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Some(PathBuf::from(c));
        }
    }
    None
}

fn find_windhawk_include_dir() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(r"C:\ProgramData\WindhawkRust\Include"),
        PathBuf::from(r"C:\Program Files\Windhawk\Compiler\include"),
    ];
    candidates
        .into_iter()
        .find(|p| p.join("windhawk_api.h").is_file())
}

fn target_debug_dir() -> PathBuf {
    let exe = env::current_exe().expect("current_exe");
    // Handles both `target/debug/deps/<bin>` and Cargo's `target/debug/build/<pkg>/<hash>/out/<bin>`
    let mut cur: &Path = &exe;
    while let Some(parent) = cur.parent() {
        let name = cur.file_name().and_then(|n| n.to_str());
        if matches!(name, Some("deps") | Some("build")) {
            return parent.to_path_buf();
        }
        cur = parent;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target")
        .join("debug")
}

#[test]
fn test_winhttp_online_symbol_cache_and_pdb_parse() {
    // 1. Live WinHTTP fetch of a verified Windhawk online symbol cache entry
    let url = "https://ramensoftware.github.io/windhawk-mod-symbol-cache/taskbar-dock-animation/pdb_24534974E00E46A58F69F60D0CEB9BD91.txt";
    let resp = http::http_get(url, 15_000).expect("WinHTTP fetch of online symbol cache");
    assert_eq!(resp.status_code, 200);
    let body = std::str::from_utf8(&resp.body).expect("UTF-8 cache body");
    let (mod_name, map) = parse_symbol_cache_str(body.trim()).expect("parse online cache");
    assert_eq!(mod_name, "taskbar.view.dll");
    assert!(
        !map.is_empty(),
        "online symbol cache should have at least 1 symbol"
    );

    // 2. Test InternalWh_GetUrlContent + InternalWh_FreeUrlContent C ABI wrapper
    let url_w = to_wide_null(url);
    unsafe {
        let content = windhawk::InternalWh_GetUrlContent(null_mut(), url_w.as_ptr(), std::ptr::null());
        assert!(!content.is_null());
        assert_eq!((*content).status_code, 200);
        assert!((*content).length > 32);
        assert!(!(*content).data.is_null());
        windhawk::InternalWh_FreeUrlContent(null_mut(), content);
    }

    // 3. Test real kernel32.pdb resolution + pure-Rust PDB parse & demangle
    let k32_w = to_wide_null("kernel32.dll");
    let hmod = unsafe { GetModuleHandleW(k32_w.as_ptr()) };
    let pe = unsafe { inspect_pe_module(hmod) }.expect("inspect kernel32.dll");
    let temp_dir = env::temp_dir().join(format!(
        "wh_engine_pdb_test_{}",
        unsafe { GetCurrentProcessId() }
    ));
    let cfg = EngineConfig {
        reg_root: RegRoot::parse(r"HKCU\SOFTWARE\WindhawkRustPdbTest\Engine"),
        app_data_path: temp_dir.clone(),
        dll_dir: None,
    };
    if let Some(pdb_path) = resolve_or_download_pdb(&pe, &cfg, None) {
        let syms = parse_pdb_file(&pdb_path, false, false).expect("parse real kernel32.pdb");
        assert!(
            syms.len() > 100,
            "expected >100 symbols in kernel32.pdb, got {}",
            syms.len()
        );
    }
    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_compile_and_run_real_cpp_mod_against_windhawk_dll() {
    let Some(clangpp) = find_clang_plus_plus() else {
        panic!("clang++.exe not found for C++ mod E2E test");
    };
    let Some(include_dir) = find_windhawk_include_dir() else {
        panic!("windhawk_api.h include dir not found for C++ mod E2E test");
    };

    let target_dir = target_debug_dir();
    let dll_path = target_dir.join("windhawk.dll");
    let lib_path = target_dir.join("windhawk.lib");
    assert!(
        dll_path.is_file(),
        "Expected built windhawk.dll at {}",
        dll_path.display()
    );
    assert!(
        lib_path.is_file(),
        "Expected generated windhawk.lib at {}",
        lib_path.display()
    );

    // The app reads this tag from the file to detect outdated engines.
    let version_tag = concat!("WINDHAWK_RUST_ENGINE_VERSION=", env!("CARGO_PKG_VERSION"), ";");
    assert!(
        fs::read(&dll_path)
            .unwrap()
            .windows(version_tag.len())
            .any(|w| w == version_tag.as_bytes()),
        "version tag missing from windhawk.dll"
    );

    let pid = unsafe { GetCurrentProcessId() };
    let temp_root = env::temp_dir().join(format!("wh_engine_e2e_{}", pid));
    let mods_dir = temp_root.join("Mods").join("64");
    fs::create_dir_all(&mods_dir).unwrap();
    let mod_dll_name = "e2e_test_mod_1.0_000001.dll";
    let mod_dll_path = mods_dir.join(mod_dll_name);
    let mod_cpp_path = temp_root.join("e2e_test_mod.wh.cpp");

    let cpp_source = r#"
#include <windows.h>
#include <windhawk_utils.h>
#include <cstdlib>

using AddFn = int (*)(int, int);
AddFn g_origAdd = nullptr;
int g_bonus = 0;

int HookedAdd(int a, int b) {
    return g_origAdd(a, b) + g_bonus;
}

void LoadBonusSetting() {
    g_bonus = Wh_GetIntSetting(L"Bonus[%d]", 0);
    auto label = WindhawkUtils::StringSetting::make(L"Label[%d]", 0);
    Wh_SetStringValue(L"LastLabel", label.get());
}

BOOL Wh_ModInit() {
    Wh_Log(L"E2E C++ mod init starting");
    LoadBonusSetting();

    WCHAR addrBuf[64] = {};
    if (GetEnvironmentVariableW(L"WH_E2E_TARGET_ADDR", addrBuf, 64) == 0) {
        Wh_SetIntValue(L"ErrorCode", 1);
        return FALSE;
    }
    void* target = reinterpret_cast<void*>(wcstoull(addrBuf, nullptr, 16));
    if (!target) {
        Wh_SetIntValue(L"ErrorCode", 11);
        return FALSE;
    }

    WH_DISASM_RESULT disasm{};
    if (!Wh_Disasm(target, &disasm) || disasm.length == 0) {
        Wh_SetIntValue(L"ErrorCode", 2);
        return FALSE;
    }
    Wh_SetIntValue(L"DisasmLen", static_cast<int>(disasm.length));

    // Also test WindhawkUtils::HookSymbols address lookup on kernel32.dll!
    using GetPidFn = DWORD(WINAPI*)();
    GetPidFn pGetPid = nullptr;
    WindhawkUtils::SYMBOL_HOOK k32Hooks[] = {
        { { L"GetCurrentProcessId" }, &pGetPid, nullptr, false }
    };
    WH_HOOK_SYMBOLS_OPTIONS symOpts{};
    symOpts.optionsSize = sizeof(symOpts);
    symOpts.noUndecoratedSymbols = TRUE;
    symOpts.onlineCacheUrl = L"";
    if (!WindhawkUtils::HookSymbols(GetModuleHandleW(L"kernel32.dll"), k32Hooks, 1, &symOpts) || !pGetPid) {
        Wh_SetIntValue(L"ErrorCode", 4);
        return FALSE;
    }
    Wh_SetIntValue(L"ResolvedPid", static_cast<int>(pGetPid()));

    if (!WindhawkUtils::SetFunctionHook(
            reinterpret_cast<AddFn>(target), HookedAdd, &g_origAdd)) {
        Wh_SetIntValue(L"ErrorCode", 3);
        return FALSE;
    }

    Wh_SetIntValue(L"InitDone", 1);
    return TRUE;
}

void Wh_ModAfterInit() {
    Wh_SetIntValue(L"AfterInitDone", 1);
}

void Wh_ModSettingsChanged() {
    LoadBonusSetting();
    Wh_SetIntValue(L"SettingsChangedCount", Wh_GetIntValue(L"SettingsChangedCount", 0) + 1);
}

void Wh_ModBeforeUninit() {
    Wh_SetIntValue(L"BeforeUninitDone", 1);
}

void Wh_ModUninit() {
    Wh_SetIntValue(L"UninitDone", 1);
}
"#;
    fs::write(&mod_cpp_path, cpp_source).unwrap();

    // Second mod using the `BOOL Wh_ModSettingsChanged(BOOL* bReload)` signature.
    let reload_dll_name = "e2e_reload_mod_1.0_000001.dll";
    let reload_dll_path = mods_dir.join(reload_dll_name);
    let reload_cpp_path = temp_root.join("e2e_reload_mod.wh.cpp");
    let reload_source = r#"
#include <windows.h>

BOOL Wh_ModInit() {
    Wh_SetIntValue(L"InitCount", Wh_GetIntValue(L"InitCount", 0) + 1);
    return TRUE;
}

BOOL Wh_ModSettingsChanged(BOOL* bReload) {
    *bReload = Wh_GetIntSetting(L"NeedsReload");
    Wh_SetIntValue(L"SettingsChangedCount", Wh_GetIntValue(L"SettingsChangedCount", 0) + 1);
    return !Wh_GetIntSetting(L"Refuse");
}

void Wh_ModUninit() {
    Wh_SetIntValue(L"UninitCount", Wh_GetIntValue(L"UninitCount", 0) + 1);
}
"#;
    fs::write(&reload_cpp_path, reload_source).unwrap();

    // Compile real C++ mod DLLs against OUR pure-Rust `windhawk.lib`!
    for (mod_cpp_path, mod_dll_path) in [
        (&mod_cpp_path, &mod_dll_path),
        (&reload_cpp_path, &reload_dll_path),
    ] {
        let compile_out = Command::new(&clangpp)
            .args([
                "-std=c++23",
                "-O2",
                "-shared",
                "-DUNICODE",
                "-D_UNICODE",
                "-DWINVER=0x0A00",
                "-D_WIN32_WINNT=0x0A00",
                "-D__USE_MINGW_ANSI_STDIO=0",
                "-DWH_MOD",
                r#"-DWH_MOD_ID=L"e2e-test-mod""#,
                r#"-DWH_MOD_VERSION=L"1.0""#,
                "-static-libstdc++",
                "-static-libgcc",
                "-target",
                "x86_64-w64-mingw32",
                "-Wl,--export-all-symbols",
            ])
            .arg("-idirafter")
            .arg(&include_dir)
            .arg(mod_cpp_path)
            .arg("-include")
            .arg("windhawk_api.h")
            .arg(&lib_path)
            .arg("-o")
            .arg(mod_dll_path)
            .output()
            .expect("run clang++ to compile test mod");

        assert!(
            compile_out.status.success(),
            "clang++ failed compiling C++ test mod:\nSTDOUT:\n{}\nSTDERR:\n{}",
            String::from_utf8_lossy(&compile_out.stdout),
            String::from_utf8_lossy(&compile_out.stderr)
        );
        assert!(mod_dll_path.is_file());
    }

    // Configure isolated HKCU registry tree for this E2E test
    let reg_base = format!(r"SOFTWARE\WindhawkRustE2E_{}", pid);
    let reg_engine_spec = format!(r"HKCU\{}\Engine", reg_base);
    let reg_root = RegRoot::parse(&reg_engine_spec);
    let exe_name = env::current_exe()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();

    let mod_sub = reg_root.child(r"Mods\e2e-test-mod");
    let mod_settings_sub = reg_root.child(r"Mods\e2e-test-mod\Settings");
    let mod_storage_sub = reg_root.child(r"ModsWritable\e2e-test-mod\LocalStorage");

    reg_write_string(reg_root.hkey(), &mod_sub, "LibraryFileName", mod_dll_name).unwrap();
    reg_write_dword(reg_root.hkey(), &mod_sub, "Disabled", 0).unwrap();
    reg_write_string(reg_root.hkey(), &mod_sub, "Include", &exe_name).unwrap();
    reg_write_string(reg_root.hkey(), &mod_sub, "Exclude", "").unwrap();
    reg_write_dword(reg_root.hkey(), &mod_sub, "SettingsChangeTime", 1).unwrap();
    reg_write_dword(reg_root.hkey(), &mod_sub, "LoggingEnabled", 1).unwrap();
    reg_write_dword(reg_root.hkey(), &mod_settings_sub, "Bonus[0]", 100).unwrap();
    reg_write_string(reg_root.hkey(), &mod_settings_sub, "Label[0]", "alpha").unwrap();

    let reload_sub = reg_root.child(r"Mods\e2e-reload-mod");
    let reload_settings_sub = reg_root.child(r"Mods\e2e-reload-mod\Settings");
    let reload_storage_sub = reg_root.child(r"ModsWritable\e2e-reload-mod\LocalStorage");
    reg_write_string(reg_root.hkey(), &reload_sub, "LibraryFileName", reload_dll_name).unwrap();
    reg_write_dword(reg_root.hkey(), &reload_sub, "Disabled", 0).unwrap();
    reg_write_string(reg_root.hkey(), &reload_sub, "Include", &exe_name).unwrap();
    reg_write_dword(reg_root.hkey(), &reload_sub, "SettingsChangeTime", 1).unwrap();
    reg_write_dword(reg_root.hkey(), &reload_settings_sub, "NeedsReload", 0).unwrap();
    reg_write_dword(reg_root.hkey(), &reload_settings_sub, "Refuse", 0).unwrap();

    // Point windhawk.dll at our isolated HKCU registry + temp AppData + target function address
    env::set_var("WINDHAWK_RUST_REG_KEY", &reg_engine_spec);
    env::set_var("WINDHAWK_RUST_APPDATA_PATH", &temp_root);
    env::set_var(
        "WH_E2E_TARGET_ADDR",
        format!("{:x}", WhTestTargetAdd as *const () as usize),
    );

    // Baseline before loading windhawk.dll
    assert_eq!(WhTestTargetAdd(5, 7), 12);

    unsafe {
        let dll_w = to_wide_null(&dll_path.to_string_lossy());
        let h_engine = LoadLibraryW(dll_w.as_ptr());
        assert!(!h_engine.is_null(), "LoadLibraryW(windhawk.dll) failed");

        // Wait up to 25 seconds for DllMain worker thread to load, resolve symbols & hook our C++ mod
        let mut loaded = false;
        for _ in 0..250 {
            if reg_read_dword(reg_root.hkey(), &mod_storage_sub, "AfterInitDone") == Some(1) {
                loaded = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(loaded, "C++ mod did not finish Wh_ModAfterInit in time");

        // Verify C++ mod hooked WhTestTargetAdd (+100 bonus), HookSymbols resolved GetCurrentProcessId, and disasm/settings worked!
        assert_eq!(WhTestTargetAdd(5, 7), 112);
        assert_eq!(
            reg_read_dword(reg_root.hkey(), &mod_storage_sub, "ResolvedPid"),
            Some(pid)
        );
        assert!(reg_read_dword(reg_root.hkey(), &mod_storage_sub, "DisasmLen").unwrap_or(0) > 0);
        assert_eq!(
            reg_read_string(reg_root.hkey(), &mod_storage_sub, "LastLabel").as_deref(),
            Some("alpha")
        );

        // Verify live settings reload (bump Bonus[0] -> 500, Label[0] -> "beta", SettingsChangeTime -> 2)
        reg_write_dword(reg_root.hkey(), &mod_settings_sub, "Bonus[0]", 500).unwrap();
        reg_write_string(reg_root.hkey(), &mod_settings_sub, "Label[0]", "beta").unwrap();
        reg_write_dword(reg_root.hkey(), &mod_sub, "SettingsChangeTime", 2).unwrap();

        let mut reloaded = false;
        for _ in 0..30 {
            if reg_read_dword(reg_root.hkey(), &mod_storage_sub, "SettingsChangedCount") == Some(1)
            {
                reloaded = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(reloaded, "Wh_ModSettingsChanged did not fire on SettingsChangeTime bump");
        assert_eq!(WhTestTargetAdd(5, 7), 512);
        assert_eq!(
            reg_read_string(reg_root.hkey(), &mod_storage_sub, "LastLabel").as_deref(),
            Some("beta")
        );

        // `BOOL Wh_ModSettingsChanged(BOOL* bReload)`: notified, reloaded on demand, unloaded on FALSE.
        let reload_counts = || {
            ["SettingsChangedCount", "InitCount", "UninitCount"].map(|name| {
                reg_read_dword(reg_root.hkey(), &reload_storage_sub, name).unwrap_or(0)
            })
        };
        let wait_for_counts = |expected: [u32; 3], what: &str| {
            for _ in 0..30 {
                if reload_counts() == expected {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            assert_eq!(reload_counts(), expected, "{what}");
        };
        wait_for_counts([0, 1, 0], "initial load");
        reg_write_dword(reg_root.hkey(), &reload_sub, "SettingsChangeTime", 2).unwrap();
        wait_for_counts([1, 1, 0], "callback without reload must keep the mod loaded");
        reg_write_dword(reg_root.hkey(), &reload_settings_sub, "NeedsReload", 1).unwrap();
        reg_write_dword(reg_root.hkey(), &reload_sub, "SettingsChangeTime", 3).unwrap();
        wait_for_counts([2, 2, 1], "bReload=TRUE must unload and load the mod again");
        reg_write_dword(reg_root.hkey(), &reload_settings_sub, "Refuse", 1).unwrap();
        reg_write_dword(reg_root.hkey(), &reload_sub, "SettingsChangeTime", 4).unwrap();
        wait_for_counts([3, 2, 2], "returning FALSE must unload the mod");
        // Unrelated registry changes must not bring it back; new settings must.
        reg_write_dword(reg_root.hkey(), &reload_settings_sub, "Refuse", 0).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert_eq!(reload_counts(), [3, 2, 2], "refused mod must stay unloaded");
        reg_write_dword(reg_root.hkey(), &reload_sub, "SettingsChangeTime", 5).unwrap();
        wait_for_counts([3, 3, 2], "changed settings must load the refused mod again");

        // Clean shutdown via exported WhEngine_Shutdown -> must call BeforeUninit, restore bytes, call Uninit!
        let shutdown_sym = GetProcAddress(h_engine, b"WhEngine_Shutdown\0".as_ptr())
            .expect("WhEngine_Shutdown export");
        let shutdown_fn: extern "C" fn() -> BOOL = std::mem::transmute(shutdown_sym);
        shutdown_fn();
        thread::sleep(Duration::from_millis(200));

        assert_eq!(
            reg_read_dword(reg_root.hkey(), &mod_storage_sub, "BeforeUninitDone"),
            Some(1)
        );
        assert_eq!(
            reg_read_dword(reg_root.hkey(), &mod_storage_sub, "UninitDone"),
            Some(1)
        );
        // Original function bytes MUST be restored cleanly!
        assert_eq!(WhTestTargetAdd(5, 7), 12);

        FreeLibrary(h_engine);

        // Cleanup test registry key & temp directory
        let reg_base_w = to_wide_null(&reg_base);
        RegDeleteTreeW(HKEY_CURRENT_USER, reg_base_w.as_ptr());
    }

    // Verify engine.log was written!
    let log_file = temp_root.join("engine.log");
    assert!(log_file.is_file(), "expected engine.log to exist");
    let log_text = fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log_text.contains("E2E C++ mod init starting"),
        "expected Wh_Log output in engine.log, got:\n{}",
        log_text
    );

    let _ = pcwstr_to_string; // keep import clean if unused
    let _ = fs::remove_dir_all(&temp_root);
}
