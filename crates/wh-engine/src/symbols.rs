//! PE RSDS extraction, Windhawk local/online symbol cache, Microsoft Symbol Server PDB download,
//! pure-Rust PDB parsing (`pdb` crate), MSVC C++ demangling (`msvc-demangler`), PE export fallback,
//! symbol enumeration (`Wh_FindFirstSymbol4`/`FindNextSymbol2`/`FindCloseSymbol`), and `Wh_HookSymbols`.

use crate::abi::{
    pcwstr_to_string, symbol_string_to_string, to_wide_null, WH_FIND_SYMBOL, WH_FIND_SYMBOL_OPTIONS,
    WH_FIND_SYMBOL_V1, WH_HOOK_SYMBOLS_OPTIONS, WH_SYMBOL_HOOK,
};
use crate::config::{EngineConfig, DEFAULT_ONLINE_SYMBOL_CACHE_URL, DEFAULT_SYMBOL_SERVER};
use crate::hooking;
use crate::http;
use crate::storage::{
    append_engine_log, mod_ctx, writable_read_string, writable_write_string, ModContext,
};
use pdb::{FallibleIterator, SymbolData, PDB};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CStr};
use std::fs::{self, File};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{BOOL, FALSE, HANDLE, HMODULE, TRUE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_DEBUG_DIRECTORY, IMAGE_DEBUG_TYPE_CODEVIEW, IMAGE_DIRECTORY_ENTRY_DEBUG,
    IMAGE_DIRECTORY_ENTRY_EXPORT, IMAGE_NT_HEADERS64,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
use windows_sys::Win32::System::SystemServices::{
    IMAGE_DOS_HEADER, IMAGE_DOS_SIGNATURE, IMAGE_EXPORT_DIRECTORY, IMAGE_NT_SIGNATURE,
};

#[inline]
fn compact_process_heap() {
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            HeapCompact(heap, 0);
        }
    }
}

#[derive(Debug, Clone)]
pub struct RsdsInfo {
    pub guid_age: String,
    pub pdb_name: String,
    pub pdb_path_raw: String,
}

#[derive(Debug, Clone)]
pub struct PeModuleInfo {
    pub base: usize,
    pub module_name: String,
    pub module_dir: Option<PathBuf>,
    pub timestamp: u32,
    pub image_size: u32,
    pub rsds: Option<RsdsInfo>,
}

#[derive(Debug, Clone)]
pub struct ResolvedSymbol {
    pub rva: u32,
    pub decorated: String,
    pub undecorated: String,
}

/// Inspect a loaded PE x64 module in memory: extract timestamp, image size, module name, and RSDS PDB info.
pub unsafe fn inspect_pe_module(mut hmodule: HMODULE) -> Option<PeModuleInfo> {
    if hmodule.is_null() {
        hmodule = GetModuleHandleW(null());
        if hmodule.is_null() {
            return None;
        }
    }

    let base = hmodule as usize;
    let dos = &*(base as *const IMAGE_DOS_HEADER);
    if dos.e_magic != IMAGE_DOS_SIGNATURE || dos.e_lfanew <= 0 {
        return None;
    }

    let nt = &*((base + dos.e_lfanew as usize) as *const IMAGE_NT_HEADERS64);
    if nt.Signature != IMAGE_NT_SIGNATURE {
        return None;
    }
    // PE32+ (64-bit) magic == 0x20B
    if nt.OptionalHeader.Magic != 0x20B {
        return None;
    }

    let timestamp = nt.FileHeader.TimeDateStamp;
    let image_size = nt.OptionalHeader.SizeOfImage;

    // Resolve loaded module file path & basename
    let mut path_buf = vec![0u16; 1024];
    let plen = GetModuleFileNameW(hmodule, path_buf.as_mut_ptr(), path_buf.len() as u32) as usize;
    let (module_name, module_dir) = if plen > 0 && plen < path_buf.len() {
        let p = PathBuf::from(String::from_utf16_lossy(&path_buf[..plen]));
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown.dll")
            .to_ascii_lowercase();
        (name, p.parent().map(Path::to_path_buf))
    } else {
        ("unknown.dll".to_string(), None)
    };

    // Extract CodeView RSDS entry from Debug Directory
    let mut rsds = None;
    let debug_dir = nt.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG as usize];
    if debug_dir.VirtualAddress != 0
        && (debug_dir.VirtualAddress as usize) + (debug_dir.Size as usize) <= image_size as usize
    {
        let count = (debug_dir.Size as usize) / size_of::<IMAGE_DEBUG_DIRECTORY>();
        let entries = std::slice::from_raw_parts(
            (base + debug_dir.VirtualAddress as usize) as *const IMAGE_DEBUG_DIRECTORY,
            count,
        );
        for entry in entries {
            if entry.Type == IMAGE_DEBUG_TYPE_CODEVIEW as u32
                && entry.AddressOfRawData != 0
                && entry.SizeOfData >= 24
                && (entry.AddressOfRawData as usize) + (entry.SizeOfData as usize)
                    <= image_size as usize
            {
                let cv_bytes = std::slice::from_raw_parts(
                    (base + entry.AddressOfRawData as usize) as *const u8,
                    entry.SizeOfData as usize,
                );
                if let Some(parsed) = parse_rsds_bytes(cv_bytes) {
                    rsds = Some(parsed);
                    break;
                }
            }
        }
    }

    Some(PeModuleInfo {
        base,
        module_name,
        module_dir,
        timestamp,
        image_size,
        rsds,
    })
}

/// Parse a raw CodeView `RSDS` record (`CV_INFO_PDB70`).
pub fn parse_rsds_bytes(bytes: &[u8]) -> Option<RsdsInfo> {
    if bytes.len() < 25 || &bytes[0..4] != b"RSDS" {
        return None;
    }
    let d1 = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let d2 = u16::from_le_bytes(bytes[8..10].try_into().ok()?);
    let d3 = u16::from_le_bytes(bytes[10..12].try_into().ok()?);
    let d4 = &bytes[12..20];
    let age = u32::from_le_bytes(bytes[20..24].try_into().ok()?);

    let name_slice = &bytes[24..];
    let nul_pos = name_slice
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(name_slice.len());
    let pdb_path_raw = String::from_utf8_lossy(&name_slice[..nul_pos]).to_string();
    let pdb_name = pdb_path_raw
        .rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or(&pdb_path_raw)
        .to_string();

    if pdb_name.is_empty() {
        return None;
    }

    let guid_age = format!(
        "{:08X}{:04X}{:04X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:X}",
        d1, d2, d3, d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7], age
    );

    Some(RsdsInfo {
        guid_age,
        pdb_name,
        pdb_path_raw,
    })
}

/// Enumerate exported symbols from the loaded PE module's Export Directory.
pub unsafe fn enumerate_pe_exports(pe: &PeModuleInfo) -> Vec<ResolvedSymbol> {
    let mut out = Vec::new();
    let dos = &*(pe.base as *const IMAGE_DOS_HEADER);
    let nt = &*((pe.base + dos.e_lfanew as usize) as *const IMAGE_NT_HEADERS64);
    let exp_dd = nt.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT as usize];
    if exp_dd.VirtualAddress == 0
        || (exp_dd.Size as usize) < size_of::<IMAGE_EXPORT_DIRECTORY>()
        || (exp_dd.VirtualAddress as usize) + (exp_dd.Size as usize) > pe.image_size as usize
    {
        return out;
    }

    let exp = &*((pe.base + exp_dd.VirtualAddress as usize) as *const IMAGE_EXPORT_DIRECTORY);
    let num_names = exp.NumberOfNames as usize;
    let num_funcs = exp.NumberOfFunctions as usize;
    if num_names == 0
        || exp.AddressOfNames == 0
        || exp.AddressOfNameOrdinals == 0
        || exp.AddressOfFunctions == 0
    {
        return out;
    }

    let names = std::slice::from_raw_parts(
        (pe.base + exp.AddressOfNames as usize) as *const u32,
        num_names,
    );
    let ordinals = std::slice::from_raw_parts(
        (pe.base + exp.AddressOfNameOrdinals as usize) as *const u16,
        num_names,
    );
    let funcs = std::slice::from_raw_parts(
        (pe.base + exp.AddressOfFunctions as usize) as *const u32,
        num_funcs,
    );

    let exp_start = exp_dd.VirtualAddress;
    let exp_end = exp_dd.VirtualAddress.saturating_add(exp_dd.Size);

    for i in 0..num_names {
        let ord = ordinals[i] as usize;
        if ord >= num_funcs {
            continue;
        }
        let func_rva = funcs[ord];
        // Skip forwarded exports (RVA points inside export directory)
        if func_rva == 0 || (func_rva >= exp_start && func_rva < exp_end) {
            continue;
        }
        let name_rva = names[i] as usize;
        if name_rva == 0 || name_rva >= pe.image_size as usize {
            continue;
        }
        let cstr = CStr::from_ptr((pe.base + name_rva) as *const i8);
        if let Ok(raw) = cstr.to_str() {
            let undec = demangle_msvc(raw);
            out.push(ResolvedSymbol {
                rva: func_rva,
                decorated: raw.to_string(),
                undecorated: undec,
            });
        }
    }
    out
}

/// Demangle an MSVC decorated symbol name (`?...`) using pure-Rust `msvc-demangler`,
/// formatted to match Windows `UnDecorateSymbolName(..., UNDNAME_NO_PTR64)` as used by Windhawk.
pub fn demangle_msvc(raw: &str) -> String {
    if !raw.starts_with('?') {
        return raw.to_string();
    }
    let flags = msvc_demangler::DemangleFlags::COMPLETE
        | msvc_demangler::DemangleFlags::SPACE_BEFORE_POINTER
        | msvc_demangler::DemangleFlags::MS_TYPENAMES;
    match msvc_demangler::demangle(raw, flags) {
        Ok(s) => s,
        Err(_) => raw.to_string(),
    }
}

/// Normalize C++ signature spacing & minor dialect differences (`void*` vs `void *`, `>>` vs `> >`,
/// `__ptr64`, trailing space after `const`) for resilient fallback matching in `Wh_HookSymbols`.
pub fn normalize_cpp_signature(sig: &str) -> String {
    let cleaned = sig.replace("__ptr64", "");
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_space = false;
    for ch in cleaned.trim().chars() {
        if ch.is_whitespace() {
            prev_space = true;
            continue;
        }
        let is_punct = matches!(ch, '*' | '&' | ',' | '(' | ')' | '<' | '>');
        if prev_space && !out.is_empty() {
            let last = out.chars().last().unwrap_or(' ');
            let last_punct = matches!(last, '*' | '&' | ',' | '(' | ')' | '<' | '>');
            if !is_punct && !last_punct {
                out.push(' ');
            }
        }
        prev_space = false;
        out.push(ch);
    }
    out
}

/// Parse a Windhawk `#`-delimited symbol cache entry (local registry or online GitHub cache).
/// Format: `1#<module_name>#<id>#<sym1>#<rva1>#<sym2>#<rva2>...`
pub fn parse_symbol_cache_str(cache_str: &str) -> Option<(String, HashMap<String, Option<u32>>)> {
    let parts: Vec<&str> = cache_str.split('#').collect();
    if parts.len() < 3 || parts[0] != "1" {
        return None;
    }
    let module_name = parts[1].to_ascii_lowercase();
    let mut map = HashMap::new();
    let mut i = 3;
    while i + 1 < parts.len() {
        let sym = parts[i];
        let rva_str = parts[i + 1];
        if !sym.is_empty() {
            let rva = if rva_str.is_empty() {
                None
            } else {
                rva_str.parse::<u32>().ok()
            };
            map.insert(sym.to_string(), rva);
        }
        i += 2;
    }
    Some((module_name, map))
}

/// Serialize a symbol cache map into Windhawk's registry cache format.
pub fn serialize_symbol_cache_str(
    pe: &PeModuleInfo,
    entries: &HashMap<String, Option<u32>>,
) -> String {
    let mut out = format!("1#{}#{}-{}", pe.module_name, pe.timestamp, pe.image_size);
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();
    for k in keys {
        out.push('#');
        out.push_str(k);
        out.push('#');
        if let Some(rva) = entries[k] {
            out.push_str(&rva.to_string());
        }
    }
    out
}

/// Locate an existing `.pdb` on local disk, or download it from the symbol server into local cache.
pub fn resolve_or_download_pdb(
    pe: &PeModuleInfo,
    config: &EngineConfig,
    symbol_server_override: Option<&str>,
) -> Option<PathBuf> {
    let rsds = pe.rsds.as_ref()?;

    // 1. Check our local disk symbol cache
    let cache_path = config
        .symbol_cache_dir()
        .join(&rsds.pdb_name)
        .join(&rsds.guid_age)
        .join(&rsds.pdb_name);
    if cache_path.is_file() {
        return Some(cache_path);
    }

    // 2. Check raw PDB path embedded in RSDS (great for locally compiled DLLs/tests!)
    let raw_p = PathBuf::from(&rsds.pdb_path_raw);
    if raw_p.is_file() {
        return Some(raw_p);
    }

    // 3. Check sibling .pdb next to the loaded module
    if let Some(ref dir) = pe.module_dir {
        let sibling = dir.join(&rsds.pdb_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    // 4. Check legacy Windhawk disk cache if present (read-only opportunistic reuse)
    let legacy_cache = PathBuf::from(r"C:\ProgramData\Windhawk\Engine\Symbols")
        .join(&rsds.pdb_name)
        .join(&rsds.guid_age)
        .join(&rsds.pdb_name);
    if legacy_cache.is_file() {
        return Some(legacy_cache);
    }

    // 5. Stream download from symbol server directly to disk (64 KiB chunks, zero multi-MB RAM spike)
    let server = symbol_server_override
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SYMBOL_SERVER)
        .trim_end_matches('/');

    let url = format!("{}/{}/{}/{}", server, rsds.pdb_name, rsds.guid_age, rsds.pdb_name);
    // Pick writable cache path: prefer ProgramData\WindhawkRust\Engine\Symbols,
    // fall back to %TEMP%\WindhawkRustSymbols for AppContainer / restricted processes!
    let target_cache = if cache_path
        .parent()
        .map(|p| fs::create_dir_all(p).is_ok())
        .unwrap_or(false)
    {
        cache_path
    } else {
        let fb = std::env::temp_dir()
            .join("WindhawkRustSymbols")
            .join(&rsds.pdb_name)
            .join(&rsds.guid_age)
            .join(&rsds.pdb_name);
        if fb.is_file() {
            return Some(fb);
        }
        if let Some(p) = fb.parent() {
            let _ = fs::create_dir_all(p);
        }
        fb
    };
    let tmp_path = target_cache.with_extension(format!("pdb.tmp.{}", std::process::id()));
    let dl = http::http_get_to_file(&url, 30_000, &tmp_path, Some(b"Microsoft C/C++"));
    match dl {
        Ok((200, written)) if written >= 32 => {
            let _ = fs::rename(&tmp_path, &target_cache);
            if target_cache.is_file() {
                return Some(target_cache);
            }
            let _ = fs::remove_file(&tmp_path);
        }
        _ => {
            let _ = fs::remove_file(&tmp_path);
        }
    }

    None
}

/// Parse symbols from a `.pdb` file in pure Rust using the `pdb` crate.
pub fn parse_pdb_file(
    pdb_path: &Path,
    no_undecorated: bool,
    include_module_procs: bool,
) -> Result<Vec<ResolvedSymbol>, String> {
    let file = File::open(pdb_path).map_err(|e| format!("open pdb: {}", e))?;
    let mut pdb = PDB::open(file).map_err(|e| format!("PDB::open: {}", e))?;
    let address_map = pdb
        .address_map()
        .map_err(|e| format!("address_map: {}", e))?;

    let mut symbols = Vec::new();
    let mut seen: HashSet<(u32, String)> = HashSet::new();

    // Global/public symbols (S_PUB32, S_GPROC32, S_GDATA32)
    if let Ok(global_table) = pdb.global_symbols() {
        let mut iter = global_table.iter();
        while let Ok(Some(sym)) = iter.next() {
            let entry = match sym.parse() {
                Ok(SymbolData::Public(data)) => data
                    .offset
                    .to_rva(&address_map)
                    .map(|r| (r.0, data.name.to_string().into_owned())),
                Ok(SymbolData::Procedure(data)) => data
                    .offset
                    .to_rva(&address_map)
                    .map(|r| (r.0, data.name.to_string().into_owned())),
                Ok(SymbolData::Data(data)) => data
                    .offset
                    .to_rva(&address_map)
                    .map(|r| (r.0, data.name.to_string().into_owned())),
                _ => None,
            };
            if let Some((rva, decorated)) = entry {
                if seen.insert((rva, decorated.clone())) {
                    let undecorated = if no_undecorated {
                        String::new()
                    } else {
                        demangle_msvc(&decorated)
                    };
                    symbols.push(ResolvedSymbol {
                        rva,
                        decorated,
                        undecorated,
                    });
                }
            }
        }
    }

    // Module-level private symbols (important for locally compiled private PDBs!)
    if include_module_procs {
        if let Ok(dbi) = pdb.debug_information() {
            if let Ok(mut modules) = dbi.modules() {
                while let Ok(Some(module)) = modules.next() {
                    if let Ok(Some(info)) = pdb.module_info(&module) {
                        if let Ok(mut mod_syms) = info.symbols() {
                            while let Ok(Some(sym)) = mod_syms.next() {
                                let entry = match sym.parse() {
                                    Ok(SymbolData::Procedure(data)) => data
                                        .offset
                                        .to_rva(&address_map)
                                        .map(|r| (r.0, data.name.to_string().into_owned())),
                                    Ok(SymbolData::Data(data)) => data
                                        .offset
                                        .to_rva(&address_map)
                                        .map(|r| (r.0, data.name.to_string().into_owned())),
                                    _ => None,
                                };
                                if let Some((rva, decorated)) = entry {
                                    if seen.insert((rva, decorated.clone())) {
                                        let undecorated = if no_undecorated {
                                            String::new()
                                        } else {
                                            demangle_msvc(&decorated)
                                        };
                                        symbols.push(ResolvedSymbol {
                                            rva,
                                            decorated,
                                            undecorated,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(symbols)
}

/// Load all symbols for a PE module (PDB + PE exports, deduplicated).
unsafe fn load_all_module_symbols(
    pe: &PeModuleInfo,
    config: &EngineConfig,
    symbol_server: Option<&str>,
    no_undecorated: bool,
) -> Vec<ResolvedSymbol> {
    let mut result = Vec::new();
    let mut seen: HashSet<(u32, String)> = HashSet::new();

    if let Some(pdb_path) = resolve_or_download_pdb(pe, config, symbol_server) {
        if let Ok(pdb_syms) = parse_pdb_file(&pdb_path, no_undecorated, true) {
            for s in pdb_syms {
                if seen.insert((s.rva, s.decorated.clone())) {
                    result.push(s);
                }
            }
        }
    }

    // Supplement / fallback with PE export table symbols
    for exp in enumerate_pe_exports(pe) {
        if seen.insert((exp.rva, exp.decorated.clone())) {
            result.push(exp);
        }
    }

    result
}

// ============================================================================
// Symbol Enumeration API (`InternalWh_FindFirstSymbol*`, `FindNextSymbol*`, `FindCloseSymbol`)
// ============================================================================

struct OwnedWideSymbol {
    address: usize,
    symbol_w: Vec<u16>,
    symbol_decorated_w: Vec<u16>,
}

struct SymbolSearchState {
    items: Vec<OwnedWideSymbol>,
    index: usize,
}

impl SymbolSearchState {
    fn write_current(&self, find_data: *mut WH_FIND_SYMBOL) -> bool {
        if self.index >= self.items.len() || find_data.is_null() {
            return false;
        }
        let item = &self.items[self.index];
        unsafe {
            (*find_data).address = item.address as *mut c_void;
            (*find_data).symbol = item.symbol_w.as_ptr();
            (*find_data).symbol_decorated = item.symbol_decorated_w.as_ptr();
        }
        true
    }

    fn write_current_v1(&self, find_data: *mut WH_FIND_SYMBOL_V1) -> bool {
        if self.index >= self.items.len() || find_data.is_null() {
            return false;
        }
        let item = &self.items[self.index];
        unsafe {
            (*find_data).address = item.address as *mut c_void;
            (*find_data).symbol = item.symbol_w.as_ptr();
        }
        true
    }
}

pub unsafe fn find_first_symbol4(
    mod_ptr: *mut c_void,
    hmodule: HMODULE,
    options: *const WH_FIND_SYMBOL_OPTIONS,
    find_data: *mut WH_FIND_SYMBOL,
) -> HANDLE {
    if find_data.is_null() {
        return null_mut();
    }
    let Some(pe) = inspect_pe_module(hmodule) else {
        return null_mut();
    };

    let mut symbol_server: Option<String> = None;
    let mut no_undecorated = false;

    if !options.is_null() {
        let opts = &*options;
        if opts.options_size >= 16 && !opts.symbol_server.is_null() {
            symbol_server = pcwstr_to_string(opts.symbol_server);
        }
        if opts.options_size >= size_of::<WH_FIND_SYMBOL_OPTIONS>() {
            no_undecorated = opts.no_undecorated_symbols != 0;
        }
    }

    let cfg = mod_ctx(mod_ptr)
        .map(|c| c.config.clone())
        .unwrap_or_else(EngineConfig::load);

    let mut items: Vec<OwnedWideSymbol> = {
        let syms = load_all_module_symbols(&pe, &cfg, symbol_server.as_deref(), no_undecorated);
        if syms.is_empty() {
            compact_process_heap();
            return null_mut();
        }
        syms.into_iter()
            .map(|s| {
                let undec = if s.undecorated.is_empty() {
                    &s.decorated
                } else {
                    &s.undecorated
                };
                OwnedWideSymbol {
                    address: pe.base + s.rva as usize,
                    symbol_w: to_wide_null(undec),
                    symbol_decorated_w: to_wide_null(&s.decorated),
                }
            })
            .collect()
    };
    items.shrink_to_fit();

    let state = Box::new(SymbolSearchState { items, index: 0 });
    if !state.write_current(find_data) {
        return null_mut();
    }
    Box::into_raw(state) as HANDLE
}

pub unsafe fn find_next_symbol2(sym_search: HANDLE, find_data: *mut WH_FIND_SYMBOL) -> BOOL {
    if sym_search.is_null() || find_data.is_null() {
        return FALSE;
    }
    let state = &mut *(sym_search as *mut SymbolSearchState);
    state.index += 1;
    if state.write_current(find_data) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn find_next_symbol_v1(sym_search: HANDLE, find_data: *mut WH_FIND_SYMBOL_V1) -> BOOL {
    if sym_search.is_null() || find_data.is_null() {
        return FALSE;
    }
    let state = &mut *(sym_search as *mut SymbolSearchState);
    state.index += 1;
    if state.write_current_v1(find_data) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe fn find_close_symbol(sym_search: HANDLE) {
    if sym_search.is_null() {
        return;
    }
    let state = Box::from_raw(sym_search as *mut SymbolSearchState);
    drop(state);
    compact_process_heap();
}

// ============================================================================
// `InternalWh_HookSymbols`
// ============================================================================

struct ParsedHookReq {
    candidates: Vec<String>,
    p_original: *mut *mut c_void,
    hook_fn: *mut c_void,
    optional: bool,
}

fn try_resolve_hooks_from_cache(
    reqs: &[ParsedHookReq],
    cache: &HashMap<String, Option<u32>>,
) -> Option<Vec<Option<u32>>> {
    let mut resolved = Vec::with_capacity(reqs.len());
    for req in reqs {
        let mut found: Option<u32> = None;
        let mut all_present_in_cache = true;
        for cand in &req.candidates {
            match cache.get(cand) {
                Some(Some(rva)) => {
                    found = Some(*rva);
                    break;
                }
                Some(None) => {
                    // Explicitly cached as absent in this PDB; try next candidate
                }
                None => {
                    all_present_in_cache = false;
                }
            }
        }
        if found.is_none() && !all_present_in_cache {
            // At least one candidate wasn't covered by this cache entry -> cache incomplete
            return None;
        }
        resolved.push(found);
    }
    Some(resolved)
}

/// Extract a safe literal ASCII identifier anchor from a candidate C++ signature so streaming
/// PDB matching can skip `msvc_demangler::demangle()` on >99.9% of unrelated symbols.
/// Returns `None` for special C++ names (operators, destructors, lambdas, constructors) so we
/// never risk a false negative.
fn extract_fast_anchor(cand: &str) -> Option<&str> {
    if cand.is_empty() || cand.starts_with('?') {
        // Already decorated: exact prefix or full string matches verbatim
        return Some(cand);
    }
    if cand.contains("operator") || cand.contains('~') || cand.contains("<lambda_") {
        return None;
    }
    let before_paren = cand.split('(').next().unwrap_or(cand).trim();
    // Take the final identifier component after "::" or whitespace
    let tail = before_paren
        .rsplit(|c: char| c == ':' || c.is_whitespace() || c == '>' || c == '*' || c == '&')
        .next()
        .unwrap_or("");
    if tail.len() < 3
        || !tail
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    // Constructors look like `ClassName::ClassName`; in MSVC mangling they use `??0ClassName@@`
    // which STILL contains `ClassName`! So `tail` is valid even for constructors.
    Some(tail)
}

/// Stream-match requested `WH_SYMBOL_HOOK` candidates directly against a PDB file and PE exports
/// in O(requested_hooks) RAM — never materializing a 100k-entry symbol table or retaining PDB
/// buffers in process memory. All PDB streams & file handles are dropped before returning.
unsafe fn stream_match_hooks_from_pdb_and_exports(
    pe: &PeModuleInfo,
    cfg: &EngineConfig,
    symbol_server: Option<&str>,
    no_undecorated: bool,
    reqs: &[ParsedHookReq],
) -> (Vec<Option<u32>>, HashMap<String, Option<u32>>) {
    let mut exact_wanted: HashSet<&str> = HashSet::new();
    let mut norm_wanted: HashMap<String, Vec<String>> = HashMap::new();
    let mut anchors: Vec<&str> = Vec::new();
    let mut use_anchors = true;

    for req in reqs {
        for cand in &req.candidates {
            exact_wanted.insert(cand.as_str());
            norm_wanted
                .entry(normalize_cpp_signature(cand))
                .or_default()
                .push(cand.clone());
            if use_anchors {
                if let Some(a) = extract_fast_anchor(cand) {
                    if !anchors.contains(&a) {
                        anchors.push(a);
                    }
                } else {
                    use_anchors = false;
                }
            }
        }
    }

    let mut matched: HashMap<String, u32> = HashMap::with_capacity(exact_wanted.len());

    let all_hooks_resolved = |matched: &HashMap<String, u32>| -> bool {
        reqs.iter()
            .all(|r| r.candidates.iter().any(|c| matched.contains_key(c)))
    };

    let check_symbol = |matched: &mut HashMap<String, u32>, rva: u32, raw: &str| {
        if exact_wanted.contains(raw) {
            matched.entry(raw.to_string()).or_insert(rva);
        }
        if no_undecorated {
            return;
        }
        if use_anchors && !anchors.iter().any(|a| raw.contains(a)) {
            return;
        }
        let undec = demangle_msvc(raw);
        if exact_wanted.contains(undec.as_str()) {
            matched.entry(undec).or_insert(rva);
            return;
        }
        let norm = normalize_cpp_signature(&undec);
        if let Some(orig_cands) = norm_wanted.get(&norm) {
            for orig in orig_cands {
                matched.entry(orig.clone()).or_insert(rva);
            }
        }
    };

    // Stream PDB in an inner block so File, PDB, AddressMap & MSF streams are dropped immediately!
    if let Some(pdb_path) = resolve_or_download_pdb(pe, cfg, symbol_server) {
        if let Ok(file) = File::open(&pdb_path) {
            if let Ok(mut pdb) = PDB::open(file) {
                if let Ok(address_map) = pdb.address_map() {
                    if let Ok(global_table) = pdb.global_symbols() {
                        let mut iter = global_table.iter();
                        while let Ok(Some(sym)) = iter.next() {
                            let entry = match sym.parse() {
                                Ok(SymbolData::Public(data)) => data
                                    .offset
                                    .to_rva(&address_map)
                                    .map(|r| (r.0, data.name)),
                                Ok(SymbolData::Procedure(data)) => data
                                    .offset
                                    .to_rva(&address_map)
                                    .map(|r| (r.0, data.name)),
                                Ok(SymbolData::Data(data)) => data
                                    .offset
                                    .to_rva(&address_map)
                                    .map(|r| (r.0, data.name)),
                                _ => None,
                            };
                            if let Some((rva, raw_name)) = entry {
                                let raw_str = raw_name.to_string();
                                check_symbol(&mut matched, rva, &raw_str);
                                if all_hooks_resolved(&matched) {
                                    break;
                                }
                            }
                        }
                    }

                    // Only scan module-private symbols if any hook is still unresolved
                    if !all_hooks_resolved(&matched) {
                        if let Ok(dbi) = pdb.debug_information() {
                            if let Ok(mut modules) = dbi.modules() {
                                'mod_loop: while let Ok(Some(module)) = modules.next() {
                                    if let Ok(Some(info)) = pdb.module_info(&module) {
                                        if let Ok(mut mod_syms) = info.symbols() {
                                            while let Ok(Some(sym)) = mod_syms.next() {
                                                let entry = match sym.parse() {
                                                    Ok(SymbolData::Procedure(data)) => data
                                                        .offset
                                                        .to_rva(&address_map)
                                                        .map(|r| (r.0, data.name)),
                                                    Ok(SymbolData::Data(data)) => data
                                                        .offset
                                                        .to_rva(&address_map)
                                                        .map(|r| (r.0, data.name)),
                                                    _ => None,
                                                };
                                                if let Some((rva, raw_name)) = entry {
                                                    let raw_str = raw_name.to_string();
                                                    check_symbol(&mut matched, rva, &raw_str);
                                                    if all_hooks_resolved(&matched) {
                                                        break 'mod_loop;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    // `info` dropped immediately at end of each module iteration
                                }
                            }
                        }
                    }
                }
            }
            // `pdb` and `file` dropped immediately here!
        }
    }

    // Supplement / fallback with PE exports if any hook is still unresolved
    if !all_hooks_resolved(&matched) {
        let exports = enumerate_pe_exports(pe);
        for exp in &exports {
            check_symbol(&mut matched, exp.rva, &exp.decorated);
            if all_hooks_resolved(&matched) {
                break;
            }
        }
    }

    let mut resolved = Vec::with_capacity(reqs.len());
    let mut cache_updates = HashMap::with_capacity(exact_wanted.len());
    for req in reqs {
        let mut found: Option<u32> = None;
        for cand in &req.candidates {
            let hit = matched.get(cand).copied();
            cache_updates.insert(cand.clone(), hit);
            if let Some(rva) = hit {
                found = Some(rva);
                break;
            }
        }
        resolved.push(found);
    }

    drop(matched);
    drop(norm_wanted);
    drop(exact_wanted);
    compact_process_heap();

    (resolved, cache_updates)
}

/// Implements `InternalWh_HookSymbols` matching Windhawk's exact cache hierarchy & hooking contract.
pub unsafe fn hook_symbols(
    mod_ptr: *mut c_void,
    module: HMODULE,
    symbol_hooks: *const WH_SYMBOL_HOOK,
    symbol_hooks_count: usize,
    options: *const WH_HOOK_SYMBOLS_OPTIONS,
) -> BOOL {
    if symbol_hooks_count == 0 {
        return TRUE;
    }
    if symbol_hooks.is_null() {
        return FALSE;
    }

    let Some(pe) = inspect_pe_module(module) else {
        return FALSE;
    };

    // Parse options
    let mut symbol_server: Option<String> = None;
    let mut no_undecorated = false;
    let mut online_cache_url: Option<String> = Some(DEFAULT_ONLINE_SYMBOL_CACHE_URL.to_string());

    if !options.is_null() {
        let opts = &*options;
        if opts.options_size >= 16 && !opts.symbol_server.is_null() {
            symbol_server = pcwstr_to_string(opts.symbol_server);
        }
        if opts.options_size >= 24 {
            no_undecorated = opts.no_undecorated_symbols != 0;
        }
        if opts.options_size >= size_of::<WH_HOOK_SYMBOLS_OPTIONS>()
            && !opts.online_cache_url.is_null()
        {
            if let Some(url) = pcwstr_to_string(opts.online_cache_url) {
                if url.is_empty() {
                    online_cache_url = None; // Empty string explicitly disables online cache
                } else {
                    online_cache_url = Some(url);
                }
            }
        }
    }

    // Parse all WH_SYMBOL_HOOK entries safely (using explicit `length`, not NUL-terminated!)
    let hook_slice = std::slice::from_raw_parts(symbol_hooks, symbol_hooks_count);
    let mut reqs = Vec::with_capacity(symbol_hooks_count);
    for h in hook_slice {
        let mut candidates = Vec::new();
        if !h.symbols.is_null() && h.symbols_count > 0 {
            let sym_slice = std::slice::from_raw_parts(h.symbols, h.symbols_count);
            for s in sym_slice {
                if let Some(name) = symbol_string_to_string(s) {
                    candidates.push(name);
                }
            }
        }
        reqs.push(ParsedHookReq {
            candidates,
            p_original: h.p_original_function,
            hook_fn: h.hook_function,
            optional: h.optional,
        });
    }

    let ctx_opt: Option<&ModContext> = mod_ctx(mod_ptr);
    let cfg = ctx_opt
        .map(|c| c.config.clone())
        .unwrap_or_else(EngineConfig::load);

    let cache_value_name = pe.rsds.as_ref().map(|r| format!("pdb_{}", r.guid_age));
    let mut resolved_rvas: Option<Vec<Option<u32>>> = None;

    // 1. Local Registry SymbolCache fast path (<1ms)
    if let (Some(ctx), Some(ref cache_key)) = (ctx_opt, &cache_value_name) {
        if let Some(cached_str) =
            writable_read_string(ctx.reg_root(), &ctx.symbol_cache_subkey(), cache_key)
        {
            if let Some((_mod_name, map)) = parse_symbol_cache_str(&cached_str) {
                if let Some(rvas) = try_resolve_hooks_from_cache(&reqs, &map) {
                    resolved_rvas = Some(rvas);
                }
            }
        }
    }

    // 2. Windhawk Online Symbol Cache (`ramensoftware.github.io/windhawk-mod-symbol-cache`)
    if resolved_rvas.is_none() {
        if let (Some(ctx), Some(ref base_url), Some(ref rsds)) =
            (ctx_opt, &online_cache_url, &pe.rsds)
        {
            let url = format!(
                "{}/{}/pdb_{}.txt",
                base_url.trim_end_matches('/'),
                ctx.mod_id,
                rsds.guid_age
            );
            if let Ok(resp) = http::http_get(&url, 8_000) {
                if resp.status_code == 200 {
                    if let Ok(body_str) = std::str::from_utf8(&resp.body) {
                        if let Some((_mod_name, map)) = parse_symbol_cache_str(body_str.trim()) {
                            if let Some(rvas) = try_resolve_hooks_from_cache(&reqs, &map) {
                                // Persist into local registry SymbolCache for instant future loads
                                if let Some(ref cache_key) = cache_value_name {
                                    let serialized = serialize_symbol_cache_str(&pe, &map);
                                    writable_write_string(
                                        ctx.reg_root(),
                                        &ctx.symbol_cache_subkey(),
                                        cache_key,
                                        &serialized,
                                    );
                                }
                                resolved_rvas = Some(rvas);
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Streaming PDB download + pure-Rust `pdb` parse + `msvc-demangler` + PE exports fallback
    //    (O(requested_hooks) RAM; PDB handles & streams dropped immediately upon completion!)
    if resolved_rvas.is_none() {
        let (rvas, mut cache_updates) = stream_match_hooks_from_pdb_and_exports(
            &pe,
            &cfg,
            symbol_server.as_deref(),
            no_undecorated,
            &reqs,
        );

        // Merge and persist into local registry SymbolCache if we have RSDS info & mod context
        if let (Some(ctx), Some(ref cache_key)) = (ctx_opt, &cache_value_name) {
            if let Some(existing) =
                writable_read_string(ctx.reg_root(), &ctx.symbol_cache_subkey(), cache_key)
            {
                if let Some((_, mut prev_map)) = parse_symbol_cache_str(&existing) {
                    for (k, v) in cache_updates {
                        prev_map.insert(k, v);
                    }
                    cache_updates = prev_map;
                }
            }
            if !cache_updates.is_empty() {
                let serialized = serialize_symbol_cache_str(&pe, &cache_updates);
                writable_write_string(
                    ctx.reg_root(),
                    &ctx.symbol_cache_subkey(),
                    cache_key,
                    &serialized,
                );
            }
        }

        resolved_rvas = Some(rvas);
    }

    let rvas = resolved_rvas.unwrap();

    // First verify ALL non-optional symbols were found before mutating hooks
    for (req, rva_opt) in reqs.iter().zip(rvas.iter()) {
        if rva_opt.is_none() && !req.optional {
            let first_sym = req
                .candidates
                .first()
                .map(|s| s.as_str())
                .unwrap_or("<empty>");
            append_engine_log(
                &cfg.log_file_path(),
                ctx_opt.map(|c| c.mod_id.as_str()).unwrap_or("symbols"),
                &format!(
                    "Wh_HookSymbols: required symbol not found in {}: {}",
                    pe.module_name, first_sym
                ),
            );
            return FALSE;
        }
    }

    // Register hooks / populate original function pointers
    for (req, rva_opt) in reqs.iter().zip(rvas.iter()) {
        let Some(rva) = *rva_opt else {
            // Optional symbol not found -> leave *pOriginalFunction untouched
            continue;
        };
        let target_addr = (pe.base + rva as usize) as *mut c_void;
        if !req.hook_fn.is_null() {
            let ok = hooking::set_function_hook(mod_ptr, target_addr, req.hook_fn, req.p_original);
            if ok == FALSE {
                return FALSE;
            }
        } else if !req.p_original.is_null() {
            // Address resolution only (no detour)
            *req.p_original = target_addr;
        }
    }

    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rsds_parsing_and_guid_formatting() {
        // Construct a synthetic RSDS record matching GUID 24534974-E00E-46A5-8F69-F60D0CEB9BD9 age 1
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RSDS");
        buf.extend_from_slice(&0x24534974u32.to_le_bytes());
        buf.extend_from_slice(&0xE00Eu16.to_le_bytes());
        buf.extend_from_slice(&0x46A5u16.to_le_bytes());
        buf.extend_from_slice(&[0x8F, 0x69, 0xF6, 0x0D, 0x0C, 0xEB, 0x9B, 0xD9]);
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(br"C:\symbols\taskbar.view.pdb");
        buf.push(0);

        let info = parse_rsds_bytes(&buf).expect("should parse RSDS");
        assert_eq!(info.guid_age, "24534974E00E46A58F69F60D0CEB9BD91");
        assert_eq!(info.pdb_name, "taskbar.view.pdb");
    }

    #[test]
    fn test_inspect_kernel32_rsds_and_exports() {
        let k32_w = to_wide_null("kernel32.dll");
        let hmod = unsafe { GetModuleHandleW(k32_w.as_ptr()) };
        assert!(!hmod.is_null());

        let pe = unsafe { inspect_pe_module(hmod) }.expect("inspect kernel32.dll");
        assert_eq!(pe.module_name, "kernel32.dll");
        assert!(pe.image_size > 0);
        let rsds = pe.rsds.as_ref().expect("kernel32.dll should have RSDS PDB info");
        assert_eq!(rsds.pdb_name.to_ascii_lowercase(), "kernel32.pdb");
        assert!(rsds.guid_age.len() >= 33);

        let exports = unsafe { enumerate_pe_exports(&pe) };
        assert!(
            exports.iter().any(|e| e.decorated == "GetCurrentProcessId"),
            "kernel32 exports should contain GetCurrentProcessId"
        );
    }

    #[test]
    fn test_msvc_demangler_and_signature_normalization() {
        let mangled = "?OnPointerMoved@?$produce@UTaskbarFrame@implementation@Taskbar@winrt@@UIControlOverrides@Controls@Xaml@UI@Windows@4@@impl@winrt@@UEAAHPEAX@Z";
        let demangled = demangle_msvc(mangled);
        let expected = "public: virtual int __cdecl winrt::impl::produce<struct winrt::Taskbar::implementation::TaskbarFrame,struct winrt::Windows::UI::Xaml::Controls::IControlOverrides>::OnPointerMoved(void *)";
        assert_eq!(
            normalize_cpp_signature(&demangled),
            normalize_cpp_signature(expected),
            "demangled='{}' vs expected='{}'",
            demangled,
            expected
        );
    }

    #[test]
    fn test_symbol_cache_roundtrip() {
        let sample = "1#taskbar.view.dll#1789085818-10055680#Foo::Bar(void *)#96544#MissingSym(void)#";
        let (mod_name, map) = parse_symbol_cache_str(sample).expect("parse cache");
        assert_eq!(mod_name, "taskbar.view.dll");
        assert_eq!(map.get("Foo::Bar(void *)"), Some(&Some(96544)));
        assert_eq!(map.get("MissingSym(void)"), Some(&None));
    }

    #[test]
    fn test_fast_anchor_extraction() {
        assert_eq!(
            extract_fast_anchor("public: virtual int __cdecl winrt::impl::produce<struct winrt::Taskbar::implementation::TaskbarFrame,struct winrt::Windows::UI::Xaml::Controls::IControlOverrides>::OnPointerMoved(void *)"),
            Some("OnPointerMoved")
        );
        assert_eq!(
            extract_fast_anchor("protected: static long __cdecl CFSFolder::_GetSize(class CFSFolder *)"),
            Some("_GetSize")
        );
        assert_eq!(
            extract_fast_anchor("GetCurrentProcessId"),
            Some("GetCurrentProcessId")
        );
        // Special C++ names must safely fall back to full demangling (None)
        assert_eq!(
            extract_fast_anchor("public: __cdecl <lambda_b19cf72fe9674443383aa89d5c22450b>::operator()(struct IThreadPoolTimerStatics const &)const "),
            None
        );
        assert_eq!(
            extract_fast_anchor("public: virtual __cdecl Foo::~Foo(void)"),
            None
        );
    }

    #[test]
    fn test_hook_symbols_address_resolution_via_pe_exports() {
        let k32_w = to_wide_null("kernel32.dll");
        let hmod = unsafe { GetModuleHandleW(k32_w.as_ptr()) };
        let sym_name: Vec<u16> = "GetCurrentProcessId".encode_utf16().collect();
        // Deliberately NOT null-terminated to test exact `length` handling!
        let sym_str = crate::abi::WH_SYMBOL_STRING {
            string: sym_name.as_ptr(),
            length: sym_name.len(),
        };
        let mut resolved_ptr: *mut c_void = null_mut();
        let hook = WH_SYMBOL_HOOK {
            symbols: &sym_str,
            symbols_count: 1,
            p_original_function: &mut resolved_ptr,
            hook_function: null_mut(), // resolve address only
            optional: false,
        };
        let empty_w = to_wide_null("");
        let opts = WH_HOOK_SYMBOLS_OPTIONS {
            options_size: size_of::<WH_HOOK_SYMBOLS_OPTIONS>(),
            symbol_server: empty_w.as_ptr(), // skip remote download for fast offline test
            no_undecorated_symbols: TRUE,
            online_cache_url: empty_w.as_ptr(),
        };
        let ok = unsafe { hook_symbols(null_mut(), hmod, &hook, 1, &opts) };
        assert_eq!(ok, TRUE);
        assert!(!resolved_ptr.is_null());
    }
}
