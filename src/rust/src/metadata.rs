//! Bounded metadata reads and transactional writes; no native Node bindings.
use base64::{Engine, engine::general_purpose::STANDARD};
use lofty::{
    config::{ParseOptions, WriteOptions},
    file::{AudioFile, FileType, TaggedFileExt},
    id3::v2::Id3v2Tag,
    picture::{Picture, PictureType},
    prelude::TagExt,
    probe::Probe,
    tag::{ItemKey, Tag, TagType},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
mod asf;
mod flac;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const LIMIT: usize = 32 * 1024 * 1024;
const COVER_LIMIT: usize = 8 * 1024 * 1024;
static WRITER: Mutex<()> = Mutex::new(());
struct Budget<R> {
    inner: R,
    bytes: usize,
    ops: usize,
    failed: bool,
}
impl<R> Budget<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes: LIMIT,
            ops: 32768,
            failed: false,
        }
    }
    fn op(&mut self) -> io::Result<()> {
        if self.ops == 0 {
            self.failed = true;
            return Err(io::Error::other("Metadata operation limit exceeded"));
        }
        self.ops -= 1;
        Ok(())
    }
}
impl<R: Read> Read for Budget<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        self.op()?;
        if self.bytes == 0 {
            self.failed = true;
            return Err(io::Error::other("Metadata byte limit exceeded"));
        }
        let n = b.len().min(self.bytes);
        let n = self.inner.read(&mut b[..n])?;
        self.bytes -= n;
        Ok(n)
    }
}
impl<R: Seek> Seek for Budget<R> {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        self.op()?;
        self.inner.seek(p)
    }
}
fn options(value: &Value) -> ParseOptions {
    ParseOptions::new()
        .read_properties(value["duration"] != false)
        .read_cover_art(value["skipCovers"] != true)
}
fn read_file(path: &Path, opts: &Value) -> Result<lofty::file::TaggedFile> {
    let mut reader = Budget::new(File::open(path)?);
    let probe = Probe::new(&mut reader).guess_file_type()?;
    let detected = probe.file_type();
    let result = if detected.is_none() {
        // A valid ID3 tag can outlive a missing/incomplete audio payload.
        // Probe refuses to infer MPEG without frame sync; parse only the tags.
        let reader = probe.into_inner();
        reader.rewind()?;
        let mut header = [0; 3];
        reader.read_exact(&mut header)?;
        reader.rewind()?;
        if &header != b"ID3" {
            return Err("No format could be determined from the provided file".into());
        }
        Probe::with_file_type(&mut *reader, FileType::Mpeg)
            .options(options(opts).read_properties(false))
            .read()
    } else {
        probe.options(options(opts)).read()
    };
    if reader.failed {
        return Err("Metadata read exceeded bounds".into());
    }
    let tagged = match result {
        Ok(tagged) => tagged,
        Err(error)
            if matches!(error.kind(),lofty::error::ErrorKind::FileDecoding(e) if e.format()==Some(FileType::Mpeg) && matches!(e.description(),"File contains an invalid frame"|"Sample rate is 0"))
                && opts["duration"] != false =>
        {
            reader.rewind()?;
            let tagged = Probe::with_file_type(&mut reader, FileType::Mpeg)
                .options(options(opts).read_properties(false))
                .read()?;
            if reader.failed {
                return Err("Metadata read exceeded bounds".into());
            }
            tagged
        }
        Err(error) => return Err(error.into()),
    };
    Ok(tagged)
}
fn tag_json(
    tag: Option<&Tag>,
    props: Option<&lofty::properties::FileProperties>,
    kind: &str,
    opts: &Value,
) -> Result<Value> {
    let mut result = json!({"container":kind,"codec":kind,"lossless":matches!(kind,"FLAC"|"WAV"|"AIFF"|"APE"|"WAVPACK"|"DSF"|"DFF")});
    if let Some(tag) = tag {
        for (field, keys) in [
            ("title", vec![ItemKey::TrackTitle]),
            ("artist", vec![ItemKey::TrackArtist]),
            ("album", vec![ItemKey::AlbumTitle]),
            ("albumArtist", vec![ItemKey::AlbumArtist]),
            ("lyrics", vec![ItemKey::Lyrics]),
        ] {
            if let Some(text) = keys.iter().find_map(|key| tag.get_string(key)) {
                if text.len() > 1024 * 1024 {
                    return Err("Metadata text exceeds limit".into());
                }
                if field == "artist" || field == "albumArtist" {
                    let joined = keys
                        .iter()
                        .flat_map(|key| tag.get_strings(key))
                        .take(128)
                        .collect::<Vec<_>>()
                        .join(", ");
                    if joined.len() > 1024 * 1024 {
                        return Err("Metadata text exceeds limit".into());
                    }
                    result[field] = json!(joined);
                } else if !text.is_empty() {
                    result[field] = json!(text);
                }
            }
        }
        if opts["skipCovers"] != true {
            let mut total = 0;
            let mut pictures = Vec::new();
            for pic in tag.pictures() {
                total += pic.data().len();
                if total > COVER_LIMIT || pictures.len() >= 32 {
                    return Err("Embedded covers exceed limit".into());
                }
                pictures.push(json!({"format":pic.mime_type().map(|m|m.to_string()).unwrap_or_else(||"application/octet-stream".into()),"dataBase64":STANDARD.encode(pic.data()),"description":pic.description(),"pictureType":format!("{:?}",pic.pic_type())}));
                if opts["firstCoverOnly"] == true {
                    break;
                }
            }
            if !pictures.is_empty() {
                result["pictures"] = json!(pictures);
            }
        }
    }
    if opts["duration"] != false {
        if let Some(p) = props {
            result["duration"] = json!(p.duration().as_secs_f64());
            if let Some(v) = p.audio_bitrate() {
                result["bitrate"] = json!(v as u64 * 1000)
            }
            if let Some(v) = p.sample_rate() {
                result["sampleRate"] = json!(v)
            }
            if let Some(v) = p.bit_depth() {
                result["bitsPerSample"] = json!(v)
            }
            if let Some(v) = p.channels() {
                result["channels"] = json!(v)
            }
        }
    }
    Ok(result)
}
fn read_inner(params: &Value) -> Result<Value> {
    let path = Path::new(params["path"].as_str().ok_or("Missing metadata path")?);
    let opts = &params["options"];
    let mut source = File::open(path)?;
    let mut magic = [0; 4];
    source.read_exact(&mut magic)?;
    if &magic == b"DSD " {
        return read_dsf(&mut source, opts);
    }
    if &magic == b"FRM8" {
        return read_dff(&mut source, opts);
    }
    if magic == [0x30, 0x26, 0xb2, 0x75] {
        return asf::read(&mut source, opts);
    }
    let tagged = read_file(path, opts)?;
    let kind = match tagged.file_type() {
        FileType::Mpeg => "MP3",
        FileType::Flac => "FLAC",
        FileType::Wav => "WAV",
        FileType::Aiff => "AIFF",
        FileType::Ape => "APE",
        FileType::WavPack => "WAVPACK",
        FileType::Mp4 => "AAC",
        FileType::Opus => "Opus",
        FileType::Vorbis => "Vorbis",
        _ => "Audio",
    };
    let mut result = tag_json(
        tagged.primary_tag().or_else(|| tagged.first_tag()),
        tagged
            .properties()
            .sample_rate()
            .is_some()
            .then_some(tagged.properties()),
        kind,
        opts,
    )?;
    for (field, key) in [
        ("title", ItemKey::TrackTitle),
        ("artist", ItemKey::TrackArtist),
        ("album", ItemKey::AlbumTitle),
        ("albumArtist", ItemKey::AlbumArtist),
        ("lyrics", ItemKey::Lyrics),
    ] {
        if result[field].is_null() {
            for tag in tagged.tags() {
                if let Some(text) = tag.get_string(&key).filter(|v| !v.is_empty()) {
                    let value = if matches!(field, "artist" | "albumArtist") {
                        tag.get_strings(&key)
                            .take(128)
                            .collect::<Vec<_>>()
                            .join(", ")
                    } else {
                        text.into()
                    };
                    if value.len() > 1024 * 1024 {
                        return Err("Metadata text exceeds limit".into());
                    }
                    result[field] = json!(value);
                    break;
                }
            }
        }
    }
    if tagged.file_type() == FileType::Mp4 && opts["duration"] != false {
        let mut reader = Budget::new(File::open(path)?);
        let mp4 = lofty::mp4::Mp4File::read_from(
            &mut reader,
            ParseOptions::new().read_tags(false).read_cover_art(false),
        )?;
        if matches!(mp4.properties().codec(), lofty::mp4::Mp4Codec::ALAC) {
            result["codec"] = json!("ALAC");
            result["lossless"] = json!(true);
        }
        result["container"] = json!("MP4");
    }
    Ok(result)
}
pub fn read(params: &Value) -> std::result::Result<Value, String> {
    read_inner(params).map_err(|e| e.to_string())
}
fn pictures(tags: &Value) -> Result<Vec<Picture>> {
    let mut result = Vec::new();
    let mut total = 0;
    if let Some(array) = tags["pictures"].as_array() {
        if array.len() > 32 {
            return Err("Too many cover images".into());
        }
        for p in array {
            let bytes = if let Some(path) = p["path"].as_str() {
                let f = File::open(path)?;
                if f.metadata()?.len() > COVER_LIMIT as u64 {
                    return Err("Cover exceeds limit".into());
                }
                let mut b = Vec::new();
                f.take((COVER_LIMIT + 1) as u64).read_to_end(&mut b)?;
                b
            } else if let Some(b) = p["dataBase64"].as_str() {
                if b.len() > COVER_LIMIT.div_ceil(3) * 4 {
                    return Err("Cover exceeds limit".into());
                }
                STANDARD.decode(b)?
            } else {
                continue;
            };
            total += bytes.len();
            if total > COVER_LIMIT {
                return Err("Cover images exceed limit".into());
            }
            if bytes.is_empty() {
                continue;
            }
            let mut picture = Picture::from_reader(&mut io::Cursor::new(bytes))?;
            picture.set_pic_type(PictureType::CoverFront);
            picture.set_description(Some(if result.is_empty() {
                "Cover".into()
            } else {
                format!("Cover {}", result.len() + 1)
            }));
            result.push(picture)
        }
    }
    Ok(result)
}
fn edit(tag: &mut Tag, tags: &Value, pics: &[Picture]) -> Result<()> {
    for (field, key) in [
        ("title", ItemKey::TrackTitle),
        ("artist", ItemKey::TrackArtist),
        ("album", ItemKey::AlbumTitle),
        ("albumArtist", ItemKey::AlbumArtist),
    ] {
        if let Some(value) = tags.get(field) {
            let value = value.as_str().ok_or("Text metadata must be a string")?;
            if value.len() > 1024 * 1024 {
                return Err("Metadata text exceeds limit".into());
            }
            tag.remove_key(&key);
            if !value.is_empty() {
                tag.insert_text(key, value.into());
            }
        }
    }
    if let Some(value) = tags.get("lyrics") {
        tag.remove_key(&ItemKey::Lyrics);
        if let Some(text) = value.as_str() {
            if text.len() > 1024 * 1024 {
                return Err("Lyrics exceed limit".into());
            }
            if !text.is_empty() {
                tag.insert_text(ItemKey::Lyrics, text.into());
            }
        } else if !value.is_null() {
            return Err("Lyrics must be a string or null".into());
        }
    }
    if tags["clearPictures"] == true || !pics.is_empty() {
        while tag.picture_count() > 0 {
            tag.remove_picture(0);
        }
    }
    for pic in pics {
        tag.push_picture(pic.clone());
    }
    Ok(())
}
fn copy_hash<R: Read, W: Write>(r: &mut R, w: &mut W) -> Result<(u64, [u8; 32])> {
    let mut b = vec![0; 1024 * 1024];
    let mut hash = Sha256::new();
    let mut size = 0;
    loop {
        let n = r.read(&mut b)?;
        if n == 0 {
            break;
        }
        w.write_all(&b[..n])?;
        hash.update(&b[..n]);
        size += n as u64;
    }
    Ok((size, hash.finalize().into()))
}
fn write_inner(params: &Value, cancel: &AtomicBool) -> Result<Value> {
    write_transaction(params, cancel, |_| Ok(()))
}
fn write_transaction(
    params: &Value,
    cancel: &AtomicBool,
    before_commit: impl FnOnce(&Path) -> Result<()>,
) -> Result<Value> {
    let _lock = WRITER.lock().map_err(|_| "Metadata writer poisoned")?;
    let path = std::fs::canonicalize(params["path"].as_str().ok_or("Missing metadata path")?)?;
    let tags = params
        .get("tags")
        .filter(|v| v.is_object())
        .ok_or("Missing tags")?;
    let pics = pictures(tags)?;
    let mut source = File::open(&path)?;
    let before = source.metadata()?;
    if before.permissions().readonly() {
        return Err("Audio file is read-only; original retained".into());
    }
    if !before.is_file() {
        return Err("Expected regular audio file".into());
    }
    let mut magic = [0; 4];
    source.read_exact(&mut magic)?;
    source.rewind()?;
    if &magic == b"FRM8" {
        return Err("Metadata writing is unsupported for DFF; original retained".into());
    }
    if magic == [0x30, 0x26, 0xb2, 0x75] {
        return Err("Metadata writing is unsupported for ASF/WMA; original retained".into());
    }
    // Lofty's non-streaming writers are bounded before they can load a complete file.
    if &magic != b"fLaC" && &magic != b"DSD " && before.len() > 256 * 1024 * 1024 {
        return Err(
            "Metadata writing exceeds the 256 MiB format writer limit; original retained".into(),
        );
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".baka-metadata-")
        .tempfile_in(path.parent().ok_or("Missing parent")?)?;
    if &magic == b"fLaC" {
        flac::rewrite(&mut source, temp.as_file_mut(), tags, &pics)?;
    } else {
        let original = copy_hash(&mut source, temp.as_file_mut())?;
        if original.0 != before.len() {
            return Err("Source changed while copying".into());
        }
        temp.as_file_mut().rewind()?;
        if copy_hash(temp.as_file_mut(), &mut io::sink())? != original {
            return Err("Metadata temporary copy differs".into());
        }
        if &magic == b"DSD " {
            write_dsf(temp.as_file_mut(), tags, &pics)?;
        } else {
            let mut tagged = read_file(temp.path(), &json!({"duration":false}))?;
            if tagged.file_type() == FileType::Flac {
                return Err("FLAC with leading tags is unsupported for writing".into());
            }
            let ty = tagged.primary_tag_type();
            if tagged.primary_tag().is_none() {
                let mut promoted = tagged.first_tag().cloned().unwrap_or_else(|| Tag::new(ty));
                promoted.re_map(ty);
                tagged.insert_tag(promoted);
            }
            let fallback = tagged
                .tags()
                .iter()
                .filter(|t| t.tag_type() != ty)
                .flat_map(|t| t.items().cloned())
                .collect::<Vec<_>>();
            let tag = tagged.primary_tag_mut().ok_or("No writable metadata tag")?;
            for item in fallback {
                if tag.get(item.key()).is_none() {
                    tag.insert(item);
                }
            }
            edit(tag, tags, &pics)?;
            let mut opts = WriteOptions::default();
            if tagged.file_type() == FileType::Mpeg {
                let mut id3: Id3v2Tag = tagged
                    .primary_tag()
                    .ok_or("Missing MPEG tag")?
                    .clone()
                    .into();
                id3.retain(|f| f.id().as_str() != "SYLT");
                id3.save_to_path(temp.path(), opts.use_id3v23(true))?;
            } else {
                tagged
                    .primary_tag()
                    .ok_or("Missing tag")?
                    .save_to_path(temp.path(), opts)?;
            }
            for mut secondary in tagged
                .tags()
                .iter()
                .filter(|tag| tag.tag_type() != ty)
                .cloned()
            {
                edit(&mut secondary, tags, &pics)?;
                secondary.save_to_path(temp.path(), WriteOptions::default())?;
            }
        }
    }
    temp.as_file_mut().flush()?;
    temp.as_file().sync_all()?;
    let back =
        read_inner(&json!({"path":temp.path(),"options":{"duration":false,"skipCovers":false}}))?;
    for field in ["title", "artist", "album", "albumArtist", "lyrics"] {
        if let Some(expected) = tags.get(field) {
            if back[field].as_str().unwrap_or("") != expected.as_str().unwrap_or("") {
                return Err(format!("Metadata readback mismatch: {field}").into());
            }
        }
    }
    if !pics.is_empty() {
        let actual = back["pictures"]
            .as_array()
            .ok_or("Missing covers on readback")?;
        if actual.len() != pics.len()
            || actual
                .iter()
                .zip(&pics)
                .any(|(a, b)| a["dataBase64"] != STANDARD.encode(b.data()))
        {
            return Err("Cover readback mismatch".into());
        }
    } else if tags["clearPictures"] == true
        && back["pictures"].as_array().is_some_and(|p| !p.is_empty())
    {
        return Err("Cover clearing readback mismatch".into());
    }
    before_commit(&path)?;
    let after = std::fs::metadata(&path)?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        return Err("Source changed while writing metadata".into());
    }
    temp.as_file().set_permissions(before.permissions())?;
    drop(source);
    if cancel.load(Ordering::Acquire) {
        return Err("Metadata write cancelled before publication".into());
    }
    temp.persist(&path).map_err(|e| e.error)?;
    Ok(Value::Null)
}
pub fn write(params: &Value, cancel: &AtomicBool) -> std::result::Result<Value, String> {
    write_inner(params, cancel).map_err(|e| e.to_string())
}
fn dsf_tag(file: &mut File) -> Result<(Tag, u64, u64)> {
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(20))?;
    let mut b = [0; 8];
    file.read_exact(&mut b)?;
    let offset = u64::from_le_bytes(b);
    if offset == 0 {
        return Ok((Tag::new(TagType::Id3v2), size, size));
    }
    if offset < 92 || offset > size || size - offset > LIMIT as u64 {
        return Err("DSF ID3 offset exceeds bounds".into());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0; (size - offset) as usize];
    file.read_exact(&mut data)?;
    let tagged = Probe::with_file_type(io::Cursor::new(data), FileType::Mpeg)
        .options(ParseOptions::new().read_properties(false))
        .read()?;
    Ok((
        tagged
            .primary_tag()
            .cloned()
            .unwrap_or_else(|| Tag::new(TagType::Id3v2)),
        offset,
        size,
    ))
}
fn read_dsf(file: &mut File, opts: &Value) -> Result<Value> {
    let (tag, _, _) = dsf_tag(file)?;
    let mut result = tag_json(Some(&tag), None, "DSF", opts)?;
    if opts["duration"] != false {
        file.seek(SeekFrom::Start(48))?;
        let mut b = [0; 32];
        file.read_exact(&mut b)?;
        let channels = u32::from_le_bytes(b[4..8].try_into()?);
        let rate = u32::from_le_bytes(b[8..12].try_into()?);
        let samples = u64::from_le_bytes(b[16..24].try_into()?);
        if rate == 0 || channels == 0 {
            return Err("Invalid DSF audio properties".into());
        }
        result["duration"] = json!(samples as f64 / rate as f64);
        result["sampleRate"] = json!(rate);
        result["channels"] = json!(channels);
        result["bitsPerSample"] = json!(1);
        result["bitrate"] = json!(rate as u64 * channels as u64);
    }
    Ok(result)
}
fn write_dsf(file: &mut File, tags: &Value, pics: &[Picture]) -> Result<()> {
    let (mut tag, offset, _) = dsf_tag(file)?;
    edit(&mut tag, tags, pics)?;
    let mut id3: Id3v2Tag = tag.into();
    id3.retain(|f| f.id().as_str() != "SYLT");
    let mut bytes = Vec::new();
    let mut opts = WriteOptions::default();
    id3.dump_to(&mut bytes, opts.use_id3v23(true))?;
    file.set_len(offset)?;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(&bytes)?;
    let len = file.stream_position()?;
    file.seek(SeekFrom::Start(12))?;
    file.write_all(&len.to_le_bytes())?;
    file.write_all(&offset.to_le_bytes())?;
    Ok(())
}

fn read_dff(file: &mut File, opts: &Value) -> Result<Value> {
    let mut reader = Budget::new(file);
    reader.seek(SeekFrom::Start(4))?;
    let mut extent = [0; 8];
    reader.read_exact(&mut extent)?;
    let end = u64::from_be_bytes(extent)
        .checked_add(12)
        .filter(|n| *n <= reader.inner.metadata().map(|m| m.len()).unwrap_or(0))
        .ok_or("Invalid DFF FORM extent")?;
    let mut size = [0; 4];
    reader.seek(SeekFrom::Start(12))?;
    reader.read_exact(&mut size)?;
    if &size != b"DSD " {
        return Err("Invalid DFF container".into());
    }
    let mut tag = None;
    let mut rate = 0;
    let mut channels = 0;
    let mut audio = 0;
    let mut position = 16;
    let mut dst_frames = None;
    for _ in 0..4096 {
        if position >= end {
            break;
        }
        reader.seek(SeekFrom::Start(position))?;
        let mut h = [0; 12];
        reader.read_exact(&mut h)?;
        let length = u64::from_be_bytes(h[4..12].try_into()?);
        let next = position
            .checked_add(12)
            .and_then(|p| p.checked_add(length))
            .and_then(|p| p.checked_add(length % 2))
            .filter(|p| *p <= end)
            .ok_or("Invalid DFF chunk bounds")?;
        match &h[..4] {
            b"PROP" => {
                if length > LIMIT as u64 {
                    return Err("DFF properties exceed limit".into());
                }
                let mut data = vec![0; length as usize];
                reader.read_exact(&mut data)?;
                let mut offset = 4;
                while offset + 12 <= data.len() {
                    let n = u64::from_be_bytes(data[offset + 4..offset + 12].try_into()?) as usize;
                    let payload = offset + 12;
                    let finish = payload
                        .checked_add(n)
                        .filter(|v| *v <= data.len())
                        .ok_or("Invalid DFF property")?;
                    match &data[offset..offset + 4] {
                        b"FS  " if n >= 4 => {
                            rate = u32::from_be_bytes(data[payload..payload + 4].try_into()?)
                        }
                        b"CHNL" if n >= 2 => {
                            channels = u16::from_be_bytes(data[payload..payload + 2].try_into()?)
                        }
                        _ => {}
                    }
                    offset = finish + n % 2;
                }
            }
            b"DSD " => audio = length,
            b"DST " => {
                let mut h = [0; 18];
                reader.read_exact(&mut h)?;
                if &h[..4] == b"FRTE" && u64::from_be_bytes(h[4..12].try_into()?) == 6 {
                    let frames = u32::from_be_bytes(h[12..16].try_into()?);
                    let fps = u16::from_be_bytes(h[16..18].try_into()?);
                    if fps > 0 {
                        dst_frames = Some(frames as f64 / fps as f64)
                    }
                }
            }
            b"ID3 " => {
                if length > LIMIT as u64 {
                    return Err("DFF ID3 exceeds limit".into());
                }
                let mut data = vec![0; length as usize];
                reader.read_exact(&mut data)?;
                let tagged = Probe::with_file_type(io::Cursor::new(data), FileType::Mpeg)
                    .options(
                        ParseOptions::new()
                            .read_properties(false)
                            .read_cover_art(opts["skipCovers"] != true),
                    )
                    .read()?;
                tag = tagged.primary_tag().cloned();
            }
            _ => {}
        }
        position = next;
    }
    if position < end {
        return Err("Too many DFF chunks".into());
    }
    let mut result = tag_json(tag.as_ref(), None, "DFF", opts)?;
    if opts["duration"] != false {
        if rate == 0 || channels == 0 {
            return Err("Invalid DFF audio properties".into());
        }
        result["sampleRate"] = json!(rate);
        result["channels"] = json!(channels);
        result["bitsPerSample"] = json!(1);
        result["duration"] =
            json!(dst_frames.unwrap_or(audio as f64 * 8.0 / rate as f64 / channels as f64));
        result["bitrate"] = json!(u64::from(rate) * u64::from(channels));
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn wav(path: &Path) {
        let data = vec![0x55u8; 44100 * 4];
        let mut f = File::create(path).unwrap();
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data.len() as u32).to_le_bytes())
            .unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&44100u32.to_le_bytes()).unwrap();
        f.write_all(&176400u32.to_le_bytes()).unwrap();
        f.write_all(&4u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        f.write_all(&data).unwrap();
    }
    #[test]
    fn wav_transaction_preserves_audio_and_absent_empty_null() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("test.wav");
        wav(&p);
        let cancelled = AtomicBool::new(false);
        write(&json!({"path":p,"tags":{"title":"世界","artist":"artist","albumArtist":"album artist","lyrics":"[00:00]hello"}}),&cancelled).unwrap();
        let a = read(&json!({"path":p})).unwrap();
        assert_eq!(a["title"], "世界");
        assert_eq!(a["albumArtist"], "album artist");
        assert_eq!(a["sampleRate"], 44100);
        assert_eq!(a["bitrate"], 1411000);
        write(
            &json!({"path":p,"tags":{"title":"","lyrics":null}}),
            &cancelled,
        )
        .unwrap();
        let a = read(&json!({"path":p})).unwrap();
        assert!(a["title"].is_null());
        assert!(a["lyrics"].is_null());
        assert_eq!(a["artist"], "artist");
        let data = std::fs::read(&p).unwrap();
        assert!(data.windows(1024).any(|w| w.iter().all(|b| *b == 0x55)));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
    #[test]
    fn encoded_formats_roundtrip_and_cover_policy() {
        let d = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            (
                "tone.mp3",
                include_bytes!("metadata/fixtures/tone.mp3").as_slice(),
            ),
            (
                "tone.flac",
                include_bytes!("metadata/fixtures/tone.flac").as_slice(),
            ),
            (
                "tone.m4a",
                include_bytes!("metadata/fixtures/tone.m4a").as_slice(),
            ),
            (
                "tone.ogg",
                include_bytes!("metadata/fixtures/tone.ogg").as_slice(),
            ),
            (
                "tone.opus",
                include_bytes!("metadata/fixtures/tone.opus").as_slice(),
            ),
        ] {
            let p = d.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            let cancelled = AtomicBool::new(false);
            write(
                &json!({"path":p,"tags":{"title":"unicode 中文","lyrics":"[00:00]line"}}),
                &cancelled,
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            let r = read(&json!({"path":p})).unwrap();
            assert_eq!(r["title"], "unicode 中文", "{name}");
            assert_eq!(r["album"], "Original");
            if name.ends_with("m4a") {
                assert_eq!(r["codec"], "ALAC");
                assert_eq!(r["lossless"], true);
            }
            write(&json!({"path":p,"tags":{"lyrics":""}}), &cancelled).unwrap();
            assert!(read(&json!({"path":p})).unwrap()["lyrics"].is_null());
            if name.ends_with("mp3") {
                assert_eq!(&std::fs::read(&p).unwrap()[..4], b"ID3\x03");
            }
        }
    }

    fn cover() -> Value {
        json!({"dataBase64":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII="})
    }
    fn dsf(path: &Path) {
        let mut data = Vec::new();
        data.extend_from_slice(b"DSD ");
        data.extend_from_slice(&28u64.to_le_bytes());
        data.extend_from_slice(&128u64.to_le_bytes());
        data.extend_from_slice(&0u64.to_le_bytes());
        data.extend_from_slice(b"fmt ");
        data.extend_from_slice(&52u64.to_le_bytes());
        for v in [1u32, 0, 2, 2, 2822400, 1] {
            data.extend_from_slice(&v.to_le_bytes())
        }
        data.extend_from_slice(&64u64.to_le_bytes());
        data.extend_from_slice(&4096u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(b"data");
        data.extend_from_slice(&48u64.to_le_bytes());
        data.extend_from_slice(&[0x69; 36]);
        std::fs::write(path, data).unwrap();
    }
    #[test]
    fn dsf_and_flac_cover_array_clear_and_audio_identity() {
        let d = tempfile::tempdir().unwrap();
        for ext in ["dsf", "flac"] {
            let p = d.path().join(format!("tone.{ext}"));
            if ext == "dsf" {
                dsf(&p)
            } else {
                std::fs::write(&p, include_bytes!("metadata/fixtures/tone.flac")).unwrap()
            };
            let original = std::fs::read(&p).unwrap();
            let cancelled = AtomicBool::new(false);
            write(&json!({"path":p,"tags":{"title":"title","lyrics":"line","pictures":[cover(),cover()]}}),&cancelled).unwrap_or_else(|e|panic!("{ext}: {e}"));
            let r = read(&json!({"path":p})).unwrap();
            assert_eq!(r["pictures"].as_array().unwrap().len(), 2);
            assert_eq!(r["lyrics"], "line");
            let skip =
                read(&json!({"path":p,"options":{"skipCovers":true,"duration":false}})).unwrap();
            assert!(skip["pictures"].is_null());
            assert!(skip["duration"].is_null());
            write(&json!({"path":p,"tags":{"pictures":[]}}), &cancelled).unwrap();
            assert_eq!(
                read(&json!({"path":p})).unwrap()["pictures"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            write(
                &json!({"path":p,"tags":{"clearPictures":true,"lyrics":null}}),
                &cancelled,
            )
            .unwrap();
            let r = read(&json!({"path":p})).unwrap();
            assert!(r["pictures"].is_null());
            assert!(r["lyrics"].is_null());
            if ext == "dsf" {
                let edited = std::fs::read(&p).unwrap();
                assert_eq!(&edited[28..128], &original[28..128]);
                assert_eq!(r["sampleRate"], 2822400);
                assert_eq!(r["bitsPerSample"], 1);
            } else {
                let mut source = File::open(&p).unwrap();
                assert!(source.metadata().unwrap().len() > original.len() as u64);
                source.rewind().unwrap();
            }
        }
    }
    #[test]
    fn source_modified_before_commit_is_retained() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tone.wav");
        wav(&p);
        let result = write_transaction(
            &json!({"path":p,"tags":{"title":"new"}}),
            &AtomicBool::new(false),
            |path| {
                std::fs::write(path, b"replacement supplied by another writer")?;
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(
            std::fs::read(&p).unwrap(),
            b"replacement supplied by another writer"
        );
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
    #[test]
    fn mpeg_removes_sylt_and_uses_v23() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tone.mp3");
        let original = include_bytes!("metadata/fixtures/tone.mp3");
        let size = ((original[6] as usize) << 21)
            | ((original[7] as usize) << 14)
            | ((original[8] as usize) << 7)
            | (original[9] as usize);
        let payload = b"\x00eng\x02\x01\x00hi\x00\x00\x00\x00\x00";
        let mut frame = b"SYLT".to_vec();
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(payload);
        let newsize = size + frame.len();
        let mut bytes = original.to_vec();
        bytes[3] = 3;
        for i in 0..4 {
            bytes[6 + i] = ((newsize >> (7 * (3 - i))) & 127) as u8;
        }
        bytes.splice(10..10, frame);
        std::fs::write(&p, bytes).unwrap();
        write(
            &json!({"path":p,"tags":{"lyrics":"replacement"}}),
            &AtomicBool::new(false),
        )
        .unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(&bytes[..4], b"ID3\x03");
        assert!(!bytes.windows(4).any(|w| w == b"SYLT"));
        assert_eq!(read(&json!({"path":p})).unwrap()["lyrics"], "replacement");
    }

    #[test]
    fn wma_reads_metadata_and_refuses_writes_without_changes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tone.wma");
        let bytes = include_bytes!("metadata/fixtures/tone.wma");
        std::fs::write(&p, bytes).unwrap();
        let r = read(&json!({"path":p})).unwrap();
        assert_eq!(r["title"], "ASF title");
        assert_eq!(r["artist"], "ASF artist");
        assert_eq!(r["album"], "ASF album");
        assert_eq!(r["albumArtist"], "ASF album artist");
        assert_eq!(r["lyrics"], "[00:00]ASF lyric");
        assert_eq!(r["sampleRate"], 44100);
        assert_eq!(r["channels"], 2);
        let err = write(
            &json!({"path":p,"tags":{"title":"unsupported"}}),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(err.contains("ASF/WMA"));
        assert_eq!(std::fs::read(&p).unwrap(), bytes);
    }
    #[test]
    fn malformed_metadata_budget_is_an_error() {
        let mut budget = Budget::new(io::Cursor::new(vec![1; 32]));
        budget.bytes = 4;
        let mut b = [0; 8];
        assert_eq!(budget.read(&mut b).unwrap(), 4);
        assert!(budget.read(&mut b).is_err());
        assert!(budget.failed);
    }

    #[test]
    fn legacy_primary_promotion_preserves_fields_and_clears_stale_tags() {
        let d = tempfile::tempdir().unwrap();
        for kind in ["mp3", "wav"] {
            let p = d.path().join(format!("legacy.{kind}"));
            let ty = if kind == "mp3" {
                let data = include_bytes!("metadata/fixtures/tone.mp3");
                let n = ((data[6] as usize) << 21)
                    | ((data[7] as usize) << 14)
                    | ((data[8] as usize) << 7)
                    | (data[9] as usize);
                std::fs::write(&p, &data[10 + n..]).unwrap();
                TagType::Id3v1
            } else {
                wav(&p);
                TagType::RiffInfo
            };
            let mut legacy = Tag::new(ty);
            legacy.insert_text(ItemKey::TrackTitle, "legacy title".into());
            legacy.insert_text(ItemKey::TrackArtist, "legacy artist".into());
            legacy.insert_text(ItemKey::AlbumTitle, "legacy album".into());
            legacy.save_to_path(&p, WriteOptions::default()).unwrap();
            write(
                &json!({"path":p,"tags":{"lyrics":"new lyric"}}),
                &AtomicBool::new(false),
            )
            .unwrap();
            let result = read(&json!({"path":p})).unwrap();
            assert_eq!(result["title"], "legacy title", "{kind}");
            assert_eq!(result["artist"], "legacy artist", "{kind}");
            assert_eq!(result["album"], "legacy album", "{kind}");
            write(
                &json!({"path":p,"tags":{"title":""}}),
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(read(&json!({"path":p})).unwrap()["title"].is_null());
            let tagged = read_file(&p, &json!({"duration":false})).unwrap();
            for tag in tagged.tags() {
                assert!(
                    tag.get_string(&ItemKey::TrackTitle)
                        .unwrap_or_default()
                        .is_empty(),
                    "{kind}"
                );
            }
        }
    }
    #[test]
    fn readonly_original_is_retained() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("readonly.wav");
        wav(&p);
        let before = std::fs::read(&p).unwrap();
        let mut permissions = std::fs::metadata(&p).unwrap().permissions();
        let original = permissions.clone();
        permissions.set_readonly(true);
        std::fs::set_permissions(&p, permissions).unwrap();
        assert!(
            write(
                &json!({"path":p,"tags":{"title":"cannot write"}}),
                &AtomicBool::new(false)
            )
            .unwrap_err()
            .contains("read-only")
        );
        assert_eq!(std::fs::read(&p).unwrap(), before);
        std::fs::set_permissions(&p, original).unwrap();
    }

    #[test]
    fn id3_without_audio_retains_metadata() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tags-only.mp3");
        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::TrackTitle, "Local Scan Smoke".into());
        tag.insert_text(ItemKey::Lyrics, "[00:01]lyric".into());
        let picture = pictures(&json!({"pictures":[cover()]})).unwrap();
        for pic in picture {
            tag.push_picture(pic)
        }
        let id3: Id3v2Tag = tag.into();
        let mut bytes = Vec::new();
        let mut opts = WriteOptions::default();
        id3.dump_to(&mut bytes, opts.use_id3v23(true)).unwrap();
        bytes.extend([0; 2048]);
        std::fs::write(&p, bytes).unwrap();
        let tags_only = read(&json!({"path":p,"options":{"duration":false}})).unwrap();
        assert_eq!(tags_only["title"], "Local Scan Smoke");
        assert_eq!(tags_only["lyrics"], "[00:01]lyric");
        let result = read(&json!({"path":p})).unwrap();
        assert_eq!(result["title"], "Local Scan Smoke");
        assert_eq!(result["lyrics"], "[00:01]lyric");
        assert_eq!(result["pictures"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn cancelled_write_keeps_original() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("test.wav");
        wav(&p);
        let original = std::fs::read(&p).unwrap();
        assert!(
            write(
                &json!({"path":p,"tags":{"title":"cancelled"}}),
                &AtomicBool::new(true)
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&p).unwrap(), original);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
    #[test]
    fn corrupt_input_remains_original() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("test.wav");
        std::fs::write(&p, b"not audio").unwrap();
        assert!(
            write(
                &json!({"path":p,"tags":{"title":"bad"}}),
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&p).unwrap(), b"not audio");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }
}
