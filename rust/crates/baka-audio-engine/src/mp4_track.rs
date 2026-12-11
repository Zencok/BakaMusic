//! Lightweight pure-Rust nonfragmented MP4 audio track sample table & edit-list (`elst`) parser.
//!
//! Used to inspect and stream non-Symphonia audio tracks (`ec-3`, `ac-4`, `av3a`) and
//! explicitly detect unsupported closed-source DTS tracks (`dtsc`/`dtsh`/`dtsl`/`dtse`/`dtsx`).

use std::io::{self, Read, Seek, SeekFrom};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mp4AudioCodec {
    Eac3,
    Ac4,
    Av3a,
    UnsupportedDts,
    Other([u8; 4]),
}

#[derive(Debug, Clone, Copy)]
pub struct Mp4SampleEntry {
    pub offset: u64,
    pub size: u32,
    pub pts_ticks: u64,
    pub duration_ticks: u32,
    pub is_sync: bool,
}

#[derive(Debug, Clone)]
pub struct Mp4AudioTrack {
    pub codec: Mp4AudioCodec,
    pub fourcc: [u8; 4],
    pub timescale: u32,
    pub duration_ticks: u64,
    pub sample_rate: u32,
    pub channels: u16,
    /// Optional `elst` media start offset in media timescale ticks (for AV3A Apple/MP4 sync).
    pub edit_media_start_ticks: u64,
    pub samples: Vec<Mp4SampleEntry>,
}

impl Mp4AudioTrack {
    pub fn duration_secs(&self) -> f64 {
        if self.timescale == 0 {
            return 0.0;
        }
        self.duration_ticks as f64 / f64::from(self.timescale)
    }

    /// Decode from a prior packet, then discard PCM up to the requested presentation time.
    pub fn seek_plan(&self, seconds: f64, preroll: usize) -> (usize, u64, f64) {
        let seconds = if seconds.is_finite() {
            seconds.clamp(0.0, self.duration_secs())
        } else {
            0.0
        };
        if seconds >= self.duration_secs() {
            return (self.samples.len(), 0, seconds);
        }
        let target = self
            .edit_media_start_ticks
            .saturating_add((seconds * f64::from(self.timescale)) as u64);
        let mut index = self
            .samples
            .partition_point(|s| s.pts_ticks <= target)
            .saturating_sub(1)
            .saturating_sub(preroll);
        while index > 0 && !self.samples[index].is_sync {
            index -= 1;
        }
        let start = self.samples.get(index).map_or(target, |s| s.pts_ticks);
        let trim = ((u128::from(target.saturating_sub(start)) * u128::from(self.sample_rate))
            / u128::from(self.timescale.max(1))) as u64;
        (index, trim, seconds)
    }
}

/// Probe and index the first audio track in an ISO BMFF (`.mp4`/`.m4a`) stream.
/// Returns `Ok(None)` if the input is not an MP4 box stream or has no `moov` audio track.
pub fn parse_mp4_audio_track<R: Read + Seek>(reader: &mut R) -> io::Result<Option<Mp4AudioTrack>> {
    let total_len = reader.seek(SeekFrom::End(0))?;
    reader.seek(SeekFrom::Start(0))?;
    if total_len < 16 {
        return Ok(None);
    }

    // Verify top-level MP4 box signature (`ftyp`, `moov`, `mdat`, `free`, `styp`)
    let mut head = [0u8; 12];
    reader.read_exact(&mut head)?;
    if !matches!(&head[4..8], b"ftyp" | b"moov" | b"mdat" | b"free" | b"styp") {
        reader.seek(SeekFrom::Start(0))?;
        return Ok(None);
    }

    // Locate `moov` box across top-level atoms without loading `mdat` into memory.
    let mut pos = 0u64;
    let mut moov_bytes: Option<Vec<u8>> = None;
    let mut fragmented = false;
    let mut visited = 0usize;

    while pos + 8 <= total_len && visited < 4096 {
        visited += 1;
        reader.seek(SeekFrom::Start(pos))?;
        let mut hdr = [0u8; 8];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = match size32 {
            0 => (total_len - pos, 8u64),
            1 => {
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext)?;
                (u64::from_be_bytes(ext), 16u64)
            }
            s => (u64::from(s), 8u64),
        };
        if box_size < header_len || box_size > total_len - pos {
            break;
        }
        let body_len = (box_size - header_len) as usize;
        if &kind == b"moov" && body_len <= 32 * 1024 * 1024 {
            let mut body = vec![0u8; body_len];
            reader.read_exact(&mut body)?;
            moov_bytes = Some(body);
        } else if &kind == b"moof" {
            fragmented = true;
        }
        pos += box_size;
    }

    reader.seek(SeekFrom::Start(0))?;
    let Some(moov) = moov_bytes else {
        return Ok(None);
    };

    let parsed = parse_moov(&moov);
    // Mainstream tracks are demuxed by Symphonia, which owns their timeline rules.
    if parsed
        .as_ref()
        .is_none_or(|track| matches!(track.codec, Mp4AudioCodec::Other(_)))
    {
        return Ok(parsed);
    }
    // Edit rates and disjoint/empty presentation segments require a full movie timeline.
    // Reject these explicitly instead of silently playing them at the wrong time.
    for (kind, trak) in iter_boxes(&moov) {
        if &kind != b"trak" || parse_trak(trak, 1000).is_none() {
            continue;
        }
        for (kind, edts) in iter_boxes(trak) {
            if &kind == b"edts" {
                for (kind, elst) in iter_boxes(edts) {
                    if &kind == b"elst" {
                        validate_edit_list(elst)?;
                    }
                }
            }
        }
        break;
    }
    if fragmented {
        // The draft fragment index did not honor track IDs, trex or tfdt. Never feed
        // video bytes to an audio decoder or invent timestamps for such a stream.
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "fragmented specialized audio MP4 is unsupported",
        ));
    }
    if let Some(track) = &parsed
        && track.samples.iter().any(|s| {
            s.size == 0
                || s.size > 1024 * 1024
                || s.offset
                    .checked_add(u64::from(s.size))
                    .is_none_or(|end| end > total_len)
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid MP4 audio sample range",
        ));
    }
    Ok(parsed)
}

fn parse_moov(moov: &[u8]) -> Option<Mp4AudioTrack> {
    let mut movie_timescale = 1000u32;
    for (kind, body) in iter_boxes(moov) {
        if &kind == b"mvhd" && body.len() >= 20 {
            let version = body[0];
            let ts_off = if version == 1 { 20 } else { 12 };
            if body.len() >= ts_off + 4 {
                let ts = read_u32_be(&body[ts_off..]);
                if ts > 0 {
                    movie_timescale = ts;
                }
            }
        }
    }

    for (kind, body) in iter_boxes(moov) {
        if &kind == b"trak"
            && let Some(track) = parse_trak(body, movie_timescale)
        {
            return Some(track);
        }
    }
    None
}

fn parse_trak(trak: &[u8], movie_timescale: u32) -> Option<Mp4AudioTrack> {
    let mut mdia_bytes: Option<&[u8]> = None;
    let mut edit_media_start_ticks = 0u64;
    let mut edit_duration = None;

    for (kind, body) in iter_boxes(trak) {
        if &kind == b"mdia" {
            mdia_bytes = Some(body);
        } else if &kind == b"edts" {
            for (ek, eb) in iter_boxes(body) {
                if &ek == b"elst"
                    && let Some(start) = parse_elst_first_media_start(eb)
                {
                    edit_media_start_ticks = start;
                    edit_duration = Some(if eb[0] == 1 {
                        read_u64_be(&eb[8..])
                    } else {
                        u64::from(read_u32_be(&eb[8..]))
                    });
                }
            }
        }
    }

    let mdia = mdia_bytes?;
    let mut timescale = 48_000u32;
    let mut duration_ticks = 0u64;
    let mut is_audio = false;
    let mut minf_bytes: Option<&[u8]> = None;

    for (kind, body) in iter_boxes(mdia) {
        match &kind {
            b"mdhd" if body.len() >= 24 => {
                let version = body[0];
                if version == 1 && body.len() >= 32 {
                    timescale = read_u32_be(&body[20..]);
                    duration_ticks = read_u64_be(&body[24..]);
                } else {
                    timescale = read_u32_be(&body[12..]);
                    duration_ticks = u64::from(read_u32_be(&body[16..]));
                }
            }
            b"hdlr" if body.len() >= 12 => {
                if &body[8..12] == b"soun" {
                    is_audio = true;
                }
            }
            b"minf" => minf_bytes = Some(body),
            _ => {}
        }
    }

    if !is_audio {
        return None;
    }

    let minf = minf_bytes?;
    let stbl = iter_boxes(minf)
        .find(|(k, _)| k == b"stbl")
        .map(|(_, b)| b)?;

    let mut fourcc = [0u8; 4];
    let mut channels = 2u16;
    let mut sample_rate = timescale;
    let mut stts: Vec<(u32, u32)> = Vec::new();
    let mut stsc: Vec<(u32, u32, u32)> = Vec::new();
    let mut stsz: Vec<u32> = Vec::new();
    let mut chunk_offsets: Vec<u64> = Vec::new();
    let mut sync_samples: Vec<u32> = Vec::new();

    for (kind, body) in iter_boxes(stbl) {
        match &kind {
            b"stsd" if body.len() >= 16 => {
                let entry_hdr = &body[8..];
                if entry_hdr.len() >= 36 {
                    fourcc = [entry_hdr[4], entry_hdr[5], entry_hdr[6], entry_hdr[7]];
                    channels = read_u16_be(&entry_hdr[24..]).max(1);
                    let sr_fixed = read_u32_be(&entry_hdr[32..36]);
                    if entry_hdr.len() >= 36 && (sr_fixed >> 16) > 0 {
                        sample_rate = sr_fixed >> 16;
                    }
                }
            }
            b"stts" if body.len() >= 8 => {
                let n = read_u32_be(&body[4..]) as usize;
                let mut p = 8;
                for _ in 0..n {
                    if p + 8 > body.len() {
                        break;
                    }
                    stts.push((read_u32_be(&body[p..]), read_u32_be(&body[p + 4..])));
                    p += 8;
                }
            }
            b"stsc" if body.len() >= 8 => {
                let n = read_u32_be(&body[4..]) as usize;
                let mut p = 8;
                for _ in 0..n {
                    if p + 12 > body.len() {
                        break;
                    }
                    stsc.push((
                        read_u32_be(&body[p..]),
                        read_u32_be(&body[p + 4..]),
                        read_u32_be(&body[p + 8..]),
                    ));
                    p += 12;
                }
            }
            b"stsz" if body.len() >= 12 => {
                let uniform = read_u32_be(&body[4..]);
                let count = read_u32_be(&body[8..]) as usize;
                if uniform > 0 {
                    stsz.resize(count.min(2_000_000), uniform);
                } else {
                    let mut p = 12;
                    stsz.reserve(count.min(2_000_000));
                    for _ in 0..count {
                        if p + 4 > body.len() {
                            break;
                        }
                        stsz.push(read_u32_be(&body[p..]));
                        p += 4;
                    }
                }
            }
            b"stco" if body.len() >= 8 => {
                let n = read_u32_be(&body[4..]) as usize;
                let mut p = 8;
                for _ in 0..n {
                    if p + 4 > body.len() {
                        break;
                    }
                    chunk_offsets.push(u64::from(read_u32_be(&body[p..])));
                    p += 4;
                }
            }
            b"co64" if body.len() >= 8 => {
                let n = read_u32_be(&body[4..]) as usize;
                let mut p = 8;
                for _ in 0..n {
                    if p + 8 > body.len() {
                        break;
                    }
                    chunk_offsets.push(read_u64_be(&body[p..]));
                    p += 8;
                }
            }
            b"stss" if body.len() >= 8 => {
                let n = read_u32_be(&body[4..]) as usize;
                let mut p = 8;
                for _ in 0..n {
                    if p + 4 > body.len() {
                        break;
                    }
                    sync_samples.push(read_u32_be(&body[p..]));
                    p += 4;
                }
            }
            _ => {}
        }
    }

    let codec = match &fourcc {
        b"ec-3" | b"ac-3" => Mp4AudioCodec::Eac3,
        b"ac-4" => Mp4AudioCodec::Ac4,
        b"av3a" => Mp4AudioCodec::Av3a,
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" | b"dtsx" => Mp4AudioCodec::UnsupportedDts,
        _ => Mp4AudioCodec::Other(fourcc),
    };

    let samples = build_sample_table(&stts, &stsc, &stsz, &chunk_offsets, &sync_samples)?;
    if duration_ticks == 0
        && let Some(last) = samples.last()
    {
        duration_ticks = last.pts_ticks + u64::from(last.duration_ticks);
    }

    duration_ticks = if let Some(duration) = edit_duration {
        u64::try_from(u128::from(duration) * u128::from(timescale) / u128::from(movie_timescale))
            .ok()?
    } else {
        duration_ticks.saturating_sub(edit_media_start_ticks)
    };
    Some(Mp4AudioTrack {
        codec,
        fourcc,
        timescale: timescale.max(1),
        duration_ticks,
        sample_rate: sample_rate.max(8_000),
        channels,
        edit_media_start_ticks,
        samples,
    })
}

fn validate_edit_list(body: &[u8]) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "only a single unit-rate, nonempty MP4 edit is supported",
        )
    };
    if body.len() < 8 || body[0] > 1 || read_u32_be(&body[4..]) != 1 {
        return Err(invalid());
    }
    let (length, media, rate) = if body[0] == 1 {
        if body.len() != 28 {
            return Err(invalid());
        }
        (
            read_u64_be(&body[8..]),
            i64::from_be_bytes(body[16..24].try_into().unwrap()),
            &body[24..28],
        )
    } else {
        if body.len() != 20 {
            return Err(invalid());
        }
        (
            u64::from(read_u32_be(&body[8..])),
            i64::from(i32::from_be_bytes(body[12..16].try_into().unwrap())),
            &body[16..20],
        )
    };
    if length == 0 || media < 0 || rate != [0, 1, 0, 0] {
        return Err(invalid());
    }
    Ok(())
}

fn parse_elst_first_media_start(body: &[u8]) -> Option<u64> {
    if body.len() < 8 {
        return None;
    }
    let version = body[0];
    let count = read_u32_be(&body[4..]) as usize;
    let mut p = 8;
    for _ in 0..count {
        if version == 1 {
            if p + 20 > body.len() {
                break;
            }
            let media_time = i64::from_be_bytes(body[p + 8..p + 16].try_into().ok()?);
            p += 20;
            if media_time >= 0 {
                return Some(media_time as u64);
            }
        } else {
            if p + 12 > body.len() {
                break;
            }
            let media_time = i32::from_be_bytes(body[p + 4..p + 8].try_into().ok()?);
            p += 12;
            if media_time >= 0 {
                return Some(media_time as u64);
            }
        }
    }
    None
}

fn build_sample_table(
    stts: &[(u32, u32)],
    stsc: &[(u32, u32, u32)],
    stsz: &[u32],
    chunk_offsets: &[u64],
    sync_samples: &[u32],
) -> Option<Vec<Mp4SampleEntry>> {
    if stsz.is_empty() {
        return Some(Vec::new());
    }
    if chunk_offsets.is_empty() || stsc.is_empty() {
        return None;
    }

    if stsc[0].0 != 1
        || stsc.iter().any(|entry| entry.1 == 0 || entry.2 != 1)
        || stsc.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        || stts.iter().any(|entry| entry.1 == 0)
        || stts.iter().map(|entry| u64::from(entry.0)).sum::<u64>() != stsz.len() as u64
    {
        return None;
    }
    let mut durations = Vec::with_capacity(stsz.len());
    for &(count, delta) in stts {
        for _ in 0..count {
            if durations.len() >= stsz.len() {
                break;
            }
            durations.push(delta);
        }
    }
    while durations.len() < stsz.len() {
        durations.push(*durations.last().unwrap_or(&1024));
    }

    let mut out = Vec::with_capacity(stsz.len());
    let mut sample_idx = 0usize;
    let mut pts = 0u64;
    let mut sync_cursor = 0usize;

    for (chunk_zero_idx, &chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_one_idx = (chunk_zero_idx + 1) as u32;
        // Find active stsc entry
        let mut spc = stsc[0].1;
        for entry in stsc {
            if entry.0 <= chunk_one_idx {
                spc = entry.1;
            } else {
                break;
            }
        }
        let mut offset = chunk_off;
        for _ in 0..spc {
            if sample_idx >= stsz.len() {
                return Some(out);
            }
            let size = stsz[sample_idx];
            let dur = durations[sample_idx];
            let sample_num = (sample_idx + 1) as u32;
            let is_sync = if sync_samples.is_empty() {
                true
            } else {
                while sync_cursor < sync_samples.len() && sync_samples[sync_cursor] < sample_num {
                    sync_cursor += 1;
                }
                sync_samples.get(sync_cursor) == Some(&sample_num)
            };
            out.push(Mp4SampleEntry {
                offset,
                size,
                pts_ticks: pts,
                duration_ticks: dur,
                is_sync,
            });
            offset = offset.checked_add(u64::from(size))?;
            pts = pts.checked_add(u64::from(dur))?;
            sample_idx += 1;
        }
    }

    (sample_idx == stsz.len()).then_some(out)
}

fn iter_boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        if pos + 8 > data.len() {
            return None;
        }
        let size32 = read_u32_be(&data[pos..]) as usize;
        let kind = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        let (size, hdr) = match size32 {
            0 => (data.len() - pos, 8),
            1 => {
                if pos + 16 > data.len() {
                    return None;
                }
                (read_u64_be(&data[pos + 8..]) as usize, 16)
            }
            s => (s, 8),
        };
        if size < hdr || size > data.len() - pos {
            return None;
        }
        let body = &data[pos + hdr..pos + size];
        pos += size;
        Some((kind, body))
    })
}

#[inline]
fn read_u16_be(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

#[inline]
fn read_u32_be(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn read_u64_be(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_table_rejects_overflow_and_incomplete_or_ambiguous_tables() {
        assert!(
            build_sample_table(&[(1, 1024)], &[(1, 1, 1)], &[8], &[u64::MAX - 3], &[]).is_none()
        );
        assert!(build_sample_table(&[(2, 1024)], &[(1, 1, 1)], &[8, 8], &[0], &[]).is_none());
        assert!(build_sample_table(&[], &[(1, 1, 1)], &[8], &[0], &[]).is_none());
        assert!(build_sample_table(&[(1, 1024)], &[(2, 1, 1)], &[8], &[0], &[]).is_none());
        assert!(build_sample_table(&[(1, 1024)], &[(1, 1, 2)], &[8], &[0], &[]).is_none());
        let table = build_sample_table(&[(2, 1024)], &[(1, 2, 1)], &[8, 9], &[16], &[]).unwrap();
        assert_eq!(table.len(), 2);
        assert_eq!(table[1].offset, 24);
        assert_eq!(table[1].pts_ticks, 1024);
    }
}

#[cfg(test)]
mod container_tests {
    use super::*;
    use std::io::Cursor;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut data = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        data.extend_from_slice(kind);
        data.extend_from_slice(body);
        data
    }
    fn edit(valid: bool) -> Vec<u8> {
        let mut body = vec![0; 20];
        body[4..8].copy_from_slice(&1u32.to_be_bytes());
        body[8..12].copy_from_slice(&1000u32.to_be_bytes());
        body[12..16].copy_from_slice(&480u32.to_be_bytes());
        body[16..20].copy_from_slice(&if valid { 65536u32 } else { 131072u32 }.to_be_bytes());
        atom(b"edts", &atom(b"elst", &body))
    }
    fn track(codec: &[u8; 4], valid_edit: bool) -> Vec<u8> {
        let mut mdhd = vec![0; 24];
        mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        mdhd[16..20].copy_from_slice(&96000u32.to_be_bytes());
        let mut hdlr = vec![0; 12];
        hdlr[8..12].copy_from_slice(b"soun");
        let mut entry = vec![0; 36];
        entry[0..4].copy_from_slice(&36u32.to_be_bytes());
        entry[4..8].copy_from_slice(codec);
        entry[24..26].copy_from_slice(&2u16.to_be_bytes());
        entry[32..36].copy_from_slice(&(48000u32 << 16).to_be_bytes());
        let mut stsd = vec![0; 8];
        stsd[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsd.extend(entry);
        let mdia = [
            atom(b"mdhd", &mdhd),
            atom(b"hdlr", &hdlr),
            atom(b"minf", &atom(b"stbl", &atom(b"stsd", &stsd))),
        ]
        .concat();
        atom(b"trak", &[edit(valid_edit), atom(b"mdia", &mdia)].concat())
    }
    #[test]
    fn specialized_edit_validation_does_not_reject_mainstream_or_video_tracks() {
        let mainstream = atom(b"moov", &track(b"mp4a", false));
        assert!(
            parse_mp4_audio_track(&mut Cursor::new(mainstream))
                .unwrap()
                .is_some()
        );
        let specialized = atom(b"moov", &track(b"ec-3", false));
        assert_eq!(
            parse_mp4_audio_track(&mut Cursor::new(specialized))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        let video = atom(b"trak", &edit(false));
        let specialized = atom(b"moov", &[video, track(b"ec-3", true)].concat());
        let parsed = parse_mp4_audio_track(&mut Cursor::new(specialized.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.edit_media_start_ticks, 480);
        assert_eq!(parsed.duration_ticks, 48000);
        let fragmented = [specialized, atom(b"moof", &[])].concat();
        assert_eq!(
            parse_mp4_audio_track(&mut Cursor::new(fragmented))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
    }
}
