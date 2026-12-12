//! Unified pure-Rust audio decoder multiplexer (Symphonia, APE, WavPack, DSD, E-AC-3, AC-4, AV3A).
//! Explicitly rejects closed-source DTS streams with `UNSUPPORTED_CODEC`.

pub mod ac4_dec;
pub mod ape_dec;
pub mod av3a_dec;
mod av3a_mp4;
pub mod dsd_dec;
pub mod eac3_dec;
mod raw;
pub mod symphonia_dec;
#[cfg(test)]
mod tests;
pub mod wavpack_dec;

use crate::{PlaybackError, Result};
use crate::{
    mp4_track::{Mp4AudioCodec, parse_mp4_audio_track},
    source::AudioSource,
};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

/// Runtime configuration passed to decoders (e.g. external AV3A model directories).
#[derive(Debug, Clone, Default)]
pub struct DecoderRuntimeConfig {
    pub av3a_asset_dirs: Vec<PathBuf>,
}

/// Unified streaming PCM decoder trait implemented by every pure-Rust codec backend.
pub trait AudioDecoder: Send {
    /// Opt into sequential ranges only if interrupted decoding remains seekable.
    fn bind_range(&mut self, _cancelled: Arc<AtomicBool>) -> bool {
        false
    }
    fn codec_name(&self) -> &'static str;
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> usize;
    /// WAVEFORMATEXTENSIBLE speaker mask; PCM is interleaved in ascending bit order.
    fn channel_mask(&self) -> Option<u32> {
        None
    }
    fn duration_secs(&self) -> f64;
    fn position_secs(&self) -> f64;
    fn seek_secs(&mut self, seconds: f64) -> Result<f64>;
    /// Decode the next chunk of interleaved `f32` PCM (`channels()` interleaved) into `out`.
    /// Returns `Ok(true)` if samples were written, `Ok(false)` on clean EOF.
    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool>;
}

/// Detect and open the appropriate pure-Rust decoder for `source`.
pub fn open_decoder(
    source: AudioSource,
    url_hint: &str,
    config: &DecoderRuntimeConfig,
) -> Result<Box<dyn AudioDecoder>> {
    let mut inner = open_unprimed(source, url_hint, config)?;
    let mut first = Vec::new();
    if !inner.next_frame(&mut first)? || first.is_empty() {
        return Err(PlaybackError::new(
            "DECODE_EMPTY",
            "audio stream contains no decodable samples",
        ));
    }
    Ok(Box::new(PrimedDecoder {
        inner,
        first: Some(first),
        position: 0.0,
    }))
}

struct PrimedDecoder {
    inner: Box<dyn AudioDecoder>,
    first: Option<Vec<f32>>,
    position: f64,
}
impl AudioDecoder for PrimedDecoder {
    fn bind_range(&mut self, cancelled: Arc<AtomicBool>) -> bool {
        self.inner.bind_range(cancelled)
    }
    fn codec_name(&self) -> &'static str {
        self.inner.codec_name()
    }
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
    fn channels(&self) -> usize {
        self.inner.channels()
    }
    fn channel_mask(&self) -> Option<u32> {
        self.inner.channel_mask()
    }
    fn duration_secs(&self) -> f64 {
        self.inner.duration_secs()
    }
    fn position_secs(&self) -> f64 {
        self.position
    }
    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        self.position = self.inner.seek_secs(seconds)?;
        self.first = None;
        Ok(self.position)
    }
    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        let available = if let Some(first) = self.first.take() {
            *out = first;
            true
        } else {
            self.inner.next_frame(out)?
        };
        self.position = self.inner.position_secs();
        Ok(available)
    }
}

fn open_unprimed(
    mut source: AudioSource,
    url_hint: &str,
    config: &DecoderRuntimeConfig,
) -> Result<Box<dyn AudioDecoder>> {
    let lower_hint = url_hint
        .split(['?', '#'])
        .next()
        .unwrap_or(url_hint)
        .to_ascii_lowercase();
    if lower_hint.ends_with(".dts") || lower_hint.contains(".dts?") {
        return Err(PlaybackError::new(
            "UNSUPPORTED_CODEC",
            "BakaMusic PC 开源版不包含闭源 DTS 解码器，无法播放 DTS 音频",
        ));
    }

    let head = source.peek_head(64).map_err(|e| {
        PlaybackError::new("SOURCE_IO", format!("failed to probe stream head: {e}"))
    })?;

    // Check raw DTS sync words (Big-endian 16-bit 7FFE8001, LE FE7F0180, 14-bit 1FFFE800)
    if is_raw_dts_magic(&head) {
        return Err(PlaybackError::new(
            "UNSUPPORTED_CODEC",
            "检测到 DTS 音频流，BakaMusic PC 开源版不支持闭源 DTS 解码",
        ));
    }

    if head.starts_with(b"MAC ") || lower_hint.ends_with(".ape") {
        return Ok(Box::new(ape_dec::ApeAudioDecoder::open(source)?));
    }
    if head.starts_with(b"wvpk") || lower_hint.ends_with(".wv") {
        return Ok(Box::new(wavpack_dec::WavpackAudioDecoder::open(source)?));
    }

    // 1. DSF / DSDIFF (.dff, plain DSD or DST lossless)
    if baka_dsd::is_dsd_magic(&head) || lower_hint.ends_with(".dsf") || lower_hint.ends_with(".dff")
    {
        return Ok(Box::new(dsd_dec::DsdAudioDecoder::open(source)?));
    }

    // 2. Raw AC-4 sync header (0xAC40 / 0xAC41)
    if (head.len() >= 2 && head[0] == 0xAC && (head[1] == 0x40 || head[1] == 0x41))
        || lower_hint.ends_with(".ac4")
    {
        return Ok(Box::new(ac4_dec::Ac4AudioDecoder::open_raw(source)?));
    }

    // 3. Raw E-AC-3 / AC-3 syncword (0x0B77)
    if (head.len() >= 2 && head[0] == 0x0B && head[1] == 0x77)
        || lower_hint.ends_with(".eac3")
        || lower_hint.ends_with(".ec3")
    {
        return Ok(Box::new(eac3_dec::Eac3AudioDecoder::open_raw(source)?));
    }

    // 4. Raw AV3A syncword (0xFFFx / .av3a)
    if lower_hint.ends_with(".av3a") || baka_av3a_core::FrameHeader::parse(&head).is_ok() {
        return Ok(Box::new(av3a_dec::Av3aAudioDecoder::open_raw(
            source, config,
        )?));
    }

    // 5. ISO BMFF MP4/M4A inspection for specialized codecs (ec-3, ac-4, av3a, or reject dts*)
    if let Some(mp4) = parse_mp4_audio_track(&mut source)
        .map_err(|e| PlaybackError::new("MP4_INDEX_FAILED", e.to_string()))?
    {
        match mp4.codec {
            Mp4AudioCodec::UnsupportedDts => {
                return Err(PlaybackError::new(
                    "UNSUPPORTED_CODEC",
                    "MP4 包含 DTS/DTS:X 音轨，BakaMusic PC 开源版不支持闭源 DTS 解码",
                ));
            }
            Mp4AudioCodec::Eac3 => {
                return Ok(Box::new(eac3_dec::Eac3AudioDecoder::open_mp4(source, mp4)?));
            }
            Mp4AudioCodec::Ac4 => {
                return Ok(Box::new(ac4_dec::Ac4AudioDecoder::open_mp4(source, mp4)?));
            }
            Mp4AudioCodec::Av3a => {
                return Ok(Box::new(av3a_mp4::Av3aMp4Decoder::open(source, config)?));
            }
            Mp4AudioCodec::Other(_) => {
                // Fall through to Symphonia (AAC, ALAC, MP3, FLAC-in-MP4, etc.)
            }
        }
    }

    // 6. Mainstream formats via pure-Rust Symphonia (FLAC, ALAC, MP3, AAC, Vorbis, WAV, AIFF...)
    Ok(Box::new(symphonia_dec::SymphoniaAudioDecoder::open(
        source, url_hint,
    )?))
}

fn is_raw_dts_magic(head: &[u8]) -> bool {
    if head.len() < 4 {
        return false;
    }
    matches!(
        &head[..4],
        [0x7F, 0xFE, 0x80, 0x01]
            | [0xFE, 0x7F, 0x01, 0x80]
            | [0x1F, 0xFF, 0xE8, 0x00]
            | [0xFF, 0x1F, 0x00, 0xE8]
            | [0x64, 0x58, 0x20, 0x25] // DTS-HD EXSS syncword
    )
}
