//! ASF/WMA read-only compatibility. Object extents and all allocations are bounded.
use super::{Budget, COVER_LIMIT, LIMIT, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};
const FILE_PROPERTIES: [u8; 16] = [
    0xa1, 0xdc, 0xab, 0x8c, 0x47, 0xa9, 0xcf, 0x11, 0x8e, 0xe4, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
];
const STREAM_PROPERTIES: [u8; 16] = [
    0x91, 7, 0xdc, 0xb7, 0xb7, 0xa9, 0xcf, 0x11, 0x8e, 0xe6, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
];
const CONTENT: [u8; 16] = [
    0x33, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0, 0xaa, 0, 0x62, 0xce, 0x6c,
];
const EXTENDED: [u8; 16] = [
    0x40, 0xa4, 0xd0, 0xd2, 7, 0xe3, 0xd2, 0x11, 0x97, 0xf0, 0, 0xa0, 0xc9, 0x5e, 0xa8, 0x50,
];
fn u16le(data: &[u8], pos: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        data.get(pos..pos + 2)
            .ok_or("Truncated ASF field")?
            .try_into()?,
    ))
}
fn u32le(data: &[u8], pos: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.get(pos..pos + 4)
            .ok_or("Truncated ASF field")?
            .try_into()?,
    ))
}
fn u64le(data: &[u8], pos: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(
        data.get(pos..pos + 8)
            .ok_or("Truncated ASF field")?
            .try_into()?,
    ))
}
fn text(bytes: &[u8]) -> Result<String> {
    if bytes.len() > 1024 * 1024 || bytes.len() % 2 != 0 {
        return Err("Invalid ASF text length".into());
    }
    let words = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect::<Vec<_>>();
    Ok(String::from_utf16_lossy(&words)
        .trim_end_matches('\0')
        .into())
}
fn terminated(bytes: &[u8], position: &mut usize) -> Result<String> {
    let start = *position;
    while *position + 2 <= bytes.len() {
        let end = *position;
        *position += 2;
        if bytes[end..end + 2] == [0, 0] {
            return text(&bytes[start..end]);
        }
    }
    Err("Unterminated ASF picture text".into())
}
fn value(
    result: &mut Value,
    name: &str,
    value: &[u8],
    kind: u16,
    opts: &Value,
    total: &mut usize,
) -> Result<()> {
    let normalized = name.to_ascii_lowercase();
    let field = match normalized.as_str() {
        "title" => Some("title"),
        "author" | "wm/artist" => Some("artist"),
        "wm/albumtitle" => Some("album"),
        "wm/albumartist" => Some("albumArtist"),
        "wm/lyrics" | "lyrics" => Some("lyrics"),
        _ => None,
    };
    if kind == 0 {
        if let Some(field) = field {
            let v = text(value)?;
            if !v.is_empty() {
                if result[field].as_str() == Some(v.as_str()) {
                    return Ok(());
                }
                if matches!(field, "artist" | "albumArtist") && result[field].is_string() {
                    let joined = format!("{}, {}", result[field].as_str().unwrap_or_default(), v);
                    if joined.len() > 1024 * 1024 {
                        return Err("ASF text exceeds bounds".into());
                    }
                    result[field] = json!(joined);
                } else {
                    result[field] = json!(v);
                }
            }
        }
    }
    if normalized == "wm/picture" && kind == 1 && opts["skipCovers"] != true {
        if opts["firstCoverOnly"] == true && result["pictures"].is_array() {
            return Ok(());
        }
        let size = u32le(value, 1)? as usize;
        *total += size;
        if *total > COVER_LIMIT {
            return Err("ASF pictures exceed bounds".into());
        }
        let mut p = 5;
        let mime = terminated(value, &mut p)?;
        let description = terminated(value, &mut p)?;
        let bytes = value.get(p..p + size).ok_or("Truncated ASF picture")?;
        if !result["pictures"].is_array() {
            result["pictures"] = json!([])
        }
        let pictures = result["pictures"]
            .as_array_mut()
            .ok_or("Invalid pictures")?;
        if pictures.len() >= 32 {
            return Err("Too many ASF pictures".into());
        }
        pictures.push(json!({"format":mime,"description":description,"dataBase64":STANDARD.encode(bytes),"pictureType":value[0].to_string()}));
    }
    Ok(())
}

const HEADER_EXTENSION: [u8; 16] = [
    0xb5, 0x03, 0xbf, 0x5f, 0x2e, 0xa9, 0xcf, 0x11, 0x8e, 0xe3, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
];
const METADATA: [u8; 16] = [
    0xea, 0xcb, 0xf8, 0xc5, 0xaf, 0x5b, 0x77, 0x48, 0x84, 0x67, 0xaa, 0x8c, 0x44, 0xfa, 0x4c, 0xca,
];
const LIBRARY: [u8; 16] = [
    0x94, 0x1c, 0x23, 0x44, 0x98, 0x94, 0xd1, 0x49, 0xa1, 0x41, 0x1d, 0x13, 0x4e, 0x45, 0x70, 0x54,
];
fn extension(data: &[u8], result: &mut Value, opts: &Value, total: &mut usize) -> Result<()> {
    let extent = u32le(data, 18)? as usize;
    let bytes = data
        .get(
            22..22usize
                .checked_add(extent)
                .ok_or("Invalid ASF extension size")?,
        )
        .ok_or("Truncated ASF extension")?;
    let mut p = 0;
    let mut count = 0;
    while p < bytes.len() {
        count += 1;
        if count > 4096 {
            return Err("Too many ASF extension objects".into());
        }
        let size = u64le(bytes, p + 16)?;
        let end = p
            .checked_add(usize::try_from(size)?)
            .filter(|n| *n <= bytes.len() && size >= 24)
            .ok_or("Invalid ASF extension extent")?;
        let guid = bytes.get(p..p + 16).ok_or("Truncated ASF extension guid")?;
        if guid == METADATA || guid == LIBRARY {
            let b = &bytes[p + 24..end];
            let n = u16le(b, 0)?;
            if n > 4096 {
                return Err("Too many ASF metadata fields".into());
            }
            let mut q = 2;
            for _ in 0..n {
                let namesize = u16le(b, q + 4)? as usize;
                let kind = u16le(b, q + 6)?;
                let size = u32le(b, q + 8)? as usize;
                q += 12;
                let name = text(b.get(q..q + namesize).ok_or("Invalid ASF metadata name")?)?;
                q += namesize;
                value(
                    result,
                    &name,
                    b.get(q..q + size).ok_or("Invalid ASF metadata value")?,
                    kind,
                    opts,
                    total,
                )?;
                q += size;
            }
        }
        p = end;
    }
    Ok(())
}
pub(super) fn read(file: &mut File, opts: &Value) -> Result<Value> {
    let len = file.metadata()?.len();
    let mut reader = Budget::new(file);
    reader.seek(SeekFrom::Start(0))?;
    let mut header = [0; 30];
    reader.read_exact(&mut header)?;
    let extent = u64le(&header, 16)?;
    let count = u32le(&header, 24)?;
    if extent > len || extent > LIMIT as u64 || extent < 30 || count > 4096 {
        return Err("ASF header exceeds bounds".into());
    }
    let mut result = json!({"container":"ASF","codec":"WMA","lossless":false});
    let mut position = 30u64;
    let mut total = 0;
    for _ in 0..count {
        reader.seek(SeekFrom::Start(position))?;
        let mut h = [0; 24];
        reader.read_exact(&mut h)?;
        let size = u64le(&h, 16)?;
        let next = position
            .checked_add(size)
            .filter(|n| *n <= extent && size >= 24)
            .ok_or("Invalid ASF object extent")?;
        let mut b = vec![0; (size - 24) as usize];
        reader.read_exact(&mut b)?;
        if h[..16] == FILE_PROPERTIES && opts["duration"] != false {
            let play = u64le(&b, 40)? as f64 / 10000000.0;
            let preroll = u64le(&b, 56)? as f64 / 1000.0;
            result["duration"] = json!((play - preroll).max(0.0));
            result["bitrate"] = json!(u32le(&b, 76)?);
        }
        if h[..16] == STREAM_PROPERTIES && opts["duration"] != false {
            let type_length = u32le(&b, 40)? as usize;
            if b.get(..16)
                == Some(&[
                    0x40, 0x9e, 0x69, 0xf8, 0x4d, 0x5b, 0xcf, 0x11, 0xa8, 0xfd, 0, 0x80, 0x5f,
                    0x5c, 0x44, 0x2b,
                ])
                && type_length >= 16
                && b.len() >= 54 + type_length
            {
                let wave = &b[54..54 + type_length];
                let codec = u16le(wave, 0)?;
                result["channels"] = json!(u16le(wave, 2)?);
                result["sampleRate"] = json!(u32le(wave, 4)?);
                result["bitrate"] = json!(u64::from(u32le(wave, 8)?) * 8);
                result["bitsPerSample"] = json!(u16le(wave, 14)?);
                if codec == 0x163 {
                    result["lossless"] = json!(true);
                    result["codec"] = json!("WMA Lossless");
                }
            }
        }
        if h[..16] == CONTENT {
            let mut p = 10;
            for (i, name) in ["Title", "Author", "Copyright", "Description", "Rating"]
                .iter()
                .enumerate()
            {
                let n = u16le(&b, i * 2)? as usize;
                let bytes = b.get(p..p + n).ok_or("Truncated ASF content")?;
                value(&mut result, name, bytes, 0, opts, &mut total)?;
                p += n;
            }
        }
        if h[..16] == EXTENDED {
            let n = u16le(&b, 0)?;
            if n > 4096 {
                return Err("Too many ASF fields".into());
            }
            let mut p = 2;
            for _ in 0..n {
                let size = u16le(&b, p)? as usize;
                p += 2;
                let name = text(b.get(p..p + size).ok_or("Truncated ASF name")?)?;
                p += size;
                let kind = u16le(&b, p)?;
                let size = u16le(&b, p + 2)? as usize;
                p += 4;
                value(
                    &mut result,
                    &name,
                    b.get(p..p + size).ok_or("Truncated ASF value")?,
                    kind,
                    opts,
                    &mut total,
                )?;
                p += size;
            }
        }
        if h[..16] == HEADER_EXTENSION {
            extension(&b, &mut result, opts, &mut total)?;
        }
        position = next;
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[test]
    fn metadata_library_supports_large_pictures_and_lyrics() {
        let mut records = 2u16.to_le_bytes().to_vec();
        let mut picture = vec![3];
        picture.extend_from_slice(&70000u32.to_le_bytes());
        picture.extend(wide("image/png"));
        picture.extend(wide("Cover"));
        picture.extend(vec![0x5a; 70000]);
        for (name, kind, data) in [
            ("WM/Lyrics", 0u16, wide("[00:00]library lyric")),
            ("WM/Picture", 1, picture),
        ] {
            let name = wide(name);
            records.extend_from_slice(&[0, 0, 0, 0]);
            records.extend_from_slice(&(name.len() as u16).to_le_bytes());
            records.extend_from_slice(&kind.to_le_bytes());
            records.extend_from_slice(&(data.len() as u32).to_le_bytes());
            records.extend(name);
            records.extend(data);
        }
        let mut object = LIBRARY.to_vec();
        object.extend_from_slice(&(24 + records.len() as u64).to_le_bytes());
        object.extend(records);
        let mut header = vec![0; 18];
        header.extend_from_slice(&(object.len() as u32).to_le_bytes());
        header.extend(object);
        let mut result = json!({});
        extension(&header, &mut result, &json!({}), &mut 0).unwrap();
        assert_eq!(result["lyrics"], "[00:00]library lyric");
        assert_eq!(
            STANDARD
                .decode(result["pictures"][0]["dataBase64"].as_str().unwrap())
                .unwrap(),
            vec![0x5a; 70000]
        );
        let mut skip = json!({});
        extension(&header, &mut skip, &json!({"skipCovers":true}), &mut 0).unwrap();
        assert!(skip["pictures"].is_null());
    }
}
