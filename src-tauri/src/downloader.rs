//! Pure-Rust async media downloader, cover fetcher, and audio metadata/lyric tagger (lofty).

use base64::Engine as _;
use futures_util::StreamExt;
use lofty::{
    config::WriteOptions,
    file::TaggedFileExt,
    picture::{MimeType, Picture, PictureType},
    probe::Probe,
    tag::{Accessor, ItemKey, Tag, TagExt},
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

pub const EVENT_DOWNLOAD_PROGRESS: &str = "baka://download/progress";
const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct DownloadManager {
    tokens: Mutex<HashMap<String, CancellationToken>>,
}

impl DownloadManager {
    pub fn register(&self, task_id: &str) -> CancellationToken {
        let token = CancellationToken::new();
        let mut map = self.tokens.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = map.insert(task_id.to_owned(), token.clone()) {
            prev.cancel();
        }
        token
    }

    pub fn cancel(&self, task_id: &str) -> bool {
        let map = self.tokens.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(token) = map.get(task_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn remove(&self, task_id: &str) {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(task_id);
    }
}

pub fn build_http_client(proxy_url: Option<&str>) -> Result<reqwest::Client, String> {
    let mut builder = baka_plugin_host::http_client_builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300));
    if let Some(proxy) = proxy_url.filter(|s| !s.trim().is_empty()) {
        let parsed = reqwest::Proxy::all(proxy.trim())
            .map_err(|e| format!("invalid proxy URL: {e}"))?;
        builder = builder.proxy(parsed);
    }
    builder
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

fn build_headers(
    headers: Option<&HashMap<String, String>>,
    user_agent: Option<&str>,
) -> HeaderMap {
    let mut map = HeaderMap::new();
    if let Some(entries) = headers {
        for (k, v) in entries {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                map.insert(name, val);
            }
        }
    }
    if let Some(ua) = user_agent.filter(|s| !s.trim().is_empty()) {
        if let Ok(val) = HeaderValue::from_str(ua) {
            map.insert(USER_AGENT, val);
        }
    }
    map
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFileRequest {
    pub task_id: String,
    pub url: String,
    #[serde(default)]
    pub headers: Option<HashMap<String, String>>,
    #[serde(default)]
    pub user_agent: Option<String>,
    pub file_path: String,
}

fn emit_progress(
    app: &AppHandle,
    task_id: &str,
    state: &str,
    downloaded: u64,
    total: Option<u64>,
    msg: Option<&str>,
    file_path: Option<&str>,
) {
    let _ = app.emit(
        EVENT_DOWNLOAD_PROGRESS,
        json!({
            "taskId": task_id,
            "state": state,
            "downloaded": downloaded,
            "total": total,
            "msg": msg,
            "filePath": file_path,
        }),
    );
}

pub async fn download_file(
    app: AppHandle,
    manager: &DownloadManager,
    proxy_url: Option<String>,
    req: DownloadFileRequest,
) -> Result<String, String> {
    let trimmed_url = req.url.trim();
    if !(trimmed_url.starts_with("http://") || trimmed_url.starts_with("https://")) {
        return Err("Only http:// and https:// URLs are supported for download".into());
    }

    let final_path = PathBuf::from(&req.file_path);
    if let Some(parent) = final_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("failed to create download directory: {e}"))?;
    }
    let part_path = PathBuf::from(format!("{}.part", req.file_path));

    let token = manager.register(&req.task_id);
    let client = build_http_client(proxy_url.as_deref())?;
    let headers = build_headers(req.headers.as_ref(), req.user_agent.as_deref());

    let result: Result<String, String> = async {
        let response = tokio::select! {
            _ = token.cancelled() => return Err("Download canceled".into()),
            res = client.get(trimmed_url).headers(headers).send() => {
                res.map_err(|e| format!("request failed: {e}"))?
            }
        };

        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status().as_u16()));
        }

        let total = response.content_length();
        emit_progress(&app, &req.task_id, "DOWNLOADING", 0, total, None, None);

        let mut file = tokio::fs::File::create(&part_path)
            .await
            .map_err(|e| format!("failed to create file: {e}"))?;

        let mut stream = response.bytes_stream();
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now();

        loop {
            let chunk = tokio::select! {
                _ = token.cancelled() => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return Err("Download canceled".into());
                }
                next = stream.next() => next,
            };

            let Some(chunk) = chunk else {
                break;
            };
            let bytes = chunk.map_err(|e| format!("stream error: {e}"))?;
            file.write_all(&bytes)
                .await
                .map_err(|e| format!("write error: {e}"))?;
            downloaded = downloaded.saturating_add(bytes.len() as u64);

            if last_emit.elapsed() >= Duration::from_millis(120) {
                emit_progress(&app, &req.task_id, "DOWNLOADING", downloaded, total, None, None);
                last_emit = Instant::now();
            }
        }

        file.flush()
            .await
            .map_err(|e| format!("flush error: {e}"))?;
        drop(file);

        if final_path.exists() {
            let _ = tokio::fs::remove_file(&final_path).await;
        }
        tokio::fs::rename(&part_path, &final_path)
            .await
            .map_err(|e| format!("failed to finalize download file: {e}"))?;

        let final_str = final_path.to_string_lossy().into_owned();
        emit_progress(
            &app,
            &req.task_id,
            "DONE",
            downloaded,
            total.or(Some(downloaded)),
            None,
            Some(&final_str),
        );
        Ok(final_str)
    }
    .await;

    manager.remove(&req.task_id);

    if let Err(ref err) = result {
        let _ = tokio::fs::remove_file(&part_path).await;
        let state = if err == "Download canceled" {
            "PAUSED"
        } else {
            "ERROR"
        };
        emit_progress(&app, &req.task_id, state, 0, None, Some(err), None);
    }

    result
}

pub async fn probe_media_size(
    proxy_url: Option<String>,
    url: String,
    headers: Option<HashMap<String, String>>,
    user_agent: Option<String>,
) -> Result<Option<u64>, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Ok(None);
    }
    let client = build_http_client(proxy_url.as_deref())?;
    let hdrs = build_headers(headers.as_ref(), user_agent.as_deref());

    if let Ok(resp) = client.head(trimmed).headers(hdrs.clone()).send().await {
        if resp.status().is_success() {
            if let Some(len) = resp.content_length() {
                if len > 0 {
                    return Ok(Some(len));
                }
            }
        }
    }

    let mut range_hdrs = hdrs;
    range_hdrs.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
    if let Ok(resp) = client.get(trimmed).headers(range_hdrs).send().await {
        if let Some(cr) = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
        {
            if let Some(total_str) = cr.rsplit('/').next() {
                if let Ok(total) = total_str.trim().parse::<u64>() {
                    return Ok(Some(total));
                }
            }
        }
        if let Some(len) = resp.content_length() {
            if len > 0 {
                return Ok(Some(len));
            }
        }
    }

    Ok(None)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchedCoverImage {
    pub data_base64: String,
    pub mime_type: String,
}

fn sniff_image_mime(bytes: &[u8], header_mime: Option<&str>) -> String {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".into();
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return "image/png".into();
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    if bytes.starts_with(b"GIF8") {
        return "image/gif".into();
    }
    header_mime
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        .filter(|s| s.starts_with("image/"))
        .unwrap_or("image/jpeg")
        .to_owned()
}

pub async fn fetch_cover_image(
    proxy_url: Option<String>,
    url: String,
) -> Result<FetchedCoverImage, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("Cover URL must use http:// or https://".into());
    }
    let client = build_http_client(proxy_url.as_deref())?;
    let resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("failed to fetch cover: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("cover HTTP {}", resp.status().as_u16()));
    }
    let header_mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read cover body: {e}"))?;
    if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
        return Err("cover image empty or exceeds 16 MiB limit".into());
    }
    let mime_type = sniff_image_mime(&bytes, header_mime.as_deref());
    let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(FetchedCoverImage {
        data_base64,
        mime_type,
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostprocessMusicItem {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostprocessOptions {
    #[serde(default = "default_true")]
    pub write_metadata: bool,
    #[serde(default = "default_true")]
    pub write_metadata_cover: bool,
    #[serde(default = "default_true")]
    pub write_metadata_lyric: bool,
    #[serde(default)]
    pub download_lyric_file: bool,
    #[serde(default = "default_lrc")]
    pub lyric_file_format: String,
}

fn default_true() -> bool {
    true
}

fn default_lrc() -> String {
    "lrc".into()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostprocessPayload {
    pub file_path: String,
    pub music_item: PostprocessMusicItem,
    #[serde(default)]
    pub cover_image: Option<FetchedCoverImage>,
    #[serde(default)]
    pub lyric_content: Option<String>,
    pub options: PostprocessOptions,
}

fn mime_to_lofty(mime: &str) -> MimeType {
    match mime.to_ascii_lowercase().as_str() {
        "image/png" => MimeType::Png,
        "image/gif" => MimeType::Gif,
        "image/bmp" => MimeType::Bmp,
        _ => MimeType::Jpeg,
    }
}

pub fn postprocess_downloaded_file(payload: PostprocessPayload) -> Result<(), String> {
    let audio_path = Path::new(&payload.file_path);
    if !audio_path.is_file() {
        return Err("Downloaded file does not exist".into());
    }

    if payload.options.download_lyric_file {
        if let Some(lyric) = payload
            .lyric_content
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let ext = if payload.options.lyric_file_format.eq_ignore_ascii_case("txt") {
                "txt"
            } else {
                "lrc"
            };
            let sidecar_path = audio_path.with_extension(ext);
            let _ = std::fs::write(&sidecar_path, lyric);
        }
    }

    if !payload.options.write_metadata {
        return Ok(());
    }

    let mut tagged = Probe::open(audio_path)
        .map_err(|e| format!("failed to open audio for tagging: {e}"))?
        .read()
        .map_err(|e| format!("failed to read audio tags: {e}"))?;

    let tag = match tagged.primary_tag_mut() {
        Some(tag) => tag,
        None => {
            let tag_type = tagged.primary_tag_type();
            tagged.insert_tag(Tag::new(tag_type));
            tagged
                .primary_tag_mut()
                .ok_or_else(|| "audio container does not support tags".to_owned())?
        }
    };

    if !payload.music_item.title.trim().is_empty() {
        tag.set_title(payload.music_item.title.trim().to_owned());
    }
    if !payload.music_item.artist.trim().is_empty() {
        tag.set_artist(payload.music_item.artist.trim().to_owned());
    }
    if let Some(album) = payload
        .music_item
        .album
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tag.set_album(album.to_owned());
    }

    if payload.options.write_metadata_lyric {
        if let Some(lyric) = payload
            .lyric_content
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            tag.insert_text(ItemKey::Lyrics, lyric.to_owned());
        }
    }

    if payload.options.write_metadata_cover {
        if let Some(cover) = payload.cover_image {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&cover.data_base64)
            {
                let picture = Picture::new_unchecked(
                    PictureType::CoverFront,
                    Some(mime_to_lofty(&cover.mime_type)),
                    None,
                    bytes,
                );
                tag.remove_picture_type(PictureType::CoverFront);
                tag.push_picture(picture);
            }
        }
    }

    tag.save_to_path(audio_path, WriteOptions::default())
        .map_err(|e| format!("failed to save audio tags: {e}"))
}

pub fn overwrite_embedded_lyric(file_path: &str, lyric_content: &str) -> Result<(), String> {
    let audio_path = Path::new(file_path);
    if !audio_path.is_file() {
        return Err("Audio file does not exist".into());
    }
    let mut tagged = Probe::open(audio_path)
        .map_err(|e| format!("failed to open audio: {e}"))?
        .read()
        .map_err(|e| format!("failed to read audio tags: {e}"))?;
    let tag = match tagged.primary_tag_mut() {
        Some(tag) => tag,
        None => {
            let tag_type = tagged.primary_tag_type();
            tagged.insert_tag(Tag::new(tag_type));
            tagged
                .primary_tag_mut()
                .ok_or_else(|| "audio container does not support tags".to_owned())?
        }
    };
    tag.insert_text(ItemKey::Lyrics, lyric_content.to_owned());
    tag.save_to_path(audio_path, WriteOptions::default())
        .map_err(|e| format!("failed to save embedded lyric: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn http_clients_build_without_global_tls_provider() {
        for proxy in [None, Some("http://127.0.0.1:7890")] {
            let client = build_http_client(proxy).expect("explicit TLS configuration");
            assert!(client.get("https://example.com/cover.jpg").build().is_ok());
        }
        assert!(build_http_client(Some("http://[")).is_err());
    }
}
