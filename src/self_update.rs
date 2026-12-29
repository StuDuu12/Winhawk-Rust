//! GitHub Releases updater for Windhawk Rust (`https://github.com/StuDuu12/Winhawk-Rust/releases`).
//!
//! Windows: the "Update Now" button and the unattended `WindhawkRust.exe --auto-update` (started
//! hourly by the service) share one path: download, check SHA-256, then a detached PowerShell script
//! swaps the files in `ProgramData\WindhawkRust` and rolls back if the service does not come up.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::time::Duration;

const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/StuDuu12/Winhawk-Rust/releases/latest";

#[derive(Debug, Clone)]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub release_notes: String,
    /// Lowercase hex SHA-256 of the asset as published by GitHub.
    pub sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// Parse a semver-like version string (`v0.3.6`, `0.3.6`, `1.2.0-beta`) into `(major, minor, patch)`.
pub fn parse_semver(s: &str) -> (u32, u32, u32) {
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split('-').next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    parse_semver(latest) > parse_semver(current)
}

/// Check GitHub Releases for a newer version of Windhawk Rust.
/// Returns `Ok(Some(AppUpdateInfo))` if an update is available, or `Ok(None)` if up-to-date.
pub fn check_for_app_update() -> Result<Option<AppUpdateInfo>> {
    check_for_update_from(env!("CARGO_PKG_VERSION"))
}

fn check_for_update_from(current: &str) -> Result<Option<AppUpdateInfo>> {
    let current = current.to_string();
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("WindhawkRust/{}", current))
        .build()
        .context("Failed to build HTTP client")?;

    let resp = client
        .get(GITHUB_LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .context("Failed to query GitHub latest release")?;

    if !resp.status().is_success() {
        return Ok(None);
    }

    let rel: GhRelease = resp.json().context("Failed to parse GitHub release JSON")?;
    let latest = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_newer_version(&current, &latest) {
        return Ok(None);
    }

    // Pick the platform-matching release asset
    let chosen = rel.assets.iter().find(|a| {
        let low = a.name.to_ascii_lowercase();
        #[cfg(target_os = "windows")]
        {
            low.contains("windows") && low.ends_with(".zip")
        }
        #[cfg(target_os = "macos")]
        {
            low.contains("macos") && low.ends_with(".dmg")
        }
        #[cfg(target_os = "linux")]
        {
            low.ends_with(".deb") || (low.contains("linux") && low.ends_with(".tar.gz"))
        }
    });

    let sha256 = chosen
        .and_then(|a| a.digest.as_deref())
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|h| h.to_ascii_lowercase());
    let (asset_name, download_url) = match chosen {
        Some(a) => (a.name.clone(), a.browser_download_url.clone()),
        None => (String::new(), rel.html_url.clone()),
    };

    Ok(Some(AppUpdateInfo {
        current_version: current,
        latest_version: latest,
        release_url: rel.html_url,
        download_url,
        asset_name,
        release_notes: rel.body,
        sha256,
    }))
}

/// Install `info` now (the "Update Now" button). On Windows the caller must exit afterwards: the
/// detached script waits for this process, swaps the files and starts the new version.
pub fn download_and_apply_update(info: &AppUpdateInfo) -> Result<String> {
    #[cfg(target_os = "windows")]
    if info.download_url.to_ascii_lowercase().ends_with(".zip") {
        let zip = windows::download_verified(info)?;
        windows::launch_installer(info, &zip, true)?;
        return Ok(format!(
            "Updating to Windhawk Rust v{} — restarting automatically...",
            info.latest_version
        ));
    }
    let _ = open::that(&info.release_url);
    Ok(format!(
        "Opened Windhawk Rust v{} release page in your browser.",
        info.latest_version
    ))
}

#[cfg(target_os = "windows")]
pub(crate) use windows::append_log;
#[cfg(target_os = "windows")]
pub use windows::{hand_over_to_installed_version, mark_gui_running, run_auto_update};

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use crate::windhawk_store::{
        discover_standalone_paths, read_app_settings, STANDALONE_APP_DATA_DIR,
        STANDALONE_REGISTRY_ROOT,
    };
    use core::ffi::c_void;
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    const CREATE_NO_WINDOW: u32 = 0x08000000;
    const GUI_MUTEX: &str = "Global\\WindhawkRustGui\0";

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(attrs: *const c_void, owner: i32, name: *const u16) -> *mut c_void;
        fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptHash(
            algorithm: *mut c_void,
            secret: *const u8,
            secret_len: u32,
            input: *const u8,
            input_len: u32,
            output: *mut u8,
            output_len: u32,
        ) -> i32;
    }

    pub(super) fn sha256_hex(data: &[u8]) -> Result<String> {
        const BCRYPT_SHA256_ALG_HANDLE: usize = 0x41;
        let mut out = [0u8; 32];
        let status = unsafe {
            BCryptHash(
                BCRYPT_SHA256_ALG_HANDLE as *mut c_void,
                std::ptr::null(),
                0,
                data.as_ptr(),
                u32::try_from(data.len()).context("Update package is too large")?,
                out.as_mut_ptr(),
                out.len() as u32,
            )
        };
        if status != 0 {
            bail!("BCryptHash failed with status {status:#x}");
        }
        Ok(out.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// Lets the unattended updater see that the app is open. Held until the process exits.
    pub fn mark_gui_running() {
        let name: Vec<u16> = GUI_MUTEX.encode_utf16().collect();
        unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    }

    fn is_gui_running() -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let name: Vec<u16> = GUI_MUTEX.encode_utf16().collect();
        let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
        if handle.is_null() {
            return false;
        }
        unsafe { CloseHandle(handle) };
        true
    }

    fn settings_key() -> std::io::Result<RegKey> {
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .create_subkey(format!(r"{STANDALONE_REGISTRY_ROOT}\Settings"))
            .map(|(key, _)| key)
    }

    /// Updates go to `ProgramData\WindhawkRust`, not to the folder the user extracted. When this exe
    /// is older than the installed one, start that instead. Returns true if this process should exit.
    pub fn hand_over_to_installed_version() -> bool {
        let installed_exe = Path::new(STANDALONE_APP_DATA_DIR).join("WindhawkRust.exe");
        let (Ok(current_exe), Ok(installed_exe)) = (
            std::env::current_exe().and_then(|p| p.canonicalize()),
            installed_exe.canonicalize(),
        ) else {
            return false;
        };
        let installed: String = settings_key()
            .and_then(|key| key.get_value("InstalledAppVersion"))
            .unwrap_or_default();
        current_exe != installed_exe
            && is_newer_version(env!("CARGO_PKG_VERSION"), &installed)
            && Command::new(&installed_exe).spawn().is_ok()
    }

    /// Entry point of `WindhawkRust.exe --auto-update`. The outcome goes to `update.log`.
    pub fn run_auto_update() {
        if let Err(e) =
            crate::install_acl::secure_install_dir(Path::new(STANDALONE_APP_DATA_DIR))
        {
            append_log(&format!("Failed to restrict the install folder: {e}"));
        }
        let message = match try_auto_update() {
            Ok(None) => return,
            Ok(Some(message)) => message,
            Err(e) => format!("Auto-update failed: {e:#}"),
        };
        append_log(&message);
    }

    pub(crate) fn append_log(message: &str) {
        let log = Path::new(STANDALONE_APP_DATA_DIR).join("update.log");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
            let _ = writeln!(file, "{now} {message}");
        }
    }

    fn try_auto_update() -> Result<Option<String>> {
        if read_app_settings(&discover_standalone_paths()).disable_app_auto_update
            || is_gui_running()
        {
            return Ok(None);
        }
        let Some(info) = check_for_app_update()? else {
            return Ok(None);
        };
        // One unattended attempt per release, so a broken one cannot restart the service every hour.
        let key = settings_key()?;
        let attempted: String = key.get_value("AutoUpdateAttempted").unwrap_or_default();
        if attempted == info.latest_version {
            return Ok(None);
        }
        let zip = download_verified(&info)?;
        if is_gui_running() {
            return Ok(None);
        }
        key.set_value("AutoUpdateAttempted", &info.latest_version)?;
        launch_installer(&info, &zip, false)?;
        Ok(Some(format!(
            "Installing v{} over v{}",
            info.latest_version, info.current_version
        )))
    }

    pub(super) fn download_verified(info: &AppUpdateInfo) -> Result<Vec<u8>> {
        if !info.download_url.to_ascii_lowercase().ends_with(".zip") {
            bail!("Release v{} has no Windows package", info.latest_version);
        }
        let expected = info
            .sha256
            .as_deref()
            .context("GitHub published no SHA-256 for the update package")?;
        let resp = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(600))
            .user_agent(format!("WindhawkRust/{}", info.current_version))
            .build()?
            .get(&info.download_url)
            .send()
            .context("Failed to download update package")?;
        if !resp.status().is_success() {
            bail!("Download failed with HTTP {}", resp.status());
        }
        let zip = resp.bytes().context("Failed to download update package")?;
        let actual = sha256_hex(&zip)?;
        if actual != expected {
            bail!("Update package is corrupt: SHA-256 is {actual}, expected {expected}");
        }
        Ok(zip.to_vec())
    }

    pub(super) fn launch_installer(info: &AppUpdateInfo, zip: &[u8], from_gui: bool) -> Result<()> {
        let base = PathBuf::from(STANDALONE_APP_DATA_DIR);
        let staging = base.join(format!(
            "AppUpdate-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        ));
        // create_dir fails on an existing folder, so nobody can prepare its content in advance.
        std::fs::create_dir(&staging)
            .with_context(|| format!("Failed to create {}", staging.display()))?;
        let result = (|| {
            // The script runs as SYSTEM/admin: keep other users from changing what it installs.
            let acl = Command::new("icacls.exe")
                .arg(&staging)
                .args(["/inheritance:r", "/grant:r"])
                .args(["*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "/Q"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()?;
            if !acl.status.success() {
                bail!("Failed to restrict access to {}", staging.display());
            }
            std::fs::write(staging.join("update.zip"), zip)?;
            let script = staging.join("apply_update.ps1");
            std::fs::write(
                &script,
                installer_script(&InstallJob {
                    staging: &staging,
                    base: &base,
                    service: "WindhawkRust",
                    settings_key: &format!(r"HKLM:\{STANDALONE_REGISTRY_ROOT}\Settings"),
                    version: &info.latest_version,
                    gui_pid: from_gui.then(std::process::id),
                }),
            )?;
            run_script(&script).spawn().context("Failed to launch the update installer")?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result
    }

    pub(super) fn run_script(script: &Path) -> Command {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    pub(super) struct InstallJob<'a> {
        /// Holds `update.zip`; deleted at the end.
        pub staging: &'a Path,
        pub base: &'a Path,
        pub service: &'a str,
        pub settings_key: &'a str,
        pub version: &'a str,
        /// Set for "Update Now": wait for this process, then open the app again.
        pub gui_pid: Option<u32>,
    }

    pub(super) fn installer_script(job: &InstallJob) -> String {
        let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let header = format!(
            "$staging = {}\n$base = {}\n$service = {}\n$settingsKey = {}\n$version = {}\n$guiPid = {}\n",
            quote(&job.staging.to_string_lossy()),
            quote(&job.base.to_string_lossy()),
            quote(job.service),
            quote(job.settings_key),
            quote(job.version),
            job.gui_pid.unwrap_or(0),
        );
        // Windows PowerShell reads a script without BOM in the ANSI code page.
        format!("\u{feff}{header}{INSTALLER_BODY}")
    }

    const INSTALLER_BODY: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$stamp = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
$swapped = New-Object System.Collections.ArrayList

function Write-UpdateLog($message) {
    Add-Content -LiteralPath "$base\update.log" -Value "$(Get-Date -Format s) $message" -ErrorAction SilentlyContinue
}
# A DLL/EXE still loaded by a process cannot be overwritten or deleted, but it can be renamed.
function Install-UpdateFile($name, $dst) {
    $old = "$dst.$stamp.old"
    if (Test-Path -LiteralPath $dst) { Move-Item -LiteralPath $dst -Destination $old }
    [void]$swapped.Add(@($dst, $old))
    Copy-Item -LiteralPath "$staging\files\$name" -Destination $dst
}

if ($guiPid) { Wait-Process -Id $guiPid -Timeout 30 -ErrorAction SilentlyContinue }
$svc = Get-Service -Name $service -ErrorAction SilentlyContinue
$wasRunning = $svc -and $svc.Status -eq 'Running'

try {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::ExtractToDirectory("$staging\update.zip", "$staging\files")
    $targets = [ordered]@{
        'WindhawkRust.exe'         = "$base\WindhawkRust.exe"
        'windhawk-rust-daemon.exe' = "$base\windhawk-rust-daemon.exe"
        'windhawk-rust-island.exe' = "$base\windhawk-rust-island.exe"
        'windhawk.lib'             = "$base\Engine\64\windhawk.lib"
        'windhawk.dll'             = "$base\Engine\64\windhawk.dll"
    }
    foreach ($name in $targets.Keys) {
        if (-not (Test-Path -LiteralPath "$staging\files\$name")) { throw "$name is missing from the package" }
    }
    New-Item -ItemType Directory -Force -Path "$base\Engine\64", "$base\ModsSource", "$base\assets" | Out-Null

    if ($wasRunning) { Stop-Service -Name $service -Force }
    Get-Process -Name 'windhawk-rust-island' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq "$base\windhawk-rust-island.exe" } |
        Stop-Process -Force -ErrorAction SilentlyContinue

    foreach ($name in $targets.Keys) { Install-UpdateFile $name $targets[$name] }
    foreach ($extra in @(
            @('mods\local-dynamic-island.wh.cpp', 'ModsSource\local-dynamic-island.wh.cpp'),
            @('assets\windhawk-sdk-headers.zip', 'assets\windhawk-sdk-headers.zip'))) {
        if (Test-Path -LiteralPath "$staging\files\$($extra[0])") { Install-UpdateFile $extra[0] "$base\$($extra[1])" }
    }

    if ($wasRunning) {
        Start-Service -Name $service
        Start-Sleep -Seconds 5
        if ((Get-Service -Name $service).Status -ne 'Running') { throw 'the new service stopped right after starting' }
    }
    Set-ItemProperty -LiteralPath $settingsKey -Name 'InstalledAppVersion' -Value $version
    Write-UpdateLog "Installed v$version"
} catch {
    Write-UpdateLog "Installing v$version failed, restoring the previous version: $_"
    $ErrorActionPreference = 'Continue'
    if ($wasRunning) { Stop-Service -Name $service -Force -ErrorAction SilentlyContinue }
    foreach ($pair in $swapped) {
        $dst, $old = $pair
        if (Test-Path -LiteralPath $dst) { Move-Item -LiteralPath $dst -Destination "$dst.$($stamp + 1).old" }
        if (Test-Path -LiteralPath $old) { Move-Item -LiteralPath $old -Destination $dst }
    }
    if ($wasRunning) { Start-Service -Name $service }
}

$ErrorActionPreference = 'SilentlyContinue'
# Files still loaded somewhere stay until the next update.
Get-ChildItem -Path $base, "$base\Engine\64", "$base\ModsSource", "$base\assets" -File |
    Where-Object { $_.Name -match '\.\d{13}\.old$' } | Remove-Item -Force
if ($guiPid) {
    if (Test-Path "$base\windhawk-rust-island.exe") { Start-Process "$base\windhawk-rust-island.exe" }
    Start-Process "$base\WindhawkRust.exe"
}
Remove-Item -Recurse -Force -LiteralPath $staging
"#;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("0.3.5", "v0.3.6"));
        assert!(is_newer_version("0.3.5", "0.4.0"));
        assert!(is_newer_version("0.3.5", "1.0.0"));
        assert!(!is_newer_version("0.3.6", "v0.3.6"));
        assert!(!is_newer_version("0.3.6", "v0.3.5"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            windows::sha256_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "downloads the latest release from GitHub"]
    fn latest_release_downloads_and_verifies() {
        let mut info = check_for_update_from("0.0.0").unwrap().expect("a release");
        assert!(windows::download_verified(&info).unwrap().starts_with(b"PK"));
        info.sha256 = Some("0".repeat(64));
        assert!(windows::download_verified(&info).is_err());
    }

    /// Runs the real installer script on a fake install folder, without a service.
    #[cfg(target_os = "windows")]
    #[test]
    fn installer_script_updates_and_rolls_back() {
        use std::os::windows::fs::OpenOptionsExt;
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};

        let id = std::process::id();
        let root = std::env::temp_dir().join(format!("wh update tést {id}"));
        let base = root.join("base");
        let engine = base.join("Engine").join("64");
        let reg_path = format!(r"SOFTWARE\WindhawkRustUpdateTest_{id}");
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (reg, _) = hkcu.create_subkey(&reg_path).unwrap();
        let files = [
            base.join("WindhawkRust.exe"),
            base.join("windhawk-rust-daemon.exe"),
            base.join("windhawk-rust-island.exe"),
            engine.join("windhawk.lib"),
            engine.join("windhawk.dll"),
        ];
        std::fs::create_dir_all(&engine).unwrap();
        for f in &files {
            std::fs::write(f, "old").unwrap();
        }

        let package = root.join("package");
        std::fs::create_dir_all(&package).unwrap();
        for f in &files {
            std::fs::write(package.join(f.file_name().unwrap()), "new").unwrap();
        }
        let install = |version: &str| {
            let staging = root.join("staging");
            std::fs::create_dir_all(&staging).unwrap();
            let zipped = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-Command", "Compress-Archive -Path \"$env:SRC\\*\" -DestinationPath \"$env:DST\""])
                .env("SRC", &package)
                .env("DST", staging.join("update.zip"))
                .status()
                .unwrap();
            assert!(zipped.success());
            let script = root.join("apply_update.ps1");
            let job = windows::InstallJob {
                staging: &staging,
                base: &base,
                service: "WindhawkRustNoSuchService",
                settings_key: &format!(r"HKCU:\{reg_path}"),
                version,
                gui_pid: None,
            };
            std::fs::write(&script, windows::installer_script(&job)).unwrap();
            assert!(windows::run_script(&script).status().unwrap().success());
            assert!(!staging.exists(), "staging folder must be removed");
        };
        let contents = || files.clone().map(|f| std::fs::read_to_string(f).unwrap());
        let log = || std::fs::read_to_string(base.join("update.log")).unwrap();
        let installed = || reg.get_value::<String, _>("InstalledAppVersion").unwrap_or_default();

        // The last file cannot even be renamed: everything swapped before it must come back.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&files[4])
            .unwrap();
        install("9.9.8");
        drop(lock);
        assert_eq!(contents(), ["old"; 5], "{}", log());
        assert_eq!(installed(), "");
        assert!(log().contains("restoring the previous version"));

        install("9.9.9");
        assert_eq!(contents(), ["new"; 5], "{}", log());
        assert_eq!(installed(), "9.9.9");
        let leftovers = std::fs::read_dir(&engine).unwrap().count();
        assert_eq!(leftovers, 2, "old files must be cleaned up");

        hkcu.delete_subkey_all(&reg_path).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
