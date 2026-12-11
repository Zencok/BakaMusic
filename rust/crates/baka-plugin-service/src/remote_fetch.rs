//! Bounded remote plugin and V2 subscription fetcher.

use serde_json::Value;
use std::time::Duration;
use url::Url;

const MAX_REMOTE_SOURCE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SUBSCRIPTION_ITEMS: usize = 100;

#[derive(Debug, Clone)]
pub struct FetchedPluginSource {
    pub url: String,
    pub code: String,
}

fn validate_http_url(raw: &str) -> Result<Url, String> {
    let parsed = Url::parse(raw.trim()).map_err(|e| format!("Invalid plugin URL: {e}"))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("Only http:// and https:// plugin URLs are allowed".into());
    }
    Ok(parsed)
}

fn build_client(proxy_url: Option<&str>) -> Result<reqwest::Client, String> {
    let mut builder = baka_plugin_host::http_client_builder()
        .timeout(Duration::from_secs(25))
        .user_agent("BakaMusic/2.0");
    if let Some(proxy) = proxy_url.filter(|s| !s.trim().is_empty()) {
        builder = builder.proxy(
            reqwest::Proxy::all(proxy).map_err(|e| format!("Invalid proxy URL: {e}"))?,
        );
    }
    builder
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))
}

async fn fetch_text(client: &reqwest::Client, url: &Url) -> Result<String, String> {
    let response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|e| format!("Failed to fetch {url}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Remote server returned HTTP {}", response.status()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if bytes.len() > MAX_REMOTE_SOURCE_BYTES {
        return Err("Remote plugin payload exceeds 32 MB limit".into());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| "Remote plugin body is not valid UTF-8".into())
}

/// Fetch either a single V2/LX plugin JS file or a V2 JSON subscription manifest
/// (`{ "plugins": [{ "url": "..." }] }`).
pub async fn fetch_remote_plugins(
    raw_url: &str,
    proxy_url: Option<&str>,
) -> Result<Vec<FetchedPluginSource>, String> {
    let base_url = validate_http_url(raw_url)?;
    let client = build_client(proxy_url)?;
    let body = fetch_text(&client, &base_url).await?;
    let trimmed = body.trim_start_matches('\u{feff}').trim_start();

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(json) = serde_json::from_str::<Value>(trimmed) {
            let entries = json
                .get("plugins")
                .and_then(Value::as_array)
                .or_else(|| json.as_array());
            if let Some(list) = entries {
                let mut results = Vec::new();
                for entry in list.iter().take(MAX_SUBSCRIPTION_ITEMS) {
                    let item_url = entry
                        .as_str()
                        .or_else(|| entry.get("url").and_then(Value::as_str))
                        .or_else(|| entry.get("srcUrl").and_then(Value::as_str));
                    let Some(item_url) = item_url else {
                        continue;
                    };
                    let resolved = base_url
                        .join(item_url)
                        .map_err(|e| format!("Invalid subscription item URL: {e}"))?;
                    if !matches!(resolved.scheme(), "https" | "http") {
                        continue;
                    }
                    let code = fetch_text(&client, &resolved).await?;
                    results.push(FetchedPluginSource {
                        url: resolved.to_string(),
                        code,
                    });
                }
                if !results.is_empty() {
                    return Ok(results);
                }
            }
        }
    }

    Ok(vec![FetchedPluginSource {
        url: base_url.to_string(),
        code: body,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remote_clients_build_without_global_tls_provider() {
        for proxy in [None, Some("http://127.0.0.1:7890")] {
            let client = build_client(proxy).expect("remote client must configure its TLS provider");
            assert!(client.get("https://example.com/plugin.js").build().is_ok());
        }
    }
}
