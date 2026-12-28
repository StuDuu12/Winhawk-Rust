//! Built-in GitHub Releases auto-update checker & 1-click in-place self-updater
//! for Windhawk Rust (`https://github.com/StuDuu12/Winhawk-Rust/releases`).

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
    let current = env!("CARGO_PKG_VERSION").to_string();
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
    }))
}

/// Download the latest Windows Release ZIP and launch a detached in-place self-updater script
/// that replaces all binaries cleanly and restarts Windhawk Rust automatically.
pub fn download_and_apply_update(info: &AppUpdateInfo) -> Result<String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = open::that(&info.release_url);
        return Ok(format!(
            "Opened Windhawk Rust v{} release page in your browser.",
            info.latest_version
        ));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        const DETACHED_PROCESS: u32 = 0x00000008;

        if !info.download_url.to_ascii_lowercase().ends_with(".zip") {
            let _ = open::that(&info.release_url);
            return Ok("Opened GitHub Release page to download update.".to_string());
        }

        let current_exe = std::env::current_exe().context("Cannot determine current exe path")?;
        let current_pid = std::process::id();
        let tmp_dir = std::env::temp_dir().join("WindhawkRustSelfUpdate");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir)?;

        let zip_path = tmp_dir.join("update.zip");
        let extract_dir = tmp_dir.join("extracted");

        // 1. Download release ZIP using reqwest
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .user_agent(format!("WindhawkRust/{}", info.current_version))
            .build()?;
        let mut resp = client
            .get(&info.download_url)
            .send()
            .context("Failed to download update package")?;
        if !resp.status().is_success() {
            bail!("Download failed with HTTP {}", resp.status());
        }
        let mut out_file = std::fs::File::create(&zip_path)?;
        std::io::copy(&mut resp, &mut out_file)?;
        drop(out_file);

        // 2. Write detached PowerShell script that waits for this PID to exit,
        // extracts & swaps binaries in-place, restarts daemon & island, and relaunches WindhawkRust!
        let script_path = tmp_dir.join("apply_update.ps1");
        let ps_script = format!(
            r#"
$ErrorActionPreference = 'SilentlyContinue'
$pidToWait = {pid}
for ($i = 0; $i -lt 40; $i++) {{
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::ExtractToDirectory('{zip}', '{ext}')
Stop-Process -Name 'windhawk-rust-island' -Force -ErrorAction SilentlyContinue
$svc = Get-Service -Name 'WindhawkRust' -ErrorAction SilentlyContinue
$wasRunning = ($svc -and $svc.Status -eq 'Running')
if ($wasRunning) {{ Stop-Service -Name 'WindhawkRust' -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500 }}

$base = 'C:\ProgramData\WindhawkRust'
New-Item -ItemType Directory -Force -Path "$base\Engine\64", "$base\ModsSource", "$base\assets" | Out-Null
if (Test-Path '{ext}\WindhawkRust.exe') {{
    Copy-Item -Force '{ext}\WindhawkRust.exe' '{cur_exe}'
    Copy-Item -Force '{ext}\WindhawkRust.exe' "$base\WindhawkRust.exe"
}}
if (Test-Path '{ext}\windhawk-rust-island.exe') {{ Copy-Item -Force '{ext}\windhawk-rust-island.exe' "$base\windhawk-rust-island.exe" }}
if (Test-Path '{ext}\windhawk-rust-daemon.exe') {{ Copy-Item -Force '{ext}\windhawk-rust-daemon.exe' "$base\windhawk-rust-daemon.exe" }}
if (Test-Path '{ext}\windhawk.dll') {{ Copy-Item -Force '{ext}\windhawk.dll' "$base\Engine\64\windhawk.dll" }}
if (Test-Path '{ext}\windhawk.lib') {{ Copy-Item -Force '{ext}\windhawk.lib' "$base\Engine\64\windhawk.lib" }}
if (Test-Path '{ext}\mods\local-dynamic-island.wh.cpp') {{ Copy-Item -Force '{ext}\mods\local-dynamic-island.wh.cpp' "$base\ModsSource\local-dynamic-island.wh.cpp" }}
if (Test-Path '{ext}\assets\windhawk-sdk-headers.zip') {{ Copy-Item -Force '{ext}\assets\windhawk-sdk-headers.zip' "$base\assets\windhawk-sdk-headers.zip" }}

if ($wasRunning) {{ Start-Service -Name 'WindhawkRust' -ErrorAction SilentlyContinue }}
if (Test-Path "$base\windhawk-rust-island.exe") {{ Start-Process "$base\windhawk-rust-island.exe" }}
Start-Process '{cur_exe}'
Start-Sleep -Seconds 2
Remove-Item -Recurse -Force '{tmp}' -ErrorAction SilentlyContinue
"#,
            pid = current_pid,
            zip = zip_path.to_string_lossy().replace('\'', "''"),
            ext = extract_dir.to_string_lossy().replace('\'', "''"),
            cur_exe = current_exe.to_string_lossy().replace('\'', "''"),
            tmp = tmp_dir.to_string_lossy().replace('\'', "''"),
        );
        std::fs::write(&script_path, ps_script)?;

        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
                script_path.to_string_lossy().as_ref(),
            ])
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .context("Failed to launch detached self-updater")?;

        Ok(format!(
            "Updating to Windhawk Rust v{} — restarting automatically...",
            info.latest_version
        ))
    }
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
}
