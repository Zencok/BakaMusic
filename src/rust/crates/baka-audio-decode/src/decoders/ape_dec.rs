//! Frame-streamed Monkey's Audio integer PCM. Metadata is parsed here so hostile
//! counts cannot reach the backend's allocating container parser.
use super::AudioDecoder;
use crate::{PlaybackError, Result, source::AudioSource};
use ape_decoder::FrameDecoder;
use std::io::{Read, Seek, SeekFrom};

const MAX_FRAMES: u32 = 1_000_000;
const MAX_BLOCKS: u32 = 1_179_648;
const MAX_COMPRESSED_FRAME: u64 = 16 * 1024 * 1024;
const MAX_METADATA: u64 = 8 * 1024 * 1024;

pub struct ApeAudioDecoder {
    source: AudioSource,
    decoder: FrameDecoder,
    offsets: Vec<u64>,
    data_end: u64,
    rate: u32,
    channels: usize,
    bits: u16,
    blocks_per_frame: u32,
    final_blocks: u32,
    total_samples: u64,
    position: u64,
}

fn invalid(message: impl Into<String>) -> PlaybackError {
    PlaybackError::new("APE_INVALID", message)
}
fn io_error(error: std::io::Error) -> PlaybackError {
    PlaybackError::new("SOURCE_IO", format!("APE source: {error}"))
}
fn u16le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn u32le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

impl ApeAudioDecoder {
    pub fn open(mut source: AudioSource) -> Result<Self> {
        source.seek(SeekFrom::Start(0)).map_err(io_error)?;
        let mut descriptor = [0; 52];
        source.read_exact(&mut descriptor).map_err(io_error)?;
        if &descriptor[..4] != b"MAC " {
            return Err(invalid("missing APE descriptor at stream start"));
        }
        let version = u16le(&descriptor, 4);
        if !(3980..=3990).contains(&version) {
            return Err(PlaybackError::new(
                "UNSUPPORTED_CODEC",
                "APE requires format version 3.98 through 3.99",
            ));
        }
        let descriptor_size = u64::from(u32le(&descriptor, 8));
        let header_size = u64::from(u32le(&descriptor, 12));
        let seek_size = u64::from(u32le(&descriptor, 16));
        let original_header_size = u64::from(u32le(&descriptor, 20));
        let data_size =
            u64::from(u32le(&descriptor, 24)) | (u64::from(u32le(&descriptor, 28)) << 32);
        let terminating_size = u64::from(u32le(&descriptor, 32));
        if !(52..=MAX_METADATA).contains(&descriptor_size)
            || !(24..=MAX_METADATA).contains(&header_size)
            || original_header_size > MAX_METADATA
            || terminating_size > MAX_METADATA
            || seek_size % 4 != 0
            || seek_size > u64::from(MAX_FRAMES) * 4
        {
            return Err(invalid("invalid or excessive APE metadata sizes"));
        }
        let seek_start = descriptor_size + header_size;
        let data_start = seek_start + seek_size + original_header_size;
        let data_end = data_start
            .checked_add(data_size)
            .ok_or_else(|| invalid("APE data size overflow"))?;
        if data_size == 0
            || data_end
                .checked_add(terminating_size)
                .is_none_or(|end| end > source.byte_len())
        {
            return Err(invalid("APE compressed data exceeds source bounds"));
        }
        source
            .seek(SeekFrom::Start(descriptor_size))
            .map_err(io_error)?;
        let mut header = [0; 24];
        source.read_exact(&mut header).map_err(io_error)?;
        let compression = u16le(&header, 0);
        let flags = u16le(&header, 2);
        let blocks_per_frame = u32le(&header, 4);
        let final_blocks = u32le(&header, 8);
        let frames = u32le(&header, 12);
        let bits = u16le(&header, 16);
        let channels = u16le(&header, 18);
        let rate = u32le(&header, 20);
        // The backend does not apply source-endian/signed-8/float transforms.
        // Unknown flags and multichannel layouts have no verified PCM contract.
        if flags & !0x20 != 0 || !matches!(channels, 1 | 2) || !matches!(bits, 8 | 16 | 24 | 32) {
            return Err(PlaybackError::new(
                "UNSUPPORTED_CODEC",
                "APE supports mono/stereo little-endian integer PCM only",
            ));
        }
        if !matches!(compression, 1000 | 2000 | 3000 | 4000 | 5000)
            || !(1..=768_000).contains(&rate)
            || !(1..=MAX_BLOCKS).contains(&blocks_per_frame)
            || final_blocks == 0
            || final_blocks > blocks_per_frame
            || frames == 0
            || frames > MAX_FRAMES
            || seek_size != u64::from(frames) * 4
        {
            return Err(invalid("invalid APE audio parameters or frame count"));
        }
        source.seek(SeekFrom::Start(seek_start)).map_err(io_error)?;
        let mut offsets = Vec::with_capacity(frames as usize);
        let mut previous_raw = 0;
        let mut wrap = 0u64;
        for index in 0..frames {
            let mut entry = [0; 4];
            source.read_exact(&mut entry).map_err(io_error)?;
            let raw = u32::from_le_bytes(entry);
            if raw < previous_raw {
                wrap += 1u64 << 32;
            }
            let offset = wrap + u64::from(raw);
            let previous = offsets.last().copied();
            if offset < data_start
                || offset >= data_end
                || previous
                    .is_some_and(|prev| offset <= prev || offset - prev > MAX_COMPRESSED_FRAME)
                || (index == 0 && offset != data_start)
            {
                return Err(invalid("invalid APE seek table entry"));
            }
            offsets.push(offset);
            previous_raw = raw;
        }
        if data_end - offsets[offsets.len() - 1] > MAX_COMPRESSED_FRAME {
            return Err(invalid("APE compressed frame exceeds allocation limit"));
        }
        let total_samples =
            u64::from(frames - 1) * u64::from(blocks_per_frame) + u64::from(final_blocks);
        let decoder = FrameDecoder::new(version, channels, bits, compression)
            .map_err(|e| PlaybackError::new("APE_OPEN_FAILED", e.to_string()))?;
        Ok(Self {
            source,
            decoder,
            offsets,
            data_end,
            rate,
            channels: usize::from(channels),
            bits,
            blocks_per_frame,
            final_blocks,
            total_samples,
            position: 0,
        })
    }
}

impl AudioDecoder for ApeAudioDecoder {
    fn bind_range(&mut self, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
        self.source.bind_request(cancelled)
    }
    fn validate_first_frame(&self) -> Result<()> {
        super::validate_primed_source(&self.source)
    }

    fn codec_name(&self) -> &'static str {
        "ape"
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn channel_mask(&self) -> Option<u32> {
        Some(if self.channels == 1 { 4 } else { 3 })
    }
    fn duration_secs(&self) -> f64 {
        self.total_samples as f64 / f64::from(self.rate)
    }
    fn position_secs(&self) -> f64 {
        self.position as f64 / f64::from(self.rate)
    }
    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        if !seconds.is_finite() {
            return Err(PlaybackError::new(
                "SEEK_FAILED",
                "non-finite APE seek position",
            ));
        }
        // Even an EOF/no-op seek must observe cancellation.
        self.source.check_cancelled().map_err(io_error)?;
        self.source.validate_revision().map_err(io_error)?;
        self.position = (seconds.max(0.0) * f64::from(self.rate))
            .round()
            .min(self.total_samples as f64) as u64;
        Ok(self.position_secs())
    }
    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        self.source.stream_position().map_err(io_error)?;
        if self.position >= self.total_samples {
            return Ok(false);
        }
        let frame = (self.position / u64::from(self.blocks_per_frame)) as usize;
        let skip = (self.position % u64::from(self.blocks_per_frame)) as usize;
        let start = self.offsets[frame];
        let end = self
            .offsets
            .get(frame + 1)
            .copied()
            .unwrap_or(self.data_end);
        let remainder = (start - self.offsets[0]) % 4;
        let aligned = start - remainder;
        // Read up to four real lookahead bytes (the bitreader reverses u32 words),
        // padding only beyond compressed EOF. read_exact spans HTTP cache windows.
        let read_end = end.saturating_add(4).min(self.data_end);
        let mut compressed = vec![0; (end - aligned + 4) as usize];
        self.source
            .seek(SeekFrom::Start(aligned))
            .map_err(io_error)?;
        self.source
            .read_exact(&mut compressed[..(read_end - aligned) as usize])
            .map_err(io_error)?;
        let blocks = if frame + 1 == self.offsets.len() {
            self.final_blocks
        } else {
            self.blocks_per_frame
        } as usize;
        let pcm = self
            .decoder
            .decode_frame(&compressed, remainder as u32, blocks)
            .map_err(|e| PlaybackError::new("APE_DECODE_FAILED", e.to_string()))?;
        // Check cancellation again after the bounded frame CPU work.
        self.source.stream_position().map_err(io_error)?;
        let width = usize::from(self.bits / 8);
        let alignment = width * self.channels;
        if pcm.len() != blocks * alignment {
            return Err(invalid("APE decoded frame length mismatch"));
        }
        pcm_to_f32(&pcm[skip * alignment..], self.bits, out);
        self.position += (blocks - skip) as u64;
        Ok(true)
    }
}

fn pcm_to_f32(pcm: &[u8], bits: u16, out: &mut Vec<f32>) {
    out.reserve(pcm.len() / usize::from(bits / 8));
    match bits {
        8 => out.extend(pcm.iter().map(|&v| (f32::from(v) - 128.0) / 128.0)),
        16 => out.extend(
            pcm.as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0),
        ),
        24 => out.extend(
            pcm.as_chunks::<3>()
                .0
                .iter()
                .map(|b| ((i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32) / 8_388_608.0),
        ),
        32 => out.extend(
            pcm.as_chunks::<4>()
                .0
                .iter()
                .map(|b| (f64::from(i32::from_le_bytes(*b)) / 2_147_483_648.0) as f32),
        ),
        _ => unreachable!("validated APE PCM width"),
    }
}

#[cfg(test)]
#[path = "ape_tests.rs"]
mod tests;
