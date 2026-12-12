use crate::catalog::{fetch_mod_source, parse_catalog_json, CATALOG_URL};
use crate::engine::signal_reload_event;
use crate::models::{
    CompileResult, OriginCheckReport, OriginModUpdate, OriginSyncConfig, OriginSyncEvent,
    WindhawkPaths,
};
use crate::windhawk_store::{
    install_or_update_mod, list_installed_mods, set_mod_origin_source_hash,
    STANDALONE_APP_DATA_DIR,
};
use anyhow::{bail, Context, Result};
use chrono::Utc;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

const MAX_RECENT_EVENTS: usize = 50;

pub const ORIGIN_MODS_API_H_URL: &str =
    "https://raw.githubusercontent.com/ramensoftware/windhawk/main/src/windhawk/engine/mods_api.h";
pub const ORIGIN_MODS_API_INTERNAL_H_URL: &str =
    "https://raw.githubusercontent.com/ramensoftware/windhawk/main/src/windhawk/engine/mods_api_internal.h";

fn now_rfc3339() -> String {
    Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

fn http_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("WindhawkRust-OriginSync/0.1.0")
        .build()
        .context("Failed to build HTTP client for Origin Sync")
}

/// Deterministic 64-bit FNV-1a hex digest of mod source text (zero extra crate overhead).
pub fn compute_source_hash(source: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in source.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

/// Path to `origin_sync.json` (shared between GUI and `windhawk-rust-daemon`).
pub fn origin_sync_config_path(paths: &WindhawkPaths) -> PathBuf {
    if paths.mode.is_standalone() {
        paths.app_data_dir.join("origin_sync.json")
    } else {
        PathBuf::from(STANDALONE_APP_DATA_DIR).join("origin_sync.json")
    }
}

/// Load `origin_sync.json` or return sensible defaults.
pub fn load_origin_sync_config(paths: &WindhawkPaths) -> OriginSyncConfig {
    let path = origin_sync_config_path(paths);
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<OriginSyncConfig>(&text) {
            return cfg;
        }
    }
    OriginSyncConfig::default()
}

/// Atomically persist `origin_sync.json`.
pub fn save_origin_sync_config(paths: &WindhawkPaths, cfg: &OriginSyncConfig) -> Result<()> {
    let path = origin_sync_config_path(paths);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create dir {}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(cfg).context("Failed to serialize origin_sync.json")?;
    std::fs::write(&tmp, json)
        .with_context(|| format!("Failed to write {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).or_else(|_| {
        let res = std::fs::copy(&tmp, &path).map(|_| ());
        let _ = std::fs::remove_file(&tmp);
        res
    })
    .with_context(|| format!("Failed to commit {}", path.display()))?;
    Ok(())
}

pub fn push_sync_event(cfg: &mut OriginSyncConfig, level: &str, message: impl Into<String>) {
    cfg.recent_events.push(OriginSyncEvent {
        timestamp: now_rfc3339(),
        level: level.to_string(),
        message: message.into(),
    });
    if cfg.recent_events.len() > MAX_RECENT_EVENTS {
        let excess = cfg.recent_events.len() - MAX_RECENT_EVENTS;
        cfg.recent_events.drain(0..excess);
    }
}

/// Compute pending updates by comparing installed mods against a catalog version map.
/// Always skips custom (`local-*`) and `origin_protected` mods.
pub fn compute_pending_updates(
    installed: &[crate::models::InstalledMod],
    catalog_versions: &HashMap<String, String>,
) -> Vec<OriginModUpdate> {
    let mut updates = Vec::new();
    for m in installed {
        if m.is_custom || m.origin_protected {
            continue;
        }
        if let Some(origin_ver) = catalog_versions.get(&m.id) {
            if !origin_ver.is_empty() && origin_ver != &m.version {
                updates.push(OriginModUpdate {
                    mod_id: m.id.clone(),
                    installed_version: m.version.clone(),
                    origin_version: origin_ver.clone(),
                });
            }
        }
    }
    updates.sort_by(|a, b| a.mod_id.cmp(&b.mod_id));
    updates
}

/// Perform a conditional HTTP check (`If-None-Match` ETag) against Origin `catalog.json`.
/// On `304 Not Modified`, avoids re-downloading/re-parsing the 900KB catalog completely.
pub fn check_origin_updates(
    paths: &WindhawkPaths,
    cfg: &mut OriginSyncConfig,
) -> Result<OriginCheckReport> {
    let client = http_client()?;
    let mut req = client.get(CATALOG_URL);
    if let Some(etag) = cfg.last_etag.as_deref().filter(|e| !e.is_empty()) {
        req = req.header("If-None-Match", etag);
    }

    let resp = req
        .send()
        .context("Failed to connect to Windhawk Origin catalog")?;

    let checked_at = now_rfc3339();
    cfg.last_check_at = Some(checked_at.clone());

    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        // Re-filter existing pending_updates in case user protected/updated a mod locally.
        if let Ok(installed) = list_installed_mods(paths) {
            let installed_map: HashMap<&str, &crate::models::InstalledMod> =
                installed.iter().map(|m| (m.id.as_str(), m)).collect();
            cfg.pending_updates.retain(|u| {
                installed_map
                    .get(u.mod_id.as_str())
                    .map(|m| !m.is_custom && !m.origin_protected && m.version != u.origin_version)
                    .unwrap_or(false)
            });
        }
        push_sync_event(
            cfg,
            "info",
            format!(
                "Origin catalog unchanged (304 Not Modified); {} pending official update(s)",
                cfg.pending_updates.len()
            ),
        );
        let _ = save_origin_sync_config(paths, cfg);
        return Ok(OriginCheckReport {
            not_modified: true,
            origin_app_version: cfg.origin_app_version.clone(),
            catalog_mod_count: 0,
            pending_updates: cfg.pending_updates.clone(),
            checked_at,
        });
    }

    let resp = resp
        .error_for_status()
        .context("Origin catalog returned HTTP error")?;

    if let Some(etag) = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
    {
        cfg.last_etag = Some(etag.to_string());
    }

    let body = resp.text().context("Failed to read Origin catalog body")?;
    let catalog = parse_catalog_json(&body)?;
    drop(body);

    let catalog_mod_count = catalog.mods.len();
    if !catalog.app_version.is_empty() {
        cfg.origin_app_version = Some(catalog.app_version.clone());
    }

    let version_map: HashMap<String, String> = catalog
        .mods
        .into_iter()
        .map(|m| (m.id, m.metadata.version))
        .collect();

    let installed = list_installed_mods(paths).unwrap_or_default();
    let pending = compute_pending_updates(&installed, &version_map);
    cfg.pending_updates = pending.clone();

    push_sync_event(
        cfg,
        "info",
        format!(
            "Checked Origin (v{}, {} mods): {} official update(s) available",
            cfg.origin_app_version.as_deref().unwrap_or("?"),
            catalog_mod_count,
            pending.len()
        ),
    );
    let _ = save_origin_sync_config(paths, cfg);

    Ok(OriginCheckReport {
        not_modified: false,
        origin_app_version: cfg.origin_app_version.clone(),
        catalog_mod_count,
        pending_updates: pending,
        checked_at,
    })
}

/// Apply pending official updates (optionally filtered to `only_mod_ids`).
/// Strictly skips any custom or `origin_protected` mod.
pub fn apply_official_updates(
    paths: &WindhawkPaths,
    cfg: &mut OriginSyncConfig,
    only_mod_ids: Option<&[String]>,
) -> Result<Vec<(String, std::result::Result<CompileResult, String>)>> {
    let installed = list_installed_mods(paths).unwrap_or_default();
    let installed_map: HashMap<String, crate::models::InstalledMod> =
        installed.into_iter().map(|m| (m.id.clone(), m)).collect();

    let targets: Vec<OriginModUpdate> = cfg
        .pending_updates
        .iter()
        .filter(|u| match only_mod_ids {
            Some(list) => list.iter().any(|id| id == &u.mod_id),
            None => true,
        })
        .cloned()
        .collect();

    let mut results = Vec::new();
    let mut updated_ids = Vec::new();

    for item in targets {
        if let Some(im) = installed_map.get(&item.mod_id) {
            if im.is_custom || im.origin_protected {
                push_sync_event(
                    cfg,
                    "warn",
                    format!("Skipped protected/custom mod '{}'", item.mod_id),
                );
                continue;
            }
        }

        match fetch_mod_source(&item.mod_id) {
            Ok(source) => {
                let hash = compute_source_hash(&source);
                match install_or_update_mod(paths, &item.mod_id, &source) {
                    Ok(compile_res) => {
                        if compile_res.success {
                            let _ = set_mod_origin_source_hash(paths, &item.mod_id, &hash);
                            push_sync_event(
                                cfg,
                                "info",
                                format!(
                                    "Updated '{}' {} -> {} ({} ms)",
                                    item.mod_id,
                                    item.installed_version,
                                    item.origin_version,
                                    compile_res.duration_ms
                                ),
                            );
                            updated_ids.push(item.mod_id.clone());
                            results.push((item.mod_id, Ok(compile_res)));
                        } else {
                            let err = format!(
                                "Compile failed: {}",
                                compile_res.stderr.lines().next().unwrap_or("unknown error")
                            );
                            push_sync_event(
                                cfg,
                                "error",
                                format!("Failed updating '{}': {}", item.mod_id, err),
                            );
                            results.push((item.mod_id, Err(err)));
                        }
                    }
                    Err(e) => {
                        let msg = format!("{:#}", e);
                        push_sync_event(
                            cfg,
                            "error",
                            format!("Failed installing '{}': {}", item.mod_id, msg),
                        );
                        results.push((item.mod_id, Err(msg)));
                    }
                }
            }
            Err(e) => {
                let msg = format!("{:#}", e);
                push_sync_event(
                    cfg,
                    "error",
                    format!("Failed fetching source for '{}': {}", item.mod_id, msg),
                );
                results.push((item.mod_id, Err(msg)));
            }
        }
    }

    if !updated_ids.is_empty() {
        cfg.pending_updates
            .retain(|u| !updated_ids.contains(&u.mod_id));
        signal_reload_event();
    }

    let _ = save_origin_sync_config(paths, cfg);
    Ok(results)
}

/// Sync latest official Windhawk C API headers from GitHub (`ramensoftware/windhawk`)
/// into `C:\ProgramData\WindhawkRust\Include\` with sanity validation.
pub fn sync_official_headers(paths: &WindhawkPaths) -> Result<String> {
    let include_dir = if paths.mode.is_standalone() {
        paths.include_dir.clone()
    } else {
        PathBuf::from(STANDALONE_APP_DATA_DIR).join("Include")
    };
    std::fs::create_dir_all(&include_dir)
        .with_context(|| format!("Failed to create Include dir {}", include_dir.display()))?;

    let client = http_client()?;

    // 1. Download `mods_api.h` -> `windhawk_api.h` (rewrite internal include name).
    let api_raw = client
        .get(ORIGIN_MODS_API_H_URL)
        .send()
        .context("Failed to fetch mods_api.h from GitHub")?
        .error_for_status()
        .context("HTTP error fetching mods_api.h")?
        .text()
        .context("Failed to read mods_api.h body")?;

    if !api_raw.contains("#pragma once") || !api_raw.contains("WH_FIND_SYMBOL") {
        bail!("Downloaded mods_api.h failed sanity validation");
    }
    let api_fixed = api_raw.replace(
        "\"mods_api_internal.h\"",
        "\"windhawk_api_internal.h\"",
    );

    // 2. Download `mods_api_internal.h` -> `windhawk_api_internal.h`.
    let internal_raw = client
        .get(ORIGIN_MODS_API_INTERNAL_H_URL)
        .send()
        .context("Failed to fetch mods_api_internal.h from GitHub")?
        .error_for_status()
        .context("HTTP error fetching mods_api_internal.h")?
        .text()
        .context("Failed to read mods_api_internal.h body")?;

    if !internal_raw.contains("#pragma once") || !internal_raw.contains("InternalWh_") {
        bail!("Downloaded mods_api_internal.h failed sanity validation");
    }

    std::fs::write(include_dir.join("windhawk_api.h"), &api_fixed)
        .context("Failed to write windhawk_api.h")?;
    std::fs::write(include_dir.join("windhawk_api_internal.h"), &internal_raw)
        .context("Failed to write windhawk_api_internal.h")?;

    let utils_present = include_dir.join("windhawk_utils.h").exists();
    Ok(format!(
        "Synced windhawk_api.h ({} bytes) & windhawk_api_internal.h ({} bytes) to {} (windhawk_utils.h: {})",
        api_fixed.len(),
        internal_raw.len(),
        include_dir.display(),
        if utils_present { "OK" } else { "missing" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::InstalledMod;

    #[test]
    fn test_origin_sync_config_roundtrip() {
        let mut cfg = OriginSyncConfig::default();
        assert!(cfg.enabled);
        assert!(cfg.auto_update_official_mods);
        assert_eq!(cfg.check_interval_secs, 300);
        cfg.last_etag = Some("\"abc123\"".to_string());
        cfg.origin_app_version = Some("1.7.3".to_string());
        push_sync_event(&mut cfg, "info", "Test event");

        let json = serde_json::to_string_pretty(&cfg).expect("serialize");
        let back: OriginSyncConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.last_etag.as_deref(), Some("\"abc123\""));
        assert_eq!(back.recent_events.len(), 1);
    }

    #[test]
    fn test_origin_protected_and_custom_filtering() {
        let installed = vec![
            InstalledMod {
                id: "official-mod".to_string(),
                version: "1.0".to_string(),
                is_custom: false,
                origin_protected: false,
                ..Default::default()
            },
            InstalledMod {
                id: "edited-official".to_string(),
                version: "1.0".to_string(),
                is_custom: false,
                origin_protected: true,
                ..Default::default()
            },
            InstalledMod {
                id: "local-my-mod".to_string(),
                version: "0.1".to_string(),
                is_custom: true,
                origin_protected: true,
                ..Default::default()
            },
        ];

        let mut catalog_versions = HashMap::new();
        catalog_versions.insert("official-mod".to_string(), "1.1".to_string());
        catalog_versions.insert("edited-official".to_string(), "1.2".to_string());
        catalog_versions.insert("local-my-mod".to_string(), "9.9".to_string());

        let pending = compute_pending_updates(&installed, &catalog_versions);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].mod_id, "official-mod");
        assert_eq!(pending[0].origin_version, "1.1");
    }

    #[test]
    fn test_source_hash_deterministic() {
        let h1 = compute_source_hash("hello windhawk");
        let h2 = compute_source_hash("hello windhawk");
        let h3 = compute_source_hash("hello windhawk!");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
        assert_eq!(h1.len(), 16);
    }
}
