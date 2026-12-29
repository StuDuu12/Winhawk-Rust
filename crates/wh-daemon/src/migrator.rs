use crate::state::{
    StandalonePaths, LEGACY_APPDATA_DIR, LEGACY_INSTALL_DIR, LEGACY_REGISTRY_ROOT,
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ};
use winreg::{RegKey, RegValue};

/// Options controlling non-destructive standalone migration from legacy Windhawk.
#[derive(Debug, Clone)]
pub struct MigrationOptions {
    pub legacy_install_dir: PathBuf,
    pub legacy_appdata_dir: PathBuf,
    pub legacy_registry_root: String,
    pub target: StandalonePaths,
    pub engine_artifact_dir: Option<PathBuf>,
    pub dry_run: bool,
    pub skip_registry: bool,
}

impl Default for MigrationOptions {
    fn default() -> Self {
        Self {
            legacy_install_dir: PathBuf::from(LEGACY_INSTALL_DIR),
            legacy_appdata_dir: PathBuf::from(LEGACY_APPDATA_DIR),
            legacy_registry_root: LEGACY_REGISTRY_ROOT.to_string(),
            target: StandalonePaths::discover(),
            engine_artifact_dir: None,
            dry_run: false,
            skip_registry: false,
        }
    }
}

/// Planned copy action (for dry-run inspection and unit testing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyMapping {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub kind: String,
}

/// Complete deterministic migration plan built before mutating target paths.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MigrationPlan {
    pub source_files: Vec<CopyMapping>,
    pub header_files: Vec<CopyMapping>,
    pub header_dirs: Vec<CopyMapping>,
    pub engine_artifacts: Vec<CopyMapping>,
    pub runtime_dlls: Vec<CopyMapping>,
    pub compiled_mods: Vec<CopyMapping>,
    pub extra_files: Vec<CopyMapping>,
    pub detected_clang: Option<PathBuf>,
    pub clang_is_standalone: bool,
    pub registry_source: String,
    pub registry_target: String,
}

/// Outcome summary produced by `run_migration`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MigrationReport {
    pub dry_run: bool,
    pub mods_sources_copied: usize,
    pub headers_copied: usize,
    pub compiled_mods_copied: usize,
    pub runtime_dlls_copied: usize,
    pub engine_artifacts_copied: Vec<String>,
    pub registry_keys_copied: usize,
    pub registry_values_copied: usize,
    pub detected_clang: Option<String>,
    pub clang_is_standalone: bool,
    pub warnings: Vec<String>,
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

/// Detect the best available `clang++.exe`, preferring standalone system `llvm-mingw`
/// or `C:\ProgramData\WindhawkRust\Compiler\bin\clang++.exe` over original Windhawk's compiler.
/// Compilers that normal users could replace are ignored; the app installs one into `Compiler`.
pub fn detect_clang_compiler(
    target_appdata: &Path,
    legacy_install_dir: &Path,
) -> (Option<PathBuf>, bool) {
    // 1. Standalone bundled compiler inside WindhawkRust AppData
    let bundled = target_appdata
        .join("Compiler")
        .join("bin")
        .join("clang++.exe");
    if is_protected_compiler(&bundled, target_appdata) {
        return (Some(bundled), true);
    }

    // 1b. Saved CompilerPath in C:\ProgramData\WindhawkRust\windhawk.ini (vital for LocalSystem service!)
    let ini_path = target_appdata.join("windhawk.ini");
    if let Ok(content) = std::fs::read_to_string(&ini_path) {
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim().eq_ignore_ascii_case("CompilerPath") {
                    let root = PathBuf::from(v.trim());
                    let cand1 = root.join("bin").join("clang++.exe");
                    if is_protected_compiler(&cand1, target_appdata) {
                        return (Some(cand1), true);
                    }
                    let cand2 = root.join("clang++.exe");
                    if is_protected_compiler(&cand2, target_appdata) {
                        return (Some(cand2), true);
                    }
                }
            }
        }
    }

    // 2. System PATH — skip legacy Windhawk path if somehow on PATH
    let legacy_norm = legacy_install_dir.to_string_lossy().to_ascii_lowercase();
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("clang++.exe");
            if is_protected_compiler(&candidate, target_appdata) {
                let c_norm = candidate.to_string_lossy().to_ascii_lowercase();
                if !c_norm.starts_with(&legacy_norm) {
                    return (Some(candidate), true);
                }
            }
        }
    }

    let llvm = PathBuf::from(r"C:\Program Files\LLVM\bin\clang++.exe");
    if llvm.exists() {
        return (Some(llvm), true);
    }

    // 3. Fallback: legacy Windhawk compiler (not standalone — warn user)
    let legacy_clang = legacy_install_dir
        .join("Compiler")
        .join("bin")
        .join("clang++.exe");
    if is_protected_compiler(&legacy_clang, target_appdata) {
        return (Some(legacy_clang), false);
    }

    (None, false)
}

/// Locate our freshly built Rust `windhawk.dll` and `windhawk.lib`.
pub fn find_rust_engine_artifacts(explicit_dir: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut search_dirs: Vec<PathBuf> = Vec::new();

    if let Some(d) = explicit_dir {
        search_dirs.push(d.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            search_dirs.push(dir.to_path_buf());
            search_dirs.push(dir.join("Engine").join("64"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        search_dirs.push(cwd.join("target").join("release"));
        search_dirs.push(cwd.join("target").join("debug"));
    }

    let mut found_dll = None;
    let mut found_lib = None;

    for dir in search_dirs {
        if found_dll.is_none() {
            let p = dir.join("windhawk.dll");
            if p.exists() {
                found_dll = Some(p);
            }
        }
        if found_lib.is_none() {
            let p = dir.join("windhawk.lib");
            if p.exists() {
                found_lib = Some(p);
            }
        }
        if found_dll.is_some() && found_lib.is_some() {
            break;
        }
    }

    (found_dll, found_lib)
}

/// Build a non-destructive migration plan inspecting legacy Windhawk & local Rust build artifacts.
pub fn plan_migration(opts: &MigrationOptions) -> MigrationPlan {
    let mut plan = MigrationPlan {
        registry_source: format!(r"HKLM\{}", opts.legacy_registry_root),
        registry_target: format!(r"HKLM\{}", opts.target.registry_root),
        ..Default::default()
    };

    // 1. ModsSource/*.wh.cpp
    let legacy_mods_src = opts.legacy_appdata_dir.join("ModsSource");
    if let Ok(entries) = std::fs::read_dir(&legacy_mods_src) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy().to_ascii_lowercase();
                if name_str.ends_with(".wh.cpp") {
                    plan.source_files.push(CopyMapping {
                        src: path,
                        dst: opts.target.mods_source_dir.join(name),
                        kind: "mod_source".to_string(),
                    });
                }
            }
        }
    }
    plan.source_files.sort_by(|a, b| a.src.cmp(&b.src));

    // 2. Windhawk headers + WinRT / WIL headers needed by standalone llvm-mingw
    let legacy_include = opts.legacy_install_dir.join("Compiler").join("include");
    for header in [
        "windhawk_api.h",
        "windhawk_api_internal.h",
        "windhawk_utils.h",
    ] {
        let src = legacy_include.join(header);
        if src.exists() {
            plan.header_files.push(CopyMapping {
                src,
                dst: opts.target.include_dir.join(header),
                kind: "windhawk_header".to_string(),
            });
        }
    }
    for subdir in ["winrt", "wil"] {
        let src = legacy_include.join(subdir);
        if src.is_dir() {
            plan.header_dirs.push(CopyMapping {
                src,
                dst: opts.target.include_dir.join(subdir),
                kind: "sdk_header_dir".to_string(),
            });
        }
    }

    // 3. Detect standalone clang++ compiler and its C++ runtime DLLs
    let (clang, is_standalone) =
        detect_clang_compiler(&opts.target.app_data_dir, &opts.legacy_install_dir);
    plan.detected_clang = clang.clone();
    plan.clang_is_standalone = is_standalone;

    if let Some(clang_path) = &clang {
        if let Some(bin_dir) = clang_path.parent() {
            for dll in ["libc++.dll", "libunwind.dll"] {
                let src = bin_dir.join(dll);
                if src.exists() {
                    plan.runtime_dlls.push(CopyMapping {
                        src: src.clone(),
                        dst: opts.target.engine_64_dir.join(dll),
                        kind: "cpp_runtime".to_string(),
                    });
                    plan.runtime_dlls.push(CopyMapping {
                        src,
                        dst: opts.target.engine_mods_64_dir.join(dll),
                        kind: "cpp_runtime".to_string(),
                    });
                }
            }
        }
    }

    // 4. Existing compiled 64-bit mods + .whl runtime companions (non-destructive copy)
    let legacy_mods_64 = opts
        .legacy_appdata_dir
        .join("Engine")
        .join("Mods")
        .join("64");
    if let Ok(entries) = std::fs::read_dir(&legacy_mods_64) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let name = entry.file_name();
                let lower = name.to_string_lossy().to_ascii_lowercase();
                if lower.ends_with(".dll") || lower.ends_with(".whl") {
                    plan.compiled_mods.push(CopyMapping {
                        src: path,
                        dst: opts.target.engine_mods_64_dir.join(name),
                        kind: "compiled_mod".to_string(),
                    });
                }
            }
        }
    }
    plan.compiled_mods.sort_by(|a, b| a.src.cmp(&b.src));

    // 5. Freshly built Rust windhawk.dll + windhawk.lib
    let (dll, lib) = find_rust_engine_artifacts(opts.engine_artifact_dir.as_deref());
    if let Some(src) = dll {
        if !same_path_ci(&src, &opts.target.engine_dll_path) {
            plan.engine_artifacts.push(CopyMapping {
                src,
                dst: opts.target.engine_dll_path.clone(),
                kind: "rust_engine_dll".to_string(),
            });
        }
    }
    if let Some(src) = lib {
        if !same_path_ci(&src, &opts.target.engine_lib_path) {
            plan.engine_artifacts.push(CopyMapping {
                src,
                dst: opts.target.engine_lib_path.clone(),
                kind: "rust_engine_lib".to_string(),
            });
        }
    }

    // 6. Optional userprofile.json + daemon exe copy for standalone convenience
    let userprofile = opts.legacy_appdata_dir.join("userprofile.json");
    if userprofile.exists() {
        plan.extra_files.push(CopyMapping {
            src: userprofile,
            dst: opts.target.app_data_dir.join("userprofile.json"),
            kind: "user_profile".to_string(),
        });
    }

    if let Ok(cur_exe) = std::env::current_exe() {
        let dst_daemon = opts.target.app_data_dir.join("windhawk-rust-daemon.exe");
        if cur_exe
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("windhawk-rust-daemon.exe"))
            && !same_path_ci(&cur_exe, &dst_daemon)
        {
            plan.extra_files.push(CopyMapping {
                src: cur_exe,
                dst: dst_daemon,
                kind: "daemon_exe".to_string(),
            });
        }
    }

    plan
}

fn same_path_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Copy a file only if destination does not exist or has different length/mtime (idempotent & fast).
fn copy_file_if_needed(src: &Path, dst: &Path) -> Result<bool> {
    if same_path_ci(src, dst) {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }

    if let (Ok(sm), Ok(dm)) = (std::fs::metadata(src), std::fs::metadata(dst)) {
        if sm.len() == dm.len() {
            if let (Ok(st), Ok(dt)) = (sm.modified(), dm.modified()) {
                if st <= dt {
                    return Ok(false);
                }
            }
        }
    }

    std::fs::copy(src, dst)
        .with_context(|| format!("Failed to copy {} -> {}", src.display(), dst.display()))?;
    Ok(true)
}

/// Recursively copy a directory tree (incremental). Returns number of files visited/copied.
fn copy_dir_recursive(src_dir: &Path, dst_dir: &Path) -> Result<usize> {
    std::fs::create_dir_all(dst_dir)
        .with_context(|| format!("Failed to create directory {}", dst_dir.display()))?;

    let mut count = 0usize;
    let mut stack = vec![(src_dir.to_path_buf(), dst_dir.to_path_buf())];

    while let Some((cur_src, cur_dst)) = stack.pop() {
        std::fs::create_dir_all(&cur_dst)?;
        for entry in std::fs::read_dir(&cur_src)
            .with_context(|| format!("Failed to read directory {}", cur_src.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let target = cur_dst.join(entry.file_name());
            if path.is_dir() {
                stack.push((path, target));
            } else if path.is_file() {
                let _ = copy_file_if_needed(&path, &target)?;
                count += 1;
            }
        }
    }

    Ok(count)
}

/// Rewrite legacy Windhawk paths/registry strings into standalone WindhawkRust paths cleanly
/// without double-replacing `WindhawkRust`.
pub fn rewrite_legacy_string(
    input: &str,
    legacy_appdata: &str,
    target_appdata: &str,
    legacy_reg_root: &str,
    target_reg_root: &str,
) -> String {
    let mut out = replace_case_insensitive_whole_prefix(input, legacy_appdata, target_appdata);
    out = replace_case_insensitive_whole_prefix(&out, legacy_reg_root, target_reg_root);
    out
}

fn replace_case_insensitive_whole_prefix(input: &str, from: &str, to: &str) -> String {
    if from.is_empty() || from.eq_ignore_ascii_case(to) {
        return input.to_string();
    }
    let from_lower = from.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while cursor < input.len() {
        let rem = &input[cursor..];
        let rem_lower = rem.to_ascii_lowercase();
        if let Some(pos) = rem_lower.find(&from_lower) {
            let match_start = cursor + pos;
            let match_end = match_start + from.len();
            // Do not match if immediately followed by alphanumeric (e.g., already `WindhawkRust`).
            let next_is_ident = input[match_end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());

            result.push_str(&input[cursor..match_start]);
            if next_is_ident {
                result.push_str(&input[match_start..match_end]);
            } else {
                result.push_str(to);
            }
            cursor = match_end;
        } else {
            result.push_str(rem);
            break;
        }
    }
    result
}

fn encode_utf16_null_bytes(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
    for unit in s.encode_utf16().chain(std::iter::once(0u16)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// Recursively copy `HKLM\<src_root>` into `HKLM\<dst_root>` without modifying `<src_root>`.
fn copy_registry_tree(
    src_root: &str,
    dst_root: &str,
    legacy_appdata: &str,
    target_appdata: &str,
) -> Result<(usize, usize)> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let src_key = hklm
        .open_subkey_with_flags(src_root, KEY_READ)
        .with_context(|| format!("Legacy registry key HKLM\\{src_root} not found"))?;
    let (dst_key, _) = hklm.create_subkey(dst_root).map_err(|e| {
        if e.raw_os_error() == Some(5) {
            anyhow!(
                "Access denied creating HKLM\\{dst_root} — run `windhawk-rust-daemon.exe --migrate` as Administrator"
            )
        } else {
            anyhow!("Failed to create HKLM\\{dst_root}: {e}")
        }
    })?;

    copy_reg_key_recursive(
        &src_key,
        &dst_key,
        legacy_appdata,
        target_appdata,
        src_root,
        dst_root,
    )
}

fn copy_reg_key_recursive(
    src: &RegKey,
    dst: &RegKey,
    legacy_appdata: &str,
    target_appdata: &str,
    legacy_reg_root: &str,
    target_reg_root: &str,
) -> Result<(usize, usize)> {
    let mut keys_copied = 1usize;
    let mut vals_copied = 0usize;

    for item in src.enum_values() {
        let Ok((name, raw_val)) = item else {
            continue;
        };
        match raw_val.vtype {
            REG_SZ | REG_EXPAND_SZ => {
                if let Ok(str_val) = src.get_value::<String, _>(&name) {
                    let rewritten = rewrite_legacy_string(
                        &str_val,
                        legacy_appdata,
                        target_appdata,
                        legacy_reg_root,
                        target_reg_root,
                    );
                    let new_raw = RegValue {
                        bytes: encode_utf16_null_bytes(&rewritten),
                        vtype: raw_val.vtype,
                    };
                    dst.set_raw_value(&name, &new_raw)?;
                } else {
                    dst.set_raw_value(&name, &raw_val)?;
                }
            }
            _ => {
                dst.set_raw_value(&name, &raw_val)?;
            }
        }
        vals_copied += 1;
    }

    for sub_name in src.enum_keys().flatten() {
        if let Ok(sub_src) = src.open_subkey_with_flags(&sub_name, KEY_READ) {
            let (sub_dst, _) = dst.create_subkey(&sub_name)?;
            let (k, v) = copy_reg_key_recursive(
                &sub_src,
                &sub_dst,
                legacy_appdata,
                target_appdata,
                legacy_reg_root,
                target_reg_root,
            )?;
            keys_copied += k;
            vals_copied += v;
        }
    }

    Ok((keys_copied, vals_copied))
}

fn write_standalone_ini_files(opts: &MigrationOptions, clang: Option<&Path>) -> Result<()> {
    let app_ini = opts.target.app_data_dir.join("windhawk.ini");
    let engine_ini = opts.target.engine_dir.join("engine.ini");

    let compiler_entry = clang
        .and_then(|p| p.parent())
        .and_then(|bin| bin.parent())
        .map(|root| root.display().to_string())
        .unwrap_or_else(|| opts.target.app_data_dir.join("Compiler").display().to_string());

    let app_ini_content = format!(
        "[Storage]\r\nPortable=0\r\nCompilerPath={compiler_entry}\r\nIncludePath={}\r\nEnginePath={}\r\nAppDataPath={}\r\nRegistryKey=HKLM\\{}\r\n",
        opts.target.include_dir.display(),
        opts.target.engine_dir.display(),
        opts.target.app_data_dir.display(),
        opts.target.registry_root
    );

    let engine_ini_content = format!(
        "[Storage]\r\nPortable=0\r\nAppDataPath={}\r\nRegistryKey=HKLM\\{}\\Engine\r\n",
        opts.target.engine_dir.display(),
        opts.target.registry_root
    );

    std::fs::create_dir_all(&opts.target.engine_dir)?;
    std::fs::write(&app_ini, app_ini_content)
        .with_context(|| format!("Failed to write {}", app_ini.display()))?;
    std::fs::write(&engine_ini, engine_ini_content)
        .with_context(|| format!("Failed to write {}", engine_ini.display()))?;
    Ok(())
}

/// Execute standalone migration safely without touching or deleting original Windhawk.
pub fn run_migration(opts: &MigrationOptions) -> Result<MigrationReport> {
    let plan = plan_migration(opts);
    let mut report = MigrationReport {
        dry_run: opts.dry_run,
        detected_clang: plan
            .detected_clang
            .as_ref()
            .map(|p| p.display().to_string()),
        clang_is_standalone: plan.clang_is_standalone,
        ..Default::default()
    };

    if plan.detected_clang.is_none() {
        report.warnings.push(
            "No clang++.exe found in WindhawkRust\\Compiler or Program Files. Open Windhawk Rust once to install it."
                .to_string(),
        );
    } else if !plan.clang_is_standalone {
        report.warnings.push(
            "Only original Windhawk's clang++.exe was found; open Windhawk Rust once to install its own before uninstalling original Windhawk."
                .to_string(),
        );
    }

    if plan.engine_artifacts.is_empty() && !opts.target.engine_dll_path.exists() {
        report.warnings.push(
            "Rust windhawk.dll / windhawk.lib not found in build output yet; build `wh-engine` and re-run `--migrate` to populate Engine\\64."
                .to_string(),
        );
    }

    if opts.dry_run {
        report.mods_sources_copied = plan.source_files.len();
        report.headers_copied = plan.header_files.len() + plan.header_dirs.len();
        report.compiled_mods_copied = plan.compiled_mods.len();
        report.runtime_dlls_copied = plan.runtime_dlls.len();
        report.engine_artifacts_copied = plan
            .engine_artifacts
            .iter()
            .map(|m| m.dst.display().to_string())
            .collect();
        return Ok(report);
    }

    // Create base standalone directory tree.
    for dir in [
        &opts.target.app_data_dir,
        &opts.target.engine_dir,
        &opts.target.engine_64_dir,
        &opts.target.engine_mods_dir,
        &opts.target.engine_mods_64_dir,
        &opts.target.mods_source_dir,
        &opts.target.include_dir,
    ] {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create {}", dir.display()))?;
    }

    // 1. Copy .wh.cpp mod sources
    for m in &plan.source_files {
        copy_file_if_needed(&m.src, &m.dst)?;
        report.mods_sources_copied += 1;
    }

    // 2. Copy Windhawk headers + WinRT/WIL directories
    for m in &plan.header_files {
        copy_file_if_needed(&m.src, &m.dst)?;
        report.headers_copied += 1;
    }
    for m in &plan.header_dirs {
        let n = copy_dir_recursive(&m.src, &m.dst)?;
        report.headers_copied += n;
    }

    // 3. Copy C++ runtime DLLs
    for m in &plan.runtime_dlls {
        copy_file_if_needed(&m.src, &m.dst)?;
        report.runtime_dlls_copied += 1;
    }

    // 4. Copy existing compiled mods + .whl companions
    for m in &plan.compiled_mods {
        copy_file_if_needed(&m.src, &m.dst)?;
        report.compiled_mods_copied += 1;
    }

    // 5. Copy freshly built Rust windhawk.dll + windhawk.lib
    for m in &plan.engine_artifacts {
        copy_file_if_needed(&m.src, &m.dst)?;
        report
            .engine_artifacts_copied
            .push(m.dst.display().to_string());
    }

    // 6. Copy userprofile.json + daemon exe
    for m in &plan.extra_files {
        if let Err(e) = copy_file_if_needed(&m.src, &m.dst) {
            report
                .warnings
                .push(format!("Skipped {}: {e}", m.dst.display()));
        }
    }

    // 7. Write standalone windhawk.ini + engine.ini
    write_standalone_ini_files(opts, plan.detected_clang.as_deref())?;

    // 8. Recursively copy HKLM\SOFTWARE\Windhawk -> HKLM\SOFTWARE\WindhawkRust
    if !opts.skip_registry {
        match copy_registry_tree(
            &opts.legacy_registry_root,
            &opts.target.registry_root,
            &opts.legacy_appdata_dir.to_string_lossy(),
            &opts.target.app_data_dir.to_string_lossy(),
        ) {
            Ok((keys, vals)) => {
                report.registry_keys_copied = keys;
                report.registry_values_copied = vals;
            }
            Err(e) => {
                return Err(e);
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rewrite_legacy_string_without_double_replace() {
        let rewritten = rewrite_legacy_string(
            r"C:\ProgramData\Windhawk\Engine\Mods\64\mod.dll",
            r"C:\ProgramData\Windhawk",
            r"C:\ProgramData\WindhawkRust",
            r"SOFTWARE\Windhawk",
            r"SOFTWARE\WindhawkRust",
        );
        assert_eq!(rewritten, r"C:\ProgramData\WindhawkRust\Engine\Mods\64\mod.dll");

        // Idempotent: already-migrated strings are untouched.
        let idempotent = rewrite_legacy_string(
            &rewritten,
            r"C:\ProgramData\Windhawk",
            r"C:\ProgramData\WindhawkRust",
            r"SOFTWARE\Windhawk",
            r"SOFTWARE\WindhawkRust",
        );
        assert_eq!(idempotent, rewritten);

        let reg = rewrite_legacy_string(
            r"HKLM\SOFTWARE\Windhawk\Engine",
            r"C:\ProgramData\Windhawk",
            r"C:\ProgramData\WindhawkRust",
            r"SOFTWARE\Windhawk",
            r"SOFTWARE\WindhawkRust",
        );
        assert_eq!(reg, r"HKLM\SOFTWARE\WindhawkRust\Engine");
    }

    #[test]
    fn test_migration_plan_and_dry_run_filesystem_layout() {
        let unique = format!(
            "wh_daemon_migrate_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let legacy_install = root.join("LegacyInstall");
        let legacy_appdata = root.join("LegacyAppData");
        let target_appdata = root.join("TargetAppData");
        let rust_build = root.join("RustBuild");

        // Populate mock legacy install + appdata + Rust build artifacts
        std::fs::create_dir_all(legacy_install.join("Compiler").join("include").join("wil"))
            .unwrap();
        std::fs::create_dir_all(legacy_install.join("Compiler").join("include").join("winrt"))
            .unwrap();
        std::fs::create_dir_all(legacy_appdata.join("ModsSource")).unwrap();
        std::fs::create_dir_all(legacy_appdata.join("Engine").join("Mods").join("64")).unwrap();
        std::fs::create_dir_all(&rust_build).unwrap();

        std::fs::write(
            legacy_install
                .join("Compiler")
                .join("include")
                .join("windhawk_api.h"),
            "// api\n",
        )
        .unwrap();
        std::fs::write(
            legacy_install
                .join("Compiler")
                .join("include")
                .join("windhawk_utils.h"),
            "// utils\n",
        )
        .unwrap();
        std::fs::write(
            legacy_install
                .join("Compiler")
                .join("include")
                .join("wil")
                .join("resource.h"),
            "// wil\n",
        )
        .unwrap();
        std::fs::write(
            legacy_appdata.join("ModsSource").join("sample-mod.wh.cpp"),
            "// ==WindhawkMod==\n",
        )
        .unwrap();
        std::fs::write(
            legacy_appdata
                .join("Engine")
                .join("Mods")
                .join("64")
                .join("sample-mod_1.0_123456.dll"),
            b"MZ",
        )
        .unwrap();
        std::fs::write(rust_build.join("windhawk.dll"), b"MZ_RUST_DLL").unwrap();
        std::fs::write(rust_build.join("windhawk.lib"), b"RUST_LIB").unwrap();

        let opts = MigrationOptions {
            legacy_install_dir: legacy_install.clone(),
            legacy_appdata_dir: legacy_appdata.clone(),
            legacy_registry_root: LEGACY_REGISTRY_ROOT.to_string(),
            target: StandalonePaths::from_root(
                target_appdata.clone(),
                r"SOFTWARE\WindhawkRustTest".to_string(),
            ),
            engine_artifact_dir: Some(rust_build.clone()),
            dry_run: false,
            skip_registry: true,
        };

        let plan = plan_migration(&opts);
        assert_eq!(plan.source_files.len(), 1);
        assert_eq!(plan.header_files.len(), 2);
        assert_eq!(plan.header_dirs.len(), 2);
        assert_eq!(plan.compiled_mods.len(), 1);
        assert_eq!(plan.engine_artifacts.len(), 2);

        let report = run_migration(&opts).unwrap();
        assert_eq!(report.mods_sources_copied, 1);
        assert_eq!(report.compiled_mods_copied, 1);
        assert_eq!(report.engine_artifacts_copied.len(), 2);
        assert!(target_appdata
            .join("ModsSource")
            .join("sample-mod.wh.cpp")
            .exists());
        assert!(target_appdata
            .join("Include")
            .join("windhawk_api.h")
            .exists());
        assert!(target_appdata
            .join("Include")
            .join("wil")
            .join("resource.h")
            .exists());
        assert!(target_appdata
            .join("Engine")
            .join("64")
            .join("windhawk.dll")
            .exists());
        assert!(target_appdata
            .join("Engine")
            .join("64")
            .join("windhawk.lib")
            .exists());
        assert!(target_appdata.join("windhawk.ini").exists());
        assert!(target_appdata.join("Engine").join("engine.ini").exists());

        // Original legacy files must remain completely intact!
        assert!(legacy_appdata
            .join("ModsSource")
            .join("sample-mod.wh.cpp")
            .exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compiler_must_be_in_a_protected_folder() {
        let root = std::env::temp_dir().join(format!("wh_clang_test_{}", std::process::id()));
        let (base, user) = (root.join("base"), root.join("user"));
        let exe = |dir: &Path| dir.join("bin").join("clang++.exe");
        std::fs::create_dir_all(user.join("bin")).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(exe(&user), "x").unwrap();
        std::fs::write(
            base.join("windhawk.ini"),
            format!("[Storage]\r\nCompilerPath={}\r\n", user.display()),
        )
        .unwrap();

        // A user-writable compiler named in windhawk.ini is ignored, also through a link or `..`.
        let missing = root.join("no-legacy");
        assert_ne!(detect_clang_compiler(&base, &missing).0, Some(exe(&user)));
        assert!(!is_protected_compiler(&exe(&base.join(r"Compiler\..\..\user")), &base));
        let link = base.join("Compiler");
        let linked = std::process::Command::new("cmd.exe")
            .args(["/c", "mklink", "/J"])
            .args([&link, &user])
            .output()
            .unwrap();
        assert!(linked.status.success());
        assert!(exe(&link).exists());
        assert_ne!(detect_clang_compiler(&base, &missing).0, Some(exe(&link)));
        std::fs::remove_dir(&link).unwrap();

        std::fs::create_dir_all(link.join("bin")).unwrap();
        std::fs::write(exe(&link), "x").unwrap();
        assert_eq!(detect_clang_compiler(&base, &missing), (Some(exe(&link)), true));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
