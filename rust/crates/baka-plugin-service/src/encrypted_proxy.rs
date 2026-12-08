//! Loopback HTTP proxy for on-the-fly QMC2 (`ekey`) and CENC (`cek`) decryption
//! using pure-Rust `baka-crypto`, replacing legacy Node `qmc2.node` / `ence.node`.

use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::get,
};
use baka_crypto::{CencDecoder, Qmc2Decoder, decrypt_ekey};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;

const MAX_SESSIONS: usize = 32;
const MAX_CENC_PREFETCH_BYTES: usize = 128 * 1024 * 1024;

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
    },
}

struct ProxyState {
    client: reqwest::Client,
    sessions: Mutex<HashMap<String, StreamSession>>,
    order: Mutex<Vec<String>>,
}

pub struct EncryptedStreamProxy {
    addr: SocketAddr,
    state: Arc<ProxyState>,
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
        total_len.saturating_sub(suffix)
    } else {
        start_s.parse().ok()?
    };
    let end = if end_s.is_empty() {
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
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| format!("failed to build http client: {e}"))?;
        let state = Arc::new(ProxyState {
            client,
            sessions: Mutex::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
        });

        let app = Router::new()
            .route("/stream/{token}", get(handle_stream))
            .with_state(state.clone());

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Ok(Self { addr, state })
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
            kind: EncryptedKind::Cenc { cek },
        };
        self.insert_session(token.clone(), session);
        Ok(format!("http://{}/stream/{}", self.addr, token))
    }

    fn insert_session(&self, token: String, session: StreamSession) {
        let mut sessions = self.state.sessions.lock().unwrap_or_else(|p| p.into_inner());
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
            .and_then(|p| reqwest::Client::builder().proxy(p).timeout(Duration::from_secs(60)).build())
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
        } => serve_qmc2(client, &session, decoder, content_type, range_hdr).await,
        EncryptedKind::Cenc { cek } => {
            serve_cenc(client, &session, cek, range_hdr).await
        }
    }
}

async fn serve_qmc2(
    client: &reqwest::Client,
    session: &StreamSession,
    decoder: &Qmc2Decoder,
    content_type: &'static str,
    range_hdr: Option<String>,
) -> Response {
    let mut req = client.get(&session.upstream_url);
    for (k, v) in &session.headers {
        req = req.header(k, v);
    }
    if let Some(range) = &range_hdr {
        req = req.header(header::RANGE, range);
    }
    let upstream = match req.send().await {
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

    let mut bytes = match upstream.bytes().await {
        Ok(b) => b.to_vec(),
        Err(err) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("upstream body error: {err}")))
                .unwrap();
        }
    };

    decoder.decrypt(start_offset, &mut bytes);

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, bytes.len().to_string());
    if let Some(cr) = content_range {
        if let Ok(hv) = HeaderValue::from_str(&cr) {
            builder = builder.header(header::CONTENT_RANGE, hv);
        }
    }
    builder.body(Body::from(bytes)).unwrap()
}

fn find_mp4_boxes(data: &[u8]) -> Option<(&[u8], &[u8], u64, u64)> {
    let mut pos = 0usize;
    let mut ftyp = None;
    let mut moov = None;
    let mut mdat = None;
    while pos + 8 <= data.len() {
        let size32 = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let kind = &data[pos + 4..pos + 8];
        let (box_size, header_len) = if size32 == 1 {
            if pos + 16 > data.len() {
                break;
            }
            let size64 = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().ok()?) as usize;
            (size64, 16usize)
        } else if size32 == 0 {
            (data.len() - pos, 8usize)
        } else {
            (size32 as usize, 8usize)
        };
        if box_size < header_len || pos + box_size > data.len() {
            break;
        }
        match kind {
            b"ftyp" => ftyp = Some(&data[pos..pos + box_size]),
            b"moov" => moov = Some(&data[pos..pos + box_size]),
            b"mdat" => mdat = Some(((pos + header_len) as u64, (box_size - header_len) as u64)),
            _ => {}
        }
        pos += box_size;
    }
    let (mdat_off, mdat_len) = mdat?;
    Some((ftyp?, moov?, mdat_off, mdat_len))
}

async fn serve_cenc(
    client: &reqwest::Client,
    session: &StreamSession,
    cek: &[u8; 16],
    range_hdr: Option<String>,
) -> Response {
    let mut req = client.get(&session.upstream_url);
    for (k, v) in &session.headers {
        req = req.header(k, v);
    }
    let upstream = match req.send().await {
        Ok(resp) if resp.status().is_success() => resp,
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
    let raw = match upstream.bytes().await {
        Ok(b) if b.len() <= MAX_CENC_PREFETCH_BYTES => b,
        Ok(_) => {
            return Response::builder()
                .status(StatusCode::PAYLOAD_TOO_LARGE)
                .body(Body::from("CENC media exceeds size limit"))
                .unwrap();
        }
        Err(err) => {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("upstream body error: {err}")))
                .unwrap();
        }
    };

    let Some((ftyp, moov, mdat_off, mdat_len)) = find_mp4_boxes(&raw) else {
        return Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from("invalid MP4 structure for CENC"))
            .unwrap();
    };
    let decoder = CencDecoder::new(ftyp, moov, cek, mdat_off, mdat_len);
    if !decoder.ok() {
        return Response::builder()
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::from(format!("CENC rewrite failed: {}", decoder.error())))
            .unwrap();
    }

    let mut plain = Vec::with_capacity(decoder.output_total_size() as usize);
    plain.extend_from_slice(decoder.header());
    let mut mdat_payload = raw[mdat_off as usize..(mdat_off + mdat_len) as usize].to_vec();
    decoder.decrypt(0, &mut mdat_payload);
    plain.extend_from_slice(&mdat_payload);

    let total = plain.len() as u64;
    if let Some((start, end)) = parse_byte_range(range_hdr.as_deref(), total) {
        let slice = plain[start as usize..=end as usize].to_vec();
        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, "audio/mp4")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, slice.len().to_string())
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
            .body(Body::from(slice))
            .unwrap();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "audio/mp4")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total.to_string())
        .body(Body::from(plain))
        .unwrap()
}
