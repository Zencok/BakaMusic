use super::*;

async fn response_bytes(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if response
        .headers()
        .get("content-encoding")
        .is_some_and(|h| h != "identity")
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err("apple_response_too_large_or_encoded".into());
    }
    let mut out = vec![];
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "apple_upstream_read_failed")?
    {
        if chunk.len() > limit.saturating_sub(out.len()) {
            return Err("apple_response_limit".into());
        }
        out.extend(chunk);
    }
    Ok(out)
}
pub(super) async fn range(
    client: &Client,
    segment: &playlist::Segment,
    guard: &WorkspaceRequestGuard,
    provider: &dyn KeyProvider,
) -> Result<Vec<u8>> {
    guard.publish(|| Ok(()))?;
    provider.check()?;
    guard
        .admit_followup()?
        .run(async {
            let end = segment
                .start
                .checked_add(segment.len)
                .and_then(|n| n.checked_sub(1))
                .ok_or("apple_invalid_range")?;
            let response = client
                .get(segment.url.clone())
                .header("Range", format!("bytes={}-{end}", segment.start))
                .send()
                .await
                .map_err(|_| "apple_upstream_request_failed")?;
            if matches!(response.status().as_u16(), 401 | 403 | 410) {
                return Err("apple_upstream_expired".into());
            }
            if response.status() != StatusCode::PARTIAL_CONTENT {
                return Err("apple_requires_range_response".into());
            }
            let (a, b, _) = response
                .headers()
                .get("content-range")
                .and_then(|h| h.to_str().ok())
                .and_then(super::content_range)
                .ok_or("apple_invalid_content_range")?;
            if a != segment.start || b != end {
                return Err("apple_content_range_mismatch".into());
            }
            let bytes = response_bytes(response, segment.len as usize).await?;
            if bytes.len() as u64 != segment.len {
                return Err("apple_short_range".into());
            }
            guard.publish(|| Ok(()))?;
            provider.check()?;
            Ok(bytes)
        })
        .await
}
pub(super) async fn build_data(
    source: &Value,
    client: &Client,
    guard: &WorkspaceRequestGuard,
    provider: Arc<dyn KeyProvider>,
) -> Result<Data> {
    let spec = spec(source)?;
    guard.publish(|| Ok(()))?;
    provider.check()?;
    let url = media_url(Url::parse(&spec.playlist_url).map_err(|_| "apple_invalid_playlist_url")?)?;
    let (final_url, text) = guard
        .admit_followup()?
        .run(async {
            let response = client
                .get(url)
                .send()
                .await
                .map_err(|_| "apple_playlist_request_failed")?;
            if !response.status().is_success() {
                return Err("apple_playlist_request_failed".into());
            }
            let final_url = media_url(response.url().clone())?;
            let bytes = response_bytes(response, MAX_PLAYLIST).await?;
            Ok((
                final_url,
                String::from_utf8(bytes).map_err(|_| "apple_invalid_playlist_text")?,
            ))
        })
        .await?;
    let playlist = playlist::parse(&final_url, &text)?;
    let init = mp4::Init::parse(&range(client, &playlist.init, guard, provider.as_ref()).await?)?;
    let mut templates = HashMap::new();
    for segment in &playlist.segments {
        if templates.contains_key(&segment.key) {
            continue;
        }
        if templates.len() >= 64 {
            return Err("apple_key_count_limit".into());
        }
        let value=guard.admit_followup()?.run(provider.key(serde_json::json!({"adamId":spec.adam_id,"uri":segment.key,"keyEndpoint":spec.key_endpoint}))).await?;
        templates.insert(segment.key.clone(), Arc::new(template(&value)?));
    }
    let sample_count = std::sync::atomic::AtomicUsize::new(0);
    let indexes: Vec<mp4::Fragment> = stream::iter(playlist.segments.iter().cloned())
        .map(|segment| {
            let provider = provider.clone();
            let init = &init;
            let sample_count = &sample_count;
            async move {
                // Index only moof + mdat header; never download every audio segment to start.
                let mut window = 4096u64.min(segment.len);
                loop {
                    let head = playlist::Segment {
                        len: window,
                        ..segment.clone()
                    };
                    let data = range(client, &head, guard, provider.as_ref()).await?;
                    match mp4::fragment(&data, segment.start, segment.len, init) {
                        Ok(index) => {
                            if sample_count.fetch_add(
                                index.samples.len(),
                                std::sync::atomic::Ordering::Relaxed,
                            ) + index.samples.len()
                                > 2_000_000
                            {
                                return Err("apple_track_sample_limit".into());
                            }
                            return Ok(index);
                        }
                        Err(e) if window == segment.len.min(2 * 1024 * 1024) => return Err(e),
                        Err(_) => window = (window * 4).min(segment.len).min(2 * 1024 * 1024),
                    }
                }
            }
        })
        .buffered(4)
        .try_collect()
        .await?;
    let mut tick = None;
    let mut count = 0;
    for f in &indexes {
        count += f.samples.len();
        if count > 2_000_000 {
            return Err("apple_track_sample_limit".into());
        }
        if f.time.zip(tick).is_some_and(|(a, b)| a != b) {
            return Err("apple_discontinuous_timeline".into());
        }
        tick = Some(
            f.time
                .or(tick)
                .unwrap_or(0)
                .checked_add(f.samples.iter().map(|s| s.duration as u64).sum())
                .ok_or("apple_timestamp_overflow")?,
        );
    }
    let (header, total) = mp4::header(&init, &indexes)?;
    let mut start = header.len() as u64;
    let fragments = playlist
        .segments
        .into_iter()
        .zip(indexes)
        .map(|(segment, fragment)| {
            let len = fragment.samples.iter().map(|s| s.size as u64).sum();
            let indexed = Indexed {
                segment,
                fragment,
                start,
                len,
            };
            start += len;
            indexed
        })
        .collect();
    Ok(Data {
        init,
        header,
        total,
        fragments,
        templates,
    })
}
