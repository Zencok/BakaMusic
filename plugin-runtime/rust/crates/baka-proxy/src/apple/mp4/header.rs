use super::*;

fn duration(b: BoxRef<'_>, n: u64) -> Result<Vec<u8>> {
    let version = *b.body.first().ok_or("apple_truncated_duration")?;
    if version > 1 {
        return Err("apple_invalid_duration_version".into());
    }
    let at = match b.kind {
        b"mvhd" | b"mdhd" => {
            if version == 1 {
                24
            } else {
                16
            }
        }
        b"tkhd" => {
            if version == 1 {
                28
            } else {
                20
            }
        }
        _ => return Err("apple_invalid_duration_box".into()),
    };
    let mut body = b.body.to_vec();
    if version == 1 {
        bytes(&body, at, 8)?;
        body[at..at + 8].copy_from_slice(&n.to_be_bytes());
    } else {
        let n = u32::try_from(n).map_err(|_| "apple_duration_limit")?;
        bytes(&body, at, 4)?;
        body[at..at + 4].copy_from_slice(&n.to_be_bytes());
    }
    Ok(atom(b.kind, body))
}
fn table(kind: &[u8], entries: &[u32]) -> Vec<u8> {
    full(kind, entries.iter().flat_map(|n| n.to_be_bytes()).collect())
}
// Fragmented initialization may leave a single rate-1 edit's duration at zero
// while using media_time to express priming. Once flattened, give it the known
// remaining duration and preserve that media offset.
fn edit_duration(
    edts: BoxRef<'_>,
    media_ticks: u64,
    media_scale: u32,
    movie_scale: u32,
) -> Result<Vec<u8>> {
    let mut parts = Vec::new();
    for edit in boxes(edts.body)? {
        let body = edit.body;
        let single_rate_one_edit = edit.kind == b"elst"
            && body.get(1..4) == Some(&[0, 0, 0])
            && body.get(4..8) == Some(&1u32.to_be_bytes());
        let fields = match (body.first(), body.len()) {
            (Some(0), 20) if single_rate_one_edit && body[16..20] == [0, 1, 0, 0] => Some((
                8..12,
                i64::from(i32::from_be_bytes(body[12..16].try_into().unwrap())),
            )),
            (Some(1), 28) if single_rate_one_edit && body[24..28] == [0, 1, 0, 0] => {
                Some((8..16, i64::from_be_bytes(body[16..24].try_into().unwrap())))
            }
            _ => None,
        };
        let duration_range = fields.and_then(|(range, media_time)| {
            let duration_is_unknown = body
                .get(range.clone())
                .is_some_and(|value| value.iter().all(|byte| *byte == 0));
            (duration_is_unknown && media_time >= 0).then_some((range, media_time as u64))
        });
        if let Some((range, media_time)) = duration_range {
            if media_scale == 0 || movie_scale == 0 || media_time >= media_ticks {
                return Err("apple_invalid_edit_timeline".into());
            }
            let remaining = media_ticks - media_time;
            let movie = u64::try_from(
                (u128::from(remaining) * u128::from(movie_scale) + u128::from(media_scale) / 2)
                    / u128::from(media_scale),
            )
            .map_err(|_| "apple_duration_limit")?;
            let mut body = body.to_vec();
            if range.len() == 4 {
                body[range].copy_from_slice(
                    &u32::try_from(movie)
                        .map_err(|_| "apple_duration_limit")?
                        .to_be_bytes(),
                );
            } else {
                body[range].copy_from_slice(&movie.to_be_bytes());
            }
            parts.push(atom(edit.kind, body));
        } else {
            parts.push(edit.bytes.to_vec());
        }
    }
    Ok(atom(b"edts", cat(parts)))
}
pub(in crate::apple) fn header(init: &Init, fragments: &[Fragment]) -> Result<(Vec<u8>, u64)> {
    let samples: Vec<_> = fragments.iter().flat_map(|f| f.samples.iter()).collect();
    if samples.is_empty() || samples.len() > 2_000_000 {
        return Err("apple_track_sample_limit".into());
    }
    let size = samples
        .iter()
        .try_fold(0u64, |a, s| a.checked_add(s.size as u64))
        .ok_or("apple_track_size_limit")?;
    let ticks = samples
        .iter()
        .try_fold(0u64, |a, s| a.checked_add(s.duration as u64))
        .ok_or("apple_track_duration_limit")?;
    let movie = u64::try_from(
        (ticks as u128 * init.movie_scale as u128 + init.scale as u128 / 2) / init.scale as u128,
    )
    .map_err(|_| "apple_duration_limit")?;
    let root = child(&init.moov, b"moov")?;
    let trak = child(root.body, b"trak")?;
    let mdia = child(trak.body, b"mdia")?;
    let minf = child(mdia.body, b"minf")?;
    let stbl = child(minf.body, b"stbl")?;
    let mut runs: Vec<u32> = vec![];
    for s in &samples {
        let n = runs.len();
        if n > 0 && runs[n - 1] == s.duration {
            runs[n - 2] += 1;
        } else {
            runs.extend([1, s.duration]);
        }
    }
    let stts = table(b"stts", &[vec![runs.len() as u32 / 2], runs].concat());
    let stsz = table(
        b"stsz",
        &[
            vec![0, samples.len() as u32],
            samples.iter().map(|s| s.size).collect(),
        ]
        .concat(),
    );
    let stsc = table(b"stsc", &[1, 1, 1, 1]);
    let build = |base: u64| -> Result<Vec<u8>> {
        let mut offsets = vec![samples.len() as u32];
        let mut pos = base;
        for s in &samples {
            offsets.push(u32::try_from(pos).map_err(|_| "apple_mp4_size_limit")?);
            pos += s.size as u64;
        }
        let stbl = atom(
            b"stbl",
            cat([
                child(stbl.body, b"stsd")?.bytes.to_vec(),
                stts.clone(),
                stsz.clone(),
                stsc.clone(),
                table(b"stco", &offsets),
            ]),
        );
        let mut minf_parts = boxes(minf.body)?
            .into_iter()
            .filter(|b| b.kind != b"stbl")
            .map(|b| b.bytes.to_vec())
            .collect::<Vec<_>>();
        minf_parts.push(stbl);
        let mut mdia_parts = vec![duration(child(mdia.body, b"mdhd")?, ticks)?];
        mdia_parts.extend(
            boxes(mdia.body)?
                .into_iter()
                .filter(|b| !matches!(b.kind, b"mdhd" | b"minf"))
                .map(|b| b.bytes.to_vec()),
        );
        mdia_parts.push(atom(b"minf", cat(minf_parts)));
        let mut trak_parts = vec![duration(child(trak.body, b"tkhd")?, movie)?];
        for part in boxes(trak.body)? {
            if part.kind == b"edts" {
                trak_parts.push(edit_duration(part, ticks, init.scale, init.movie_scale)?);
            } else if !matches!(part.kind, b"tkhd" | b"mdia") {
                trak_parts.push(part.bytes.to_vec());
            }
        }
        trak_parts.push(atom(b"mdia", cat(mdia_parts)));
        Ok(atom(
            b"moov",
            cat([
                duration(child(root.body, b"mvhd")?, movie)?,
                atom(b"trak", cat(trak_parts)),
            ]),
        ))
    };
    let probe = build(0)?;
    let base = (init.ftyp.len() + probe.len() + 8) as u64;
    if base + size > u32::MAX as u64 || base > MAX_INIT {
        return Err("apple_mp4_size_limit".into());
    }
    let mut header = init.ftyp.clone();
    header.extend(build(base)?);
    header.extend(&((size + 8) as u32).to_be_bytes());
    header.extend(b"mdat");
    Ok((header, base + size))
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    #[test]
    fn materializes_zero_duration_timeline_edits_in_both_versions() {
        for version in [0u8, 1] {
            for (duration, offset, rate) in [
                (0u64, 0i64, 0x10000u32),
                (9, 0, 0x10000),
                (0, 1, 0x10000),
                (0, 2048, 0x10000),
                (0, -1, 0x10000),
                (0, 0, 0x20000),
            ] {
                let mut payload = vec![version, 0, 0, 0];
                payload.extend(1u32.to_be_bytes());
                if version == 0 {
                    payload.extend((duration as u32).to_be_bytes());
                    payload.extend((offset as i32).to_be_bytes());
                } else {
                    payload.extend(duration.to_be_bytes());
                    payload.extend(offset.to_be_bytes());
                }
                payload.extend(rate.to_be_bytes());
                let input = atom(b"edts", atom(b"elst", payload.clone()));
                let fixed = edit_duration(boxes(&input).unwrap()[0], 48000, 48000, 48000).unwrap();
                let root = boxes(&fixed).unwrap()[0];
                let output = boxes(root.body).unwrap()[0];
                if duration == 0 && offset == 0 && rate == 0x10000 {
                    if version == 0 {
                        payload[8..12].copy_from_slice(&48000u32.to_be_bytes());
                    } else {
                        payload[8..16].copy_from_slice(&48000u64.to_be_bytes());
                    }
                } else if duration == 0 && offset >= 0 && rate == 0x10000 {
                    let duration = 48000 - offset as u64;
                    if version == 0 {
                        payload[8..12].copy_from_slice(&(duration as u32).to_be_bytes());
                    } else {
                        payload[8..16].copy_from_slice(&duration.to_be_bytes());
                    }
                }
                assert_eq!(output.body, payload);
            }
        }
    }
}
