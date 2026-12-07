//! Pure-Rust WebDAV backup & restore over HTTPS/HTTP with Basic Auth.

use crate::downloader::build_http_client;
use base64::Engine as _;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;

const MAX_BACKUP_TRANSFER_BYTES: usize = 128 * 1024 * 1024;
const BACKUP_FILENAME: &str = "bakamusic-backup.json";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebdavConnection {
    pub url: String,
    pub username: String,
    pub password: String,
}

fn resolve_target_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("WebDAV URL must start with http:// or https://".into());
    }
    if trimmed.ends_with(".json") {
        Ok(trimmed.to_owned())
    } else if trimmed.ends_with('/') {
        Ok(format!("{trimmed}{BACKUP_FILENAME}"))
    } else {
        Ok(format!("{trimmed}/{BACKUP_FILENAME}"))
    }
}

fn basic_auth_header(username: &str, password: &str) -> Result<HeaderValue, String> {
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
    HeaderValue::from_str(&format!("Basic {encoded}"))
        .map_err(|e| format!("invalid credentials header: {e}"))
}

pub async fn backup_to_webdav(
    proxy_url: Option<String>,
    conn: WebdavConnection,
    data: String,
) -> Result<(), String> {
    if data.len() > MAX_BACKUP_TRANSFER_BYTES {
        return Err("Backup payload exceeds 128 MiB limit".into());
    }
    let target = resolve_target_url(&conn.url)?;
    let client = build_http_client(proxy_url.as_deref())?;
    let auth = basic_auth_header(&conn.username, &conn.password)?;

    let resp = client
        .put(&target)
        .header(AUTHORIZATION, auth)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .body(data)
        .send()
        .await
        .map_err(|e| format!("WebDAV upload failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("WebDAV upload returned HTTP {}", resp.status().as_u16()));
    }
    Ok(())
}

pub async fn restore_from_webdav(
    proxy_url: Option<String>,
    conn: WebdavConnection,
) -> Result<Option<String>, String> {
    let target = resolve_target_url(&conn.url)?;
    let client = build_http_client(proxy_url.as_deref())?;
    let auth = basic_auth_header(&conn.username, &conn.password)?;

    let resp = client
        .get(&target)
        .header(AUTHORIZATION, auth)
        .send()
        .await
        .map_err(|e| format!("WebDAV download failed: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!(
            "WebDAV download returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read WebDAV body: {e}"))?;
    if bytes.len() > MAX_BACKUP_TRANSFER_BYTES {
        return Err("Remote backup exceeds 128 MiB limit".into());
    }
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|e| format!("WebDAV backup is not valid UTF-8: {e}"))?;
    Ok(Some(text))
}
