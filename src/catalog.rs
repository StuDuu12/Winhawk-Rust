use crate::models::{CatalogData, CatalogFilter, CatalogMod, CatalogSort, ModMetadata};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

pub const CATALOG_URL: &str = "https://mods.windhawk.net/catalog.json";
pub const MOD_SOURCE_BASE_URL: &str = "https://mods.windhawk.net/mods";

#[derive(Debug, Deserialize)]
struct RawCatalog {
    #[serde(default)]
    app: RawCatalogApp,
    #[serde(default)]
    mods: HashMap<String, RawCatalogEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct RawCatalogApp {
    #[serde(default)]
    version: String,
}

#[derive(Debug, Deserialize)]
struct RawCatalogEntry {
    #[serde(default)]
    featured: bool,
    #[serde(default)]
    details: RawCatalogDetails,
    #[serde(default)]
    metadata: RawCatalogMetadata,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCatalogDetails {
    #[serde(default)]
    users: u64,
    #[serde(default)]
    rating: f64,
    #[serde(default)]
    rating_users: u64,
    #[serde(default)]
    rating_breakdown: Vec<u64>,
    #[serde(default)]
    published: u64,
    #[serde(default)]
    updated: u64,
    #[serde(default)]
    default_sorting: f64,
    #[serde(default)]
    trending_sorting: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCatalogMetadata {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    author: String,
    github: Option<String>,
    twitter: Option<String>,
    homepage: Option<String>,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    architecture: Vec<String>,
    compiler_options: Option<String>,
    license: Option<String>,
    donate_url: Option<String>,
}

fn http_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent("WindhawkRust/0.1.0")
        .build()
        .context("Failed to build HTTP client")
}

fn cache_path() -> PathBuf {
    std::env::temp_dir().join("winhawk_rust_catalog_cache.json")
}

/// Load the most recently cached catalog from disk if available.
pub fn load_cached_catalog() -> Option<CatalogData> {
    let path = cache_path();
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

/// Save catalog data to the local temp cache.
fn save_cached_catalog(data: &CatalogData) {
    if let Ok(json) = serde_json::to_string(data) {
        let _ = std::fs::write(cache_path(), json);
    }
}

/// Fetch the full online Windhawk mod catalog from `https://mods.windhawk.net/catalog.json`.
pub fn fetch_catalog() -> Result<CatalogData> {
    let client = http_client()?;
    let resp = client
        .get(CATALOG_URL)
        .send()
        .context("Failed to connect to Windhawk catalog")?
        .error_for_status()
        .context("Windhawk catalog returned HTTP error")?;

    let text = resp.text().context("Failed to read catalog response body")?;
    let data = parse_catalog_json(&text)?;
    drop(text);
    save_cached_catalog(&data);
    Ok(data)
}

/// Parse the raw JSON from `catalog.json` into a structured `CatalogData`.
pub fn parse_catalog_json(json_str: &str) -> Result<CatalogData> {
    let raw: RawCatalog =
        serde_json::from_str(json_str).context("Failed to parse catalog.json schema")?;

    let mut mods: Vec<CatalogMod> = raw
        .mods
        .into_iter()
        .map(|(id, entry)| {
            let metadata = ModMetadata {
                id: id.clone(),
                name: if entry.metadata.name.is_empty() {
                    id.clone()
                } else {
                    entry.metadata.name
                },
                description: entry.metadata.description,
                version: entry.metadata.version,
                author: entry.metadata.author,
                github: entry.metadata.github,
                twitter: entry.metadata.twitter,
                homepage: entry.metadata.homepage,
                include: entry.metadata.include,
                exclude: entry.metadata.exclude,
                architecture: entry.metadata.architecture,
                compiler_options: entry.metadata.compiler_options,
                license: entry.metadata.license,
                donate_url: entry.metadata.donate_url,
            };

            CatalogMod {
                id,
                featured: entry.featured,
                metadata,
                users: entry.details.users,
                rating: entry.details.rating,
                rating_users: entry.details.rating_users,
                rating_breakdown: entry.details.rating_breakdown,
                published_ms: entry.details.published,
                updated_ms: entry.details.updated,
                default_sorting: entry.details.default_sorting,
                trending_sorting: entry.details.trending_sorting,
            }
        })
        .collect();

    // Default initial sort: Popular (default_sorting descending)
    mods.sort_by(|a, b| {
        b.default_sorting
            .partial_cmp(&a.default_sorting)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.users.cmp(&a.users))
    });
    mods.shrink_to_fit();

    Ok(CatalogData {
        app_version: raw.app.version,
        mods,
        fetched_at: Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string(),
    })
}

/// Fetch the `.wh.cpp` source code (which includes metadata, README, and settings schema) for a mod.
pub fn fetch_mod_source(mod_id: &str) -> Result<String> {
    let url = format!("{}/{}.wh.cpp", MOD_SOURCE_BASE_URL, mod_id);
    let client = http_client()?;
    let resp = client
        .get(&url)
        .send()
        .with_context(|| format!("Failed to fetch mod source from {}", url))?
        .error_for_status()
        .with_context(|| format!("HTTP error fetching mod source for {}", mod_id))?;

    resp.text()
        .with_context(|| format!("Failed to read mod source body for {}", mod_id))
}

/// Search, filter, and sort the catalog mods list.
pub fn filter_and_sort_catalog<'a>(
    mods: &'a [CatalogMod],
    query: &str,
    filter: CatalogFilter,
    sort: CatalogSort,
    installed_ids: &HashSet<String>,
) -> Vec<&'a CatalogMod> {
    let q = query.trim().to_lowercase();
    let terms: Vec<&str> = q.split_whitespace().collect();

    let mut filtered: Vec<&CatalogMod> = mods
        .iter()
        .filter(|m| match filter {
            CatalogFilter::All => true,
            CatalogFilter::Installed => installed_ids.contains(&m.id),
            CatalogFilter::NotInstalled => !installed_ids.contains(&m.id),
            CatalogFilter::Featured => m.featured,
        })
        .filter(|m| {
            if terms.is_empty() {
                return true;
            }
            let id_l = m.id.to_lowercase();
            let name_l = m.metadata.name.to_lowercase();
            let desc_l = m.metadata.description.to_lowercase();
            let author_l = m.metadata.author.to_lowercase();
            let include_l = m.metadata.include.join(" ").to_lowercase();

            terms.iter().all(|t| {
                id_l.contains(t)
                    || name_l.contains(t)
                    || desc_l.contains(t)
                    || author_l.contains(t)
                    || include_l.contains(t)
            })
        })
        .collect();

    match sort {
        CatalogSort::Popular => {
            filtered.sort_by(|a, b| {
                b.default_sorting
                    .partial_cmp(&a.default_sorting)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.users.cmp(&a.users))
            });
        }
        CatalogSort::Rating => {
            filtered.sort_by(|a, b| {
                b.rating
                    .partial_cmp(&a.rating)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.rating_users.cmp(&a.rating_users))
            });
        }
        CatalogSort::Trending => {
            filtered.sort_by(|a, b| {
                b.trending_sorting
                    .partial_cmp(&a.trending_sorting)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.users.cmp(&a.users))
            });
        }
        CatalogSort::Newest => {
            filtered.sort_by(|a, b| b.published_ms.cmp(&a.published_ms));
        }
        CatalogSort::RecentlyUpdated => {
            filtered.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms));
        }
        CatalogSort::Name => {
            filtered.sort_by(|a, b| {
                a.display_name()
                    .to_lowercase()
                    .cmp(&b.display_name().to_lowercase())
            });
        }
    }

    filtered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_catalog_json() {
        let sample = r#"{
            "app": { "version": "1.7.3" },
            "mods": {
                "taskbar-clock-customization": {
                    "featured": true,
                    "details": {
                        "users": 128144,
                        "rating": 10,
                        "ratingUsers": 2514,
                        "ratingBreakdown": [46, 36, 58, 205, 2169],
                        "published": 1646604429000,
                        "updated": 1790801870000,
                        "defaultSorting": 1281440,
                        "trendingSorting": 0.5
                    },
                    "metadata": {
                        "name": "Taskbar Clock Customization",
                        "description": "Customize the taskbar clock",
                        "version": "1.8.1",
                        "author": "m417z",
                        "include": ["explorer.exe"],
                        "architecture": ["x86-64"]
                    }
                },
                "alpha-mod": {
                    "featured": false,
                    "details": {
                        "users": 100,
                        "rating": 8,
                        "ratingUsers": 5,
                        "defaultSorting": 100
                    },
                    "metadata": {
                        "name": "Alpha Mod",
                        "description": "Test alpha",
                        "version": "1.0",
                        "author": "dev"
                    }
                }
            }
        }"#;

        let catalog = parse_catalog_json(sample).expect("parse catalog");
        assert_eq!(catalog.app_version, "1.7.3");
        assert_eq!(catalog.mods.len(), 2);
        assert_eq!(catalog.mods[0].id, "taskbar-clock-customization");
        assert_eq!(catalog.mods[0].stars(), 5.0);

        let installed: HashSet<String> = ["alpha-mod".to_string()].into_iter().collect();
        let filtered = filter_and_sort_catalog(
            &catalog.mods,
            "explorer",
            CatalogFilter::All,
            CatalogSort::Popular,
            &installed,
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "taskbar-clock-customization");

        let only_installed = filter_and_sort_catalog(
            &catalog.mods,
            "",
            CatalogFilter::Installed,
            CatalogSort::Name,
            &installed,
        );
        assert_eq!(only_installed.len(), 1);
        assert_eq!(only_installed[0].id, "alpha-mod");
    }
}
