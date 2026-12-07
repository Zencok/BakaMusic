//! GitHub Releases update checker with accelerator mirror fallback.

use crate::downloader::build_http_client;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

const UPDATE_API_SOURCES: &[&str] = &[
    "https://gh.xmly.dev/https://api.github.com/repos/Zencok/BakaMusic/releases/latest",
    "https://gh-proxy.org/https://api.github.com/repos/Zencok/BakaMusic/releases/latest",
    "https://api.github.com/repos/Zencok/BakaMusic/releases/latest",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePayload {
    pub version: String,
    pub change_log: Vec<String>,
    pub download: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdatePayload>,
}

fn parse_version_tuple(raw: &str) -> (u64, u64, u64) {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let core = clean.split('-').next().unwrap_or(clean);
    let mut parts = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let cur = parse_version_tuple(current);
    let cand = parse_version_tuple(candidate);
    if cand != cur {
        return cand > cur;
    }
    // Same numeric core: stable release is newer than pre-release (e.g. 2.0.0 > 2.0.0-alpha.1)
    current.contains('-') && !candidate.contains('-')
}

pub async fn check_github_update(proxy_url: Option<String>) -> UpdateCheckResult {
    let current_version = env!("CARGO_PKG_VERSION").to_owned();
    let Ok(client) = build_http_client(proxy_url.as_deref()) else {
        return UpdateCheckResult {
            version: current_version,
            update: None,
        };
    };

    for source in UPDATE_API_SOURCES {
        let Ok(resp) = client
            .get(*source)
            .header("User-Agent", format!("BakaMusic/{current_version}"))
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(6))
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(body) = resp.text().await else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let Some(tag) = json.get("tag_name").and_then(Value::as_str) else {
            continue;
        };
        let latest = tag.trim().trim_start_matches(['v', 'V']).to_owned();
        if !is_newer_version(&current_version, &latest) {
            return UpdateCheckResult {
                version: current_version,
                update: None,
            };
        }
        let change_log: Vec<String> = json
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        let mut download: Vec<String> = json
            .get("assets")
            .and_then(Value::as_array)
            .map(|assets| {
                assets
                    .iter()
                    .filter_map(|a| a.get("browser_download_url").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(html_url) = json.get("html_url").and_then(Value::as_str) {
            if download.is_empty() {
                download.push(html_url.to_owned());
            }
        }
        return UpdateCheckResult {
            version: current_version,
            update: Some(UpdatePayload {
                version: latest,
                change_log,
                download,
            }),
        };
    }

    UpdateCheckResult {
        version: current_version,
        update: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_and_prerelease_versions() {
        assert!(is_newer_version("2.0.0-alpha.1", "2.0.0"));
        assert!(is_newer_version("2.0.0", "2.0.1"));
        assert!(is_newer_version("2.0.9", "2.1.0"));
        assert!(!is_newer_version("2.0.0-alpha.1", "1.9.8"));
        assert!(!is_newer_version("2.0.0", "2.0.0"));
    }
}
