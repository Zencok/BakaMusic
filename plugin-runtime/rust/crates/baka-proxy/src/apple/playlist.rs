//! Bounded VOD byte-range playlists. Never interpret master/live playlists as media.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Segment {
    pub url: Url,
    pub start: u64,
    pub len: u64,
    pub key: String,
}
pub(super) struct Playlist {
    pub init: Segment,
    pub segments: Vec<Segment>,
}

fn attribute<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    // Commas inside quoted URIs are legal. Split only outside quoted values.
    let mut quoted = false;
    let mut start = 0;
    for (at, c) in line
        .char_indices()
        .chain(std::iter::once((line.len(), ',')))
    {
        if c == '"' {
            quoted = !quoted;
        }
        if c == ',' && !quoted {
            if let Some((name, value)) = line[start..at].trim().split_once('=') {
                if name == key {
                    return Some(value.trim_matches('"'));
                }
            }
            start = at + 1;
        }
    }
    None
}
fn range(raw: &str, fallback: Option<u64>) -> Result<(u64, u64)> {
    let (len, at) = raw
        .split_once('@')
        .map_or((raw, None), |(l, a)| (l, Some(a)));
    let len: u64 = len.parse().map_err(|_| "apple_invalid_range")?;
    let at: u64 = match at {
        Some(a) => a.parse().map_err(|_| "apple_invalid_range")?,
        None => fallback.ok_or("apple_missing_range_offset")?,
    };
    if len == 0 || len > MAX_FRAGMENT || at.checked_add(len).is_none() {
        return Err("apple_invalid_range".into());
    }
    Ok((at, len))
}
pub(super) fn parse(url: &Url, text: &str) -> Result<Playlist> {
    if text.len() > MAX_PLAYLIST
        || !text.trim_start().starts_with("#EXTM3U")
        || !text.lines().any(|l| l.trim() == "#EXT-X-ENDLIST")
    {
        return Err("apple_requires_vod_playlist".into());
    }
    let mut segments: Vec<Segment> = vec![];
    let mut key = None;
    let mut pending = None;
    let mut map = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with("#EXT-X-STREAM-INF:")
            || line.starts_with("#EXT-X-I-FRAME-STREAM-INF:")
            || line == "#EXT-X-DISCONTINUITY"
        {
            return Err("apple_unsupported_playlist_layout".into());
        }
        if let Some(fields) = line.strip_prefix("#EXT-X-KEY:") {
            if attribute(fields, "METHOD") != Some("SAMPLE-AES")
                || attribute(fields, "KEYFORMAT") != Some("com.apple.streamingkeydelivery")
            {
                return Err("apple_unsupported_encryption".into());
            }
            let uri = attribute(fields, "URI").ok_or("apple_missing_key_uri")?;
            if !uri.starts_with("skd://itunes.apple.com/")
                || uri.len() > 2048
                || uri.chars().any(char::is_whitespace)
            {
                return Err("apple_invalid_key_uri".into());
            }
            key = Some(uri.to_owned());
        } else if let Some(fields) = line.strip_prefix("#EXT-X-MAP:") {
            if map.is_some() {
                return Err("apple_multiple_init_segments".into());
            }
            let target = media_url(
                url.join(attribute(fields, "URI").ok_or("apple_missing_init_uri")?)
                    .map_err(|_| "apple_invalid_init_uri")?,
            )?;
            let (start, len) = range(
                attribute(fields, "BYTERANGE").ok_or("apple_missing_init_range")?,
                Some(0),
            )?;
            map = Some(Segment {
                url: target,
                start,
                len,
                key: String::new(),
            });
        } else if let Some(raw) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            if pending.replace(raw).is_some() {
                return Err("apple_duplicate_range".into());
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            let target = media_url(url.join(line).map_err(|_| "apple_invalid_segment_uri")?)?;
            let fallback = segments
                .last()
                .filter(|s| s.url == target)
                .map(|s| s.start + s.len);
            let (start, len) = range(
                pending.take().ok_or("apple_missing_segment_range")?,
                fallback,
            )?;
            segments.push(Segment {
                url: target,
                start,
                len,
                key: key.clone().ok_or("apple_missing_key_uri")?,
            });
            if segments.len() > 10000 {
                return Err("apple_too_many_segments".into());
            }
        }
    }
    if segments.is_empty() || pending.is_some() {
        return Err("apple_empty_or_truncated_playlist".into());
    }
    // kunyin also supports old playlists which omit MAP and place the init before range zero.
    let init = map
        .or_else(|| {
            let s = &segments[0];
            (s.start > 0 && s.start <= MAX_INIT).then(|| Segment {
                url: s.url.clone(),
                start: 0,
                len: s.start,
                key: String::new(),
            })
        })
        .ok_or("apple_missing_init_segment")?;
    if init.len > MAX_INIT {
        return Err("apple_init_too_large".into());
    }
    Ok(Playlist { init, segments })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vod_ranges_keys_relative_map_and_implicit_offsets() {
        let p=parse(&Url::parse("https://example.test/a/p.m3u8").unwrap(),"#EXTM3U\n#EXT-X-MAP:URI=\"x.mp4\",BYTERANGE=\"100@0\"\n#EXT-X-KEY:METHOD=SAMPLE-AES,KEYFORMAT=\"com.apple.streamingkeydelivery\",URI=\"skd://itunes.apple.com/a\"\n#EXT-X-BYTERANGE:200@100\nx.mp4\n#EXT-X-BYTERANGE:20\nx.mp4\n#EXT-X-ENDLIST").unwrap();
        assert_eq!(p.segments[1].start, 300);
        assert_eq!(p.init.url.as_str(), "https://example.test/a/x.mp4");
        assert_eq!(p.init.len, 100);
    }
    #[test]
    fn rejects_live_master_missing_ranges_and_overflow() {
        let u = Url::parse("https://example.test/p").unwrap();
        for p in [
            "#EXTM3U",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nx\n#EXT-X-ENDLIST",
            "#EXTM3U\nx.mp4\n#EXT-X-ENDLIST",
        ] {
            assert!(parse(&u, p).is_err());
        }
        assert!(range("32@18446744073709551614", None).is_err());
        assert!(range("12", None).is_err());
    }
}
