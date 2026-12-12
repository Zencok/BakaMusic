//! Loopback HTTP proxy for on-the-fly QMC2 (`ekey`) and CENC (`cek`) decryption
//! using pure-Rust `baka-crypto`, replacing legacy Node `qmc2.node` / `ence.node`.

mod cenc_stream;
mod transport;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Instant;
use transport::{sanitize_headers, secure_request, secure_request_method, validate_target};

use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::get,
};
use baka_crypto::{CencDecoder, Qmc2Decoder, decrypt_ekey};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;

const MAX_SESSIONS: usize = 384;
const SESSION_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_MEDIA: u64 = 1024 * 1024 * 1024;
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
struct StreamSession {
    upstream_url: String,
    headers: HashMap<String, String>,
    last_access: Instant,
    active: Arc<std::sync::atomic::AtomicUsize>,
    cancel: tokio::sync::watch::Sender<bool>,
    kind: EncryptedKind,
}

#[derive(Clone)]
enum EncryptedKind {
    Qmc2 {
        decoder: Arc<Qmc2Decoder>,
        content_type: &'static str,
    },
    Cenc {
        cek: [u8; 16],
        layout: Arc<tokio::sync::OnceCell<cenc_stream::Layout>>,
    },
}

struct ProxyState {
    client: reqwest::Client,
    requests: Arc<tokio::sync::Semaphore>,
    sessions: Mutex<HashMap<String, StreamSession>>,
    shutdown: tokio::sync::watch::Sender<bool>,
}

pub struct EncryptedStreamProxy {
    addr: SocketAddr,
    state: Arc<ProxyState>,
    server: tokio::task::JoinHandle<()>,
    sweeper: tokio::task::JoinHandle<()>,
}

impl Drop for EncryptedStreamProxy {
    fn drop(&mut self) {
        self.state.shutdown.send_replace(true);
        self.server.abort();
        self.sweeper.abort();
    }
}

fn stream_http_client_builder() -> reqwest::ClientBuilder {
    // Time each actual read below: reqwest's body read timer also advances while
    // a paused consumer is applying backpressure.
    baka_plugin_host::http_client_builder()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(STREAM_IO_TIMEOUT)
}

async fn send_stream_request(
    request: reqwest::RequestBuilder,
    timeout: Duration,
) -> Result<reqwest::Response, String> {
    tokio::time::timeout(timeout, request.send())
        .await
        .map_err(|_| "upstream response timed out".to_owned())?
        .map_err(|error| error.to_string())
}

async fn read_stream_chunk(
    upstream: &mut reqwest::Response,
    timeout: Duration,
) -> Result<Option<axum::body::Bytes>, std::io::Error> {
    tokio::time::timeout(timeout, upstream.chunk())
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "upstream read timed out"))?
        .map_err(std::io::Error::other)
}

async fn wait_for_shutdown(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    if !*shutdown.borrow_and_update() {
        let _ = shutdown.changed().await;
    }
}

struct ActiveRequest(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

fn cancellable_response(
    response: Response,
    shutdown: tokio::sync::watch::Receiver<bool>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    active: Option<ActiveRequest>,
) -> Response {
    let (parts, body) = response.into_parts();
    // Keep upstream ownership in a cancellable producer. A paused downstream
    // must not keep the socket/decoder alive after the proxy has been dropped.
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    let mut producer_shutdown = shutdown.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let _active = active;
        let mut stream = body.into_data_stream();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut producer_shutdown) => return,
                _ = sender.closed() => return,
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else { return };
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut producer_shutdown) => return,
                sent = sender.send(chunk.map_err(std::io::Error::other)) => {
                    if sent.is_err() { return; }
                },
            }
        }
    });
    let stream = futures_util::stream::try_unfold(
        (receiver, shutdown),
        |(mut receiver, mut shutdown)| async move {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown) => Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted, "stream proxy stopped",
                )),
                chunk = receiver.recv() => match chunk {
                    Some(Ok(bytes)) => Ok(Some((bytes, (receiver, shutdown)))),
                    Some(Err(error)) => Err(error),
                    None => Ok(None),
                },
            }
        },
    );
    Response::from_parts(parts, Body::from_stream(stream))
}

async fn preflight() -> Response {
    Response::builder()
        .status(204)
        .header("access-control-allow-origin", "*")
        .header("access-control-allow-methods", "GET, HEAD, OPTIONS")
        .header("access-control-allow-headers", "Range")
        .body(Body::empty())
        .unwrap()
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "OS cryptographic randomness unavailable")?;
    Ok(hex::encode(bytes))
}

fn guess_qmc_content_type(url: &str) -> (&'static str, &'static str) {
    let lower = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if lower.contains(".mflac") || lower.contains(".flac") {
        (".flac", "audio/flac")
    } else if lower.contains(".mgg") || lower.contains(".ogg") {
        (".ogg", "audio/ogg")
    } else if lower.contains(".mmp4") || lower.contains(".m4a") || lower.contains(".mp4") {
        (".m4a", "audio/mp4")
    } else {
        (".flac", "audio/flac")
    }
}

fn parse_byte_range(range_header: Option<&str>, total_len: u64) -> Option<(u64, u64)> {
    let raw = range_header?;
    let (unit, raw) = raw.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start_s, end_s) = raw.split_once('-')?;
    if !start_s.bytes().all(|b| b.is_ascii_digit()) || !end_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if total_len == 0 {
        return None;
    }
    let start = if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        total_len.saturating_sub(suffix)
    } else {
        start_s.parse().ok()?
    };
    let end = if start_s.is_empty() || end_s.is_empty() {
        total_len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total_len - 1)
    };
    (start <= end && start < total_len).then_some((start, end))
}

impl EncryptedStreamProxy {
    pub async fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("failed to bind encrypted stream proxy: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("failed to read proxy addr: {e}"))?;
        let client = stream_http_client_builder()
            .build()
            .map_err(|e| format!("failed to build http client: {e}"))?;
        let state = Arc::new(ProxyState {
            client,
            requests: Arc::new(tokio::sync::Semaphore::new(32)),
            sessions: Mutex::new(HashMap::new()),
            shutdown: tokio::sync::watch::channel(false).0,
        });

        let app = Router::new()
            .route("/m/{token}", get(handle_stream).options(preflight))
            .route("/l/{token}", get(handle_stream).options(preflight))
            .with_state(state.clone());

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let sweep_state = state.clone();
        let sweeper = tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(60));
            loop {
                timer.tick().await;
                sweep_state
                    .sessions
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .retain(|_, value| {
                        let alive = value.active.load(std::sync::atomic::Ordering::Relaxed) > 0
                            || value.last_access.elapsed() < SESSION_TTL;
                        if !alive {
                            value.cancel.send_replace(true);
                        }
                        alive
                    });
            }
        });
        Ok(Self {
            addr,
            state,
            server,
            sweeper,
        })
    }

    pub fn register_qmc2(
        &self,
        upstream_url: String,
        ekey: &str,
        headers: HashMap<String, String>,
    ) -> Result<String, String> {
        let raw_key = decoded_ekey(ekey)?;
        let (ext, content_type) = guess_qmc_content_type(&upstream_url);
        let token = random_token()?;
        let _ = ext;
        let session = StreamSession {
            upstream_url,
            headers,
            last_access: Instant::now(),
            active: Arc::default(),
            cancel: tokio::sync::watch::channel(false).0,
            kind: EncryptedKind::Qmc2 {
                decoder: Arc::new(Qmc2Decoder::new(&raw_key)),
                content_type,
            },
        };
        self.insert_session(token.clone(), session)?;
        Ok(format!("http://{}/m/{}", self.addr, token))
    }

    pub async fn register_cenc(
        &self,
        upstream_url: String,
        cek_hex: &str,
        headers: HashMap<String, String>,
    ) -> Result<String, String> {
        let decoded = hex::decode(cek_hex.trim()).map_err(|_| "invalid CENC hex key".to_owned())?;
        let cek: [u8; 16] = decoded
            .try_into()
            .map_err(|_| "CENC key must be 16 bytes".to_owned())?;
        let token = random_token()?;
        let session = StreamSession {
            upstream_url,
            headers,
            last_access: Instant::now(),
            active: Arc::default(),
            cancel: tokio::sync::watch::channel(false).0,
            kind: EncryptedKind::Cenc {
                cek,
                layout: Arc::default(),
            },
        };
        cenc_stream::initialize(&self.state.client, &session, &cek).await?;
        self.insert_session(token.clone(), session)?;
        Ok(format!("http://{}/l/{}", self.addr, token))
    }

    fn insert_session(&self, token: String, session: StreamSession) -> Result<(), String> {
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, value| {
            let alive = value.active.load(std::sync::atomic::Ordering::Relaxed) > 0
                || value.last_access.elapsed() < SESSION_TTL;
            if !alive {
                value.cancel.send_replace(true);
            }
            alive
        });
        while sessions.len() >= MAX_SESSIONS {
            let Some(oldest) = sessions
                .iter()
                .filter(|(_, value)| value.active.load(std::sync::atomic::Ordering::Relaxed) == 0)
                .min_by_key(|(_, value)| value.last_access)
                .map(|(key, _)| key.clone())
            else {
                return Err("Encrypted media session limit reached".into());
            };
            if let Some(session) = sessions.remove(&oldest) {
                session.cancel.send_replace(true);
            }
        }
        sessions.insert(token, session);
        Ok(())
    }
}

async fn handle_stream(
    State(state): State<Arc<ProxyState>>,
    Path(token): Path<String>,
    method: axum::http::Method,
    req_headers: HeaderMap,
) -> Response {
    let Ok(permit) = state.requests.clone().try_acquire_owned() else {
        return Response::builder()
            .status(503)
            .body(Body::from("Encrypted media request limit reached"))
            .unwrap();
    };
    let mut shutdown = state.shutdown.subscribe();
    tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut shutdown) => Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .body(Body::from("stream proxy stopped")).unwrap(),
        response = handle_stream_inner(state, token, method, req_headers) => {
            let mut response = cancellable_response(response, shutdown, Some(permit), None);
            response.headers_mut().insert("access-control-allow-origin", HeaderValue::from_static("*"));
            response
        },
    }
}

async fn handle_stream_inner(
    state: Arc<ProxyState>,
    token: String,
    method: axum::http::Method,
    req_headers: HeaderMap,
) -> Response {
    let session = {
        let mut sessions = state.sessions.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, value| {
            let alive = value.active.load(std::sync::atomic::Ordering::Relaxed) > 0
                || value.last_access.elapsed() < SESSION_TTL;
            if !alive {
                value.cancel.send_replace(true);
            }
            alive
        });
        let token = token.split('.').next().unwrap_or(&token);
        sessions.get_mut(token).map(|session| {
            session.last_access = Instant::now();
            session
                .active
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            session.clone()
        })
    };
    let Some(session) = session else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("stream expired"))
            .unwrap();
    };

    let range_hdr = req_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let active = ActiveRequest(session.active.clone());
    let client = &state.client;

    let mut retired = session.cancel.subscribe();
    let response = tokio::select! {
        _ = wait_for_shutdown(&mut retired) => return Response::builder().status(410).body(Body::empty()).unwrap(),
        response = async { match &session.kind {
        EncryptedKind::Qmc2 {
            decoder,
            content_type,
        } => {
            if method == axum::http::Method::HEAD { return serve_qmc_head(&session,content_type).await; }
            serve_qmc2(
                client,
                &session,
                decoder,
                content_type,
                range_hdr,
                STREAM_IO_TIMEOUT,
            )
            .await
        }
        EncryptedKind::Cenc { cek, .. } => serve_cenc(client, &session, cek, range_hdr, method == axum::http::Method::HEAD).await,
    } } => response,
    };
    cancellable_response(response, retired, None, Some(active))
}

fn qmc_range(raw: Option<&str>) -> Option<(u64, Option<u64>)> {
    let (unit, value) = raw?.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = value.split_once('-')?;
    if !start.bytes().all(|b| b.is_ascii_digit()) || !end.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let start = start.parse::<u64>().ok()?;
    let end = if end.is_empty() {
        None
    } else {
        Some(end.parse::<u64>().ok()?)
    };
    if end.is_some_and(|end| end < start) {
        return None;
    }
    Some((start, end))
}

fn qmc_response_range(
    status: StatusCode,
    headers: &HeaderMap,
    requested: Option<(u64, Option<u64>)>,
) -> Result<(u64, u64, Option<u64>, Option<String>), String> {
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if status == StatusCode::PARTIAL_CONTENT {
        let text = headers
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or("Missing Content-Range")?;
        let (start, end, total) =
            cenc_stream::content_range(text).ok_or("Invalid Content-Range")?;
        if requested.is_some_and(|(a, b)| a != start || b.is_some_and(|b| end != b.min(total - 1)))
            || (requested.is_none() && start != 0)
            || length.is_some_and(|n| n != end - start + 1)
        {
            return Err("Content-Range does not match request".into());
        }
        Ok((start, 0, Some(end - start + 1), Some(text.to_owned())))
    } else if status == StatusCode::OK {
        if let Some((start, end)) = requested {
            let total = length.ok_or("Missing media length for ignored Range")?;
            if start >= total {
                return Err("Requested range exceeds media length".into());
            }
            let end = end.unwrap_or(total - 1).min(total - 1);
            Ok((
                start,
                start,
                Some(end - start + 1),
                Some(format!("bytes {start}-{end}/{total}")),
            ))
        } else {
            Ok((0, 0, length, None))
        }
    } else {
        Err("Unexpected upstream media status".into())
    }
}

async fn serve_qmc2(
    _client: &reqwest::Client,
    session: &StreamSession,
    decoder: &Arc<Qmc2Decoder>,
    content_type: &'static str,
    range_hdr: Option<String>,
    read_timeout: Duration,
) -> Response {
    let requested = range_hdr
        .as_ref()
        .map(|_| qmc_range(range_hdr.as_deref()).unwrap_or((0, None)));
    let range = range_hdr;
    let result = async {
        let headers = sanitize_headers(&session.headers)?;
        let upstream = secure_request(&session.upstream_url, headers, range.as_deref()).await?;
        qmc_body_response(upstream, decoder, content_type, requested, read_timeout)
    }
    .await;
    result.unwrap_or_else(|error: String| {
        Response::builder()
            .status(502)
            .body(Body::from(error))
            .unwrap()
    })
}

async fn serve_qmc_head(session: &StreamSession, content_type: &'static str) -> Response {
    let result = async {
        let upstream = secure_request_method(
            &session.upstream_url,
            sanitize_headers(&session.headers)?,
            None,
            reqwest::Method::HEAD,
        )
        .await?;
        let mut response = Response::builder()
            .status(upstream.status())
            .header(header::CONTENT_TYPE, content_type)
            .header(header::ACCEPT_RANGES, "bytes");
        if let Some(length) = upstream.headers().get(header::CONTENT_LENGTH) {
            response = response.header(header::CONTENT_LENGTH, length);
        }
        Ok(response.body(Body::empty()).unwrap())
    }
    .await;
    result.unwrap_or_else(|error: String| {
        Response::builder()
            .status(502)
            .body(Body::from(error))
            .unwrap()
    })
}

fn qmc_body_response(
    upstream: reqwest::Response,
    decoder: &Arc<Qmc2Decoder>,
    content_type: &'static str,
    requested: Option<(u64, Option<u64>)>,
    read_timeout: Duration,
) -> Result<Response, String> {
    if upstream.status().as_u16() >= 400 {
        return Ok(Response::builder()
            .status(upstream.status())
            .body(Body::from("Upstream request failed"))
            .unwrap());
    }
    let length = upstream.content_length();
    if length.is_some_and(|n| n > MAX_MEDIA) {
        return Ok(Response::builder()
            .status(413)
            .body(Body::from("Upstream response is too large"))
            .unwrap());
    }
    if upstream.status() == StatusCode::OK
        && requested.is_some_and(|(start, _)| length.is_some_and(|length| start >= length))
    {
        return Ok(Response::builder()
            .status(416)
            .header(
                header::CONTENT_RANGE,
                format!("bytes */{}", length.unwrap()),
            )
            .body(Body::empty())
            .unwrap());
    }
    let (offset, skip, remaining, content_range) =
        qmc_response_range(upstream.status(), upstream.headers(), requested)?;
    if remaining.is_some_and(|n| n > MAX_MEDIA) || skip > MAX_MEDIA {
        return Err("Media response exceeds limit".to_owned());
    }
    let decoder = decoder.clone();
    let stream = futures_util::stream::try_unfold(
        (upstream, offset, skip, remaining, 0u64),
        move |(mut response, mut offset, mut skip, mut remaining, mut received)| {
            let decoder = decoder.clone();
            async move {
                while remaining != Some(0) {
                    let Some(chunk) = read_stream_chunk(&mut response, read_timeout).await? else {
                        if remaining.is_some_and(|n| n != 0) {
                            return Err(std::io::Error::other("Truncated media response"));
                        }
                        return Ok(None);
                    };
                    received += chunk.len() as u64;
                    if received > MAX_MEDIA {
                        return Err(std::io::Error::other("Media response exceeds limit"));
                    }
                    let discard = skip.min(chunk.len() as u64) as usize;
                    skip -= discard as u64;
                    let n = remaining
                        .unwrap_or(u64::MAX)
                        .min((chunk.len() - discard) as u64) as usize;
                    if n == 0 {
                        continue;
                    }
                    let mut bytes = chunk[discard..discard + n].to_vec();
                    decoder.decrypt(offset as usize, &mut bytes);
                    offset += n as u64;
                    remaining = remaining.map(|n_remaining| n_remaining - n as u64);
                    return Ok(Some((bytes, (response, offset, skip, remaining, received))));
                }
                Ok::<_, std::io::Error>(None)
            }
        },
    );
    let mut response = Response::builder()
        .status(if content_range.is_some() { 206 } else { 200 })
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(length) = remaining {
        response = response.header(header::CONTENT_LENGTH, length);
    }
    if let Some(range) = content_range {
        response = response.header(header::CONTENT_RANGE, range);
    }
    Ok(response.body(Body::from_stream(stream)).unwrap())
}

async fn serve_cenc(
    client: &reqwest::Client,
    session: &StreamSession,
    cek: &[u8; 16],
    range_hdr: Option<String>,
    head: bool,
) -> Response {
    match cenc_stream::response(client, session, cek, range_hdr.as_deref(), head).await {
        Ok(response) => response,
        Err(error) => Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from(error))
            .unwrap(),
    }
}

fn decoded_ekey(input: &str) -> Result<Vec<u8>, String> {
    let value = input.trim();
    if value.is_empty() || value.len() > 16384 || !value.is_ascii() {
        return Err("Invalid QMC ekey".into());
    }
    decrypt_ekey(value)
        .filter(|key| !key.is_empty())
        .or_else(|| {
            (value.len() > 704)
                .then(|| decrypt_ekey(&value[value.len() - 704..]))
                .flatten()
                .filter(|key| !key.is_empty())
        })
        .ok_or_else(|| "Failed to decrypt ekey".into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    kind: String,
    src: String,
    key: String,
    #[serde(default)]
    headers: HashMap<String, String>,
}

static PROXY: tokio::sync::Mutex<Option<EncryptedStreamProxy>> =
    tokio::sync::Mutex::const_new(None);

pub async fn dispatch(method: &str, params: Value) -> Result<Value, String> {
    match method {
        "encrypted_media.register" => {
            let registration: Registration = serde_json::from_value(params)
                .map_err(|_| "Invalid encrypted media registration")?;
            validate_target(&registration.src).await?;
            sanitize_headers(&registration.headers)?;
            if registration.key.len() > 16384 {
                return Err("Invalid media key".into());
            }
            let mut proxy = PROXY.lock().await;
            if proxy.is_none() {
                *proxy = Some(EncryptedStreamProxy::start().await?);
            }
            let proxy = proxy.as_ref().unwrap();
            let url = match registration.kind.as_str() {
                "qmc" => proxy.register_qmc2(
                    registration.src,
                    &registration.key,
                    registration.headers,
                )?,
                "cenc" => {
                    proxy
                        .register_cenc(registration.src, &registration.key, registration.headers)
                        .await?
                }
                _ => return Err("Unknown encrypted media kind".into()),
            };
            Ok(json!({"localUrl":url,"host":format!("http://{}",proxy.addr)}))
        }
        "encrypted_media.close" => {
            PROXY.lock().await.take();
            Ok(json!({}))
        }
        _ => Err("Unknown encrypted media method".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn vectors() -> Value {
        serde_json::from_str(include_str!("../crates/baka-crypto/tests/vectors.json")).unwrap()
    }

    #[test]
    fn wrapped_keys_try_intact_then_legacy_tail() {
        let vectors = vectors();
        let keys = vectors["ekey"].as_array().unwrap();
        for vector in keys.iter().filter(|vector| vector["out"].is_string()) {
            let input = vector["input"].as_str().unwrap();
            let expected = hex::decode(vector["out"].as_str().unwrap()).unwrap();
            assert_eq!(decoded_ekey(input).unwrap(), expected);
            if input.len() <= 704 && !input.starts_with("UVFNdXNpYyBFbmNWMixLZXk6") {
                let wrapped = format!("AAAA{}{input}", " ".repeat(704 - input.len()));
                assert!(decrypt_ekey(&wrapped).is_none());
                assert_eq!(decoded_ekey(&wrapped).unwrap(), expected);
            }
        }
        for value in ["".to_owned(), "中文".into(), "x".repeat(16385)] {
            assert!(decoded_ekey(&value).is_err());
        }
    }

    #[test]
    fn range_response_synthesis_and_validation() {
        let headers =
            HeaderMap::from_iter([(header::CONTENT_LENGTH, HeaderValue::from_static("1000"))]);
        assert_eq!(
            qmc_response_range(StatusCode::OK, &headers, Some((100, Some(199)))).unwrap(),
            (100, 100, Some(100), Some("bytes 100-199/1000".into()))
        );
        assert!(qmc_response_range(StatusCode::OK, &headers, Some((1000, None))).is_err());
        let mut partial = HeaderMap::from_iter([
            (
                header::CONTENT_RANGE,
                HeaderValue::from_static("bytes 100-199/1000"),
            ),
            (header::CONTENT_LENGTH, HeaderValue::from_static("100")),
        ]);
        assert!(
            qmc_response_range(
                StatusCode::PARTIAL_CONTENT,
                &partial,
                Some((101, Some(199)))
            )
            .is_err()
        );
        partial.insert(header::CONTENT_LENGTH, HeaderValue::from_static("99"));
        assert!(
            qmc_response_range(
                StatusCode::PARTIAL_CONTENT,
                &partial,
                Some((100, Some(199)))
            )
            .is_err()
        );
        for raw in ["bytes=1000-", "bytes=5-2", "bytes=-0", "bytes=1-2,3-4", "x"] {
            assert_eq!(parse_byte_range(Some(raw), 1000), None);
        }
        assert_eq!(parse_byte_range(Some("bytes=-5"), 1000), Some((995, 999)));
        assert_eq!(
            parse_byte_range(Some("BYTES=995-1005"), 1000),
            Some((995, 999))
        );
        // Existing QMC behavior accepts only start-based ranges and falls back for suffix/malformed.
        assert_eq!(qmc_range(Some("bytes=-5")), None);
    }

    async fn local_response(
        status: u16,
        content_range: Option<String>,
        content_length: usize,
        bytes: Vec<u8>,
        stalled: bool,
    ) -> (reqwest::Response, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let app = Router::new().fallback(move || {
                let bytes = bytes.clone();
                let content_range = content_range.clone();
                async move {
                    let data = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes)]);
                    let tail = futures_util::stream::once(async move {
                        if stalled {
                            futures_util::future::pending::<()>().await;
                        }
                        Ok::<_, std::io::Error>(Vec::<u8>::new())
                    });
                    let mut response = Response::builder()
                        .status(status)
                        .header(header::CONTENT_LENGTH, content_length);
                    if let Some(range) = content_range {
                        response = response.header(header::CONTENT_RANGE, range);
                    }
                    response.body(Body::from_stream(data.chain(tail))).unwrap()
                }
            });
            axum::serve(listener, app).await.unwrap();
        });
        let response = stream_http_client_builder()
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap();
        (response, task)
    }

    #[tokio::test]
    async fn qmc_streams_prefix_before_eof_and_synthesizes_ignored_range() {
        for key_len in [256, 512] {
            for ignored in [true, false] {
                let decoder = Arc::new(Qmc2Decoder::new(&vec![7; key_len]));
                let start = 5117;
                let input: Vec<u8> = (0..7000).map(|n| (n % 251) as u8).collect();
                let mut expected = input[start..start + 17].to_vec();
                decoder.decrypt(start, &mut expected);
                let supplied = if ignored {
                    input[..start + 17].to_vec()
                } else {
                    input[start..start + 17].to_vec()
                };
                let (response, server) = local_response(
                    if ignored { 200 } else { 206 },
                    if ignored {
                        None
                    } else {
                        Some(format!("bytes {start}-6999/7000"))
                    },
                    if ignored { 7000 } else { 7000 - start },
                    supplied,
                    true,
                )
                .await;
                let response = qmc_body_response(
                    response,
                    &decoder,
                    "audio/flac",
                    Some((start as u64, None)),
                    Duration::from_millis(500),
                )
                .unwrap();
                assert_eq!(response.status(), 206);
                assert_eq!(
                    response.headers()[header::CONTENT_RANGE],
                    "bytes 5117-6999/7000"
                );
                let mut body = response.into_body().into_data_stream();
                let first = tokio::time::timeout(Duration::from_secs(2), body.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(&first[..], expected);
                let error = tokio::time::timeout(Duration::from_secs(2), body.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err();
                assert!(error.to_string().contains("upstream read timed out"));
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn complete_qmc_download_matches_golden_at_nonzero_offset() {
        let vectors = vectors();
        for vector in vectors["qmc2"].as_array().unwrap().iter().take(12) {
            let decoder = Arc::new(Qmc2Decoder::new(
                &hex::decode(vector["keyHex"].as_str().unwrap()).unwrap(),
            ));
            let input = hex::decode(vector["cipher"].as_str().unwrap()).unwrap();
            if input.is_empty() {
                continue;
            }
            let start = vector["off"].as_u64().unwrap();
            let end = start + input.len() as u64 - 1;
            let range = format!("bytes {start}-{end}/{}", end + 100);
            let (response, server) =
                local_response(206, Some(range), input.len(), input, false).await;
            let response = qmc_body_response(
                response,
                &decoder,
                "audio/flac",
                Some((start, Some(end))),
                STREAM_IO_TIMEOUT,
            )
            .unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            assert_eq!(hex::encode(bytes), vector["out"].as_str().unwrap());
            server.abort();
        }
    }

    #[tokio::test]
    async fn session_limits_expire_idle_entries_and_keep_active_requests() {
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let session = StreamSession {
            upstream_url: "https://media.invalid/a".into(),
            headers: HashMap::new(),
            last_access: Instant::now() - SESSION_TTL - Duration::from_secs(1),
            active: Arc::default(),
            cancel: tokio::sync::watch::channel(false).0,
            kind: EncryptedKind::Qmc2 {
                decoder: Arc::new(Qmc2Decoder::new(&[7; 256])),
                content_type: "audio/flac",
            },
        };
        let expired = session.cancel.subscribe();
        proxy
            .state
            .sessions
            .lock()
            .unwrap()
            .insert("expired".into(), session.clone());
        let mut active_session = session.clone();
        active_session.cancel = tokio::sync::watch::channel(false).0;
        active_session.active = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        let active = active_session.cancel.subscribe();
        proxy
            .state
            .sessions
            .lock()
            .unwrap()
            .insert("active".into(), active_session.clone());
        let mut fresh = session.clone();
        fresh.last_access = Instant::now();
        fresh.cancel = tokio::sync::watch::channel(false).0;
        proxy.insert_session("fresh".into(), fresh.clone()).unwrap();
        assert!(*expired.borrow());
        assert!(!*active.borrow());
        assert!(proxy.state.sessions.lock().unwrap().contains_key("active"));
        active_session
            .active
            .store(0, std::sync::atomic::Ordering::Relaxed);
        proxy.insert_session("next".into(), fresh.clone()).unwrap();
        assert!(*active.borrow());
        for index in 0..MAX_SESSIONS + 1 {
            proxy
                .insert_session(format!("session{index}"), fresh.clone())
                .unwrap();
        }
        assert_eq!(proxy.state.sessions.lock().unwrap().len(), MAX_SESSIONS);
    }

    #[tokio::test]
    async fn shutdown_cancels_bodies_even_when_not_polled() {
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let resource = Arc::new(());
        let retained = Arc::downgrade(&resource);
        let blocked = Arc::new(tokio::sync::Notify::new());
        let observed = blocked.clone();
        let stream = futures_util::stream::unfold((resource, 0), move |(resource, index)| {
            let observed = observed.clone();
            async move {
                if index == 2 {
                    observed.notify_one();
                }
                Some((Ok::<_, std::io::Error>(vec![0; 17]), (resource, index + 1)))
            }
        });
        let response = cancellable_response(
            Response::new(Body::from_stream(stream)),
            proxy.state.shutdown.subscribe(),
            None,
            None,
        );
        tokio::time::timeout(Duration::from_secs(2), blocked.notified())
            .await
            .unwrap();
        let addr = proxy.addr;
        drop(proxy);
        tokio::time::timeout(Duration::from_secs(2), async {
            while retained.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(response);
        assert!(TcpListener::bind(addr).await.is_ok());
    }
}
