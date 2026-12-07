//! Native Apple HLS decryption with bounded loopback HTTP Range sessions.
//! Encoded ALAC/AAC/E-AC-3 stays encoded for the desktop media player.
pub mod apple;

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use baka_plugin_host::workspace_transport::WorkspaceRequestGuard;
use futures_util::StreamExt;
use reqwest::{Client, Url};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};

pub type Result<T> = std::result::Result<T, String>;
const TTL: Duration = Duration::from_secs(30 * 60);
const MAX_SESSIONS: usize = 64;
struct Entry {
    layout: apple::Layout,
    total: u64,
    touched: Instant,
}
struct StateData {
    entries: HashMap<String, Entry>,
    proxy: Option<String>,
    epoch: u64,
}
struct Shared {
    port: u16,
    state: Mutex<StateData>,
    workers: Arc<tokio::sync::Semaphore>,
    decoders: Arc<tokio::sync::Semaphore>,
}
/// Own one proxy per installed plugin generation; clearing retires active bodies.
pub struct MediaProxy {
    shared: Arc<Shared>,
    shutdown: Option<oneshot::Sender<()>>,
    server: JoinHandle<()>,
    sweep: JoinHandle<()>,
}
impl Drop for MediaProxy {
    fn drop(&mut self) {
        self.clear();
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.server.abort();
        self.sweep.abort();
    }
}
impl MediaProxy {
    pub async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| "apple_listener_failed")?;
        let port = listener
            .local_addr()
            .map_err(|_| "apple_listener_failed")?
            .port();
        let shared = Arc::new(Shared {
            port,
            state: Mutex::new(StateData {
                entries: HashMap::new(),
                proxy: None,
                epoch: 0,
            }),
            workers: Arc::new(tokio::sync::Semaphore::new(4)),
            decoders: Arc::new(tokio::sync::Semaphore::new(4)),
        });
        let router = Router::new()
            .route("/stream/{token}", any(serve))
            .with_state(shared.clone());
        let (shutdown, closed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = closed.await;
                })
                .await;
        });
        let weak = Arc::downgrade(&shared);
        let sweep = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                let Some(shared) = weak.upgrade() else {
                    break;
                };
                shared
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entries
                    .retain(|_, entry| {
                        let retain = entry.touched.elapsed() < TTL;
                        if !retain {
                            entry.layout.close();
                        }
                        retain
                    });
            }
        });
        Ok(Self {
            shared,
            shutdown: Some(shutdown),
            server,
            sweep,
        })
    }
    /// Configured HTTP proxy uses the same validated explicit setting as the host.
    pub fn configure(&self, proxy: Option<&str>) -> Result<()> {
        let proxy = proxy.map(str::trim).filter(|p| !p.is_empty());
        if let Some(proxy) = proxy {
            let url = Url::parse(proxy).map_err(|_| "apple_invalid_proxy")?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err("apple_invalid_proxy".into());
            }
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.proxy.as_deref() != proxy {
            state.proxy = proxy.map(str::to_owned);
            retire(&mut state);
        }
        Ok(())
    }
    pub fn clear(&self) {
        retire(&mut self.shared.state.lock().unwrap_or_else(|e| e.into_inner()));
    }
    /// Release accepts only a URL belonging to this listener and retires its body.
    pub fn release(&self, raw: &str) -> bool {
        let Ok(url) = Url::parse(raw) else {
            return false;
        };
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port() != Some(self.shared.port)
        {
            return false;
        }
        let Some(token) = url
            .path()
            .strip_prefix("/stream/")
            .and_then(|p| p.strip_suffix(".m4a"))
        else {
            return false;
        };
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.entries.remove(token) {
            entry.layout.close();
            true
        } else {
            false
        }
    }
    fn register(
        &self,
        mut source: Value,
        layout: apple::Layout,
        total: u64,
        epoch: u64,
    ) -> Result<Value> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| "apple_token_failed")?;
        let token = hex::encode(random);
        let object = source.as_object_mut().ok_or("apple_invalid_source")?;
        object.insert(
            "url".into(),
            Value::String(format!(
                "http://127.0.0.1:{}/stream/{token}.m4a",
                self.shared.port
            )),
        );
        for key in ["ekey", "cek", "userAgent", "appleMusic", "type"] {
            object.remove(key);
        }
        object.insert("headers".into(), serde_json::json!({}));
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.epoch != epoch {
            return Err("apple_session_released".into());
        }
        if state.entries.len() >= MAX_SESSIONS {
            // Players may retain old URLs when skipping tracks. Keep registration
            // bounded while allowing the next track to replace the least used one.
            if let Some(oldest) = state
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(token, _)| token.clone())
                && let Some(entry) = state.entries.remove(&oldest)
            {
                entry.layout.close();
            }
        }
        state.entries.insert(
            token,
            Entry {
                layout,
                total,
                touched: Instant::now(),
            },
        );
        Ok(source)
    }
}
fn retire(state: &mut StateData) {
    state.epoch = state.epoch.wrapping_add(1);
    for entry in state.entries.values() {
        entry.layout.close();
    }
    state.entries.clear();
}
fn content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (unit, value) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (start <= end && end < total).then_some((start, end, total))
}
fn parse_range(value: Option<&str>, total: u64) -> Option<(u64, u64)> {
    let last = total.checked_sub(1)?;
    let Some(value) = value else {
        return Some((0, last));
    };
    let (unit, value) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = value.split_once('-')?;
    let (start, end) = if start.is_empty() {
        let suffix: u64 = end.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        (total.saturating_sub(suffix), last)
    } else {
        (
            start.parse().ok()?,
            if end.is_empty() {
                last
            } else {
                end.parse::<u64>().ok()?.min(last)
            },
        )
    };
    (start <= end && end < total).then_some((start, end))
}
async fn serve(
    State(shared): State<Arc<Shared>>,
    Path(path): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let session = {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .get_mut(path.strip_suffix(".m4a").unwrap_or(""))
            .and_then(|entry| {
                if entry.touched.elapsed() >= TTL {
                    entry.layout.close();
                    return None;
                }
                entry.touched = Instant::now();
                Some((entry.layout.clone(), entry.total))
            })
    };
    let Some((layout, total)) = session else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if layout.check().is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let range = headers.get("range");
    let parsed = match range {
        Some(v) => v.to_str().ok().and_then(|v| parse_range(Some(v), total)),
        None => parse_range(None, total),
    };
    let Some((start, end)) = parsed else {
        return (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [("content-range", format!("bytes */{total}"))],
        )
            .into_response();
    };
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        match apple::stream(shared, layout, start, end).await {
            Ok(body) => body,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    };
    let mut response = Response::builder()
        .status(if range.is_some() { 206 } else { 200 })
        .header("content-type", "audio/mp4")
        .header("accept-ranges", "bytes")
        .header("cache-control", "no-store")
        .header("content-length", end - start + 1);
    if range.is_some() {
        response = response.header("content-range", format!("bytes {start}-{end}/{total}"));
    }
    response.body(body).unwrap()
}
