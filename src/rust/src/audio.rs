//! Decoder-only loopback transport. Chromium owns all audio device output.
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Method, Response, StatusCode},
    routing::get,
};
use baka_audio_decode::{
    decoders::{AudioDecoder, DecoderRuntimeConfig, open_decoder},
    source::AudioSource,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc as std_mpsc,
    },
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc, oneshot};

const HEADER_LEN: u64 = 68;
const STACK: usize = 16 * 1024 * 1024;
type Chunk = io::Result<Bytes>;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    url: String,
    #[serde(default)]
    headers: HashMap<String, String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    token: String,
}

pub struct AudioRuntime {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    slots: Arc<Semaphore>,
}

struct Session {
    cancelled: Arc<AtomicBool>,
    revision: AtomicU64,
    current_request: Mutex<Option<Arc<AtomicBool>>>,
    commands: std_mpsc::SyncSender<ReadRequest>,
    header: Vec<u8>,
    total: u64,
    token: String,
    server: Mutex<Option<tokio::task::AbortHandle>>,
}
impl Session {
    fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(cancelled) = self.current_request.lock().unwrap_or_else(|e| e.into_inner()).take() { cancelled.store(true, Ordering::Release); }
        if let Some(server) = self.server.lock().unwrap_or_else(|e| e.into_inner()).take() {
            server.abort();
        }
    }
}
struct ReadRequest {
    start: u64,
    end: u64,
    revision: u64,
    session: Arc<Session>,
    output: mpsc::Sender<Chunk>,
    cancelled: Arc<AtomicBool>,
}

struct OpenGuard(Option<Arc<AtomicBool>>);
impl Drop for OpenGuard {
    fn drop(&mut self) {
        if let Some(cancelled) = &self.0 {
            cancelled.store(true, Ordering::Release);
        }
    }
}

impl Drop for AudioRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Default for AudioRuntime {
    fn default() -> Self {
        Self::new()
    }
}
impl AudioRuntime {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            slots: Arc::new(Semaphore::new(4)),
        }
    }
    pub fn close(&self, params: Value) -> super::Result<Value> {
        let input: Identity = super::parse(params)?;
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&input.token)
        {
            session.stop();
        }
        Ok(json!({}))
    }
    pub fn stop(&self) {
        for session in std::mem::take(&mut *self.sessions.lock().unwrap_or_else(|e| e.into_inner()))
            .into_values()
        {
            session.stop();
        }
    }
    pub async fn dispatch(&self, method: &str, params: Value) -> super::Result<Value> {
        if method == "audio.transcode" {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Transcode {
                input: String,
                options: super::audio_transcode::TranscodeOptions,
            }
            let input: Transcode = super::parse(params)?;
            if input.options.mode != "auto" && input.options.mode != "off" {
                return Err(super::Error::invalid("Unsupported transcode mode"));
            }
            let permit = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| error("AUDIO_BUSY", "Audio worker limit reached"))?;
            let (send, receive) = oneshot::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let _guard = OpenGuard(Some(cancelled.clone()));
            std::thread::Builder::new()
                .name("audio-transcode".into())
                .stack_size(STACK)
                .spawn(move || {
                    let _permit = permit;
                    let result = super::audio_transcode::transcode_file(
                        std::path::Path::new(&input.input),
                        &input.options,
                        cancelled,
                    );
                    let _ = send.send(result);
                })
                .map_err(|_| error("AUDIO_WORKER", "Cannot start audio encoder"))?;
            return serde_json::to_value(
                receive
                    .await
                    .map_err(|_| error("AUDIO_WORKER", "Audio encoder stopped"))?,
            )
            .map_err(|_| error("AUDIO_ENCODER", "Invalid encoder result"));
        }

        if method == "audio.close" {
            return self.close(params);
        }
        let input: Input = super::parse(params)?;
        if input.url.len() > 32 * 1024 || input.headers.len() > 64 {
            return Err(super::Error::invalid(
                "Media source parameters exceed limits",
            ));
        }
        let permit = self.slots.clone().try_acquire_owned().map_err(|_| {
            error(
                "AUDIO_BUSY",
                "Close an existing audio session before opening another",
            )
        })?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut guard = OpenGuard(Some(cancelled.clone()));
        let (ready, initialized) = oneshot::channel();
        let (commands, receive) = std_mpsc::sync_channel::<ReadRequest>(4);
        let worker_cancelled = cancelled.clone();
        std::thread::Builder::new()
            .name("audio-decode".into())
            .stack_size(STACK)
            .spawn(move || {
                let _permit = permit;
                match prepare(input.clone(), worker_cancelled.clone()) {
                    Ok((mut decoder, info, header, total)) => {
                        let mut reusable = decoder.bind_range(worker_cancelled.clone()).then_some(decoder);
                        if ready.send(Ok((info, header, total))).is_err() {
                            return;
                        }
                        while !worker_cancelled.load(Ordering::Acquire) {
                            match receive.recv_timeout(Duration::from_millis(50)) {
                                Ok(request) => {
                                    // Admission publishes the new revision only after enqueue succeeds.
                                    drop(request.session.current_request.lock().unwrap_or_else(|e| e.into_inner()));
                                    if !active(&request) { continue; }
                                    if let Some(decoder) = reusable.as_mut() {
                                        decoder.bind_range(request.cancelled.clone());
                                        let _ = serve_pcm(decoder.as_mut(), request);
                                        continue;
                                    }
                                    // Reopening restores parser state after an interrupted seek.
                                    let opened = AudioSource::open(&input.url, &input.headers)
                                        .map_err(|failure| failure.to_string())
                                        .and_then(|source| open_decoder(source.with_cancellation(worker_cancelled.clone()).with_cancellation(request.cancelled.clone()), &input.url, &DecoderRuntimeConfig::default()).map_err(|failure| failure.to_string()));
                                    match opened {
                                        Ok(mut decoder) => { let _ = serve_pcm(decoder.as_mut(), request); }
                                        Err(failure) => { let _ = send(&request, Err(io::Error::other(failure))); }
                                    }
                                }
                                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                                Err(_) => break,
                            }
                        }
                    }
                    Err(failure) => {
                        let _ = ready.send(Err(failure));
                    }
                }
            })
            .map_err(|_| error("AUDIO_WORKER", "Cannot start audio decoder"))?;
        let (mut info, header, total) = initialized
            .await
            .map_err(|_| {
                error(
                    "AUDIO_WORKER",
                    "Audio decoder stopped during initialization",
                )
            })?
            .map_err(|message| error("AUDIO_DECODE", message))?;
        if method == "audio.probe" {
            return Ok(info);
        }
        if method != "audio.open" {
            return Err(super::Error::invalid("Unknown audio method"));
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| error("AUDIO_LISTENER", "Cannot open audio loopback listener"))?;
        let address = listener
            .local_addr()
            .map_err(|_| error("AUDIO_LISTENER", "Cannot inspect audio listener"))?;
        let mut token_bytes = [0; 32];
        getrandom::fill(&mut token_bytes)
            .map_err(|_| error("AUDIO_TOKEN", "Cannot generate audio session token"))?;
        let token = hex::encode(token_bytes);
        let session = Arc::new(Session {
            cancelled,
            revision: AtomicU64::new(0),
            current_request: Mutex::new(None),
            commands,
            header,
            total,
            token: token.clone(),
            server: Mutex::new(None),
        });
        let router = Router::new()
            .route("/audio/{token}", get(http_audio))
            .with_state(session.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        *session.server.lock().unwrap_or_else(|e| e.into_inner()) = Some(server.abort_handle());
        info["token"] = json!(token);
        info["url"] = json!(format!("http://{address}/audio/{token}"));
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token, session);
        guard.0 = None;
        Ok(info)
    }
}
fn error(code: &'static str, message: impl Into<String>) -> super::Error {
    super::Error::new(-32020, code, message)
}

fn prepare(
    input: Input,
    cancelled: Arc<AtomicBool>,
) -> Result<(Box<dyn AudioDecoder>, Value, Vec<u8>, u64), String> {
    let source = AudioSource::open(&input.url, &input.headers)
        .map_err(|e| e.to_string())?
        .with_cancellation(cancelled.clone());
    let mut decoder = open_decoder(source, &input.url, &DecoderRuntimeConfig::default())
        .map_err(|e| e.to_string())?;
    let rate = decoder.sample_rate();
    let channels = decoder.channels();
    if rate == 0 || channels == 0 || channels > 32 {
        return Err("Invalid decoded audio format".into());
    }
    // Raw transports carry no exact presentation length. Count decoded frames in
    // bounded memory, then replay from origin; this never stores a full track.
    let duration = decoder.duration_secs();
    let frames = if duration.is_finite() && duration > 0.0 {
        (duration * f64::from(rate)).round() as u64
    } else {
        let mut count = 0u64;
        let mut pcm = Vec::new();
        while decoder.next_frame(&mut pcm).map_err(|e| e.to_string())? {
            if cancelled.load(Ordering::Acquire) {
                return Err("Audio preparation cancelled".into());
            }
            if decoder.sample_rate() != rate || decoder.channels() != channels {
                return Err("Audio format changed during decoding".into());
            }
            count = count
                .checked_add((pcm.len() / channels) as u64)
                .ok_or("Audio duration overflow")?;
        }
        decoder.seek_secs(0.0).map_err(|e| e.to_string())?;
        count
    };
    let mask = decoder.channel_mask().unwrap_or(match channels {
        1 => 4,
        2 => 3,
        _ => 0,
    });
    let header = wav_header(rate, channels as u16, mask, frames)?;
    let total = HEADER_LEN + frames * channels as u64 * 4;
    let info = json!({"duration":frames as f64 / f64::from(rate), "sampleRate":rate, "channels":channels,
        "channelMask":mask, "codec":decoder.codec_name(), "seekable":true, "totalFrames":frames});
    Ok((decoder, info, header, total))
}

fn wav_header(rate: u32, channels: u16, mask: u32, frames: u64) -> Result<Vec<u8>, String> {
    let bytes = frames
        .checked_mul(u64::from(channels) * 4)
        .ok_or("PCM size overflow")?;
    let riff = u32::try_from(bytes + HEADER_LEN - 8)
        .map_err(|_| "Decoded WAV exceeds RIFF size limit; choose a shorter source")?;
    let mut out = Vec::with_capacity(HEADER_LEN as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&0xfffeu16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(
        &rate
            .checked_mul(u32::from(channels) * 4)
            .ok_or("PCM rate overflow")?
            .to_le_bytes(),
    );
    out.extend_from_slice(&(channels * 4).to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&22u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&mask.to_le_bytes());
    out.extend_from_slice(&[3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(bytes as u32).to_le_bytes());
    Ok(out)
}

fn range(header: Option<&str>, total: u64) -> Option<(u64, u64, bool)> {
    let Some(header) = header else {
        return Some((0, total - 1, false));
    };
    let pair = header.strip_prefix("bytes=")?;
    if pair.contains(',') {
        return None;
    }
    let (a, b) = pair.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let suffix = b.parse::<u64>().ok()?;
        if suffix == 0 {
            return None;
        }
        (total.saturating_sub(suffix), total - 1)
    } else {
        (
            a.parse().ok()?,
            if b.is_empty() {
                total - 1
            } else {
                b.parse::<u64>().ok()?.min(total - 1)
            },
        )
    };
    (start <= end && start < total).then_some((start, end, true))
}

async fn http_audio(
    State(session): State<Arc<Session>>,
    Path(token): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response<Body> {
    if token != session.token || session.cancelled.load(Ordering::Acquire) {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    }
    let raw_range = match headers.get("range") {
        Some(value) => match value.to_str() {
            Ok(value) => Some(value),
            Err(_) => Some("invalid"),
        },
        None => None,
    };
    let Some((start, end, partial)) = range(raw_range, session.total) else {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header("content-range", format!("bytes */{}", session.total))
            .body(Body::empty())
            .unwrap();
    };
    let mut builder = Response::builder()
        .status(if partial { 206 } else { 200 })
        .header("content-type", "audio/wav")
        .header("accept-ranges", "bytes")
        .header("content-length", end - start + 1)
        .header("cache-control", "no-store")
        .header("access-control-allow-origin", "*");
    if partial {
        builder = builder.header(
            "content-range",
            format!("bytes {start}-{end}/{}", session.total),
        );
    }
    if method == Method::HEAD {
        return builder.body(Body::empty()).unwrap();
    }
    if end < HEADER_LEN { return builder.body(Body::from(session.header[start as usize..=end as usize].to_vec())).unwrap(); }
    let mut current = session.current_request.lock().unwrap_or_else(|e| e.into_inner());
    let revision = session.revision.load(Ordering::Acquire).wrapping_add(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let (output, receive) = mpsc::channel(2);
    let request = ReadRequest {
        start,
        end,
        revision,
        session: session.clone(),
        output,
        cancelled: cancelled.clone(),
    };
    if session.commands.try_send(request).is_err() {
        return Response::builder().status(503).body(Body::empty()).unwrap();
    }
    session.revision.store(revision, Ordering::Release);
    if let Some(previous) = current.replace(cancelled.clone()) {
        previous.store(true, Ordering::Release);
    }
    drop(current);
    let stream = futures_util::stream::unfold((receive, cancelled), |(mut receive, cancelled)| async move {
        let chunk = receive.recv().await?;
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        Some((chunk, (receive, cancelled)))
    });
    builder.body(Body::from_stream(stream)).unwrap()
}

fn active(request: &ReadRequest) -> bool {
    !request.cancelled.load(Ordering::Acquire)
        && !request.session.cancelled.load(Ordering::Acquire)
        && request.session.revision.load(Ordering::Acquire) == request.revision
        && !request.output.is_closed()
}
fn send(request: &ReadRequest, mut chunk: Chunk) -> bool {
    loop {
        if !active(request) {
            return false;
        }
        match request.output.try_send(chunk) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
            Err(mpsc::error::TrySendError::Full(value)) => {
                chunk = value;
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}
fn serve_pcm(decoder: &mut dyn AudioDecoder, request: ReadRequest) -> io::Result<()> {
    let result = write_pcm(decoder, &request);
    if let Err(failure) = &result {
        let _ = send(&request, Err(io::Error::other(failure.to_string())));
    }
    result
}
fn write_pcm(decoder: &mut dyn AudioDecoder, request: &ReadRequest) -> io::Result<()> {
    if !active(request) {
        return Ok(());
    }
    let mut cursor = request.start;
    if cursor < HEADER_LEN {
        let end = (request.end + 1).min(HEADER_LEN);
        if !send(
            request,
            Ok(Bytes::copy_from_slice(
                &request.session.header[cursor as usize..end as usize],
            )),
        ) {
            return Ok(());
        }
        cursor = end;
    }
    if cursor > request.end {
        return Ok(());
    }
    let rate = decoder.sample_rate();
    let channels = decoder.channels();
    let block = channels as u64 * 4;
    let frame = (cursor - HEADER_LEN) / block;
    decoder
        .seek_secs(frame as f64 / f64::from(rate))
        .map_err(io::Error::other)?;
    let mut skip = ((cursor - HEADER_LEN) % block) as usize;
    let mut pcm = Vec::new();
    while cursor <= request.end && active(request) {
        if !decoder.next_frame(&mut pcm).map_err(io::Error::other)? {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Decoded audio ended before advertised duration",
            ));
        }
        if decoder.sample_rate() != rate || decoder.channels() != channels {
            return Err(io::Error::other("Audio format changed during playback"));
        }
        let mut bytes = Vec::with_capacity(pcm.len() * 4);
        for value in &pcm {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        if skip >= bytes.len() {
            skip -= bytes.len();
            continue;
        }
        let count = (request.end - cursor + 1).min((bytes.len() - skip) as u64) as usize;
        if !send(
            request,
            Ok(Bytes::copy_from_slice(&bytes[skip..skip + count])),
        ) {
            return Ok(());
        }
        cursor += count as u64;
        skip = 0;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path as FsPath, PathBuf};

    fn fixture(name: &str) -> PathBuf {
        FsPath::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/baka-audio-decode/src/decoders/fixtures")
            .join(name)
    }
    fn client() -> reqwest::Client {
        baka_plugin_host::http_client_builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap()
    }
    async fn open(runtime: &AudioRuntime, name: &str) -> Value {
        runtime
            .dispatch("audio.open", json!({"url":fixture(name)}))
            .await
            .unwrap()
    }
    #[tokio::test]
    async fn only_admitted_ranges_retire_queued_pcm() {
        let (commands, queue) = std_mpsc::sync_channel(1);
        let session = Arc::new(Session {
            cancelled: Arc::new(AtomicBool::new(false)),
            revision: AtomicU64::new(0),
            current_request: Mutex::new(None),
            commands,
            header: vec![0; HEADER_LEN as usize],
            total: 1024,
            token: "fixture".into(),
            server: Mutex::new(None),
        });
        let open = || http_audio(State(session.clone()), Path(session.token.clone()), Method::GET, HeaderMap::new());
        let first = open().await;
        assert_eq!(open().await.status(), 503);
        let request = queue.try_recv().unwrap();
        assert!(active(&request));
        assert!(send(&request, Ok(Bytes::from_static(b"stale"))));
        let second = open().await;
        assert!(!active(&request));
        drop(request);
        assert!(axum::body::to_bytes(first.into_body(), 1024).await.unwrap().is_empty());
        assert!(active(&queue.try_recv().unwrap()));
        drop(second);
    }

    #[tokio::test]
    async fn wav_http_header_ranges_and_sample_exact_seek() {
        let runtime = AudioRuntime::new();
        let client = client();
        for name in [
            "tone.flac",
            "tone.mp3",
            "tone-aac.m4a",
            "tone-alac.m4a",
            "tone.opus",
            "ac4-six-frames.ac4",
        ] {
            let reference_path = fixture(name);
            let reference = std::thread::Builder::new()
                .stack_size(STACK)
                .spawn(move || {
                    let source =
                        AudioSource::open(reference_path.to_str().unwrap(), &HashMap::new())
                            .unwrap();
                    let mut decoder = open_decoder(
                        source,
                        reference_path.to_str().unwrap(),
                        &Default::default(),
                    )
                    .unwrap();
                    let mut pcm = Vec::new();
                    let mut bytes = Vec::new();
                    while decoder.next_frame(&mut pcm).unwrap() {
                        for sample in &pcm {
                            bytes.extend_from_slice(&sample.to_le_bytes());
                        }
                    }
                    bytes
                })
                .unwrap()
                .join()
                .unwrap();
            let info = open(&runtime, name).await;
            let url = info["url"].as_str().unwrap();
            let head = client.head(url).send().await.unwrap();
            assert_eq!(head.status(), 200);
            let length = head.headers()["content-length"]
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            assert_eq!(
                length,
                68 + info["totalFrames"].as_u64().unwrap() as usize
                    * info["channels"].as_u64().unwrap() as usize
                    * 4
            );
            let full = client.get(url).send().await.unwrap().bytes().await.unwrap();
            assert_eq!(full.len(), length, "{name}");
            assert_eq!(
                full.len() - 68,
                reference.len(),
                "{name} decoded reference length"
            );
            assert!(full[68..] == reference[..], "{name} full PCM");
            assert_eq!(&full[..4], b"RIFF");
            assert_eq!(&full[60..64], b"data");
            assert_eq!(
                u32::from_le_bytes(full[64..68].try_into().unwrap()) as usize,
                full.len() - 68
            );
            for (start, end) in [
                (0, 7),
                (61, 80),
                (
                    68 + 701 * info["channels"].as_u64().unwrap() as usize * 4 + 1,
                    length.min(68 + 701 * info["channels"].as_u64().unwrap() as usize * 4 + 128)
                        - 1,
                ),
            ] {
                let response = client
                    .get(url)
                    .header("range", format!("bytes={start}-{end}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 206);
                let bytes = response.bytes().await.unwrap();
                assert_eq!(bytes.as_ref(), &full[start..=end], "{name} range {start}");
            }
            let tail = client
                .get(url)
                .header("range", "bytes=-13")
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert_eq!(tail.as_ref(), &full[length - 13..]);
            let invalid = client
                .get(url)
                .header("range", format!("bytes={length}-"))
                .send()
                .await
                .unwrap();
            assert_eq!(invalid.status(), 416);
            runtime
                .dispatch("audio.close", json!({"token":info["token"]}))
                .await
                .unwrap();
        }
        runtime.stop();
    }
    #[tokio::test]
    async fn sessions_are_bounded_revocable_and_malformed_media_fails() {
        let runtime = AudioRuntime::new();
        let mut sessions = Vec::new();
        for _ in 0..4 {
            sessions.push(open(&runtime, "tone.flac").await);
        }
        assert!(
            runtime
                .dispatch("audio.open", json!({"url":fixture("tone.flac")}))
                .await
                .is_err()
        );
        let url = sessions[0]["url"].as_str().unwrap().to_owned();
        runtime
            .dispatch("audio.close", json!({"token":sessions[0]["token"]}))
            .await
            .unwrap();
        assert!(client().get(url).send().await.is_err());
        runtime.stop();
        for _ in 0..100 {
            if runtime.slots.available_permits() == 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(runtime.slots.available_permits(), 4);
        let directory =
            std::env::temp_dir().join(format!("baka-malformed-{}", getrandom::u64().unwrap()));
        std::fs::write(&directory, b"not a media stream").unwrap();
        assert!(
            runtime
                .dispatch("audio.open", json!({"url":directory}))
                .await
                .is_err()
        );
        std::fs::remove_file(directory).unwrap();
    }
    #[tokio::test]
    async fn closing_a_backpressured_stream_releases_its_worker() {
        use std::io::Write;
        let path=std::env::temp_dir().join(format!("baka-stream-cancel-{}.wav",getrandom::u64().unwrap()));
        let mut file=std::fs::File::create(&path).unwrap();
        file.write_all(&wav_header(48000,2,3,2_097_152).unwrap()).unwrap();
        let chunk=[0u8;8192];for _ in 0..2048 {file.write_all(&chunk).unwrap();}drop(file);
        let runtime=AudioRuntime::new();
        let info=runtime.dispatch("audio.open",json!({"url":path})).await.unwrap();
        let response=client().get(info["url"].as_str().unwrap()).send().await.unwrap();
        assert_eq!(response.status(),200);
        tokio::time::sleep(Duration::from_millis(100)).await;
        runtime.close(json!({"token":info["token"]})).unwrap();
        for _ in 0..100 {if runtime.slots.available_permits()==4 {break;}tokio::time::sleep(Duration::from_millis(10)).await;}
        assert_eq!(runtime.slots.available_permits(),4);
        drop(response);std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn range_parser_and_riff_overflow_are_explicit() {
        assert_eq!(range(Some("bytes=3-"), 8), Some((3, 7, true)));
        assert_eq!(range(Some("bytes=-90"), 8), Some((0, 7, true)));
        for value in ["bytes=2-1", "bytes=-0", "bytes=1-2,3-4", "bytes=9-", "wat"] {
            assert!(range(Some(value), 8).is_none());
        }
        assert!(wav_header(192000, 32, 0, u32::MAX as u64).is_err());
    }
}
