use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::apple) struct Sample {
    pub offset: u64,
    pub size: u32,
    pub duration: u32,
    pub patterns: Vec<(u16, u32)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::apple) struct Fragment {
    pub samples: Vec<Sample>,
    pub time: Option<u64>,
}

pub(in crate::apple) fn fragment(
    data: &[u8],
    remote: u64,
    segment_len: u64,
    init: &Init,
) -> Result<Fragment> {
    let mut position = 0;
    let moof = loop {
        let (size, h) = head(bytes(data, position, data.len().saturating_sub(position))?)?;
        if position + size > data.len() {
            return Err("apple_truncated_moof".into());
        }
        let b = BoxRef {
            kind: &data[position + 4..position + 8],
            bytes: &data[position..position + size],
            body: &data[position + h..position + size],
        };
        if b.kind == b"moof" {
            break b;
        }
        position += size;
    };
    let moof_start = position;
    position += moof.bytes.len();
    let (mdat_start, mdat_end) = loop {
        let d = bytes(data, position, data.len().saturating_sub(position))?;
        let (size, h) = head(d)?;
        if d.get(4..8) == Some(b"mdat") {
            break (
                position + h,
                position.checked_add(size).ok_or("apple_mp4_overflow")?,
            );
        }
        if !matches!(d.get(4..8), Some(b"emsg" | b"prft")) {
            return Err("apple_missing_mdat".into());
        }
        bytes(data, position, size)?;
        position += size;
    };
    if mdat_end as u64 > segment_len {
        return Err("apple_mdat_outside_segment".into());
    }
    let trafs: Vec<_> = boxes(moof.body)?
        .into_iter()
        .filter(|b| b.kind == b"traf")
        .collect();
    if trafs.len() != 1 {
        return Err("apple_multiple_fragment_tracks".into());
    }
    let traf = trafs[0];
    let tfhd = child(traf.body, b"tfhd")?;
    if u32_at(tfhd.body, 4)? != init.track {
        return Err("apple_track_changed".into());
    }
    let flags = u32_at(tfhd.body, 0)? & 0xffffff;
    if flags & 0x10000 != 0 {
        return Err("apple_empty_fragment".into());
    }
    let mut p = 8;
    let origin = if flags & 1 != 0 {
        let n = u64_at(tfhd.body, p)?;
        p += 8;
        n
    } else {
        remote + moof_start as u64
    };
    let description = if flags & 2 != 0 {
        let description = u32_at(tfhd.body, p)?;
        p += 4;
        description
    } else {
        init.default_description
    };
    if !(1..=init.description_count).contains(&description) {
        return Err("apple_sample_description_changed".into());
    }
    let dur = if flags & 8 != 0 {
        let n = u32_at(tfhd.body, p)?;
        p += 4;
        n
    } else {
        init.default_duration
    };
    let size = if flags & 16 != 0 {
        let n = u32_at(tfhd.body, p)?;
        p += 4;
        n
    } else {
        init.default_size
    };
    if flags & 32 != 0 {
        u32_at(tfhd.body, p)?;
    }
    let time = if let Ok(b) = child(traf.body, b"tfdt") {
        Some(if b.body.first() == Some(&1) {
            u64_at(b.body, 4)?
        } else {
            u32_at(b.body, 4)? as u64
        })
    } else {
        None
    };
    let mut samples: Vec<Sample> = vec![];
    let mut cursor = mdat_start as u64;
    for trun in boxes(traf.body)?.into_iter().filter(|b| b.kind == b"trun") {
        let f = u32_at(trun.body, 0)? & 0xffffff;
        let count = u32_at(trun.body, 4)? as usize;
        if count == 0 || count > 100000 || samples.len() + count > 100000 {
            return Err("apple_sample_count_limit".into());
        }
        let mut at = 8;
        if f & 1 != 0 {
            let delta = u32_at(trun.body, at)? as i32 as i64;
            at += 4;
            cursor = u64::try_from(origin as i128 + delta as i128 - remote as i128)
                .map_err(|_| "apple_invalid_sample_offset")?;
        }
        if f & 4 != 0 {
            u32_at(trun.body, at)?;
            at += 4;
        }
        for _ in 0..count {
            let duration = if f & 0x100 != 0 {
                let n = u32_at(trun.body, at)?;
                at += 4;
                n
            } else {
                dur
            };
            let n = if f & 0x200 != 0 {
                let n = u32_at(trun.body, at)?;
                at += 4;
                n
            } else {
                size
            };
            if f & 0x400 != 0 {
                u32_at(trun.body, at)?;
                at += 4;
            }
            if f & 0x800 != 0 {
                if u32_at(trun.body, at)? != 0 {
                    return Err("apple_audio_composition_offset".into());
                }
                at += 4;
            }
            if n == 0 || n as u64 > MAX_SAMPLE {
                return Err("apple_missing_sample_size".into());
            }
            let duration = if duration == 0 && init.codec == "alac" {
                init.frame
            } else {
                duration
            };
            if duration == 0 {
                return Err("apple_missing_sample_duration".into());
            }
            if cursor < mdat_start as u64
                || cursor
                    .checked_add(n as u64)
                    .is_none_or(|e| e > mdat_end as u64)
            {
                return Err("apple_sample_outside_mdat".into());
            }
            samples.push(Sample {
                offset: cursor,
                size: n,
                duration,
                patterns: vec![],
            });
            cursor += n as u64;
        }
        if at != trun.body.len() {
            return Err("apple_invalid_trun_layout".into());
        }
    }
    if samples.is_empty() {
        return Err("apple_no_samples".into());
    }
    const PIFF: &[u8] = &[
        0xa2, 0x39, 0x4f, 0x52, 0x5a, 0x9b, 0x4f, 0x14, 0xa2, 0x44, 0x6c, 0x42, 0x7c, 0x64, 0x8d,
        0xf4,
    ];
    let senc = boxes(traf.body)?.into_iter().find_map(|b| {
        if b.kind == b"senc" {
            Some(b.body)
        } else if b.kind == b"uuid" && b.body.starts_with(PIFF) {
            Some(&b.body[16..])
        } else {
            None
        }
    });
    if let Some(senc) = senc {
        let flags = u32_at(senc, 0)? & 0xffffff;
        if flags & !2 != 0 || u32_at(senc, 4)? as usize != samples.len() {
            return Err("apple_invalid_senc".into());
        }
        if flags & 2 != 0 {
            let mut found = None;
            for iv in [init.iv, 0, 8, 16] {
                if let Ok(patterns) = subsamples(&senc[8..], samples.len(), iv) {
                    found = Some(patterns);
                    break;
                }
            }
            for (sample, patterns) in samples
                .iter_mut()
                .zip(found.ok_or("apple_invalid_subsamples")?)
            {
                if patterns
                    .iter()
                    .try_fold(0u64, |a, (c, p)| a.checked_add(*c as u64 + *p as u64))
                    .is_none_or(|n| n > sample.size as u64)
                {
                    return Err("apple_subsamples_outside_sample".into());
                }
                sample.patterns = patterns;
            }
        } else if senc.len() != 8 + samples.len() * init.iv && senc.len() != 8 {
            return Err("apple_invalid_senc_iv".into());
        }
    }
    Ok(Fragment { samples, time })
}
fn subsamples(d: &[u8], count: usize, iv: usize) -> Result<Vec<Vec<(u16, u32)>>> {
    let mut at = 0;
    let mut out = vec![];
    for _ in 0..count {
        at += iv;
        let n = u16_at(d, at)? as usize;
        at += 2;
        if n > 4096 || n > d.len().saturating_sub(at) / 6 {
            return Err("apple_invalid_subsample_count".into());
        }
        let mut patterns = vec![];
        for _ in 0..n {
            patterns.push((u16_at(d, at)?, u32_at(d, at + 2)?));
            at += 6;
        }
        out.push(patterns);
    }
    if at != d.len() {
        return Err("apple_trailing_senc_data".into());
    }
    Ok(out)
}
