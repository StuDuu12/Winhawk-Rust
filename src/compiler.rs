use crate::mod_parser::parse_metadata_block;
use crate::models::{CompileResult, RuntimeMode, WindhawkPaths};
use anyhow::{bail, Context, Result};
use rand::Rng;
use std::io::Write;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Split a compilerOptions string into arguments, supporting basic double/single quotes.
pub fn split_compiler_options(opts: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_double = false;
    let mut in_single = false;

    for ch in opts.chars() {
        match ch {
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            c if c.is_whitespace() && !in_double && !in_single => {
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

/// Map a Windhawk architecture string to `(arch_subdir, clang_target_triple)`.
fn arch_to_target(arch: &str) -> Option<(&'static str, &'static str)> {
    match arch.trim().to_lowercase().as_str() {
        "x86" | "i686" | "32" => Some(("32", "i686-w64-mingw32")),
        "x86-64" | "x64" | "amd64" | "64" => Some(("64", "x86_64-w64-mingw32")),
        "arm64" | "aarch64" => Some(("arm64", "aarch64-w64-mingw32")),
        _ => None,
    }
}

/// Resolve the `clang++.exe` binary for the active `WindhawkPaths`.
pub fn resolve_clang_exe(paths: &WindhawkPaths) -> PathBuf {
    if paths.compiler_exe.exists() {
        return paths.compiler_exe.clone();
    }
    let under_compiler = paths.compiler_path.join("bin").join("clang++.exe");
    if under_compiler.exists() {
        return under_compiler;
    }
    crate::windhawk_store::find_standalone_clang()
}

/// Download and install the standalone `llvm-mingw` (`clang++.exe`) toolchain directly from
/// official GitHub Releases into `C:\ProgramData\WindhawkRust\Compiler\` (machine-wide, works
/// cleanly from Administrator context without hitting WinGet's user-scope restriction!).
pub fn install_llvm_mingw_via_winget() -> Result<String> {
    #[cfg(not(target_os = "windows"))]
    {
        Ok("Clang++ installation is Windows-only.".to_string())
    }
    #[cfg(target_os = "windows")]
    {
        let existing = crate::windhawk_store::find_standalone_clang();
        if existing.exists() {
            return Ok(format!(
                "Clang++ (llvm-mingw) is already installed at {}",
                existing.display()
            ));
        }

        // Download latest official llvm-mingw UCRT x86_64 ZIP directly from GitHub
        // into `C:\ProgramData\WindhawkRust\Compiler\` (works 100% in Admin & LocalSystem!).
        let ps_script = r#"
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$rel = Invoke-RestMethod 'https://api.github.com/repos/mstorsjo/llvm-mingw/releases/latest' -Headers @{'User-Agent'='WindhawkRust'}
$asset = $rel.assets | Where-Object { $_.name -match 'ucrt-x86_64\.zip$' } | Select-Object -First 1
if (-not $asset) { throw 'No ucrt-x86_64.zip asset found in llvm-mingw releases' }
# Not in TEMP: moved files keep their access rights, and the user could change the compiler there.
$base = 'C:\ProgramData\WindhawkRust'
New-Item -ItemType Directory -Force -Path $base | Out-Null
$tmpZip = Join-Path $base 'llvm-mingw-ucrt.zip'
$tmpDir = Join-Path $base 'llvm-mingw-extract'
if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
$wc = New-Object System.Net.WebClient
$wc.Headers.Add('User-Agent', 'WindhawkRust')
$wc.DownloadFile($asset.browser_download_url, $tmpZip)
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory($tmpZip, $tmpDir)
$inner = Get-ChildItem $tmpDir -Directory | Select-Object -First 1
if (-not $inner) { throw 'Extracted archive did not contain a root folder' }
$dst = Join-Path $base 'Compiler'
if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
Move-Item -Path $inner.FullName -Destination $dst -Force
Remove-Item -Force $tmpZip -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue
"#;
        let mut ps = Command::new("powershell.exe");
        ps.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps_script]);
        ps.creation_flags(CREATE_NO_WINDOW);
        let ps_out = ps
            .output()
            .context("Failed to execute PowerShell downloader for llvm-mingw")?;

        let found_after = crate::windhawk_store::find_standalone_clang();
        if found_after.exists() {
            return Ok(format!(
                "Clang++ (llvm-mingw) installed cleanly at {}",
                found_after.display()
            ));
        }

        let stderr = String::from_utf8_lossy(&ps_out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&ps_out.stdout).trim().to_string();
        bail!(
            "Failed to download/extract llvm-mingw: {} {}",
            stderr,
            stdout
        )
    }
}

/// Ensure `C:\ProgramData\WindhawkRust\Include\` has the complete standalone SDK headers
/// (`windhawk_api.h`, `windhawk_utils.h`, `winrt/`, `wil/`) so WinUI/XAML styler mods
/// like `windows-11-notification-center-styler` compile cleanly on any fresh Windows PC!
pub fn ensure_sdk_headers_installed() -> Result<String> {
    #[cfg(not(target_os = "windows"))]
    {
        Ok("SDK headers are Windows-only.".to_string())
    }
    #[cfg(target_os = "windows")]
    {
        let inc_dir = PathBuf::from(crate::windhawk_store::STANDALONE_APP_DATA_DIR).join("Include");
        if inc_dir.join("winrt").is_dir()
            && inc_dir.join("wil").is_dir()
            && inc_dir.join("windhawk_api.h").is_file()
        {
            return Ok("Standalone SDK headers already installed.".to_string());
        }

        // Check sibling `assets\windhawk-sdk-headers.zip` next to exe first (offline instant extract!)
        let mut local_zip: Option<PathBuf> = None;
        if let Ok(cur) = std::env::current_exe() {
            if let Some(dir) = cur.parent() {
                let c1 = dir.join("assets").join("windhawk-sdk-headers.zip");
                let c2 = dir.join("windhawk-sdk-headers.zip");
                if c1.is_file() {
                    local_zip = Some(c1);
                } else if c2.is_file() {
                    local_zip = Some(c2);
                }
            }
        }

        let zip_arg = local_zip
            .as_ref()
            .map(|p| p.to_string_lossy().replace('\'', "''"))
            .unwrap_or_default();

        let ps_script = format!(
            r#"
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$dst = 'C:\ProgramData\WindhawkRust\Include'
New-Item -ItemType Directory -Force -Path $dst | Out-Null
$zipPath = '{}'
$downloaded = $false
if (-not $zipPath -or -not (Test-Path $zipPath)) {{
    $zipPath = 'C:\ProgramData\WindhawkRust\windhawk-sdk-headers.zip'
    $wc = New-Object System.Net.WebClient
    $wc.Headers.Add('User-Agent', 'WindhawkRust')
    $wc.DownloadFile('https://raw.githubusercontent.com/StuDuu12/Winhawk-Rust/main/assets/windhawk-sdk-headers.zip', $zipPath)
    $downloaded = $true
}}
Expand-Archive -Path $zipPath -DestinationPath $dst -Force
if ($downloaded) {{ Remove-Item -Force $zipPath -ErrorAction SilentlyContinue }}
"#,
            zip_arg
        );

        let mut ps = Command::new("powershell.exe");
        ps.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script]);
        ps.creation_flags(CREATE_NO_WINDOW);
        let out = ps
            .output()
            .context("Failed to extract standalone SDK headers")?;

        if inc_dir.join("winrt").is_dir() && inc_dir.join("wil").is_dir() {
            Ok("Standalone SDK headers (winrt + wil + Windhawk API) installed.".to_string())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            bail!("Failed to install SDK headers: {}", err)
        }
    }
}

/// Compile a `.wh.cpp` mod using either Standalone system `llvm-mingw` `clang++.exe`
/// (with `C:\ProgramData\WindhawkRust\Include` + Rust `windhawk.lib`) or Legacy Windhawk's Clang.
///
/// When `dry_run` is `true`, outputs compiled DLLs into a temporary directory
/// (`%TEMP%\winhawk_rust_compile_test`) so active Windhawk DLLs are never modified.
/// When `dry_run` is `false`, outputs directly into `paths.engine_mods_dir\<arch>\<dll_name>`.
pub fn compile_mod(
    paths: &WindhawkPaths,
    mod_id: &str,
    source: &str,
    dry_run: bool,
) -> Result<CompileResult> {
    let start = Instant::now();
    if paths.mode == RuntimeMode::Standalone
        && (!paths.include_dir.join("winrt").is_dir() || !paths.include_dir.join("wil").is_dir())
    {
        let _ = ensure_sdk_headers_installed();
    }
    let clang = resolve_clang_exe(paths);
    if !clang.exists() {
        bail!(
            "Clang++ compiler (llvm-mingw) not found. Go to 'Engine & Sync' -> click 'Install Clang++ (llvm-mingw)'."
        );
    }

    let meta = parse_metadata_block(source);
    let effective_id = if !mod_id.is_empty() {
        mod_id.to_string()
    } else if !meta.id.is_empty() {
        meta.id.clone()
    } else {
        "unnamed-mod".to_string()
    };
    let version = if meta.version.is_empty() {
        "0.1".to_string()
    } else {
        meta.version.clone()
    };

    // Determine target architectures.
    // In Standalone mode, default to 64-bit (x86-64) unless 32-bit windhawk.lib is also present.
    let mut targets: Vec<(&'static str, &'static str)> = Vec::new();
    if meta.architecture.is_empty() {
        targets.push(("64", "x86_64-w64-mingw32"));
        if !dry_run {
            let lib32 = paths.engine_path.join("32").join("windhawk.lib");
            if lib32.exists() {
                targets.push(("32", "i686-w64-mingw32"));
            }
        }
    } else {
        for arch in &meta.architecture {
            if let Some(t) = arch_to_target(arch) {
                if !targets.contains(&t) {
                    targets.push(t);
                }
            }
        }
        if targets.is_empty() {
            targets.push(("64", "x86_64-w64-mingw32"));
        }
    }

    let suffix: u32 = rand::thread_rng().gen_range(100_000..=999_999);
    let dll_file_name = format!("{}_{}_{}.dll", effective_id, version, suffix);

    let extra_opts: Vec<String> = meta
        .compiler_options
        .as_deref()
        .map(split_compiler_options)
        .unwrap_or_default();

    let mut all_stdout = String::new();
    let mut all_stderr = String::new();
    let mut output_files: Vec<PathBuf> = Vec::new();
    let mut command_lines: Vec<String> = Vec::new();
    let mut compiled_arches: Vec<String> = Vec::new();
    let mut all_success = true;

    let is_standalone = paths.mode == RuntimeMode::Standalone;
    let working_dir = if paths.compiler_path.exists() {
        paths.compiler_path.clone()
    } else {
        clang
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    };

    for (arch_dir, triple) in &targets {
        let out_dir = if dry_run {
            std::env::temp_dir()
                .join("winhawk_rust_compile_test")
                .join(arch_dir)
        } else {
            paths.engine_mods_dir.join(arch_dir)
        };
        std::fs::create_dir_all(&out_dir)
            .with_context(|| format!("Failed to create output directory {}", out_dir.display()))?;

        let out_dll = out_dir.join(&dll_file_name);
        let windhawk_lib = paths.engine_path.join(arch_dir).join("windhawk.lib");
        if !windhawk_lib.exists() {
            bail!(
                "windhawk.lib not found at {} (build crates/wh-engine or run --migrate)",
                windhawk_lib.display()
            );
        }

        let mut args: Vec<String> = vec![
            "-std=c++23".to_string(),
            "-O2".to_string(),
            "-shared".to_string(),
            "-DUNICODE".to_string(),
            "-D_UNICODE".to_string(),
            "-DWINVER=0x0A00".to_string(),
            "-D_WIN32_WINNT=0x0A00".to_string(),
            "-D_WIN32_IE=0x0A00".to_string(),
            "-DNTDDI_VERSION=0x0A000008".to_string(),
            "-D__USE_MINGW_ANSI_STDIO=0".to_string(),
            "-DWH_MOD".to_string(),
            format!("-DWH_MOD_ID=L\"{}\"", effective_id),
            format!("-DWH_MOD_VERSION=L\"{}\"", version),
        ];

        // Add standalone include directory (`windhawk_api.h`, `windhawk_utils.h`, `winrt/`, `wil/`).
        // Use `-idirafter` so system llvm-mingw's `include/c++/v1/` always takes priority over any C headers.
        if paths.include_dir.exists() {
            args.push("-idirafter".to_string());
            args.push(paths.include_dir.to_string_lossy().to_string());
        } else if is_standalone {
            let legacy_inc = PathBuf::from(r"C:\Program Files\Windhawk\Compiler\include");
            if legacy_inc.exists() {
                args.push("-idirafter".to_string());
                args.push(legacy_inc.to_string_lossy().to_string());
            }
        }

        args.extend([
            windhawk_lib.to_string_lossy().to_string(),
            "-x".to_string(),
            "c++".to_string(),
            "-".to_string(),
            "-include".to_string(),
            "windhawk_api.h".to_string(),
            "-target".to_string(),
            triple.to_string(),
            "-Wl,--export-all-symbols".to_string(),
            "-o".to_string(),
            out_dll.to_string_lossy().to_string(),
        ]);

        if is_standalone {
            // Link C++ runtime statically when using system llvm-mingw so mods are self-contained.
            args.push("-static-libstdc++".to_string());
            args.push("-static-libgcc".to_string());
        }

        args.extend(extra_opts.iter().cloned());

        command_lines.push(format!("\"{}\" {}", clang.display(), args.join(" ")));

        let mut cmd = Command::new(&clang);
        cmd.current_dir(&working_dir)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", clang.display()))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(source.as_bytes())
                .context("Failed to write .wh.cpp source to compiler stdin")?;
        }

        let output = child
            .wait_with_output()
            .context("Failed waiting for clang++")?;

        let out_str = String::from_utf8_lossy(&output.stdout);
        let err_str = String::from_utf8_lossy(&output.stderr);

        if !out_str.is_empty() {
            all_stdout.push_str(&format!("[{}]\n{}\n", arch_dir, out_str));
        }
        if !err_str.is_empty() {
            all_stderr.push_str(&format!("[{}]\n{}\n", arch_dir, err_str));
        }

        if output.status.success() && out_dll.exists() {
            compiled_arches.push((*arch_dir).to_string());
            output_files.push(out_dll);
        } else {
            all_success = false;
            if all_stderr.is_empty() {
                all_stderr.push_str(&format!(
                    "[{}] Compiler exited with status {}\n",
                    arch_dir, output.status
                ));
            }
            break;
        }
    }

    Ok(CompileResult {
        success: all_success,
        mod_id: effective_id,
        architectures: compiled_arches,
        output_files,
        command_lines,
        stdout: all_stdout,
        stderr: all_stderr,
        duration_ms: start.elapsed().as_millis() as u64,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_compiler_options() {
        let opts = r#"-DWINVER=0x0A00 -lcomctl32 -Wl,--export-all-symbols -DFOO="bar baz""#;
        let parts = split_compiler_options(opts);
        assert_eq!(
            parts,
            vec![
                "-DWINVER=0x0A00",
                "-lcomctl32",
                "-Wl,--export-all-symbols",
                "-DFOO=bar baz"
            ]
        );
    }
}
