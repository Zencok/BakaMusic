//! Unified local-file & HTTP/HTTPS Range seekable media source for pure-Rust decoders.

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufReader, Cursor, Read, Seek, SeekFrom},
    path::PathBuf,
    time::Duration,
};
use symphonia::core::io::MediaSource;
use url::Url;

const RANGE_CHUNK_SIZE: u64 = 512 * 1024; // 512 KiB progressive read-ahead window

// An explicit provider remains deterministic when unrelated crates enable
// another provider. Root and DNS-name verification use rustls defaults.
fn tls_config(roots: rustls::RootCertStore) -> io::Result<rustls::ClientConfig> {
    rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| io::Error::other("TLS configuration failed"))
    .map(|builder| builder.with_root_certificates(roots).with_no_client_auth())
}

pub enum AudioSource {
    Guarded {
        inner: Box<AudioSource>,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        request: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    },
    File {
        reader: BufReader<File>,
        len: u64,
        modified: Option<std::time::SystemTime>,
    },
    Memory(Cursor<Vec<u8>>),
    HttpRange(HttpRangeReader),
}

impl AudioSource {
    /// A retained HTTP reader must verify the same strong validator on every refill.
    pub(crate) fn supports_range_reuse(&self) -> bool {
        match self {
            Self::Guarded { inner, .. } => inner.supports_range_reuse(),
            Self::File { modified, .. } => modified.is_some(),
            Self::Memory(_) => true,
            Self::HttpRange(reader) => reader.etag.as_deref().is_some_and(|etag| {
                etag.strip_prefix('"')
                    .and_then(|value| value.strip_suffix('"'))
                    .is_some_and(|value| {
                        value
                            .bytes()
                            .all(|b| b == b'!' || (b'#'..=b'~').contains(&b))
                    })
            }),
        }
    }

    pub(crate) fn validate_revision(&self) -> io::Result<()> {
        let valid = match self {
            Self::Guarded { inner, .. } => return inner.validate_revision(),
            Self::File {
                reader,
                len,
                modified,
            } => {
                let current = reader.get_ref().metadata()?;
                current.len() == *len && current.modified().ok() == *modified
            }
            Self::HttpRange(reader) => !reader.changed,
            Self::Memory(_) => true,
        };
        if valid {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "media source changed during playback",
            ))
        }
    }

    pub fn with_cancellation(
        self,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self::Guarded {
            inner: Box::new(self),
            cancelled,
            request: None,
        }
    }

    /// Only the per-range token may be replaced. Session revocation is permanent.
    pub(crate) fn bind_request(
        &mut self,
        token: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> bool {
        if !self.supports_range_reuse() {
            return false;
        }
        if !matches!(self, Self::Guarded { .. }) {
            let source = std::mem::replace(self, Self::Memory(Cursor::default()));
            *self = source.with_cancellation(Default::default());
        }
        if let Self::Guarded { request, .. } = self {
            *request = Some(token);
        }
        true
    }

    pub(crate) fn check_cancelled(&self) -> io::Result<()> {
        use std::sync::atomic::Ordering::Acquire;
        if let Self::Guarded {
            cancelled,
            request,
            inner,
        } = self
        {
            if cancelled.load(Acquire) || request.as_ref().is_some_and(|r| r.load(Acquire)) {
                return Err(io::Error::other("audio session cancelled"));
            }
            return inner.check_cancelled();
        }
        Ok(())
    }

    /// Open a local path, `file://` URL, or `http(s)://` URL (with optional custom headers).
    pub fn open(url_or_path: &str, headers: &HashMap<String, String>) -> io::Result<Self> {
        let trimmed = url_or_path.trim();
        if trimmed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty media source URL",
            ));
        }

        if let Ok(parsed) = Url::parse(trimmed) {
            match parsed.scheme() {
                "file" => {
                    let path = parsed.to_file_path().map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid file:// URL")
                    })?;
                    return Self::open_local(path);
                }
                "http" | "https" => {
                    return Self::open_http(trimmed, headers);
                }
                value if value.len() == 1 && trimmed.as_bytes().get(1) == Some(&b':') => {}
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unsupported media URL scheme",
                    ));
                }
            }
        }

        Self::open_local(PathBuf::from(trimmed))
    }

    fn open_local(path: PathBuf) -> io::Result<Self> {
        let file = File::open(&path)?;
        let metadata = file.metadata()?;
        Ok(Self::File {
            reader: BufReader::with_capacity(256 * 1024, file),
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }

    fn open_http(url: &str, headers: &HashMap<String, String>) -> io::Result<Self> {
        let mut hmap = HeaderMap::new();
        for (k, v) in headers {
            let name = HeaderName::from_bytes(k.as_bytes()).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid media HTTP header name",
                )
            })?;
            let value = HeaderValue::from_str(v).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid media HTTP header value",
                )
            })?;
            if matches!(
                name.as_str(),
                "range" | "if-range" | "accept-encoding" | "host" | "connection" | "content-length"
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "reserved media HTTP header",
                ));
            }
            hmap.insert(name, value);
        }

        // Loopback local proxies (127.0.0.1 / localhost) must bypass system HTTP proxy.
        let is_loopback = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h == "127.0.0.1" || h == "localhost"))
            .unwrap_or(false);

        let tls = tls_config(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))?;
        let mut builder = reqwest::blocking::Client::builder()
            .use_preconfigured_tls(tls)
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(5))
            .default_headers(hmap)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd();
        if is_loopback {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| io::Error::other(format!("HTTP client build failed: {e}")))?;

        // Probe first 512 KiB with Range request.
        let range_val = format!("bytes=0-{}", RANGE_CHUNK_SIZE - 1);
        let resp = client
            .get(url)
            .header("accept-encoding", "identity")
            .header(RANGE, range_val)
            .send()
            .map_err(|e| io::Error::other(format!("HTTP request failed: {}", e.without_url())))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(io::Error::other(format!("HTTP status {status}")));
        }

        if status == reqwest::StatusCode::PARTIAL_CONTENT {
            let (start, end, total) = response_range(&resp)?;
            if start != 0 || end >= RANGE_CHUNK_SIZE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid initial HTTP range",
                ));
            }
            let etag = resp
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.starts_with("W/"))
                .map(str::to_owned);
            let first_chunk = read_range_body(resp, end - start + 1)?;
            if first_chunk.len() as u64 == total {
                return Ok(Self::Memory(Cursor::new(first_chunk)));
            }
            return Ok(Self::HttpRange(HttpRangeReader {
                client,
                url: url.to_owned(),
                etag,
                changed: false,
                total_len: total,
                pos: 0,
                cache_start: 0,
                cache: first_chunk,
            }));
        }

        if status != reqwest::StatusCode::OK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected HTTP 200 or 206",
            ));
        }

        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The media server must support HTTP byte ranges; download this source before decoding",
        ))
    }

    pub fn byte_len(&self) -> u64 {
        match self {
            Self::Guarded { inner, .. } => inner.byte_len(),
            Self::File { len, .. } => *len,
            Self::Memory(c) => c.get_ref().len() as u64,
            Self::HttpRange(r) => r.total_len,
        }
    }

    /// Read the first `max_bytes` from offset 0 and restore cursor to 0.
    pub fn peek_head(&mut self, max_bytes: usize) -> io::Result<Vec<u8>> {
        let saved = self.stream_position()?;
        self.seek(SeekFrom::Start(0))?;
        let mut out = vec![0u8; max_bytes.min(self.byte_len() as usize)];
        let mut filled = 0usize;
        while filled < out.len() {
            let n = self.read(&mut out[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        out.truncate(filled);
        self.seek(SeekFrom::Start(saved))?;
        Ok(out)
    }
}

impl Read for AudioSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check_cancelled()?;
        match self {
            Self::Guarded { inner, .. } => inner.read(buf),
            Self::File { reader, .. } => reader.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
            Self::HttpRange(http) => http.read(buf),
        }
    }
}

impl Seek for AudioSource {
    fn stream_position(&mut self) -> io::Result<u64> {
        self.check_cancelled()?;
        match self {
            Self::Guarded { inner, .. } => inner.stream_position(),
            Self::File { reader, .. } => reader.stream_position(),
            Self::Memory(cursor) => cursor.stream_position(),
            Self::HttpRange(http) => http.stream_position(),
        }
    }

    // Keep the local read-ahead buffer when skipping compressed payloads.
    fn seek_relative(&mut self, offset: i64) -> io::Result<()> {
        self.check_cancelled()?;
        match self {
            Self::Guarded { inner, .. } => inner.seek_relative(offset),
            Self::File { reader, .. } => reader.seek_relative(offset),
            Self::Memory(cursor) => cursor.seek_relative(offset),
            Self::HttpRange(http) => http.seek_relative(offset),
        }
    }

    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.check_cancelled()?;
        match self {
            Self::Guarded { inner, .. } => inner.seek(pos),
            Self::File { reader, .. } => reader.seek(pos),
            Self::Memory(cursor) => cursor.seek(pos),
            Self::HttpRange(http) => http.seek(pos),
        }
    }
}

impl MediaSource for AudioSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(AudioSource::byte_len(self))
    }
}

pub struct HttpRangeReader {
    client: reqwest::blocking::Client,
    url: String,
    etag: Option<String>,
    changed: bool,
    total_len: u64,
    pos: u64,
    cache_start: u64,
    cache: Vec<u8>,
}

impl HttpRangeReader {
    fn refill(&mut self) -> io::Result<()> {
        if self.pos >= self.total_len {
            self.cache.clear();
            self.cache_start = self.pos;
            return Ok(());
        }
        let end = (self.pos + RANGE_CHUNK_SIZE - 1).min(self.total_len - 1);
        let range = format!("bytes={}-{end}", self.pos);
        let mut request = self
            .client
            .get(&self.url)
            .header("accept-encoding", "identity")
            .header(RANGE, range);
        if let Some(etag) = &self.etag {
            request = request.header("if-range", etag);
        }
        let resp = request.send().map_err(|e| {
            io::Error::other(format!("HTTP Range fetch failed: {}", e.without_url()))
        })?;
        if self.etag.as_deref().is_some_and(|etag| {
            resp.headers().get("etag").and_then(|v| v.to_str().ok()) != Some(etag)
        }) {
            self.changed = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "media source changed during playback",
            ));
        }
        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "server stopped honoring HTTP Range",
            ));
        }
        let (start, actual_end, total) = response_range(&resp)?;
        if start != self.pos || actual_end > end || total != self.total_len {
            self.changed = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP Content-Range does not match request",
            ));
        }
        let bytes = read_range_body(resp, actual_end - start + 1)?;
        self.cache_start = self.pos;
        self.cache = bytes;
        Ok(())
    }
}

impl Read for HttpRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total_len {
            return Ok(0);
        }
        let cache_end = self.cache_start + self.cache.len() as u64;
        if self.pos < self.cache_start || self.pos >= cache_end {
            self.refill()?;
        }
        let cache_end = self.cache_start + self.cache.len() as u64;
        if self.pos >= cache_end {
            return Ok(0);
        }
        let offset = (self.pos - self.cache_start) as usize;
        let avail = self.cache.len() - offset;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self.cache[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpRangeReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(p) => i128::from(p),
            SeekFrom::End(off) => i128::from(self.total_len) + i128::from(off),
            SeekFrom::Current(off) => i128::from(self.pos) + i128::from(off),
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek position",
            ));
        }
        self.pos = u64::try_from(next)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?;
        Ok(self.pos)
    }
}

fn parse_content_range(header: &str) -> Option<(u64, u64, u64)> {
    let range = header.strip_prefix("bytes ")?;
    let (range, total) = range.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (start <= end && end < total).then_some((start, end, total))
}

fn response_range(response: &reqwest::blocking::Response) -> io::Result<(u64, u64, u64)> {
    if response
        .headers()
        .get("content-encoding")
        .is_some_and(|v| v != "identity")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "encoded HTTP range response",
        ));
    }
    response
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "missing or invalid Content-Range",
            )
        })
}

fn read_range_body(response: reqwest::blocking::Response, expected: u64) -> io::Result<Vec<u8>> {
    if expected > RANGE_CHUNK_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTP range exceeds window",
        ));
    }
    let mut bytes = Vec::with_capacity(expected as usize);
    response.take(expected + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != expected {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "HTTP range body length mismatch",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    fn server(responses: Vec<String>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/audio", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            use std::io::Write;
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    request.extend_from_slice(&byte);
                    assert!(request.len() < 16 * 1024);
                }
                socket.write_all(response.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                let _ = socket.shutdown(std::net::Shutdown::Write);
                // Keep the request timeout. macOS can reject setsockopt after shutdown.
                // Let the client consume the response and close first. Dropping a
                // Windows socket with an in-flight response can reset the reader.
                let mut trailing = [0; 256];
                while matches!(socket.read(&mut trailing), Ok(n) if n > 0) {}
            }
        });
        (url, handle)
    }
    fn partial(start: u64, end: u64, total: u64, body: &str) -> String {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }
    #[test]
    fn ranges_seek_read_and_eof_follow_file_semantics() {
        let (url, server) = server(vec![partial(0, 2, 6, "abc"), partial(4, 5, 6, "ef")]);
        let mut source = AudioSource::open(&url, &HashMap::new()).unwrap();
        assert!(!source.supports_range_reuse());
        assert_eq!(source.peek_head(3).unwrap(), b"abc");
        assert_eq!(source.seek(SeekFrom::Start(4)).unwrap(), 4);
        let mut data = Vec::new();
        source.read_to_end(&mut data).unwrap();
        assert_eq!(data, b"ef");
        assert_eq!(source.seek(SeekFrom::Start(99)).unwrap(), 99);
        assert_eq!(source.read(&mut [0; 1]).unwrap(), 0);
        assert!(source.seek(SeekFrom::End(-7)).is_err());
        server.join().unwrap();
    }
    #[test]
    fn retained_file_rejects_stale_length_and_timestamp() {
        let mut source =
            AudioSource::open_local(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
                .unwrap();
        source.validate_revision().unwrap();
        if let AudioSource::File { len, .. } = &mut source {
            *len += 1;
        }
        assert!(source.validate_revision().is_err());
        if let AudioSource::File { len, modified, .. } = &mut source {
            *len -= 1;
            *modified = Some(std::time::UNIX_EPOCH);
        }
        assert!(source.validate_revision().is_err());
    }

    #[test]
    fn reusable_ranges_reject_changed_representations() {
        let (url, server) = server(vec![
            partial(0, 2, 6, "abc").replace("Connection:", "ETag: \"a\"\r\nConnection:"),
            partial(3, 5, 6, "def").replace("Connection:", "ETag: \"b\"\r\nConnection:"),
        ]);
        let mut source = AudioSource::open(&url, &HashMap::new()).unwrap();
        assert!(source.supports_range_reuse());
        source.validate_revision().unwrap();
        source.seek(SeekFrom::Start(3)).unwrap();
        assert_eq!(
            source.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(source.validate_revision().is_err());
        server.join().unwrap();
    }

    #[test]
    fn rejects_mismatched_range_and_ignored_refill() {
        for response in [
            partial(0, 2, 6, "xyz"),
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef".into(),
        ] {
            let (url, server) = server(vec![partial(0, 2, 6, "abc"), response]);
            let mut source = AudioSource::open(&url, &HashMap::new()).unwrap();
            source.seek(SeekFrom::Start(4)).unwrap();
            assert!(source.read(&mut [0; 1]).is_err());
            server.join().unwrap();
        }
        for header in ["bytes 1-0/4", "bytes 0-4/4", "items 0-1/4", "bytes 0-1/*"] {
            assert!(parse_content_range(header).is_none());
        }
    }
    #[test]
    fn rejects_partial_response_with_wrong_start_or_short_body() {
        for response in [partial(1, 3, 6, "bcd"), partial(0, 3, 6, "abc")] {
            let (url, server) = server(vec![response]);
            assert!(AudioSource::open(&url, &HashMap::new()).is_err());
            server.join().unwrap();
        }
    }
    #[test]
    fn invalid_headers_fail_and_network_errors_do_not_expose_signed_urls() {
        for headers in [
            HashMap::from([("bad\nname".into(), "value".into())]),
            HashMap::from([("authorization".into(), "bad\r\nvalue".into())]),
        ] {
            let error = AudioSource::open("http://127.0.0.1:1/audio", &headers)
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        let (url, server) = server(vec![
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        ]);
        let error = AudioSource::open(&format!("{url}?token=private-token"), &HashMap::new())
            .err()
            .unwrap();
        assert!(!error.to_string().contains("private-token"));
        assert!(!error.to_string().contains(&url));
        server.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let error = AudioSource::open(
            &format!("http://{address}/audio?token=private-token"),
            &HashMap::new(),
        )
        .err()
        .unwrap();
        assert!(!error.to_string().contains("private-token"));
    }
    #[test]
    fn ignored_ranges_are_rejected_without_consuming_the_body() {
        let (url, server) = server(vec![
            "HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\nConnection: close\r\n\r\n".into(),
        ]);
        let start = std::time::Instant::now();
        assert_eq!(
            AudioSource::open(&url, &HashMap::new())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }
    #[test]
    fn guarded_source_checks_revocation_before_reads_and_seeks() {
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut source =
            AudioSource::Memory(Cursor::new(vec![1, 2, 3])).with_cancellation(cancelled.clone());
        assert_eq!(source.read(&mut [0]).unwrap(), 1);
        assert!(
            source.bind_request(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                true
            )))
        );
        assert!(source.read(&mut [0]).is_err());
        assert!(source.bind_request(Default::default()));
        assert_eq!(source.read(&mut [0]).unwrap(), 1);
        cancelled.store(true, std::sync::atomic::Ordering::Release);
        assert!(source.bind_request(Default::default()));
        assert!(source.read(&mut [0]).is_err());
        assert!(source.seek(SeekFrom::Start(0)).is_err());
        assert!(source.seek_relative(1).is_err());
        assert!(source.stream_position().is_err());
    }

    #[test]
    fn redirects_strip_credentials_and_keep_input_headers_at_origin() {
        use std::io::Write;
        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_url = format!("http://{}/audio", origin.local_addr().unwrap());
        let target_url = format!("http://{}/audio", target.local_addr().unwrap());
        let receive_headers = |socket: &mut std::net::TcpStream| {
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
                assert!(bytes.len() < 8192);
            }
            String::from_utf8(bytes).unwrap().to_ascii_lowercase()
        };
        let task = thread::spawn(move || {
            let (mut socket, _) = origin.accept().unwrap();
            let headers = receive_headers(&mut socket);
            assert!(headers.contains("authorization: private-authorization"));
            assert!(headers.contains("cookie: private-cookie"));
            assert!(headers.contains("referer: https://example.test/"));
            socket.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {target_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
            let (mut redirected, _) = target.accept().unwrap();
            let headers = receive_headers(&mut redirected);
            assert!(!headers.contains("authorization:"));
            assert!(!headers.contains("cookie:"));
            redirected
                .write_all(partial(0, 2, 3, "abc").as_bytes())
                .unwrap();
            thread::sleep(Duration::from_millis(100));
        });
        let mut source = AudioSource::open(
            &origin_url,
            &HashMap::from([
                ("Authorization".into(), "private-authorization".into()),
                ("Cookie".into(), "private-cookie".into()),
                ("Referer".into(), "https://example.test/".into()),
            ]),
        )
        .unwrap();
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"abc");
        task.join().unwrap();
    }

    #[test]
    fn audio_tls_rejects_unknown_issuers_and_wrong_hostnames() {
        use std::io::Write;
        let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let der = certificate.cert.der().clone();
        let key =
            rustls::pki_types::PrivatePkcs8KeyDer::from(certificate.signing_key.serialize_der());
        let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key.into())
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let task = thread::spawn(move || {
            let config = std::sync::Arc::new(config);
            for _ in 0..3 {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut stream = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(config.clone()).unwrap(),
                    socket,
                );
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => request.push(byte[0]),
                    }
                    assert!(request.len() < 8192);
                }
                if request.ends_with(b"\r\n\r\n") {
                    stream
                        .write_all(partial(0, 2, 3, "abc").as_bytes())
                        .unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        assert!(AudioSource::open(&format!("https://{address}/"), &HashMap::new()).is_err());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).unwrap();
        let client = reqwest::blocking::Client::builder()
            .use_preconfigured_tls(tls_config(roots).unwrap())
            .resolve("localhost", address)
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        assert_eq!(
            client
                .get(format!("https://localhost:{}/", address.port()))
                .send()
                .unwrap()
                .text()
                .unwrap(),
            "abc"
        );
        assert!(client.get(format!("https://{address}/")).send().is_err());
        task.join().unwrap();
    }

    #[test]
    fn huge_remote_sources_keep_only_one_window() {
        let body = "x".repeat(RANGE_CHUNK_SIZE as usize);
        let (url, server) = server(vec![partial(0, RANGE_CHUNK_SIZE - 1, 1 << 40, &body)]);
        let mut source = AudioSource::open(&url, &HashMap::new()).unwrap();
        assert_eq!(source.byte_len(), 1 << 40);
        assert!(
            matches!(&source,AudioSource::HttpRange(reader) if reader.cache.len()==RANGE_CHUNK_SIZE as usize)
        );
        assert_eq!(source.peek_head(8).unwrap(), b"xxxxxxxx");
        server.join().unwrap();
    }
}
