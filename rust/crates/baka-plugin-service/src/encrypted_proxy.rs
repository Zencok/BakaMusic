//! Loopback HTTP proxy for on-the-fly QMC2 (`ekey`) and CENC (`cek`) decryption
//! using pure-Rust `baka-crypto`, replacing legacy Node `qmc2.node` / `ence.node`.

mod cenc_stream;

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

const MAX_SESSIONS: usize = 32;
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone)]
struct StreamSession {
    upstream_url: String,
    headers: HashMap<String, String>,
    proxy_url: Option<String>,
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
    sessions: Mutex<HashMap<String, StreamSession>>,
    order: Mutex<Vec<String>>,
    shutdown: tokio::sync::watch::Sender<bool>,
}

pub struct EncryptedStreamProxy {
    addr: SocketAddr,
    state: Arc<ProxyState>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for EncryptedStreamProxy {
    fn drop(&mut self) {
        self.state.shutdown.send_replace(true);
        self.server.abort();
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

fn cancellable_response(
    response: Response,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> Response {
    let (parts, body) = response.into_parts();
    // Keep upstream ownership in a cancellable producer. A paused downstream
    // must not keep the socket/decoder alive after the proxy has been dropped.
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    let mut producer_shutdown = shutdown.clone();
    tokio::spawn(async move {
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

fn random_token() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    hex::encode(bytes)
}

fn guess_qmc_content_type(url: &str) -> (&'static str, &'static str) {
    let lower = url.to_ascii_lowercase();
    if lower.contains(".mflac") || lower.contains(".flac") {
        (".flac", "audio/flac")
    } else if lower.contains(".mgg") || lower.contains(".ogg") {
        (".ogg", "audio/ogg")
    } else if lower.contains(".mmp4") || lower.contains(".m4a") || lower.contains(".mp4") {
        (".m4a", "audio/mp4")
    } else {
        (".mp3", "audio/mpeg")
    }
}

fn parse_byte_range(range_header: Option<&str>, total_len: u64) -> Option<(u64, u64)> {
    let raw = range_header?.strip_prefix("bytes=")?;
    let (start_s, end_s) = raw.split_once('-')?;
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
            sessions: Mutex::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
            shutdown: tokio::sync::watch::channel(false).0,
        });

        let app = Router::new()
            .route("/stream/{token}", get(handle_stream))
            .with_state(state.clone());

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Ok(Self {
            addr,
            state,
            server,
        })
    }

    pub fn register_qmc2(
        &self,
        upstream_url: String,
        ekey: &str,
        headers: HashMap<String, String>,
        proxy_url: Option<String>,
    ) -> Result<String, String> {
        let raw_key = decrypt_ekey(ekey).ok_or_else(|| "invalid QMC2 ekey".to_owned())?;
        let (ext, content_type) = guess_qmc_content_type(&upstream_url);
        let token = format!("{}{}", random_token(), ext);
        let session = StreamSession {
            upstream_url,
            headers,
            proxy_url,
            kind: EncryptedKind::Qmc2 {
                decoder: Arc::new(Qmc2Decoder::new(&raw_key)),
                content_type,
            },
        };
        self.insert_session(token.clone(), session);
        Ok(format!("http://{}/stream/{}", self.addr, token))
    }

    pub fn register_cenc(
        &self,
        upstream_url: String,
        cek_hex: &str,
        headers: HashMap<String, String>,
        proxy_url: Option<String>,
    ) -> Result<String, String> {
        let decoded = hex::decode(cek_hex.trim()).map_err(|_| "invalid CENC hex key".to_owned())?;
        let cek: [u8; 16] = decoded
            .try_into()
            .map_err(|_| "CENC key must be 16 bytes".to_owned())?;
        let token = format!("{}.m4a", random_token());
        let session = StreamSession {
            upstream_url,
            headers,
            proxy_url,
            kind: EncryptedKind::Cenc {
                cek,
                layout: Arc::default(),
            },
        };
        self.insert_session(token.clone(), session);
        Ok(format!("http://{}/stream/{}", self.addr, token))
    }

    fn insert_session(&self, token: String, session: StreamSession) {
        let mut sessions = self
            .state
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut order = self.state.order.lock().unwrap_or_else(|p| p.into_inner());
        sessions.insert(token.clone(), session);
        order.push(token);
        while order.len() > MAX_SESSIONS {
            let evicted = order.remove(0);
            sessions.remove(&evicted);
        }
    }
}

async fn handle_stream(
    State(state): State<Arc<ProxyState>>,
    Path(token): Path<String>,
    req_headers: HeaderMap,
) -> Response {
    let mut shutdown = state.shutdown.subscribe();
    tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut shutdown) => Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .body(Body::from("stream proxy stopped")).unwrap(),
        response = handle_stream_inner(state, token, req_headers) => cancellable_response(response, shutdown),
    }
}

async fn handle_stream_inner(
    state: Arc<ProxyState>,
    token: String,
    req_headers: HeaderMap,
) -> Response {
    let session = {
        let sessions = state.sessions.lock().unwrap_or_else(|p| p.into_inner());
        sessions.get(&token).cloned()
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

    let client_owned;
    let client = if let Some(ref proxy_url) = session.proxy_url {
        match reqwest::Proxy::all(proxy_url)
            .and_then(|p| stream_http_client_builder().proxy(p).build())
        {
            Ok(c) => {
                client_owned = c;
                &client_owned
            }
            Err(_) => &state.client,
        }
    } else {
        &state.client
    };

    match &session.kind {
        EncryptedKind::Qmc2 {
            decoder,
            content_type,
        } => {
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
        EncryptedKind::Cenc { cek, .. } => serve_cenc(client, &session, cek, range_hdr).await,
    }
}

async fn serve_qmc2(
    client: &reqwest::Client,
    session: &StreamSession,
    decoder: &Arc<Qmc2Decoder>,
    content_type: &'static str,
    range_hdr: Option<String>,
    read_timeout: Duration,
) -> Response {
    let mut req = client.get(&session.upstream_url);
    for (k, v) in &session.headers {
        req = req.header(k, v);
    }
    if let Some(range) = &range_hdr {
        req = req.header(header::RANGE, range);
    }
    let upstream = match send_stream_request(req, read_timeout).await {
        Ok(resp) if resp.status().is_success() || resp.status() == StatusCode::PARTIAL_CONTENT => {
            resp
        }
        Ok(resp) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("upstream status {}", resp.status())))
                .unwrap();
        }
        Err(err) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("upstream error: {err}")))
                .unwrap();
        }
    };

    let status = upstream.status();
    let content_range = upstream
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let start_offset: usize = content_range
        .as_deref()
        .and_then(|cr| cr.strip_prefix("bytes "))
        .and_then(|rest| rest.split('-').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let content_length = upstream.content_length();
    let decoder = decoder.clone();
    let stream = futures_util::stream::try_unfold(
        (upstream, start_offset),
        move |(mut upstream, offset)| {
            let decoder = decoder.clone();
            async move {
                let chunk = read_stream_chunk(&mut upstream, read_timeout).await?;
                Ok::<_, std::io::Error>(chunk.map(|chunk| {
                    let mut bytes = chunk.to_vec();
                    decoder.decrypt(offset, &mut bytes);
                    let next_offset = offset + bytes.len();
                    (bytes, (upstream, next_offset))
                }))
            }
        },
    );

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(length) = content_length {
        builder = builder.header(header::CONTENT_LENGTH, length);
    }
    if let Some(cr) = content_range {
        if let Ok(hv) = HeaderValue::from_str(&cr) {
            builder = builder.header(header::CONTENT_RANGE, hv);
        }
    }
    builder.body(Body::from_stream(stream)).unwrap()
}

async fn serve_cenc(
    client: &reqwest::Client,
    session: &StreamSession,
    cek: &[u8; 16],
    range_hdr: Option<String>,
) -> Response {
    match cenc_stream::response(client, session, cek, range_hdr.as_deref()).await {
        Ok(response) => response,
        Err(error) => Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from(error))
            .unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn upstream(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, task)
    }

    #[tokio::test]
    async fn dropping_encrypted_proxy_releases_listener_and_sessions() {
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let addr = proxy.addr;
        let state = Arc::downgrade(&proxy.state);
        drop(proxy);
        tokio::time::timeout(Duration::from_secs(2), async {
            while state.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(TcpListener::bind(addr).await.is_ok());
    }

    #[tokio::test]
    async fn qmc2_streams_before_eof_and_preserves_range_offsets() {
        // Exercise both MapL and RC4, including offsets crossing cipher segments.
        for key_len in [256, 512] {
            for start in [0usize, 123, 5117] {
                let input: Vec<u8> = (0..16384).map(|n| (n % 251) as u8).collect();
                let decoder = Arc::new(Qmc2Decoder::new(&vec![7; key_len]));
                let mut expected = input.clone();
                decoder.decrypt(start, &mut expected);
                let tail_ready = Arc::new(tokio::sync::Notify::new());
                let gate = tail_ready.clone();
                let range = format!("bytes {start}-{}/100000", start + input.len() - 1);
                let expected_range = range.clone();
                let (url, server) = upstream(Router::new().fallback(move |headers: HeaderMap| {
                    let input = input.clone();
                    let gate = gate.clone();
                    let range = range.clone();
                    async move {
                        assert_eq!(
                            headers.get(header::RANGE).unwrap(),
                            format!("bytes={start}-").as_str()
                        );
                        let first = input[..17].to_vec();
                        let tail = input[17..].to_vec();
                        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(first)])
                            .chain(futures_util::stream::once(async move {
                                gate.notified().await;
                                Ok(tail)
                            }));
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_RANGE, range)
                            .header(header::CONTENT_LENGTH, 16384)
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                }))
                .await;
                let session = StreamSession {
                    upstream_url: url,
                    headers: HashMap::new(),
                    proxy_url: None,
                    kind: EncryptedKind::Qmc2 {
                        decoder: decoder.clone(),
                        content_type: "audio/flac",
                    },
                };
                let client = baka_plugin_host::http_client_builder()
                    .no_proxy()
                    .build()
                    .unwrap();
                let response = tokio::time::timeout(
                    Duration::from_secs(2),
                    serve_qmc2(
                        &client,
                        &session,
                        &decoder,
                        "audio/flac",
                        Some(format!("bytes={start}-")),
                        STREAM_IO_TIMEOUT,
                    ),
                )
                .await
                .expect("response must not wait for the full upstream body");
                assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
                assert_eq!(response.headers()[header::CONTENT_RANGE], expected_range);
                assert_eq!(response.headers()[header::CONTENT_LENGTH], "16384");
                assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
                let mut body = response.into_body().into_data_stream();
                let first = tokio::time::timeout(Duration::from_secs(2), body.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(&first[..], &expected[..17]);
                tail_ready.notify_one();
                let mut actual = first.to_vec();
                while let Some(chunk) = body.next().await {
                    actual.extend_from_slice(&chunk.unwrap());
                }
                assert_eq!(actual, expected);
                server.abort();
            }
        }
    }

    fn cenc_fixture() -> (Vec<u8>, Vec<u8>, [u8; 16]) {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../baka-crypto/tests/vectors.json")).unwrap();
        let fixture = &vectors["cenc"][0];
        let decode = |value: &serde_json::Value| hex::decode(value.as_str().unwrap()).unwrap();
        let mut encrypted = decode(&fixture["ftyp"]);
        encrypted.extend_from_slice(&decode(&fixture["moov"]));
        let mdat_offset = fixture["mdatPayloadOffset"].as_u64().unwrap() as usize;
        let padding = mdat_offset - 8 - encrypted.len();
        encrypted.extend_from_slice(&(padding as u32).to_be_bytes());
        encrypted.extend_from_slice(b"free");
        encrypted.resize(mdat_offset - 8, 0);
        let region = fixture["decryptRegions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|region| region["rel"] == 0 && region["len"] == fixture["mdatPayloadSize"])
            .unwrap();
        let cipher = decode(&region["cipher"]);
        encrypted.extend_from_slice(&((cipher.len() + 8) as u32).to_be_bytes());
        encrypted.extend_from_slice(b"mdat");
        encrypted.extend_from_slice(&cipher);
        let mut expected = decode(&fixture["header"]);
        expected.extend_from_slice(&decode(&region["out"]));
        let cek: [u8; 16] = decode(&fixture["cek"]).try_into().unwrap();
        (encrypted, expected, cek)
    }

    #[tokio::test]
    async fn cenc_full_and_range_responses_match_golden_plaintext() {
        let (encrypted, expected, cek) = cenc_fixture();
        assert_eq!(
            parse_byte_range(Some("bytes=-100"), expected.len() as u64),
            Some((expected.len() as u64 - 100, expected.len() as u64 - 1))
        );
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let upstream_requests = requests.clone();
        let (url, server) = upstream(Router::new().fallback(move || {
            let encrypted = encrypted.clone();
            upstream_requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move { encrypted }
        }))
        .await;
        let session = StreamSession {
            upstream_url: url,
            headers: HashMap::new(),
            proxy_url: None,
            kind: EncryptedKind::Cenc {
                cek,
                layout: Arc::default(),
            },
        };
        let client = baka_plugin_host::http_client_builder()
            .no_proxy()
            .build()
            .unwrap();
        for range in [
            None,
            Some("bytes=0-16"),
            Some("bytes=200-"),
            Some("bytes=-100"),
        ] {
            let response = serve_cenc(&client, &session, &cek, range.map(str::to_owned)).await;
            let (start, end) = parse_byte_range(range, expected.len() as u64)
                .map(|(start, end)| (start as usize, end as usize))
                .unwrap_or((0, expected.len() - 1));
            assert_eq!(
                response.status(),
                if range.is_some() {
                    StatusCode::PARTIAL_CONTENT
                } else {
                    StatusCode::OK
                }
            );
            assert_eq!(
                response.headers()[header::CONTENT_LENGTH],
                (end - start + 1).to_string()
            );
            if range.is_some() {
                assert_eq!(
                    response.headers()[header::CONTENT_RANGE],
                    format!("bytes {start}-{end}/{}", expected.len())
                );
            }
            let actual = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(&actual[..], &expected[start..=end]);
        }
        // One layout probe, three mdat reads; the header-only range uses the cached layout.
        assert_eq!(requests.load(std::sync::atomic::Ordering::Relaxed), 4);
        server.abort();
    }

    #[tokio::test]
    async fn cenc_header_probe_does_not_download_a_large_pending_mdat() {
        let (mut encrypted, expected, cek) = cenc_fixture();
        const TOTAL: u32 = 256 * 1024 * 1024;
        encrypted[4088..4092].copy_from_slice(&(TOTAL - 4088).to_be_bytes());
        let (url, server) = upstream(Router::new().fallback(move || {
            let encrypted = encrypted.clone();
            async move {
                let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(encrypted)])
                    .chain(futures_util::stream::pending());
                Response::builder()
                    .header(header::CONTENT_LENGTH, TOTAL)
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        }))
        .await;
        let session = StreamSession {
            upstream_url: url,
            headers: HashMap::new(),
            proxy_url: None,
            kind: EncryptedKind::Cenc {
                cek,
                layout: Arc::default(),
            },
        };
        let client = stream_http_client_builder().no_proxy().build().unwrap();
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            serve_cenc(&client, &session, &cek, Some("bytes=0-16".into())),
        )
        .await
        .expect("layout discovery must not buffer the complete encrypted file");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        let actual = axum::body::to_bytes(response.into_body(), 17)
            .await
            .unwrap();
        assert_eq!(&actual[..], &expected[..17]);
        server.abort();
    }

    #[tokio::test]
    async fn qmc2_does_not_hide_upstream_body_failure() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let upstream_gate = gate.clone();
        let (url, server) = upstream(Router::new().fallback(move || {
            let gate = upstream_gate.clone();
            async move {
                let stream = futures_util::stream::iter([Ok(vec![0u8; 17])]).chain(
                    futures_util::stream::once(async move {
                        gate.notified().await;
                        Err::<Vec<u8>, _>(std::io::Error::other("upstream disconnected"))
                    }),
                );
                Response::new(Body::from_stream(stream))
            }
        }))
        .await;
        let decoder = Arc::new(Qmc2Decoder::new(&[7; 256]));
        let session = StreamSession {
            upstream_url: url,
            headers: HashMap::new(),
            proxy_url: None,
            kind: EncryptedKind::Qmc2 {
                decoder: decoder.clone(),
                content_type: "audio/flac",
            },
        };
        let client = baka_plugin_host::http_client_builder()
            .no_proxy()
            .build()
            .unwrap();
        let response = serve_qmc2(
            &client,
            &session,
            &decoder,
            "audio/flac",
            None,
            STREAM_IO_TIMEOUT,
        )
        .await;
        let mut body = response.into_body().into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap().len(), 17);
        gate.notify_one();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), body.next())
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        server.abort();
    }

    #[tokio::test]
    async fn qmc2_allows_consumer_pause_but_times_out_an_active_stalled_read() {
        for stalled in [false, true] {
            let resume = Arc::new(tokio::sync::Notify::new());
            let upstream_resume = resume.clone();
            let (url, server) = upstream(Router::new().fallback(move || {
                let resume = upstream_resume.clone();
                async move {
                    let tail = futures_util::stream::once(async move {
                        if stalled {
                            futures_util::future::pending::<()>().await;
                        } else {
                            resume.notified().await;
                        }
                        Ok::<_, std::io::Error>(vec![9u8; 17])
                    });
                    let stream = futures_util::stream::iter([Ok(vec![7u8; 17])]).chain(tail);
                    Response::new(Body::from_stream(stream))
                }
            }))
            .await;
            let decoder = Arc::new(Qmc2Decoder::new(&[7; 256]));
            let session = StreamSession {
                upstream_url: url,
                headers: HashMap::new(),
                proxy_url: None,
                kind: EncryptedKind::Qmc2 {
                    decoder: decoder.clone(),
                    content_type: "audio/flac",
                },
            };
            let client = stream_http_client_builder().no_proxy().build().unwrap();
            let timeout = Duration::from_millis(500);
            let response =
                serve_qmc2(&client, &session, &decoder, "audio/flac", None, timeout).await;
            let mut body = response.into_body().into_data_stream();
            let mut actual = body.next().await.unwrap().unwrap().to_vec();
            if stalled {
                let error = tokio::time::timeout(Duration::from_secs(2), body.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err();
                assert!(error.to_string().contains("upstream read timed out"));
            } else {
                // Exceed the former whole-body deadline without requesting another read.
                tokio::time::sleep(Duration::from_millis(600)).await;
                resume.notify_one();
                while let Some(chunk) = body.next().await {
                    actual.extend_from_slice(&chunk.unwrap());
                }
                let mut expected = [vec![7u8; 17], vec![9u8; 17]].concat();
                decoder.decrypt(0, &mut expected);
                assert_eq!(actual, expected);
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn dropping_proxy_cancels_pending_request_and_releases_state() {
        let started = Arc::new(tokio::sync::Notify::new());
        let upstream_started = started.clone();
        let (url, server) = upstream(Router::new().fallback(move || {
            let started = upstream_started.clone();
            async move {
                started.notify_one();
                futures_util::future::pending::<()>().await;
                StatusCode::OK
            }
        }))
        .await;
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let url = proxy
            .register_cenc(
                url,
                "00000000000000000000000000000000",
                HashMap::new(),
                None,
            )
            .unwrap();
        let token = url.rsplit('/').next().unwrap().to_owned();
        let state = Arc::downgrade(&proxy.state);
        let request_state = proxy.state.clone();
        let request = tokio::spawn(handle_stream(
            State(request_state),
            Path(token),
            HeaderMap::new(),
        ));
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        drop(proxy);
        let response = tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        tokio::time::timeout(Duration::from_secs(2), async {
            while state.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn dropping_proxy_cancels_active_response_body() {
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let body = Body::from_stream(futures_util::stream::pending::<
            std::result::Result<Vec<u8>, std::io::Error>,
        >());
        let response = cancellable_response(Response::new(body), proxy.state.shutdown.subscribe());
        let mut body = response.into_body().into_data_stream();
        drop(proxy);
        let error = tokio::time::timeout(Duration::from_secs(2), body.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("stream proxy stopped"));
    }

    #[tokio::test]
    async fn dropping_proxy_reclaims_body_resources_without_a_consumer_poll() {
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let resource = Arc::new(());
        let retained = Arc::downgrade(&resource);
        let producer_blocked = Arc::new(tokio::sync::Notify::new());
        let observed = producer_blocked.clone();
        let stream = futures_util::stream::unfold((resource, 0), move |(resource, index)| {
            let observed = observed.clone();
            async move {
                if index == 2 {
                    observed.notify_one();
                }
                Some((
                    Ok::<_, std::io::Error>(vec![0u8; 17]),
                    (resource, index + 1),
                ))
            }
        });
        let response = cancellable_response(
            Response::new(Body::from_stream(stream)),
            proxy.state.shutdown.subscribe(),
        );
        // The two-slot producer queue fills while this response body remains unpolled.
        tokio::time::timeout(Duration::from_secs(2), producer_blocked.notified())
            .await
            .unwrap();
        drop(proxy);
        tokio::time::timeout(Duration::from_secs(2), async {
            while retained.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("shutdown must free upstream ownership even under full backpressure");
        drop(response);
    }

    #[tokio::test]
    async fn encrypted_proxy_starts_without_global_tls_provider() {
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        assert!(proxy.addr.ip().is_loopback());
        assert_ne!(proxy.addr.port(), 0);
    }

    #[tokio::test]
    async fn encrypted_session_proxy_builds_without_global_tls_provider() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let app = Router::new().fallback(|| async { StatusCode::IM_A_TEAPOT });
            axum::serve(listener, app).await.unwrap();
        });
        let proxy = EncryptedStreamProxy::start().await.unwrap();
        let stream_url = proxy
            .register_cenc(
                "http://media.invalid/track.m4a".into(),
                "00000000000000000000000000000000",
                HashMap::new(),
                Some(proxy_url),
            )
            .unwrap();
        let token = stream_url.rsplit('/').next().unwrap().to_owned();
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            handle_stream(State(proxy.state.clone()), Path(token), HeaderMap::new()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&body[..], b"upstream status 418 I'm a teapot");
        server.abort();
    }
}
