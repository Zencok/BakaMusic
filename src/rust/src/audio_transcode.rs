//! Pure-Rust MP4/ISOBMFF `stsd` audio codec probe and download transcode policy.

use flacenc::{component::BitRepr, error::Verify, source::Fill};
use lofty::{
    config::WriteOptions,
    file::TaggedFileExt,
    tag::{Tag, TagExt, TagType},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs::OpenOptions,
    io::Write,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use symphonia::core::{
    audio::GenericAudioBufferRef,
    codecs::audio::{AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_ALAC},
    formats::{FormatOptions, FormatReader, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

static ENCODER_LOCK: Mutex<()> = Mutex::new(());
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
type TranscodeError = String;
fn failure(error: impl std::fmt::Display) -> TranscodeError {
    error.to_string()
}

struct PcmReader {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    rate: u32,
    channels: usize,
    bits: u32,
    pcm: Vec<i32>,
}
impl PcmReader {
    fn open(
        path: &Path,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self, TranscodeError> {
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(extension);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                MediaSourceStream::new(
                    Box::new(File::open(path).map_err(failure)?),
                    Default::default(),
                ),
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(failure)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or("No audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or("No audio codec parameters")?;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default().verify(true))
            .map_err(failure)?;
        let track = track.id;
        let rate = params.sample_rate.ok_or("Missing audio sample rate")?;
        let channels = params
            .channels
            .as_ref()
            .ok_or("Missing audio channels")?
            .count();
        let bits = decoder
            .codec_params()
            .bits_per_sample
            .or(params.bits_per_sample)
            .or_else(|| {
                // Symphonia 0.6 ALAC omits the cookie's bit depth from params.
                // The decoder has already validated this codec configuration.
                if params.codec != CODEC_ID_ALAC {
                    return None;
                }
                let mut cookie = params.extra_data.as_deref()?;
                for atom in [b"frma", b"alac"] {
                    if cookie.get(4..8) == Some(atom.as_slice()) {
                        cookie = cookie.get(12..)?;
                    }
                }
                if ![24, 48].contains(&cookie.len()) {
                    return None;
                }
                cookie.get(5).copied().map(u32::from)
            })
            .unwrap_or(0);
        Ok(Self {
            cancelled,
            format,
            decoder,
            track,
            rate,
            channels,
            bits,
            pcm: Vec::new(),
        })
    }
    fn next(&mut self, integer_only: bool) -> Result<Option<&[i32]>, TranscodeError> {
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err("Transcoding cancelled; original preserved".into());
            }
            let Some(packet) = self.format.next_packet().map_err(failure)? else {
                if self.decoder.finalize().verify_ok == Some(false) {
                    return Err(
                        "Source audio checksum verification failed; original preserved".into(),
                    );
                }
                return Ok(None);
            };
            if packet.track_id != self.track {
                continue;
            }
            let decoded = self.decoder.decode(&packet).map_err(failure)?;
            if decoded.spec().rate() != self.rate
                || decoded.spec().channels().count() != self.channels
            {
                return Err("Audio format changed during transcoding".into());
            }
            if integer_only
                && matches!(
                    decoded,
                    GenericAudioBufferRef::F32(_) | GenericAudioBufferRef::F64(_)
                )
            {
                return Err(
                    "Floating-point lossless conversion is unsupported; original preserved".into(),
                );
            }
            self.pcm.resize(decoded.samples_interleaved(), 0);
            decoded.copy_to_slice_interleaved(&mut self.pcm);
            if self.pcm.is_empty() {
                continue;
            }
            return Ok(Some(&self.pcm));
        }
    }
}

struct Temporary {
    path: PathBuf,
}
impl Temporary {
    fn create(output: &Path) -> Result<(Self, File), TranscodeError> {
        let parent = output.parent().unwrap_or_else(|| Path::new("."));
        let ext = output
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("audio");
        for _ in 0..100 {
            let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".baka-transcode-{}-{serial}.{ext}",
                std::process::id()
            ));
            match OpenOptions::new()
                .write(true)
                .read(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => return Ok((Self { path }, file)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(failure(error)),
            }
        }
        Err("Could not reserve a unique transcode temporary file".into())
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug, PartialEq, Eq)]
struct AudioDigest {
    frames: u64,
    hash: [u8; 32],
    rate: u32,
    channels: usize,
}
struct Accumulator {
    frames: u64,
    hash: Sha256,
    rate: u32,
    channels: usize,
}
impl Accumulator {
    fn new(reader: &PcmReader) -> Self {
        Self {
            frames: 0,
            hash: Sha256::new(),
            rate: reader.rate,
            channels: reader.channels,
        }
    }
    fn add(&mut self, samples: &[i32]) {
        self.frames += (samples.len() / self.channels) as u64;
        for sample in samples {
            self.hash.update(sample.to_le_bytes());
        }
    }
    fn finish(self) -> AudioDigest {
        AudioDigest {
            frames: self.frames,
            hash: self.hash.finalize().into(),
            rate: self.rate,
            channels: self.channels,
        }
    }
}
fn decode_digest(
    path: &Path,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<AudioDigest, TranscodeError> {
    let mut reader = PcmReader::open(path, cancelled)?;
    let mut digest = Accumulator::new(&reader);
    while let Some(samples) = reader.next(false)? {
        digest.add(samples);
    }
    Ok(digest.finish())
}

fn encode_flac(reader: &mut PcmReader, file: &mut File) -> Result<AudioDigest, TranscodeError> {
    // flacenc's 32-bit predictor/range checks do not support full-width PCM safely.
    if !(8..=24).contains(&reader.bits) || !(1..=8).contains(&reader.channels) {
        return Err("FLAC conversion supports integer PCM from 8 to 24 bits and 1 to 8 channels; original preserved".into());
    }
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, error)| failure(error))?;
    let mut stream = flacenc::component::Stream::new(
        reader.rate as usize,
        reader.channels,
        reader.bits as usize,
    )
    .map_err(failure)?;
    stream
        .stream_info_mut()
        .set_block_sizes(4096, 4096)
        .map_err(failure)?;
    let mut header = flacenc::bitsink::ByteSink::new();
    stream.write(&mut header).map_err(failure)?;
    let mut header = header.as_slice().to_vec();
    // Keep a final padding block so metadata writers can insert comments without
    // leaving STREAMINFO incorrectly marked as the final metadata block.
    header[4] &= 0x7f;
    header.extend_from_slice(&[0x81, 0, 0, 0]);
    file.write_all(&header).map_err(failure)?;
    let mut context = flacenc::source::Context::new(reader.bits as usize, reader.channels);
    let mut framebuf =
        flacenc::source::FrameBuf::with_size(reader.channels, 4096).map_err(failure)?;
    let shift = 32 - reader.bits;
    let mask = (1u32 << shift) - 1;
    let mut pending = VecDeque::new();
    let mut frame_index = 0usize;
    let mut digest = Accumulator::new(reader);
    loop {
        let decoded = reader.next(true)?;
        let ended = decoded.is_none();
        if let Some(samples) = decoded {
            digest.add(samples);
            if samples.iter().any(|sample| (*sample as u32) & mask != 0) {
                return Err(
                    "Decoded integer PCM exceeds its declared precision; original preserved".into(),
                );
            }
            pending.extend(samples.iter().map(|sample| sample >> shift));
        }
        while pending.len() >= 4096 * reader.channels || ended && !pending.is_empty() {
            let count = pending.len().min(4096 * reader.channels);
            let samples = &pending.make_contiguous()[..count];
            framebuf.fill_interleaved(samples).map_err(failure)?;
            context.fill_interleaved(samples).map_err(failure)?;
            pending.drain(..count);
            let frame = flacenc::encode_fixed_size_frame(
                &config,
                &framebuf,
                frame_index,
                stream.stream_info(),
            )
            .map_err(failure)?;
            let mut encoded = flacenc::bitsink::ByteSink::new();
            frame.write(&mut encoded).map_err(failure)?;
            file.write_all(encoded.as_slice()).map_err(failure)?;
            frame_index += 1;
        }
        if ended {
            break;
        }
    }
    if digest.frames == 0 {
        return Err("No decoded audio samples".into());
    }
    stream
        .stream_info_mut()
        .set_total_samples(context.total_samples());
    stream
        .stream_info_mut()
        .set_md5_digest(&context.md5_digest());
    let mut header = flacenc::bitsink::ByteSink::new();
    stream.write(&mut header).map_err(failure)?;
    file.seek(SeekFrom::Start(0)).map_err(failure)?;
    let mut header = header.as_slice().to_vec();
    header[4] &= 0x7f;
    header.extend_from_slice(&[0x81, 0, 0, 0]);
    file.write_all(&header).map_err(failure)?;
    Ok(digest.finish())
}

fn encode_mp3(
    reader: &mut PcmReader,
    file: &mut File,
    options: &TranscodeOptions,
) -> Result<AudioDigest, TranscodeError> {
    if reader.channels == 0
        || reader.channels > 2
        || ![32_000, 44_100, 48_000].contains(&reader.rate)
    {
        return Err(
            "MP3 conversion requires mono/stereo audio at 32, 44.1 or 48 kHz; original preserved"
                .into(),
        );
    }
    let bitrate = match options.mp3_bitrate.as_str() {
        "192k" => 192,
        "256k" => 256,
        _ => 320,
    };
    let mode = if reader.channels == 1 {
        shine_rs::StereoMode::Mono
    } else {
        shine_rs::StereoMode::Stereo
    };
    let mut encoder = shine_rs::Mp3Encoder::new(
        shine_rs::Mp3EncoderConfig::default()
            .sample_rate(reader.rate)
            .bitrate(bitrate)
            .channels(reader.channels as u8)
            .stereo_mode(mode),
    )
    .map_err(failure)?;
    let mut digest = Accumulator::new(reader);
    while let Some(samples) = reader.next(false)? {
        digest.add(samples);
        let pcm: Vec<i16> = samples.iter().map(|sample| (sample >> 16) as i16).collect();
        for packet in encoder.encode_interleaved(&pcm).map_err(failure)? {
            file.write_all(&packet).map_err(failure)?;
        }
    }
    file.write_all(&encoder.finish().map_err(failure)?)
        .map_err(failure)?;
    if digest.frames == 0 {
        return Err("No decoded audio samples".into());
    }
    Ok(digest.finish())
}

fn portable_metadata(input: &Path, format: &str) -> Result<Option<Tag>, TranscodeError> {
    let tagged = lofty::read_from_path(input)
        .map_err(|error| format!("Cannot read source metadata: {error}"))?;
    let mut tags = tagged.tags().iter().filter(|tag| !tag.is_empty());
    let Some(original) = tags.next() else {
        return Ok(None);
    };
    if tags.next().is_some() || original.has_format_specific_items() {
        return Err(
            "Source contains metadata that cannot be safely converted; original preserved".into(),
        );
    }
    let mut mapped = original.clone();
    mapped.re_map(if format == "flac" {
        TagType::VorbisComments
    } else {
        TagType::Id3v2
    });
    if mapped.items().count() != original.items().count()
        || mapped.pictures() != original.pictures()
    {
        return Err(
            "Source metadata cannot be represented in the target format; original preserved".into(),
        );
    }
    Ok(Some(mapped))
}
fn verify_metadata(path: &Path, expected: &Tag) -> Result<(), TranscodeError> {
    let tagged = lofty::read_from_path(path).map_err(failure)?;
    let actual = tagged
        .tag(expected.tag_type())
        .ok_or("Encoded metadata is missing")?;
    if expected.items().any(|item| {
        !actual.items().any(|candidate| {
            candidate.key().map_key(expected.tag_type(), true)
                == item.key().map_key(expected.tag_type(), true)
                && candidate.value() == item.value()
        })
    }) || actual.pictures() != expected.pictures()
    {
        return Err("Encoded metadata verification failed".into());
    }
    Ok(())
}

fn transcode_inner(
    input: &Path,
    options: &TranscodeOptions,
    target: &TranscodeTarget,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<PathBuf, TranscodeError> {
    let source_stamp = std::fs::metadata(input).map_err(failure)?;
    let source_modified = source_stamp.modified().map_err(failure)?;
    let output = build_output_path(input, target.extension);
    if output.exists() {
        return Err("Target file already exists; existing file and original preserved".into());
    }
    let metadata = portable_metadata(input, target.format)?;
    let mut reader = PcmReader::open(input, cancelled.clone())?;
    let (temporary, mut file) = Temporary::create(&output)?;
    let original = if target.lossless {
        encode_flac(&mut reader, &mut file)?
    } else {
        encode_mp3(&mut reader, &mut file, options)?
    };
    // Release the input before a successful optional delete on Windows.
    drop(reader);
    file.sync_all().map_err(failure)?;
    drop(file);
    if let Some(metadata) = &metadata {
        metadata
            .save_to_path(&temporary.path, WriteOptions::default())
            .map_err(failure)?;
        verify_metadata(&temporary.path, metadata)?;
    }
    let decoded = decode_digest(&temporary.path, cancelled.clone())?;
    if target.lossless {
        if original != decoded {
            return Err("Lossless audio validation failed; original preserved".into());
        }
    } else if decoded.frames == 0
        || decoded.rate != original.rate
        || decoded.channels != original.channels
        || decoded.frames.abs_diff(original.frames) > 4608
    {
        return Err("MP3 audio validation failed; original preserved".into());
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(&temporary.path)
        .and_then(|file| file.sync_all())
        .map_err(failure)?;
    let current_stamp = std::fs::metadata(input).map_err(failure)?;
    if current_stamp.len() != source_stamp.len()
        || current_stamp.modified().map_err(failure)? != source_modified
    {
        return Err("Source file changed during transcoding; original preserved".into());
    }
    // A hard link publishes the complete file atomically without replacing an existing
    // destination, including one created by a competing process during encoding.
    if cancelled.load(Ordering::Acquire) {
        return Err("Transcoding cancelled; original preserved".into());
    }
    std::fs::hard_link(&temporary.path, &output)
        .map_err(|error| format!("Cannot publish encoded file without overwriting: {error}"))?;
    // Persist the new directory entry before deleting the only source copy.
    #[cfg(unix)]
    File::open(output.parent().unwrap_or_else(|| Path::new(".")))
        .and_then(|directory| directory.sync_all())
        .map_err(failure)?;
    if options.delete_source {
        if let Err(error) = std::fs::remove_file(input) {
            return Err(format!(
                "Encoded output was saved to {}, but the original could not be deleted: {error}",
                output.display()
            ));
        }
    }
    Ok(output)
}

/// Blocking, serialized CPU encoding. Call from the host's blocking task pool.
/// All failures retain the source and report its original path.
pub fn transcode_file(
    input: &Path,
    options: &TranscodeOptions,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> TranscodeResult {
    let codec = probe_mp4_audio_codec(input);
    let mut result = TranscodeResult {
        file_path: input.to_string_lossy().into_owned(),
        transcoded: false,
        codec_name: codec.clone(),
        format: None,
        error: None,
    };
    let Some(target) = resolve_transcode_target(input, codec.as_deref(), options) else {
        return result;
    };
    if target.format == "mp3" && !["192k", "256k", "320k"].contains(&options.mp3_bitrate.as_str()) {
        result.error = Some("This encoder supports MP3 constant bitrates 192k, 256k and 320k; select one of these settings. Original preserved".into());
        return result;
    }
    let _serial = ENCODER_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        transcode_inner(input, options, &target, cancelled)
    })) {
        Ok(Ok(output)) => {
            result.file_path = output.to_string_lossy().into_owned();
            result.transcoded = true;
            result.format = Some(target.format.into());
        }
        Ok(Err(error)) => result.error = Some(error),
        Err(_) => result.error = Some("Audio encoder failed; original preserved".into()),
    }
    result
}

const MP4_EXTENSIONS: &[&str] = &["mp4", "m4a", "m4b", "m4r"];
const PRESERVED_CODECS: &[&str] = &[
    "ac4",
    "ac3",
    "eac3",
    "eac3_core",
    "truehd",
    "mlp",
    "dts",
    "dtshd",
    "dts_hd",
];
const LOSSLESS_CODECS: &[&str] = &["flac", "alac", "wavpack", "tta", "ape", "monkeys audio"];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeOptions {
    pub mode: String,
    #[serde(default = "default_bitrate")]
    pub mp3_bitrate: String,
    #[serde(default = "default_true")]
    pub delete_source: bool,
}

fn default_bitrate() -> String {
    "320k".into()
}

fn default_true() -> bool {
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeResult {
    pub file_path: String,
    pub transcoded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeTarget {
    pub format: &'static str,
    pub extension: &'static str,
    pub encoder: &'static str,
    pub encoder_options: String,
    pub lossless: bool,
}

pub fn is_mp4_family_container(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .is_some_and(|ext| MP4_EXTENSIONS.contains(&ext.as_str()))
}

pub fn resolve_transcode_target(
    path: &Path,
    codec_name: Option<&str>,
    options: &TranscodeOptions,
) -> Option<TranscodeTarget> {
    if options.mode != "auto" || !is_mp4_family_container(path) {
        return None;
    }
    let codec = codec_name?.trim().to_ascii_lowercase();
    if codec.is_empty() || PRESERVED_CODECS.contains(&codec.as_str()) {
        return None;
    }
    if LOSSLESS_CODECS.contains(&codec.as_str()) || codec.starts_with("pcm_") {
        return Some(TranscodeTarget {
            format: "flac",
            extension: "flac",
            encoder: "flac",
            encoder_options: String::new(),
            lossless: true,
        });
    }
    let bitrate_opt = match options.mp3_bitrate.as_str() {
        "192k" => "b=192k",
        "256k" => "b=256k",
        "320k" => "b=320k",
        _ => "b=320k",
    };
    Some(TranscodeTarget {
        format: "mp3",
        extension: "mp3",
        encoder: "shine",
        encoder_options: bitrate_opt.to_owned(),
        lossless: false,
    })
}

fn map_fourcc_to_codec(fourcc: &[u8; 4]) -> Option<&'static str> {
    match fourcc {
        b"fLaC" => Some("flac"),
        b"alac" => Some("alac"),
        b"ac-4" | b"dac4" => Some("ac4"),
        b"ec-3" => Some("eac3"),
        b"ac-3" => Some("ac3"),
        b"mlpa" => Some("truehd"),
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => Some("dts"),
        b"mp4a" => Some("aac"),
        b"Opus" => Some("opus"),
        b".mp3" => Some("mp3"),
        b"lpcm" | b"twos" | b"sowt" | b"in24" | b"in32" | b"fl32" | b"fl64" => Some("pcm_s16le"),
        _ => None,
    }
}

fn scan_mp4_boxes(file: &mut File, start: u64, end: u64, depth: u8) -> Option<String> {
    if depth > 8 || start.checked_add(8)? > end {
        return None;
    }
    let mut pos = start;
    let mut hdr = [0u8; 8];
    let mut ext = [0u8; 8];

    while pos.checked_add(8)? <= end {
        file.seek(SeekFrom::Start(pos)).ok()?;
        file.read_exact(&mut hdr).ok()?;
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];

        let (box_size, header_len) = if size32 == 1 {
            if pos.checked_add(16)? > end {
                break;
            }
            file.read_exact(&mut ext).ok()?;
            let s64 = u64::from_be_bytes(ext);
            (s64, 16u64)
        } else if size32 == 0 {
            (end - pos, 8u64)
        } else {
            (size32, 8u64)
        };

        let body_end = pos.checked_add(box_size)?;
        if box_size < header_len || body_end > end {
            break;
        }
        let body_start = pos + header_len;

        if &box_type == b"stsd" {
            // FullBox: 4 bytes version/flags + 4 bytes entry_count
            if body_start.checked_add(16)? <= body_end {
                file.seek(SeekFrom::Start(body_start + 4)).ok()?;
                let mut count_buf = [0u8; 4];
                file.read_exact(&mut count_buf).ok()?;
                let entry_count = u32::from_be_bytes(count_buf).min(16);
                let mut entry_pos = body_start + 8;
                for _ in 0..entry_count {
                    if entry_pos.checked_add(8)? > body_end {
                        break;
                    }
                    file.seek(SeekFrom::Start(entry_pos)).ok()?;
                    file.read_exact(&mut hdr).ok()?;
                    let entry_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
                    let fourcc = [hdr[4], hdr[5], hdr[6], hdr[7]];
                    let entry_end = entry_pos.checked_add(entry_size)?;
                    if entry_size < 8 || entry_end > body_end {
                        break;
                    }
                    if let Some(codec) = map_fourcc_to_codec(&fourcc) {
                        return Some(codec.to_owned());
                    }
                    entry_pos = entry_end;
                }
            }
        } else if matches!(
            &box_type,
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"edts"
        ) {
            if let Some(found) = scan_mp4_boxes(file, body_start, body_end, depth + 1) {
                return Some(found);
            }
        }

        pos = body_end;
    }
    None
}

/// Fast pure-Rust probe of the primary audio codec inside an MP4/M4A container.
pub fn probe_mp4_audio_codec(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < 16 {
        return None;
    }
    scan_mp4_boxes(&mut file, 0, len, 0)
}

pub fn build_output_path(input: &Path, new_ext: &str) -> PathBuf {
    input.with_extension(new_ext)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn directory() -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("baka-rust-transcode-{}", getrandom::u64().unwrap()));
        std::fs::create_dir(&directory).unwrap();
        directory
    }
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/baka-audio-decode/src/decoders/fixtures")
            .join(name)
    }
    fn options(bitrate: &str) -> TranscodeOptions {
        TranscodeOptions {
            mode: "auto".into(),
            mp3_bitrate: bitrate.into(),
            delete_source: false,
        }
    }
    #[test]
    fn lossless_conversion_is_verified_and_keeps_source() {
        let directory = directory();
        let input = directory.join("alac.m4a");
        std::fs::copy(fixture("tone-alac.m4a"), &input).unwrap();
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result = transcode_file(&input, &options("320k"), cancelled.clone());
        assert!(result.transcoded, "{:?}", result.error);
        assert_eq!(result.format.as_deref(), Some("flac"));
        assert!(input.exists());
        assert_eq!(
            decode_digest(&input, cancelled.clone()).unwrap(),
            decode_digest(Path::new(&result.file_path), cancelled).unwrap()
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn mp3_encoder_preserves_original_and_rejects_unavailable_vbr() {
        let directory = directory();
        let input = directory.join("aac.m4a");
        std::fs::copy(fixture("tone-aac.m4a"), &input).unwrap();
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let unsupported = transcode_file(&input, &options("v0"), cancelled.clone());
        assert!(!unsupported.transcoded);
        assert!(unsupported.error.is_some());
        assert!(!input.with_extension("mp3").exists());
        let result = transcode_file(&input, &options("320k"), cancelled);
        assert!(result.transcoded, "{:?}", result.error);
        assert!(input.exists());
        let original = std::fs::read(&input).unwrap();
        let duplicate = transcode_file(&input, &options("320k"), Default::default());
        assert!(!duplicate.transcoded);
        assert!(duplicate.error.is_some());
        assert_eq!(std::fs::read(&input).unwrap(), original);
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn cancelled_conversion_keeps_source_and_publishes_nothing() {
        let directory = directory();
        let input = directory.join("alac.m4a");
        std::fs::copy(fixture("tone-alac.m4a"), &input).unwrap();
        let result = transcode_file(
            &input,
            &options("320k"),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        assert!(!result.transcoded);
        assert!(result.error.is_some());
        assert!(input.exists());
        assert!(!input.with_extension("flac").exists());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
