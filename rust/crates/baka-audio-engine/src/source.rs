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
const MAX_FALLBACK_DOWNLOAD: usize = 128 * 1024 * 1024; // 128 MiB cap when server ignores Range

pub enum AudioSource {
    File { reader: BufReader<File>, len: u64 },
    Memory(Cursor<Vec<u8>>),
    HttpRange(HttpRangeReader),
}

fn asset_url_to_path(parsed: &Url) -> Option<PathBuf> {
    let normalized = parsed
        .path()
        .replace("%5C", "/")
        .replace("%5c", "/")
        .replace("%3A", ":")
        .replace("%3a", ":");
    let file_url = Url::parse(&format!("file://{normalized}")).ok()?;
    file_url.to_file_path().ok()
}

impl AudioSource {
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
                "asset" => {
                    let path = asset_url_to_path(&parsed).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid asset:// URL")
                    })?;
                    return Self::open_local(path);
                }
                "http" | "https" if parsed.host_str() == Some("asset.localhost") => {
                    let path = asset_url_to_path(&parsed).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid asset.localhost URL")
                    })?;
                    return Self::open_local(path);
                }
                "http" | "https" => {
                    return Self::open_http(trimmed, headers);
                }
                _ => {}
            }
        }

        Self::open_local(PathBuf::from(trimmed))
    }

    fn open_local(path: PathBuf) -> io::Result<Self> {
        let file = File::open(&path)?;
        let len = file.metadata()?.len();
        Ok(Self::File {
            reader: BufReader::with_capacity(256 * 1024, file),
            len,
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
            hmap.insert(name, value);
        }

        // Loopback local proxies (127.0.0.1 / localhost) must bypass system HTTP proxy.
        let is_loopback = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h == "127.0.0.1" || h == "localhost"))
            .unwrap_or(false);

        // Explicit ring avoids process-global provider ambiguity when other crates
        // enable aws-lc. Classical TLS remains supported by the selected provider.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| io::Error::other(format!("TLS configuration failed: {e}")))?
            .with_root_certificates(rustls::RootCertStore::from_iter(
                webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
            ))
            .with_no_client_auth();
        let mut builder = reqwest::blocking::Client::builder()
            .use_preconfigured_tls(tls)
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(30))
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
            .header(RANGE, range_val)
            .send()
            .map_err(|e| io::Error::other(format!("HTTP request failed: {}", e.without_url())))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(io::Error::other(format!("HTTP status {status}")));
        }

        let content_length = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        if status == reqwest::StatusCode::PARTIAL_CONTENT {
            let (start, end, total) = response_range(&resp)?;
            if start != 0 || end >= RANGE_CHUNK_SIZE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid initial HTTP range",
                ));
            }
            let first_chunk = read_range_body(resp, end - start + 1)?;
            if first_chunk.len() as u64 == total {
                return Ok(Self::Memory(Cursor::new(first_chunk)));
            }
            return Ok(Self::HttpRange(HttpRangeReader {
                client,
                url: url.to_owned(),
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

        // Server returned 200 OK (no Range support): stream into bounded memory buffer.
        if let Some(len) = content_length
            && len > MAX_FALLBACK_DOWNLOAD as u64
        {
            return Err(io::Error::other(format!(
                "remote stream ({len} bytes) does not support HTTP Range and exceeds {MAX_FALLBACK_DOWNLOAD}-byte cap"
            )));
        }
        let mut buf = Vec::with_capacity(content_length.unwrap_or(1024 * 1024) as usize);
        let mut limited = resp.take((MAX_FALLBACK_DOWNLOAD + 1) as u64);
        limited.read_to_end(&mut buf)?;
        if buf.len() > MAX_FALLBACK_DOWNLOAD {
            return Err(io::Error::other(
                "remote stream without Range support exceeded 128 MiB buffer limit",
            ));
        }
        Ok(Self::Memory(Cursor::new(buf)))
    }

    pub fn byte_len(&self) -> u64 {
        match self {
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
        match self {
            Self::File { reader, .. } => reader.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
            Self::HttpRange(http) => http.read(buf),
        }
    }
}

impl Seek for AudioSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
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
        let resp = self
            .client
            .get(&self.url)
            .header(RANGE, range)
            .send()
            .map_err(|e| {
                io::Error::other(format!("HTTP Range fetch failed: {}", e.without_url()))
            })?;
        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "server stopped honoring HTTP Range",
            ));
        }
        let (start, actual_end, total) = response_range(&resp)?;
        if start != self.pos || actual_end > end || total != self.total_len {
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
    fn opens_tauri_asset_urls_as_local_files() {
        let unique = format!(
            "baka-source-asset-test-{}.bin",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::write(&path, b"local-audio-bytes").unwrap();

        let encoded = path
            .to_string_lossy()
            .replace('\\', "%5C")
            .replace(':', "%3A")
            .replace(' ', "%20");
        let asset_url = if encoded.starts_with('/') {
            format!("http://asset.localhost{encoded}")
        } else {
            format!("http://asset.localhost/{encoded}")
        };
        let mut opened = AudioSource::open(&asset_url, &HashMap::new()).unwrap();
        let mut buf = [0u8; 32];
        let read = opened.read(&mut buf).unwrap();
        assert_eq!(&buf[..read], b"local-audio-bytes");

        let _ = std::fs::remove_file(path);
    }
}
