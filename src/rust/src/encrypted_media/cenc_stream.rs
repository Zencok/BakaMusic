//! Range layout discovery and CENC header/mdat mapping adapted from the main
//! application's media proxy; no complete encrypted or plaintext media buffer.
use super::*;
use axum::body::Bytes;
use reqwest::{Client, Url};

type Result<T> = std::result::Result<T, String>;
const MAX_LAYOUT: u64 = 32 * 1024 * 1024;
const MAX_MEDIA: u64 = 1024 * 1024 * 1024;

pub(super) struct Layout {
    decoder: Arc<CencDecoder>,
    mdat_offset: u64,
}

pub(super) fn content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (unit, value) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (start <= end && end < total).then_some((start, end, total))
}

async fn upstream(
    client: &Client,
    src: &Url,
    headers: &HeaderMap,
    start: u64,
    end: u64,
) -> Result<(reqwest::Response, u64, u64)> {
    let _ = client;
    let range = format!("bytes={start}-{end}");
    let response = secure_request(src.as_str(), headers.clone(), Some(&range)).await?;
    if response
        .headers()
        .get("content-encoding")
        .is_some_and(|h| h != "identity")
    {
        return Err("Encoded upstream media is unsupported".into());
    }
    let (total, skip) = match response.status() {
        StatusCode::PARTIAL_CONTENT => {
            let (a, b, total) = response
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(content_range)
                .ok_or("Invalid upstream Content-Range")?;
            if a != start || b != end.min(total - 1) {
                return Err("Upstream Content-Range does not match request".into());
            }
            if response.content_length().is_some_and(|n| n != b - a + 1) {
                return Err("Invalid upstream Content-Length".into());
            }
            (total, 0)
        }
        StatusCode::OK => (
            response
                .content_length()
                .ok_or("Upstream media length is unavailable")?,
            start,
        ),
        _ => {
            return Err(format!("upstream status {}", response.status()));
        }
    };
    if total == 0 || total > MAX_MEDIA || start >= total {
        return Err("Unsupported upstream media length".into());
    }
    Ok((response, total, skip))
}

async fn fetch(
    client: &Client,
    src: &Url,
    headers: &HeaderMap,
    start: u64,
    size: u64,
    limit: u64,
) -> Result<(Vec<u8>, u64)> {
    if size == 0 || size > limit {
        return Err("Invalid layout range".into());
    }
    let end = start.checked_add(size - 1).ok_or("Layout range overflow")?;
    let (mut response, total, mut skip) = upstream(client, src, headers, start, end).await?;
    let mut remaining = size.min(total - start);
    let mut out = Vec::with_capacity(remaining as usize);
    let mut received = 0u64;
    while remaining > 0 {
        let chunk = read_stream_chunk(&mut response, STREAM_IO_TIMEOUT)
            .await
            .map_err(|_| "Layout read failed")?
            .ok_or("Truncated layout response")?;
        received += chunk.len() as u64;
        if received > limit {
            return Err("Layout response exceeds limit".into());
        }
        let discard = skip.min(chunk.len() as u64) as usize;
        skip -= discard as u64;
        let data = &chunk[discard..];
        let n = remaining.min(data.len() as u64) as usize;
        out.extend_from_slice(&data[..n]);
        remaining -= n as u64;
    }
    Ok((out, total))
}

async fn discover(
    client: &Client,
    src: &Url,
    headers: &HeaderMap,
) -> Result<(Vec<u8>, Vec<u8>, u64, u64)> {
    // A range is an upper bound, not a minimum startup buffer. A slow origin
    // may already have supplied ftyp/moov/mdat while the rest of this window
    // is unrelated audio or padding. Parse the first chunk immediately; the
    // box walker below requests exact missing headers/layouts when necessary.
    let (mut response, total, _) = upstream(client, src, headers, 0, 256 * 1024 - 1).await?;
    let probe = read_stream_chunk(&mut response, STREAM_IO_TIMEOUT)
        .await
        .map_err(|_| "Layout read failed")?
        .ok_or("Truncated layout response")?;
    if probe.len() as u64 > MAX_LAYOUT {
        return Err("Layout response exceeds limit".into());
    }
    let probe = probe.slice(..probe.len().min(256 * 1024));
    drop(response);
    let mut offset = 0u64;
    let mut ftyp = None;
    let mut moov = None;
    let mut mdat = None;
    for _ in 0..4096 {
        if offset + 8 > total {
            break;
        }
        let head = if offset + 16 <= probe.len() as u64 {
            probe[offset as usize..offset as usize + 16].to_vec()
        } else {
            fetch(client, src, headers, offset, 16, MAX_LAYOUT).await?.0
        };
        if head.len() < 8 {
            return Err("Truncated MP4 box".into());
        }
        let size32 = u32::from_be_bytes(head[..4].try_into().unwrap());
        let (size, header) = match size32 {
            0 => (total - offset, 8),
            1 if head.len() >= 16 => (u64::from_be_bytes(head[8..16].try_into().unwrap()), 16),
            1 => return Err("Truncated extended MP4 box".into()),
            n => (n as u64, 8),
        };
        if size < header || size > total - offset {
            return Err("Invalid MP4 box size".into());
        }
        match &head[4..8] {
            b"ftyp" | b"moov" => {
                if size > MAX_LAYOUT {
                    return Err("MP4 layout exceeds limit".into());
                }
                let bytes = if offset + size <= probe.len() as u64 {
                    probe[offset as usize..(offset + size) as usize].to_vec()
                } else {
                    fetch(client, src, headers, offset, size, MAX_LAYOUT)
                        .await?
                        .0
                };
                if bytes.len() as u64 != size {
                    return Err("Truncated MP4 layout".into());
                }
                if &head[4..8] == b"ftyp" {
                    ftyp = Some(bytes);
                } else {
                    moov = Some(bytes);
                }
            }
            b"mdat" => {
                mdat = Some((offset + header, size - header));
            }
            _ => {}
        }
        if ftyp.is_some() && moov.is_some() && mdat.is_some() {
            break;
        }
        offset += size;
    }
    let (offset, size) = mdat.ok_or("MP4 mdat not found")?;
    Ok((
        ftyp.unwrap_or_default(),
        moov.ok_or("MP4 moov not found")?,
        offset,
        size,
    ))
}

pub(super) async fn response(
    client: &Client,
    session: &StreamSession,
    cek: &[u8; 16],
    range: Option<&str>,
    head: bool,
) -> Result<Response> {
    let src = Url::parse(&session.upstream_url).map_err(|_| "Invalid encrypted media URL")?;
    let headers = sanitize_headers(&session.headers)?;
    let layout = initialize(client, session, cek).await?;
    let decoder = layout.decoder.clone();
    let mdat_offset = layout.mdat_offset;
    let total = decoder.output_total_size();
    if total == 0 || total > MAX_MEDIA {
        return Err("Unsupported media length".into());
    }
    if range.is_some() && parse_byte_range(range, total).is_none() {
        return Ok(Response::builder()
            .status(416)
            .header(header::CONTENT_RANGE, format!("bytes */{total}"))
            .body(Body::empty())
            .unwrap());
    }
    let (start, end) = parse_byte_range(range, total).unwrap_or((0, total - 1));
    let partial = parse_byte_range(range, total).is_some();
    let header_size = decoder.header().len() as u64;
    let prefix = if start < header_size {
        decoder.header()[start as usize..(end + 1).min(header_size) as usize].to_vec()
    } else {
        Vec::new()
    };
    let body = if head {
        Body::empty()
    } else if end < header_size {
        Body::from(prefix)
    } else {
        let relative = start.max(header_size) - header_size;
        let remote_start = mdat_offset + relative;
        let remote_end = mdat_offset + end - header_size;
        let (response, _, skip) =
            upstream(client, &src, &headers, remote_start, remote_end).await?;
        let stream = futures_util::stream::try_unfold(
            (
                response,
                skip,
                remote_end - remote_start + 1,
                relative,
                Some(prefix),
                0u64,
            ),
            move |(mut response, mut skip, mut remaining, mut offset, mut prefix, mut received)| {
                let decoder = decoder.clone();
                async move {
                    if let Some(prefix) = prefix.take().filter(|prefix| !prefix.is_empty()) {
                        return Ok(Some((
                            Bytes::from(prefix),
                            (response, skip, remaining, offset, None, received),
                        )));
                    }
                    while remaining > 0 {
                        let chunk = read_stream_chunk(&mut response, STREAM_IO_TIMEOUT)
                            .await?
                            .ok_or_else(|| std::io::Error::other("Truncated media response"))?;
                        received += chunk.len() as u64;
                        if received > MAX_MEDIA {
                            return Err(std::io::Error::other("Media response exceeds limit"));
                        }
                        let discard = skip.min(chunk.len() as u64) as usize;
                        skip -= discard as u64;
                        let n = remaining.min((chunk.len() - discard) as u64) as usize;
                        if n == 0 {
                            continue;
                        }
                        let mut bytes = chunk[discard..discard + n].to_vec();
                        decoder.decrypt(offset, &mut bytes);
                        offset += n as u64;
                        remaining -= n as u64;
                        return Ok(Some((
                            Bytes::from(bytes),
                            (response, skip, remaining, offset, None, received),
                        )));
                    }
                    Ok::<_, std::io::Error>(None)
                }
            },
        );
        Body::from_stream(stream)
    };
    let mut response = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, "audio/mp4")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, end - start + 1);
    if partial {
        response = response.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total}"),
        );
    }
    Ok(response.body(body).unwrap())
}

pub(super) async fn initialize<'a>(
    client: &Client,
    session: &'a StreamSession,
    cek: &[u8; 16],
) -> Result<&'a Layout> {
    let src = Url::parse(&session.upstream_url).map_err(|_| "Invalid encrypted media URL")?;
    let headers = sanitize_headers(&session.headers)?;
    let EncryptedKind::Cenc { layout, .. } = &session.kind else {
        unreachable!()
    };
    let layout = layout
        .get_or_try_init(|| async {
            let (ftyp, moov, mdat_offset, mdat_size) = discover(client, &src, &headers).await?;
            let decoder = Arc::new(CencDecoder::new(&ftyp, &moov, cek, mdat_offset, mdat_size));
            if !decoder.ok() {
                return Err(format!("CENC rewrite failed: {}", decoder.error()));
            }
            Ok(Layout {
                decoder,
                mdat_offset,
            })
        })
        .await?;
    Ok(layout)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cached_cenc_layout_serves_header_range_and_rejects_invalid_ranges() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../crates/baka-crypto/tests/vectors.json"))
                .unwrap();
        for vector in vectors["cenc"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["info"]["ok"] == true)
        {
            let cek: [u8; 16] = hex::decode(vector["cek"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap();
            let decoder = Arc::new(CencDecoder::new(
                &hex::decode(vector["ftyp"].as_str().unwrap()).unwrap(),
                &hex::decode(vector["moov"].as_str().unwrap()).unwrap(),
                &cek,
                vector["mdatPayloadOffset"].as_u64().unwrap(),
                vector["mdatPayloadSize"].as_u64().unwrap(),
            ));
            assert!(decoder.ok());
            let expected = decoder.header()[..16].to_vec();
            let total = decoder.output_total_size();
            let cell = tokio::sync::OnceCell::new();
            cell.set(Layout {
                decoder,
                mdat_offset: vector["mdatPayloadOffset"].as_u64().unwrap(),
            })
            .unwrap_or_else(|_| panic!("empty cell"));
            let session = StreamSession {
                upstream_url: "https://media.invalid/test.m4a".into(),
                headers: HashMap::new(),
                last_access: Instant::now(),
                active: Arc::default(),
                cancel: tokio::sync::watch::channel(false).0,
                kind: EncryptedKind::Cenc {
                    cek,
                    layout: Arc::new(cell),
                },
            };
            let client = stream_http_client_builder().build().unwrap();
            let header = response(&client, &session, &cek, Some("bytes=0-15"), false)
                .await
                .unwrap();
            assert_eq!(header.status(), 206);
            assert_eq!(
                axum::body::to_bytes(header.into_body(), 1024)
                    .await
                    .unwrap()
                    .to_vec(),
                expected
            );
            for range in [
                "bytes=9999999999999-",
                "bytes=5-1",
                "bytes=-0",
                "bytes=",
                "bytes=1-2,3-4",
            ] {
                let response = response(&client, &session, &cek, Some(range), false)
                    .await
                    .unwrap();
                assert_eq!(response.status(), 416, "{range}");
                assert_eq!(
                    response.headers()[header::CONTENT_RANGE],
                    format!("bytes */{total}")
                );
            }
        }
    }
}
