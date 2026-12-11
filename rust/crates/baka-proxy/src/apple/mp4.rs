//! Bounded single-audio-track fMP4 -> flat MP4. Ported behavior from kunyin
//! FairplayMp4/AppleInitSegment/AppleMoovBuilder at a76f2f3 (MIT).
use super::*;
mod fragment;
mod header;
pub(super) use fragment::{Fragment, fragment};
pub(super) use header::header;

#[derive(Clone, Copy)]
pub(super) struct BoxRef<'a> {
    pub kind: &'a [u8],
    pub bytes: &'a [u8],
    pub body: &'a [u8],
}
pub(super) fn head(data: &[u8]) -> Result<(usize, usize)> {
    let size = u32_at(data, 0)? as u64;
    let (size, h) = match size {
        0 => return Err("apple_unbounded_box".into()),
        1 => (u64_at(data, 8)?, 16),
        n => (n, 8),
    };
    if size < h || size > MAX_FRAGMENT {
        return Err("apple_invalid_box_size".into());
    }
    Ok((size as usize, h as usize))
}
pub(super) fn boxes(mut data: &[u8]) -> Result<Vec<BoxRef<'_>>> {
    let mut out = vec![];
    while !data.is_empty() {
        let (n, h) = head(data)?;
        if n > data.len() || out.len() >= 100000 {
            return Err("apple_truncated_box".into());
        }
        out.push(BoxRef {
            kind: &data[4..8],
            bytes: &data[..n],
            body: &data[h..n],
        });
        data = &data[n..];
    }
    Ok(out)
}
pub(super) fn child<'a>(data: &'a [u8], kind: &[u8]) -> Result<BoxRef<'a>> {
    boxes(data)?
        .into_iter()
        .find(|b| b.kind == kind)
        .ok_or("apple_missing_mp4_box".into())
}
pub(super) fn bytes(data: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    data.get(at..at.checked_add(n).ok_or("apple_mp4_overflow")?)
        .ok_or("apple_truncated_mp4_field".into())
}
pub(super) fn u32_at(d: &[u8], a: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(bytes(d, a, 4)?.try_into().unwrap()))
}
pub(super) fn u64_at(d: &[u8], a: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(bytes(d, a, 8)?.try_into().unwrap()))
}
pub(super) fn u16_at(d: &[u8], a: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(bytes(d, a, 2)?.try_into().unwrap()))
}
pub(super) fn atom(kind: &[u8], body: impl AsRef<[u8]>) -> Vec<u8> {
    let body = body.as_ref();
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}
pub(super) fn full(kind: &[u8], body: Vec<u8>) -> Vec<u8> {
    atom(kind, [vec![0; 4], body].concat())
}
pub(super) fn cat(parts: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    parts.into_iter().flatten().collect()
}
fn container(kind: &[u8]) -> bool {
    matches!(
        kind,
        b"moov"
            | b"trak"
            | b"mdia"
            | b"minf"
            | b"stbl"
            | b"edts"
            | b"dinf"
            | b"mvex"
            | b"sinf"
            | b"schi"
            | b"wave"
    )
}

#[derive(Clone)]
pub(super) struct Init {
    pub ftyp: Vec<u8>,
    pub moov: Vec<u8>,
    pub track: u32,
    pub scale: u32,
    pub movie_scale: u32,
    pub codec: String,
    pub frame: u32,
    pub iv: usize,
    pub description_count: u32,
    pub default_description: u32,
    pub default_duration: u32,
    pub default_size: u32,
}
fn timescale(b: BoxRef<'_>) -> Result<u32> {
    u32_at(b.body, if b.body.first() == Some(&1) { 20 } else { 12 })
}

fn audio_description(entry: BoxRef<'_>) -> Result<(String, u32, usize)> {
    if u16_at(entry.body, 8)? != 0 {
        return Err("apple_unsupported_audio_sample_entry_version".into());
    }
    let config = bytes(entry.body, 28, entry.body.len().saturating_sub(28))?;
    let sinf = child(config, b"sinf")?;
    if !matches!(
        bytes(child(sinf.body, b"schm")?.body, 4, 4)?,
        b"cbcs" | b"cbc1"
    ) {
        return Err("apple_unsupported_encryption_scheme".into());
    }
    let codec = String::from_utf8(child(sinf.body, b"frma")?.body.to_vec())
        .map_err(|_| "apple_invalid_codec")?;
    if !matches!(codec.as_str(), "alac" | "mp4a" | "ec-3" | "ac-4") || entry.kind != b"enca" {
        return Err("apple_unsupported_codec".into());
    }
    let tenc = child(child(sinf.body, b"schi")?.body, b"tenc")?;
    bytes(tenc.body, 0, 24)?;
    if tenc.body[0] > 1 || (tenc.body[0] == 1 && tenc.body[5] & 15 != 0) {
        return Err("apple_unsupported_encryption_pattern".into());
    }
    let iv = tenc.body[7] as usize;
    if ![0, 8, 16].contains(&iv) {
        return Err("apple_invalid_iv_size".into());
    }
    let mut frame = 0;
    if codec == "ec-3" {
        let dec3 = child(config, b"dec3")?;
        validate_dec3_structure(dec3.body).map_err(|_| "apple_invalid_eac3_configuration")?;
    }
    if codec == "ac-4" {
        // Preserve the opaque DSI for the audio decoder. Bound its allocation and
        // require the fixed header; presentation/profile validation belongs to decoding.
        let dac4 = child(config, b"dac4")?;
        if !(3..=65536).contains(&dac4.body.len()) {
            return Err("apple_invalid_ac4_configuration".into());
        }
    }
    if codec == "alac" {
        let alac =
            child(config, b"alac").or_else(|_| child(child(config, b"wave")?.body, b"alac"))?;
        // The box body is full-box flags followed by the 24-byte ALAC cookie.
        let cookie = if alac.body.len() == 28 {
            &alac.body[4..]
        } else {
            alac.body
        };
        if cookie.len() != 24 {
            return Err("apple_invalid_alac_cookie".into());
        }
        frame = u32_at(cookie, 0)?;
        if frame == 0
            || frame > 65536
            || ![16, 20, 24, 32].contains(&cookie[5])
            || !(1..=8).contains(&cookie[9])
        {
            return Err("apple_invalid_alac_cookie".into());
        }
    }
    Ok((codec, frame, iv))
}

impl Init {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let ftyp = child(data, b"ftyp")?.bytes.to_vec();
        let moov = child(data, b"moov")?;
        let tracks: Vec<_> = boxes(moov.body)?
            .into_iter()
            .filter(|b| b.kind == b"trak")
            .collect();
        if tracks.len() != 1 {
            return Err("apple_requires_single_audio_track".into());
        }
        let trak = tracks[0];
        let tkhd = child(trak.body, b"tkhd")?;
        let track = u32_at(
            tkhd.body,
            if tkhd.body.first() == Some(&1) {
                20
            } else {
                12
            },
        )?;
        let mdia = child(trak.body, b"mdia")?;
        if bytes(child(mdia.body, b"hdlr")?.body, 8, 4)? != b"soun" {
            return Err("apple_requires_audio_track".into());
        }
        let scale = timescale(child(mdia.body, b"mdhd")?)?;
        let movie_scale = timescale(child(moov.body, b"mvhd")?)?;
        let stsd = child(
            child(child(mdia.body, b"minf")?.body, b"stbl")?.body,
            b"stsd",
        )?;
        let description_count = u32_at(stsd.body, 4)?;
        if !(1..=16).contains(&description_count) {
            return Err("apple_sample_description_limit".into());
        }
        let entry = boxes(bytes(stsd.body, 8, stsd.body.len().saturating_sub(8))?)?;
        if entry.len() != description_count as usize {
            return Err("apple_invalid_sample_description".into());
        }
        let (codec, frame, iv) = audio_description(entry[0])?;
        let plain = transform(entry[0], 0)?;
        for other in &entry[1..] {
            if audio_description(*other)? != (codec.clone(), frame, iv)
                || transform(*other, 0)? != plain
            {
                return Err("apple_incompatible_sample_descriptions".into());
            }
        }
        if scale == 0 || movie_scale == 0 {
            return Err("apple_invalid_timescale".into());
        }
        let mut default_description = 1;
        let mut default_duration = 0;
        let mut default_size = 0;
        if let Ok(mvex) = child(moov.body, b"mvex") {
            for b in boxes(mvex.body)? {
                if b.kind == b"trex" && u32_at(b.body, 4)? == track {
                    default_description = u32_at(b.body, 8)?;
                    default_duration = u32_at(b.body, 12)?;
                    default_size = u32_at(b.body, 16)?;
                }
            }
        }
        if !(1..=description_count).contains(&default_description) {
            return Err("apple_invalid_default_sample_description".into());
        }
        let mut init = Self {
            ftyp,
            moov: vec![],
            track,
            scale,
            movie_scale,
            codec,
            frame,
            iv,
            description_count,
            default_description,
            default_duration,
            default_size,
        };
        init.moov = transform(moov, 0)?;
        Ok(init)
    }
}
fn transform(b: BoxRef<'_>, depth: usize) -> Result<Vec<u8>> {
    if depth > 16 {
        return Err("apple_mp4_depth".into());
    }
    if matches!(b.kind, b"pssh" | b"sinf") {
        return Ok(vec![]);
    }
    if matches!(b.kind, b"sgpd" | b"sbgp") && matches!(bytes(b.body, 4, 4)?, b"seig" | b"seam") {
        return Ok(vec![]);
    }
    if b.kind == b"stsd" {
        let entries = boxes(bytes(b.body, 8, b.body.len().saturating_sub(8))?)?;
        let entry = entries.first().ok_or("apple_invalid_sample_description")?;
        // Equivalent encrypted descriptions differ only in removed protection
        // metadata. Flat MP4 chunks all refer to this single clear description.
        return Ok(atom(
            b"stsd",
            [
                bytes(b.body, 0, 4)?.to_vec(),
                1u32.to_be_bytes().to_vec(),
                transform(*entry, depth + 1)?,
            ]
            .concat(),
        ));
    }
    let (skip, kind) = if b.kind == b"enca" {
        let config = bytes(b.body, 28, b.body.len().saturating_sub(28))?;
        (28, child(child(config, b"sinf")?.body, b"frma")?.body)
    } else if container(b.kind) {
        (0, b.kind)
    } else {
        return Ok(b.bytes.to_vec());
    };
    if kind.len() != 4 {
        return Err("apple_invalid_sample_format".into());
    }
    let mut body = bytes(b.body, 0, skip)?.to_vec();
    for c in boxes(bytes(b.body, skip, b.body.len().saturating_sub(skip))?)? {
        body.extend(transform(c, depth + 1)?);
    }
    Ok(atom(kind, body))
}

// ETSI TS 102 366 F.6: bounded EC3SpecificBox syntax only; player owns decoding.
fn validate_dec3_structure(data: &[u8]) -> Result<()> {
    if data.len() < 5 || data.len() > 256 {
        return Err("apple_invalid_eac3_configuration".into());
    }
    let mut bit = 0usize;
    let mut read = |count: usize| -> Result<u32> {
        let mut value = 0;
        for _ in 0..count {
            let byte = *data
                .get(bit / 8)
                .ok_or("apple_invalid_eac3_configuration")?;
            value = (value << 1) | ((byte >> (7 - bit % 8)) & 1) as u32;
            bit += 1;
        }
        Ok(value)
    };
    read(13)?;
    let streams = read(3)? + 1;
    for _ in 0..streams {
        if read(2)? == 3 {
            return Err("apple_invalid_eac3_configuration".into());
        }
        read(5)?; // bsid
        read(5)?; // reserved/asvc/bsmod
        read(3)?; // acmod
        read(1)?; // lfeon
        read(3)?; // reserved
        if read(4)? > 0 {
            read(9)?;
        } else {
            read(1)?;
        }
    }
    // Optional extension: seven reserved bits, extension flag, complexity byte.
    let consumed = bit / 8;
    if data.len() > consumed {
        if data[consumed] & 0x7f != 0
            || data.len() != consumed + if data[consumed] & 0x80 != 0 { 2 } else { 1 }
        {
            return Err("apple_invalid_eac3_configuration".into());
        }
    }
    Ok(())
}
