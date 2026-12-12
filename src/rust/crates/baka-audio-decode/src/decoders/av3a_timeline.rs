//! MP4 presentation edits for the selected AV3A track, in decoded sample frames.
//! Decode history stays on the coded timeline; edits only map emitted PCM bytes.

const MAX_EDITS: usize = 64;
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Segment {
    pub frames: u64,
    pub media_start: Option<u64>,
}

#[derive(Clone, Default)]
pub(super) struct Timeline {
    movie_scale: u32,
    media_scale: u32,
    edits: Vec<(u64, Option<u64>)>,
}

struct Atom<'a> {
    kind: &'a [u8],
    body: &'a [u8],
    whole: &'a [u8],
}

fn atom(bytes: &[u8], remaining: u64) -> Result<Option<(Atom<'_>, usize)>> {
    if bytes.len() < 8 {
        return Ok(None);
    }
    let short = u32::from_be_bytes(bytes[..4].try_into().unwrap());
    let (size, header) = match short {
        0 => (remaining, 8),
        1 if bytes.len() < 16 => return Ok(None),
        1 => (u64::from_be_bytes(bytes[8..16].try_into().unwrap()), 16),
        value => (u64::from(value), 8),
    };
    if size < header as u64 || size > remaining {
        return Err("Invalid AV3A MP4 timeline box".into());
    }
    if size > bytes.len() as u64 {
        return Ok(None);
    }
    let size = size as usize;
    Ok(Some((
        Atom {
            kind: &bytes[4..8],
            body: &bytes[header..size],
            whole: &bytes[..size],
        },
        size,
    )))
}

fn children(mut bytes: &[u8]) -> Result<Vec<Atom<'_>>> {
    let mut result = Vec::new();
    while !bytes.is_empty() {
        if result.len() >= 100_000 {
            return Err("AV3A MP4 timeline box count exceeds limit".into());
        }
        let (entry, size) =
            atom(bytes, bytes.len() as u64)?.ok_or("Truncated AV3A MP4 timeline metadata")?;
        result.push(entry);
        bytes = &bytes[size..];
    }
    Ok(result)
}

fn scale(body: &[u8]) -> Result<u32> {
    let offset = match body.first() {
        Some(0) => 12,
        Some(1) => 20,
        _ => return Err("Unsupported AV3A MP4 timeline header".into()),
    };
    let value = body
        .get(offset..offset + 4)
        .ok_or("Truncated AV3A MP4 timeline header")?;
    let value = u32::from_be_bytes(value.try_into().unwrap());
    if value == 0 {
        return Err("Invalid AV3A MP4 timeline timescale".into());
    }
    Ok(value)
}

impl Timeline {
    /// RangeProbe responses begin on top-level box boundaries. Partial boxes
    /// are revisited in full; never interpret a partial moov as absent edits.
    pub fn inspect(mut bytes: &[u8], mut remaining: u64) -> Result<Option<Self>> {
        while let Some((entry, size)) = atom(bytes, remaining)? {
            if entry.kind == b"moov" {
                return Self::moov(entry.body).map(Some);
            }
            remaining -= size as u64;
            bytes = &bytes[size..];
        }
        Ok(None)
    }

    fn moov(bytes: &[u8]) -> Result<Self> {
        let boxes = children(bytes)?;
        let mut result = Self::default();
        let mut movie_seen = false;
        for entry in &boxes {
            if entry.kind == b"mvhd" {
                if movie_seen {
                    return Err("Duplicate AV3A MP4 movie header".into());
                }
                movie_seen = true;
                result.movie_scale = scale(entry.body)?;
            }
        }
        // Match the container reader's first AV3A track. Edits on video or other
        // audio tracks must never alter this track's presentation.
        for entry in boxes.iter().filter(|entry| entry.kind == b"trak") {
            if !av3a_entry(entry.whole, false, 0) {
                continue;
            }
            let track = children(entry.body)?;
            let mut audio = false;
            for media in track.iter().filter(|entry| entry.kind == b"mdia") {
                for handler in children(media.body)?
                    .iter()
                    .filter(|entry| entry.kind == b"hdlr")
                {
                    audio |= handler.body.get(8..12) == Some(b"soun");
                }
            }
            if !audio {
                continue;
            }
            let mut edit_list = None;
            for entry in track {
                match entry.kind {
                    b"edts" => {
                        let edits = children(entry.body)?;
                        for edit in edits.iter().filter(|entry| entry.kind == b"elst") {
                            if edit_list.replace(edit.body).is_some() {
                                return Err("Duplicate AV3A MP4 edit list".into());
                            }
                        }
                    }
                    b"mdia" => {
                        for header in children(entry.body)?
                            .iter()
                            .filter(|entry| entry.kind == b"mdhd")
                        {
                            if result.media_scale != 0 {
                                return Err("Duplicate AV3A MP4 media header".into());
                            }
                            result.media_scale = scale(header.body)?;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(body) = edit_list {
                result.parse_edits(body)?;
            }
            return Ok(result);
        }
        Err("no AV3A audio track".into())
    }

    fn parse_edits(&mut self, body: &[u8]) -> Result<()> {
        if body.len() < 8 || body[1..4] != [0, 0, 0] {
            return Err("Invalid AV3A MP4 edit list".into());
        }
        let width = match body[0] {
            0 => 12,
            1 => 20,
            _ => return Err("Unsupported AV3A MP4 edit version".into()),
        };
        let count = u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize;
        if count > MAX_EDITS || body.len() != 8 + count * width {
            return Err("Invalid AV3A MP4 edit count".into());
        }
        for entry in body[8..].chunks_exact(width) {
            if entry[width - 4..] != [0, 1, 0, 0] {
                return Err("AV3A MP4 edit rate unsupported".into());
            }
            let (duration, media) = if width == 12 {
                (
                    u64::from(u32::from_be_bytes(entry[..4].try_into().unwrap())),
                    i64::from(i32::from_be_bytes(entry[4..8].try_into().unwrap())),
                )
            } else {
                (
                    u64::from_be_bytes(entry[..8].try_into().unwrap()),
                    i64::from_be_bytes(entry[8..16].try_into().unwrap()),
                )
            };
            let media = match media {
                -1 => None,
                n if n >= 0 => Some(n as u64),
                _ => return Err("Invalid AV3A MP4 edit media time".into()),
            };
            if duration == 0 && (count != 1 || media.is_none()) {
                return Err("Invalid AV3A MP4 edit duration".into());
            }
            self.edits.push((duration, media));
        }
        Ok(())
    }

    pub fn segments(&self, rate: u32, coded_frames: u64) -> Result<Vec<Segment>> {
        if self.edits.is_empty() {
            return Ok(vec![Segment {
                frames: coded_frames,
                media_start: Some(0),
            }]);
        }
        if rate == 0 || coded_frames == 0 || self.movie_scale == 0 || self.media_scale == 0 {
            return Err("Invalid AV3A MP4 edit timescale".into());
        }
        let mut result = Vec::new();
        let mut ticks = 0u128;
        let mut previous = 0u128;
        // Round cumulative presentation boundaries, not each duration, so many
        // movie ticks do not accumulate sample drift. Only final coded EOF can
        // absorb a movie tick: real muxers ceil the segment duration to the
        // movie clock (rather than rounding it to the nearest tick).
        for (index, &(duration, media_ticks)) in self.edits.iter().enumerate() {
            // media_time belongs to the track clock, independently of the movie
            // clock and decoded sample rate. Quantize its position to the nearest
            // PCM frame, using the same half-up rule as presentation boundaries.
            let media_start = media_ticks
                .map(|ticks| {
                    u64::try_from(
                        (u128::from(ticks) * u128::from(rate) + u128::from(self.media_scale) / 2)
                            / u128::from(self.media_scale),
                    )
                    .map_err(|_| "AV3A MP4 edit media time exceeds limit".to_owned())
                })
                .transpose()?;
            ticks += u128::from(duration);
            let boundary = (ticks * u128::from(rate) + u128::from(self.movie_scale) / 2)
                / u128::from(self.movie_scale);
            let mut frames = u64::try_from(boundary - previous)
                .map_err(|_| "AV3A MP4 edit duration exceeds limit")?;
            previous = boundary;
            if let Some(start) = media_start {
                let available = coded_frames
                    .checked_sub(start)
                    .filter(|n| *n > 0)
                    .ok_or("AV3A MP4 edit exceeds coded samples")?;
                if duration == 0 {
                    frames = available;
                }
                if frames > available {
                    let tolerance = u64::from(rate).div_ceil(u64::from(self.movie_scale));
                    if index + 1 != self.edits.len() || frames - available > tolerance {
                        return Err("AV3A MP4 edit exceeds coded samples".into());
                    }
                    frames = available;
                }
            }
            if frames == 0 {
                return Err("Empty AV3A MP4 edit presentation".into());
            }
            result.push(Segment {
                frames,
                media_start,
            });
        }
        Ok(result)
    }
}

fn av3a_entry(mut bytes: &[u8], entries: bool, depth: u8) -> bool {
    if depth > 8 {
        return false;
    }
    while let Ok(Some((entry, size))) = atom(bytes, bytes.len() as u64) {
        if entries && entry.kind == b"av3a" {
            return true;
        }
        let found = match entry.kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                av3a_entry(entry.body, false, depth + 1)
            }
            b"stsd" => entry
                .body
                .get(8..)
                .is_some_and(|b| av3a_entry(b, true, depth + 1)),
            _ => false,
        };
        if found {
            return true;
        }
        bytes = &bytes[size..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [
            ((body.len() + 8) as u32).to_be_bytes().as_slice(),
            kind,
            body,
        ]
        .concat()
    }
    fn list(version: u8, edits: &[(u64, i64, u32)]) -> Vec<u8> {
        let mut out = vec![version, 0, 0, 0];
        out.extend_from_slice(&(edits.len() as u32).to_be_bytes());
        for &(duration, media, rate) in edits {
            if version == 0 {
                out.extend_from_slice(&(duration as u32).to_be_bytes());
                out.extend_from_slice(&(media as i32).to_be_bytes());
            } else {
                out.extend_from_slice(&duration.to_be_bytes());
                out.extend_from_slice(&media.to_be_bytes());
            }
            out.extend_from_slice(&rate.to_be_bytes());
        }
        out
    }
    fn header(scale: u32) -> Vec<u8> {
        [[0; 12].as_slice(), &scale.to_be_bytes()].concat()
    }
    fn moov(edits: &[u8], unrelated: bool) -> Vec<u8> {
        let entry = atom(b"av3a", &[0; 28]);
        let stsd = atom(
            b"stsd",
            &[&[0, 0, 0, 0, 0, 0, 0, 1], entry.as_slice()].concat(),
        );
        let mdia = atom(
            b"mdia",
            &[
                atom(b"mdhd", &header(44100)),
                atom(b"hdlr", &[&[0; 8][..], b"soun"].concat()),
                atom(b"minf", &atom(b"stbl", &stsd)),
            ]
            .concat(),
        );
        let track = atom(
            b"trak",
            &[mdia, atom(b"edts", &atom(b"elst", edits))].concat(),
        );
        let mut content = atom(b"mvhd", &header(1000));
        if unrelated {
            content.extend(atom(b"trak", &atom(b"edts", &atom(b"elst", b"invalid"))));
        }
        content.extend(track);
        atom(b"moov", &content)
    }

    #[test]
    fn rate_one_edits_map_trim_gaps_and_repeated_media_for_both_versions() {
        for version in [0, 1] {
            let bytes = moov(
                &list(
                    version,
                    &[(10, -1, 0x10000), (20, 123, 0x10000), (10, 0, 0x10000)],
                ),
                true,
            );
            let timeline = Timeline::inspect(&bytes, bytes.len() as u64)
                .unwrap()
                .unwrap();
            assert_eq!(
                timeline.segments(44100, 4096).unwrap(),
                vec![
                    Segment {
                        frames: 441,
                        media_start: None
                    },
                    Segment {
                        frames: 882,
                        media_start: Some(123)
                    },
                    Segment {
                        frames: 441,
                        media_start: Some(0)
                    },
                ]
            );
            assert_eq!(
                timeline.segments(48000, 4096).unwrap()[1].media_start,
                Some(134)
            );
        }
    }

    #[test]
    fn cumulative_rounding_and_remaining_duration_are_bounded() {
        let independent = Timeline {
            movie_scale: 1000,
            media_scale: 90000,
            edits: vec![(20, Some(1800))],
        };
        assert_eq!(
            independent.segments(48000, 4096).unwrap(),
            vec![Segment {
                frames: 960,
                media_start: Some(960),
            }]
        );
        // Real finite AV3A MP4: 189452ms rounds 17 samples past coded EOF.
        let real = Timeline {
            movie_scale: 1000,
            media_scale: 44100,
            edits: vec![(189452, Some(0))],
        };
        assert_eq!(real.segments(44100, 8354816).unwrap()[0].frames, 8354816);
        let supplied = Timeline {
            movie_scale: 1000,
            media_scale: 44100,
            edits: vec![(250103, Some(0))],
        };
        assert_eq!(
            supplied.segments(44100, 11029504).unwrap()[0].frames,
            11029504
        );
        let mut boundary = Timeline {
            movie_scale: 1000,
            media_scale: 44100,
            edits: vec![(10, Some(0))],
        };
        assert_eq!(boundary.segments(44100, 396).unwrap()[0].frames, 396);
        assert!(boundary.segments(44100, 395).is_err());
        boundary.edits.push((1, None));
        assert!(boundary.segments(44100, 396).is_err());
        let timeline = Timeline {
            movie_scale: 1000,
            media_scale: 44100,
            edits: vec![(1, None); 10],
        };
        let spans = timeline.segments(44100, 4096).unwrap();
        assert_eq!(spans.iter().map(|s| s.frames).sum::<u64>(), 441);
        let mut timeline = Timeline {
            movie_scale: 1000,
            media_scale: 44100,
            edits: vec![(91, Some(100))],
        };
        assert_eq!(timeline.segments(44100, 4096).unwrap()[0].frames, 3996);
        timeline.edits[0].0 = 92;
        assert!(timeline.segments(44100, 4096).is_err());
        timeline.edits[0].0 = 0;
        assert_eq!(timeline.segments(44100, 4096).unwrap()[0].frames, 3996);
        timeline.edits[0].1 = Some(4096);
        assert!(timeline.segments(44100, 4096).is_err());
    }

    #[test]
    fn partial_moov_is_not_accepted_and_invalid_edits_fail_closed() {
        let bytes = moov(&list(0, &[(10, 0, 0x10000)]), false);
        for size in [0, 7, 8, bytes.len() - 1] {
            assert!(
                Timeline::inspect(&bytes[..size], bytes.len() as u64)
                    .unwrap()
                    .is_none()
            );
        }
        for edits in [
            list(0, &[(10, -2, 0x10000)]),
            list(0, &[(10, 0, 0)]),
            list(0, &[(0, -1, 0x10000)]),
            list(0, &[(0, 0, 0x10000), (10, 0, 0x10000)]),
            list(0, &[(10, 0, 0x10000); MAX_EDITS + 1]),
            list(2, &[(10, 0, 0x10000)]),
            vec![0; 7],
        ] {
            let bytes = moov(&edits, false);
            assert!(Timeline::inspect(&bytes, bytes.len() as u64).is_err());
        }
        let no_edits = Timeline::default().segments(44100, 4096).unwrap();
        assert_eq!(
            no_edits,
            vec![Segment {
                frames: 4096,
                media_start: Some(0)
            }]
        );
    }
}
