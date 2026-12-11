//! Header-aware, streaming progressive video transport for the system WebView.
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    hash::{BuildHasher, Hasher},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

struct Session {
    owner: String,
    cancel: CancellationToken,
    server: JoinHandle<()>,
}
static SESSIONS: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
fn sessions() -> &'static Mutex<HashMap<String, Session>> {
    SESSIONS.get_or_init(Default::default)
}

#[derive(Serialize)]
pub struct VideoProxySource {
    id: String,
    url: String,
}

struct Source {
    client: reqwest::Client,
    url: reqwest::Url,
    headers: HeaderMap,
    cancel: CancellationToken,
}

fn check_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Video transport is restricted to the main window".into())
    }
}

#[tauri::command]
pub async fn video_proxy_register(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::state::AppState>,
    url: String,
    headers: BTreeMap<String, String>,
) -> Result<VideoProxySource, String> {
    check_window(&window)?;
    let url = reqwest::Url::parse(&url).map_err(|_| "Invalid video URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Video transport requires an HTTP(S) URL without embedded credentials".into());
    }
    let mut upstream_headers = HeaderMap::new();
    for (name, value) in headers {
        let name = axum::http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| "Invalid video header name")?;
        if matches!(
            name.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "range"
                | "accept-encoding"
        ) {
            continue;
        }
        upstream_headers.insert(
            name,
            value.parse().map_err(|_| "Invalid video header value")?,
        );
    }
    let mut client = baka_plugin_host::http_client_builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::limited(8));
    if let Some(proxy) = state.configured_proxy_url() {
        client = client.proxy(reqwest::Proxy::all(proxy).map_err(|_| "Invalid video proxy")?);
    }
    let client = client
        .build()
        .map_err(|_| "Video HTTP client unavailable")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "Video listener unavailable")?;
    let port = listener
        .local_addr()
        .map_err(|_| "Video listener unavailable")?
        .port();
    let random = std::collections::hash_map::RandomState::new();
    let mut first = random.build_hasher();
    first.write_u16(port);
    first.write_u8(0);
    let mut second = random.build_hasher();
    second.write_u16(port);
    second.write_u8(1);
    let id = format!("{:016x}{:016x}", first.finish(), second.finish());
    let cancel = CancellationToken::new();
    let source = Arc::new(Source {
        client,
        url,
        headers: upstream_headers,
        cancel: cancel.clone(),
    });
    let router = Router::new()
        .route(&format!("/video/{id}"), any(serve))
        .with_state(source);
    let mut active = sessions()
        .lock()
        .map_err(|_| "Video sessions unavailable")?;
    if active.len() >= 32 {
        return Err("Too many active video sources".into());
    }
    let shutdown = cancel.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await;
    });
    active.insert(
        id.clone(),
        Session {
            owner: window.label().into(),
            cancel,
            server,
        },
    );
    Ok(VideoProxySource {
        url: format!("http://127.0.0.1:{port}/video/{id}"),
        id,
    })
}

#[tauri::command]
pub async fn video_proxy_release(window: tauri::WebviewWindow, id: String) -> Result<(), String> {
    check_window(&window)?;
    let mut active = sessions()
        .lock()
        .map_err(|_| "Video sessions unavailable")?;
    if active
        .get(&id)
        .is_some_and(|session| session.owner != window.label())
    {
        return Err("Video session owner mismatch".into());
    }
    if let Some(session) = active.remove(&id) {
        session.cancel.cancel();
        session.server.abort();
    }
    Ok(())
}

async fn serve(State(source): State<Arc<Source>>, method: Method, headers: HeaderMap) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if source.cancel.is_cancelled() {
        return StatusCode::GONE.into_response();
    }
    let mut request = source
        .client
        .request(method.clone(), source.url.clone())
        .headers(source.headers.clone())
        .header("accept-encoding", "identity");
    for name in ["range", "if-range", "if-none-match", "if-modified-since"] {
        if let Some(value) = headers.get(name) {
            request = request.header(name, value);
        }
    }
    let upstream = tokio::select! {
        _ = source.cancel.cancelled() => return StatusCode::GONE.into_response(),
        result = request.send() => match result { Ok(response) => response, Err(_) => return StatusCode::BAD_GATEWAY.into_response() },
    };
    let mut response = Response::builder().status(upstream.status());
    for name in [
        "content-type",
        "content-length",
        "content-range",
        "accept-ranges",
        "etag",
        "last-modified",
    ] {
        if let Some(value) = upstream.headers().get(name) {
            response = response.header(name, value);
        }
    }
    response = response
        .header("cache-control", "no-store")
        .header("access-control-allow-origin", "*");
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        let cancel = source.cancel.clone();
        let stream = futures_util::stream::unfold(
            (upstream.bytes_stream(), cancel),
            |(mut stream, cancel)| async move {
                use futures_util::StreamExt;
                tokio::select! { _ = cancel.cancelled() => None, next = stream.next() => next.map(|item| (item, (stream, cancel))) }
            },
        );
        Body::from_stream(stream)
    };
    response
        .body(body)
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn forwards_headers_ranges_and_head_without_buffering_media() {
        async fn origin(method: Method, headers: HeaderMap) -> Response {
            assert_eq!(headers["authorization"], "Bearer fixture");
            assert_eq!(headers["range"], "bytes=2-4");
            assert_eq!(headers["accept-encoding"], "identity");
            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header("content-type", "video/mp4")
                .header("content-length", "3")
                .header("content-range", "bytes 2-4/8")
                .header("accept-ranges", "bytes")
                .body(if method == Method::HEAD {
                    Body::empty()
                } else {
                    Body::from("234")
                })
                .unwrap()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/", any(origin)))
                .await
                .unwrap();
        });
        let mut auth = HeaderMap::new();
        auth.insert("authorization", "Bearer fixture".parse().unwrap());
        let source = Arc::new(Source {
            client: baka_plugin_host::http_client_builder()
                .no_proxy()
                .build()
                .unwrap(),
            url: format!("http://127.0.0.1:{port}/").parse().unwrap(),
            headers: auth,
            cancel: CancellationToken::new(),
        });
        let mut headers = HeaderMap::new();
        headers.insert("range", "bytes=2-4".parse().unwrap());
        let response = serve(State(source.clone()), Method::GET, headers.clone()).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()["content-range"], "bytes 2-4/8");
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 16)
                .await
                .unwrap(),
            "234"
        );
        let response = serve(State(source.clone()), Method::HEAD, headers.clone()).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert!(
            axum::body::to_bytes(response.into_body(), 16)
                .await
                .unwrap()
                .is_empty()
        );
        source.cancel.cancel();
        assert_eq!(
            serve(State(source), Method::GET, headers).await.status(),
            StatusCode::GONE
        );
        task.abort();
    }
}
