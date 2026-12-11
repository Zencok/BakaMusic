//! Native Dolby Vision sessions; loopback frames carry tone-mapped SDR RGBA8.
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Query, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use baka_playback::PlaybackCommand;
use baka_video::Session;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{BuildHasher, Hasher},
    sync::{Arc, Mutex, OnceLock},
};
use tokio::task::JoinHandle;

struct Entry {
    session: Arc<Session>,
    server: JoinHandle<()>,
}
static SESSIONS: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
fn sessions() -> &'static Mutex<HashMap<String, Entry>> {
    SESSIONS.get_or_init(Default::default)
}
fn main_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Native video is restricted to the main window".into())
    }
}
#[derive(Serialize)]
pub struct DoviSource {
    id: String,
    url: String,
}

#[tauri::command]
pub async fn dovi_probe(
    window: tauri::WebviewWindow,
    url: String,
    headers: HashMap<String, String>,
) -> Result<bool, String> {
    main_window(&window)?;
    let parsed = reqwest::Url::parse(&url).map_err(|_| "Invalid video probe URL")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Video probe requires an HTTP(S) URL without embedded credentials".into());
    }
    tokio::task::spawn_blocking(move || baka_video::probe(&url, &headers))
        .await
        .map_err(|_| "Video probe failed".to_owned())?
}

#[tauri::command]
pub async fn dovi_open(
    window: tauri::WebviewWindow,
    source_id: String,
    url: String,
    headers: HashMap<String, String>,
    volume: f64,
) -> Result<DoviSource, String> {
    main_window(&window)?;
    let parsed = reqwest::Url::parse(&url).map_err(|_| "Invalid native video URL")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Native video requires an HTTP(S) URL without embedded credentials".into());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "Native video listener unavailable")?;
    let port = listener
        .local_addr()
        .map_err(|_| "Native video listener unavailable")?
        .port();
    let random = std::collections::hash_map::RandomState::new();
    let mut first = random.build_hasher();
    first.write_u16(port);
    first.write_u8(0);
    let mut second = random.build_hasher();
    second.write_u16(port);
    second.write_u8(1);
    let id = format!("{:016x}{:016x}", first.finish(), second.finish());
    let mut active = sessions()
        .lock()
        .map_err(|_| "Native video sessions unavailable")?;
    if !active.is_empty() {
        return Err("Another native video session is active".into());
    }
    let session =
        Session::open_with_surface(source_id, url, headers, volume, Default::default(), None)?;
    let router = Router::new()
        .route(&format!("/frame/{id}"), any(frame))
        .with_state(session.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    active.insert(id.clone(), Entry { session, server });
    Ok(DoviSource {
        url: format!("http://127.0.0.1:{port}/frame/{id}"),
        id,
    })
}

#[derive(Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum PictureCommand {
    Visibility {
        source_id: String,
        serial: u64,
        visible: bool,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum DoviCommand {
    Picture(PictureCommand),
    Playback(PlaybackCommand),
}

#[tauri::command]
pub async fn dovi_command(
    window: tauri::WebviewWindow,
    id: String,
    command: DoviCommand,
) -> Result<(), String> {
    main_window(&window)?;
    let session = sessions()
        .lock()
        .map_err(|_| "Native video sessions unavailable")?
        .get(&id)
        .map(|entry| entry.session.clone())
        .ok_or("Native video session not found")?;
    match command {
        DoviCommand::Picture(PictureCommand::Visibility {
            source_id,
            serial,
            visible,
        }) => session.set_visibility(&source_id, serial, visible),
        DoviCommand::Playback(command) => session.command(command).await,
    }
}
#[tauri::command]
pub async fn dovi_close(window: tauri::WebviewWindow, id: String) -> Result<(), String> {
    main_window(&window)?;
    let entry = sessions()
        .lock()
        .map_err(|_| "Native video sessions unavailable")?
        .remove(&id);
    if let Some(entry) = entry {
        entry.server.abort();
        entry.session.close().await;
    }
    Ok(())
}

#[derive(Default, Deserialize)]
struct FrameQuery {
    #[serde(default)]
    after: u64,
    since: Option<u64>,
}
async fn frame(
    State(session): State<Arc<Session>>,
    Query(query): Query<FrameQuery>,
    method: Method,
) -> Response {
    if method != Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(revision) = session.presentation_after(query.since).await else {
        return StatusCode::GONE.into_response();
    };
    let snapshot = match serde_json::to_string(&session.snapshot()) {
        Ok(value) => value,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let mut response = Response::builder()
        .header("cache-control", "no-store")
        .header("access-control-allow-origin", "*")
        .header(
            "access-control-expose-headers",
            "x-video-snapshot,x-video-revision,x-frame-id,x-frame-width,x-frame-height",
        )
        .header("x-video-revision", revision.to_string())
        .header("x-video-snapshot", snapshot);
    let body = if let Some(frame) = session.frame().filter(|frame| frame.id != query.after) {
        response = response
            .header("content-type", "application/octet-stream")
            .header("x-frame-id", frame.id.to_string())
            .header("x-frame-width", frame.width.to_string())
            .header("x-frame-height", frame.height.to_string());
        Body::from(Bytes::from_owner(frame.rgba))
    } else {
        response = response.status(StatusCode::NO_CONTENT);
        Body::empty()
    };
    response
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
