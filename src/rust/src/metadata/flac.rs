//! FLAC metadata-only rewrite. Audio frames are copied byte-for-byte, never decoded.
use super::{Result, copy_hash};
use lofty::picture::{Picture, PictureInformation};
use std::{
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom, Write},
};

const MAX_METADATA: usize = 32 * 1024 * 1024;
const MAX_BLOCK: usize = 0xff_ffff;
const PADDING: usize = 64 * 1024;
#[derive(Debug, PartialEq, Eq)]
struct Block {
    kind: u8,
    data: Vec<u8>,
}

fn read_blocks(file: &mut File) -> Result<(Vec<Block>, u64)> {
    file.rewind()?;
    let size = file.metadata()?.len();
    let mut magic = [0; 4];
    file.read_exact(&mut magic)?;
    if &magic != b"fLaC" {
        return Err("Invalid FLAC magic".into());
    }
    let mut blocks = Vec::new();
    let mut total = 4usize;
    loop {
        if blocks.len() >= 4096 {
            return Err("Too many FLAC blocks".into());
        }
        let mut header = [0; 4];
        file.read_exact(&mut header)?;
        let kind = header[0] & 127;
        let length = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
        total = total
            .checked_add(4 + length)
            .ok_or("Metadata length overflow")?;
        if total > MAX_METADATA || total as u64 > size {
            return Err("FLAC metadata exceeds bounds".into());
        }
        if kind == 127
            || (blocks.is_empty() && (kind != 0 || length != 34))
            || (!blocks.is_empty() && kind == 0)
        {
            return Err("Invalid FLAC metadata block chain".into());
        }
        let mut data = vec![0; length];
        file.read_exact(&mut data)?;
        blocks.push(Block { kind, data });
        if header[0] & 128 != 0 {
            break;
        }
    }
    let offset = file.stream_position()?;
    let mut sync = [0; 2];
    file.read_exact(&mut sync)?;
    if sync[0] != 255 || sync[1] & 254 != 248 {
        return Err("FLAC audio frame sync missing".into());
    }
    file.seek(SeekFrom::Start(offset))?;
    Ok((blocks, offset))
}

fn le_string(reader: &mut Cursor<&[u8]>) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length
        > reader
            .get_ref()
            .len()
            .saturating_sub(reader.position() as usize)
    {
        return Err("Invalid Vorbis string length".into());
    }
    let mut value = vec![0; length];
    reader.read_exact(&mut value)?;
    Ok(value)
}

fn put_string(output: &mut Vec<u8>, value: &[u8]) -> Result<()> {
    if output.len() + 4 + value.len() > MAX_BLOCK {
        return Err("Vorbis comment exceeds block limit".into());
    }
    output.extend_from_slice(&(value.len() as u32).to_le_bytes());
    output.extend_from_slice(value);
    Ok(())
}

fn update(
    blocks: Vec<Block>,
    request: &serde_json::Value,
    pictures: &[Picture],
) -> Result<Vec<Block>> {
    let mut vendor = b"BakaMusic Rust".to_vec();
    let mut comments = Vec::<Vec<u8>>::new();
    let mut preserved = Vec::new();
    let mut had_comments = false;
    for block in blocks {
        if block.kind == 4 {
            let mut reader = Cursor::new(block.data.as_slice());
            let original_vendor = le_string(&mut reader)?;
            if !had_comments {
                vendor = original_vendor;
                had_comments = true;
            }
            let mut count = [0; 4];
            reader.read_exact(&mut count)?;
            let count = u32::from_le_bytes(count) as usize;
            if count > block.data.len() / 4 || count + comments.len() > 65536 {
                return Err("Invalid Vorbis comment count".into());
            }
            for _ in 0..count {
                let value = le_string(&mut reader)?;
                let key = value.split(|b| *b == b'=').next().unwrap_or_default();
                let replaced = [
                    ("title", "TITLE"),
                    ("artist", "ARTIST"),
                    ("album", "ALBUM"),
                    ("albumArtist", "ALBUMARTIST"),
                    ("lyrics", "LYRICS"),
                    ("lyrics", "UNSYNCEDLYRICS"),
                ]
                .iter()
                .any(|(field, name)| {
                    request.get(*field).is_some() && key.eq_ignore_ascii_case(name.as_bytes())
                });
                if !replaced {
                    comments.push(value);
                }
            }
            if reader.position() != block.data.len() as u64 {
                return Err("Trailing Vorbis comment data".into());
            }
        } else if block.kind == 1 {
            // Replace existing padding with a bounded amount.
        } else if block.kind == 6 && (request["clearPictures"] == true || !pictures.is_empty()) {
        } else {
            preserved.push(block);
        }
    }
    for (field, key) in [
        ("title", "TITLE"),
        ("artist", "ARTIST"),
        ("album", "ALBUM"),
        ("albumArtist", "ALBUMARTIST"),
        ("lyrics", "LYRICS"),
    ] {
        if let Some(value) = request[field].as_str().filter(|s| !s.is_empty()) {
            comments.push(format!("{key}={value}").into_bytes());
        }
    }
    let mut data = Vec::new();
    put_string(&mut data, &vendor)?;
    data.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for value in comments {
        put_string(&mut data, &value)?;
    }
    preserved.push(Block { kind: 4, data });
    for pic in pictures {
        let data = pic.as_flac_bytes(PictureInformation::from_picture(pic)?, false);
        if data.len() > MAX_BLOCK {
            return Err("FLAC picture exceeds block limit".into());
        }
        preserved.push(Block { kind: 6, data });
    }
    preserved.push(Block {
        kind: 1,
        data: vec![0; PADDING],
    });
    if preserved.iter().map(|b| b.data.len() + 4).sum::<usize>() + 4 > MAX_METADATA {
        return Err("Output metadata exceeds limit".into());
    }
    Ok(preserved)
}

pub(super) fn rewrite(
    source: &mut File,
    destination: &mut File,
    request: &serde_json::Value,
    pictures: &[Picture],
) -> Result<&'static str> {
    let (blocks, offset) = read_blocks(source)?;
    let expected_audio_size = source
        .metadata()?
        .len()
        .checked_sub(offset)
        .ok_or("Bad FLAC offset")?;
    let blocks = update(blocks, request, pictures)?;
    destination.write_all(b"fLaC")?;
    for (index, block) in blocks.iter().enumerate() {
        let mut header = (block.data.len() as u32).to_be_bytes();
        header[0] = block.kind | if index == blocks.len() - 1 { 128 } else { 0 };
        destination.write_all(&header)?;
        destination.write_all(&block.data)?;
    }
    let original = copy_hash(source, destination)?;
    if original.0 != expected_audio_size {
        return Err("FLAC audio length changed while copying".into());
    }
    destination.flush()?;
    destination.sync_all()?;
    let (readback, _) = read_blocks(destination)?;
    if readback != blocks {
        return Err("FLAC metadata readback differs".into());
    }
    let actual = copy_hash(destination, &mut std::io::sink())?;
    if original != actual {
        return Err("FLAC audio SHA-256 verification failed".into());
    }
    Ok("flac-metadata-and-audio-sha256")
}
