use baka_dovi_container::DoviTrack;
use std::io::{Read, Seek, SeekFrom};

const MAX_MOOV: u64 = 32 * 1024 * 1024;
pub const MAX_SAMPLE: usize = 32 * 1024 * 1024;

/// Scan box headers with seeks, so a tail moov does not require downloading mdat.
pub fn metadata(
    source: &mut (impl Read + Seek),
    total: u64,
) -> Result<(DoviTrack, Vec<i64>), String> {
    let mut offset = 0u64;
    for _ in 0..100_000 {
        if offset.checked_add(8).is_none_or(|end| end > total) {
            break;
        }
        source
            .seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        let mut header = [0u8; 16];
        source
            .read_exact(&mut header[..8])
            .map_err(|e| e.to_string())?;
        let short = u32::from_be_bytes(header[..4].try_into().unwrap());
        let (size, header_len) = if short == 1 {
            source
                .read_exact(&mut header[8..])
                .map_err(|e| e.to_string())?;
            (u64::from_be_bytes(header[8..].try_into().unwrap()), 16)
        } else if short == 0 {
            (total - offset, 8)
        } else {
            (short as u64, 8)
        };
        if size < header_len || offset.checked_add(size).is_none_or(|end| end > total) {
            return Err("Invalid MP4 box extent".into());
        }
        if &header[4..8] == b"moov" {
            if size > MAX_MOOV {
                return Err("Video metadata exceeds 32 MiB".into());
            }
            source
                .seek(SeekFrom::Start(offset))
                .map_err(|e| e.to_string())?;
            let mut bytes = vec![0; size as usize];
            source.read_exact(&mut bytes).map_err(|e| e.to_string())?;
            let track = DoviTrack::parse(&bytes).map_err(|e| e.to_string())?;
            if track.timescale == 0 {
                return Err("Video timescale is zero".into());
            }
            let times = presentation_times(&bytes[header_len as usize..], &track)?;
            return Ok((track, times));
        }
        offset += size;
    }
    Err("MP4 video metadata was not found".into())
}

fn children(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::successors(Some(bytes), |bytes| {
        let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        (size >= 8 && size <= bytes.len()).then(|| &bytes[size..])
    })
    .map_while(|bytes| {
        let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        if size < 8 {
            return None;
        }
        Some((bytes.get(4..8)?, bytes.get(8..size)?))
    })
}
fn child<'a>(bytes: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    children(bytes)
        .find(|(kind, _)| *kind == name)
        .map(|(_, body)| body)
}

fn presentation_times(moov: &[u8], track: &DoviTrack) -> Result<Vec<i64>, String> {
    let mut offsets = vec![0i64; track.samples.len()];
    for (_, trak) in children(moov).filter(|(kind, _)| *kind == b"trak") {
        let Some(stbl) = child(trak, b"mdia")
            .and_then(|x| child(x, b"minf"))
            .and_then(|x| child(x, b"stbl"))
        else {
            continue;
        };
        let Some(stsd) = child(stbl, b"stsd") else {
            continue;
        };
        if stsd.get(12..16) != Some(track.sample_entry_fourcc.as_bytes()) {
            continue;
        }
        if let Some(ctts) = child(stbl, b"ctts") {
            let version = *ctts.first().ok_or("Truncated composition timestamps")?;
            if version > 1 || ctts.len() < 8 {
                return Err("Invalid composition timestamps".into());
            }
            let count = u32::from_be_bytes(ctts[4..8].try_into().unwrap()) as usize;
            if count
                .checked_mul(8)
                .and_then(|x| x.checked_add(8))
                .is_none_or(|n| n > ctts.len())
            {
                return Err("Truncated composition timestamps".into());
            }
            let mut index = 0usize;
            for entry in ctts[8..8 + count * 8].chunks_exact(8) {
                let run = u32::from_be_bytes(entry[..4].try_into().unwrap()) as usize;
                let raw = u32::from_be_bytes(entry[4..].try_into().unwrap());
                let value = if version == 1 {
                    raw as i32 as i64
                } else {
                    raw as i64
                };
                let end = index
                    .checked_add(run)
                    .filter(|end| *end <= offsets.len())
                    .ok_or("Composition timestamp count exceeds samples")?;
                offsets[index..end].fill(value);
                index = end;
            }
            if index != offsets.len() {
                return Err("Composition timestamp count does not match samples".into());
            }
        }
        break;
    }
    let mut times: Vec<i64> = track
        .samples
        .iter()
        .zip(offsets)
        .map(|(sample, offset)| {
            i64::try_from(sample.pts)
                .unwrap_or(i64::MAX)
                .saturating_add(offset)
        })
        .collect();
    // Match the companion audio decoder's zero-based timeline, preserving B-frame order.
    let origin = times.iter().copied().min().unwrap_or(0);
    for time in &mut times {
        *time = ((*time as i128 - origin as i128) * 10_000_000 / track.timescale as i128)
            .try_into()
            .map_err(|_| "Video timestamp overflow")?;
    }
    Ok(times)
}

pub fn sync_before(track: &DoviTrack, pts: &[i64], seconds: f64) -> usize {
    let target = (seconds.max(0.0) * 10_000_000.0) as i64;
    track
        .samples
        .iter()
        .enumerate()
        .filter(|(index, sample)| sample.is_sync && pts[*index] <= target)
        .map(|(index, _)| index)
        .next_back()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skips_media_without_reading_payload_and_rejects_oversized_metadata() {
        let mut bytes = vec![0; 32];
        bytes[..4].copy_from_slice(&24u32.to_be_bytes());
        bytes[4..8].copy_from_slice(b"mdat");
        bytes[24..28].copy_from_slice(&u32::MAX.to_be_bytes());
        bytes[28..32].copy_from_slice(b"moov");
        let mut source = std::io::Cursor::new(bytes);
        assert!(
            metadata(&mut source, u32::MAX as u64 + 24)
                .unwrap_err()
                .contains("32 MiB")
        );
        assert_eq!(source.position(), 32);
    }

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut result = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        result.extend_from_slice(kind);
        result.extend_from_slice(payload);
        result
    }
    fn track() -> DoviTrack {
        DoviTrack {
            sample_entry_fourcc: "dvh1".into(),
            width: 16,
            height: 16,
            timescale: 1,
            duration: 4,
            nal_length_size: 4,
            dovi_config: None,
            hvcc_bytes: Vec::new(),
            companion_audio: Vec::new(),
            samples: (0..4)
                .map(|index| baka_dovi_container::SampleEntry {
                    index,
                    offset: 0,
                    size: 0,
                    pts: index as u64,
                    duration: 1,
                    is_sync: index == 0 || index == 3,
                })
                .collect(),
        }
    }
    #[test]
    fn composition_timestamps_preserve_b_frame_order_and_seek_to_preceding_sync() {
        let mut stsd = vec![0; 8];
        stsd.extend_from_slice(&boxed(b"dvh1", &[]));
        let mut ctts = vec![1, 0, 0, 0];
        ctts.extend_from_slice(&3u32.to_be_bytes());
        for (count, offset) in [(1u32, 2i32), (2, -1), (1, 0)] {
            ctts.extend_from_slice(&count.to_be_bytes());
            ctts.extend_from_slice(&offset.to_be_bytes());
        }
        let mut stbl = boxed(b"stsd", &stsd);
        stbl.extend_from_slice(&boxed(b"ctts", &ctts));
        let moov = boxed(
            b"trak",
            &boxed(b"mdia", &boxed(b"minf", &boxed(b"stbl", &stbl))),
        );
        let track = track();
        let times = presentation_times(&moov, &track).unwrap();
        assert_eq!(times, [20_000_000, 0, 10_000_000, 30_000_000]);
        assert_eq!(sync_before(&track, &times, 2.5), 0);
        assert_eq!(sync_before(&track, &times, 3.5), 3);
    }
    #[test]
    fn restored_surface_starts_at_the_sync_sample_for_current_audio_not_at_its_old_cursor() {
        let mut track = track();
        track.samples[2].is_sync = true;
        let times = [0, 300_000_000, 1_200_000_000, 1_220_000_000];
        let picture = crate::Picture::default();
        assert_eq!(picture.restart(&track, &times, 0.0, 122.0), (0.0, 0));
        assert_eq!(picture.restart(&track, &times, 121.0, 122.0), (121.0, 2));
    }
    #[test]
    fn truncated_box_and_oversized_composition_runs_fail_without_allocation_growth() {
        let mut source = std::io::Cursor::new([0, 0, 0, 7, b'm', b'o', b'o', b'v']);
        assert!(metadata(&mut source, 8).unwrap_err().contains("extent"));
        let mut stsd = vec![0; 8];
        stsd.extend_from_slice(&boxed(b"dvh1", &[]));
        let mut ctts = vec![0; 4];
        ctts.extend_from_slice(&1u32.to_be_bytes());
        ctts.extend_from_slice(&u32::MAX.to_be_bytes());
        ctts.extend_from_slice(&0u32.to_be_bytes());
        let mut stbl = boxed(b"stsd", &stsd);
        stbl.extend_from_slice(&boxed(b"ctts", &ctts));
        let moov = boxed(
            b"trak",
            &boxed(b"mdia", &boxed(b"minf", &boxed(b"stbl", &stbl))),
        );
        assert!(
            presentation_times(&moov, &track())
                .unwrap_err()
                .contains("exceeds samples")
        );
    }
}
