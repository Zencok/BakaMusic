//! Pure-Rust AV3A (Audio Vivid) decoder with built-in model and codebook assets.
//!
//! Incorporates the Apple/macOS adaptations from `BakaMusicFlutter`:
//! - Explicit MP4 `elst` presentation edit-list trimming so coded decode history and seek
//!   positions stay aligned without CoreAudio/AVFoundation stalls.
//! - Explicit `WAVEFORMATEXTENSIBLE` speaker channel ordering (`wave_layout`) and non-finite
//!   PCM validation.
//! - Built-in `model.bin` + `lsf.bin`, with explicit environment or directory overrides.

use super::{AudioDecoder, DecoderRuntimeConfig};
use crate::{mp4_track::Mp4AudioTrack, source::AudioSource};
use baka_av3a_core::{
    FrameHeader, Profile, decoder::Decoder, model::HyperModel, shaping::LsfCodebooks,
};
use baka_playback::{PlaybackError, Result};
use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

#[derive(Clone)]
struct Av3aAssets {
    model: Arc<HyperModel>,
    lsf: Arc<LsfCodebooks>,
}

const BUILTIN_MODEL: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../res/av3a/model.bin"
));
const BUILTIN_LSF: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../res/av3a/lsf.bin"
));
const MAX_MODEL_BYTES: usize = 32 * 1024 * 1024;
const LSF_BYTES: usize = 43_976;

fn parse_assets(model_bytes: &[u8], lsf_bytes: &[u8]) -> Result<Av3aAssets> {
    if model_bytes.is_empty() || model_bytes.len() > MAX_MODEL_BYTES || lsf_bytes.len() != LSF_BYTES
    {
        return Err(PlaybackError::new(
            "AV3A_ASSETS_INVALID",
            "invalid AV3A asset size",
        ));
    }
    Ok(Av3aAssets {
        model: Arc::new(
            HyperModel::parse(model_bytes)
                .map_err(|e| PlaybackError::new("AV3A_ASSETS_INVALID", e.to_string()))?,
        ),
        lsf: Arc::new(
            LsfCodebooks::parse(lsf_bytes)
                .map_err(|e| PlaybackError::new("AV3A_ASSETS_INVALID", e.to_string()))?,
        ),
    })
}

fn builtin_assets() -> Result<Av3aAssets> {
    static ASSETS: OnceLock<Result<Av3aAssets>> = OnceLock::new();
    ASSETS
        .get_or_init(|| parse_assets(BUILTIN_MODEL, BUILTIN_LSF))
        .clone()
}

fn load_asset_files(model_path: PathBuf, lsf_path: PathBuf) -> Result<Av3aAssets> {
    // Bound the read itself, including files that grow after their metadata was read.
    fn read_bounded(path: &std::path::Path, limit: usize) -> Result<Vec<u8>> {
        let file = std::fs::File::open(path)
            .map_err(|e| PlaybackError::new("AV3A_ASSETS_IO", e.to_string()))?;
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| PlaybackError::new("AV3A_ASSETS_IO", e.to_string()))?;
        Ok(bytes)
    }
    let model = read_bounded(&model_path, MAX_MODEL_BYTES)?;
    let lsf = read_bounded(&lsf_path, LSF_BYTES)?;
    parse_assets(&model, &lsf)
}

fn assets_with_overrides(
    config: &DecoderRuntimeConfig,
    model_path: Option<PathBuf>,
    lsf_path: Option<PathBuf>,
) -> Result<Av3aAssets> {
    match (model_path, lsf_path) {
        (Some(model), Some(lsf)) => return load_asset_files(model, lsf),
        (None, None) => {}
        _ => {
            return Err(PlaybackError::new(
                "AV3A_ASSETS_INVALID",
                "Set both BAKA_AV3A_MODEL_PATH and BAKA_AV3A_LSF_PATH for an AV3A asset override",
            ));
        }
    }
    // Host-provided directories are optional search candidates. No files means
    // use the built-in pair; discovering either file selects a strict override.
    if let Some(dir) = config
        .av3a_asset_dirs
        .iter()
        .find(|dir| dir.join("model.bin").exists() || dir.join("lsf.bin").exists())
    {
        return load_asset_files(dir.join("model.bin"), dir.join("lsf.bin"));
    }
    builtin_assets()
}

fn load_av3a_assets(config: &DecoderRuntimeConfig) -> Result<Av3aAssets> {
    assets_with_overrides(
        config,
        std::env::var_os("BAKA_AV3A_MODEL_PATH").map(PathBuf::from),
        std::env::var_os("BAKA_AV3A_LSF_PATH").map(PathBuf::from),
    )
}

/// Speaker reorder mapping from AV3A coded channel order to WAVE standard channel order
/// (ported directly from `BakaMusicFlutter/rust/crates/baka-proxy/src/av3a_packet.rs`).
fn wave_channel_order(profile: Profile) -> Result<&'static [usize]> {
    let Profile::ChannelBed { configuration } = profile else {
        return Err(PlaybackError::new(
            "AV3A_UNSUPPORTED_PROFILE",
            "AV3A 对象/HOA 轨道需要显式声道映射，暂不支持直接解码",
        ));
    };
    Ok(match configuration {
        0 => &[0],
        1 => &[0, 1],
        2 => &[0, 1, 2, 3, 4, 5],
        3 => &[0, 1, 2, 3, 6, 7, 4, 5],
        7 => &[0, 1, 2, 3, 4, 5, 6, 7],
        8 => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        9 => &[0, 1, 2, 3, 6, 7, 4, 5, 8, 9],
        10 => &[0, 1, 2, 3, 6, 7, 4, 5, 8, 9, 10, 11],
        _ => {
            return Err(PlaybackError::new(
                "AV3A_UNSUPPORTED_LAYOUT",
                "不支持的 AV3A 扬声器布局配置",
            ));
        }
    })
}

enum Av3aInput {
    Mp4 {
        source: AudioSource,
        track: Mp4AudioTrack,
        next_sample: usize,
        pkt_buf: Vec<u8>,
        trim_remaining_frames: u64,
    },
    Raw {
        packets: Vec<Vec<u8>>,
        next_packet: usize,
    },
}

pub struct Av3aAudioDecoder {
    decoder: Decoder,
    input: Av3aInput,
    sample_rate: u32,
    channels: usize,
    duration_secs: f64,
    emitted_frames: u64,
    channel_mask: Option<u32>,
    pending_pcm: Vec<f32>,
}

impl Av3aAudioDecoder {
    pub fn open_mp4(
        source: AudioSource,
        track: Mp4AudioTrack,
        config: &DecoderRuntimeConfig,
    ) -> Result<Self> {
        let assets = load_av3a_assets(config)?;
        let decoder = Decoder::new(assets.model, assets.lsf);
        let duration_secs = track.duration_secs();
        let sample_rate = track.sample_rate;
        let channels = usize::from(track.channels);
        let trim_remaining_frames = if track.timescale > 0 {
            track
                .edit_media_start_ticks
                .saturating_mul(u64::from(sample_rate))
                / u64::from(track.timescale)
        } else {
            0
        };
        Ok(Self {
            decoder,
            input: Av3aInput::Mp4 {
                source,
                track,
                next_sample: 0,
                pkt_buf: Vec::with_capacity(64 * 1024),
                trim_remaining_frames,
            },
            sample_rate,
            channels,
            duration_secs,
            emitted_frames: 0,
            channel_mask: None,
            pending_pcm: Vec::new(),
        })
    }

    pub fn open_raw(mut source: AudioSource, config: &DecoderRuntimeConfig) -> Result<Self> {
        let assets = load_av3a_assets(config)?;
        let decoder = Decoder::new(assets.model, assets.lsf);
        let mut raw = Vec::new();
        source
            .by_ref()
            .take(128 * 1024 * 1024 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| PlaybackError::new("AV3A_READ_FAILED", e.to_string()))?;
        if raw.len() > 128 * 1024 * 1024 {
            return Err(PlaybackError::new(
                "AV3A_READ_FAILED",
                "raw AV3A stream exceeds 128 MiB limit",
            ));
        }
        let (packets, header) = raw_packets(&raw)?;
        let duration_secs =
            packets.len() as f64 * f64::from(FrameHeader::SAMPLES) / f64::from(header.sample_rate);
        Ok(Self {
            decoder,
            input: Av3aInput::Raw {
                packets,
                next_packet: 0,
            },
            sample_rate: header.sample_rate,
            channels: usize::from(header.channels),
            duration_secs,
            emitted_frames: 0,
            channel_mask: Some(wave_channel_mask(header.profile)?),
            pending_pcm: Vec::new(),
        })
    }
}

impl AudioDecoder for Av3aAudioDecoder {
    fn codec_name(&self) -> &'static str {
        "av3a"
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> usize {
        self.channels
    }
    fn channel_mask(&self) -> Option<u32> {
        self.channel_mask
    }

    fn duration_secs(&self) -> f64 {
        self.duration_secs
    }

    fn position_secs(&self) -> f64 {
        self.emitted_frames as f64 / f64::from(self.sample_rate.max(1))
    }

    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        if !seconds.is_finite() {
            return Err(PlaybackError::new(
                "SEEK_FAILED",
                "non-finite seek position",
            ));
        }
        let clamped = seconds.clamp(0.0, self.duration_secs.max(0.0));
        self.decoder.reset();
        match &mut self.input {
            Av3aInput::Mp4 {
                track,
                next_sample,
                trim_remaining_frames,
                ..
            } => {
                *next_sample = 0;
                *trim_remaining_frames = track
                    .edit_media_start_ticks
                    .saturating_mul(u64::from(self.sample_rate))
                    / u64::from(track.timescale.max(1));
            }
            Av3aInput::Raw { next_packet, .. } => {
                *next_packet = 0;
            }
        }
        self.emitted_frames = 0;
        self.pending_pcm.clear();
        let target = (clamped * f64::from(self.sample_rate)).round() as u64;
        let mut pcm = Vec::new();
        while self.emitted_frames < target && self.next_frame(&mut pcm)? {
            if self.emitted_frames > target {
                let tail = (self.emitted_frames - target) as usize * self.channels;
                self.pending_pcm.extend_from_slice(&pcm[pcm.len() - tail..]);
                self.emitted_frames = target;
            }
        }
        Ok(self.position_secs())
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        if !self.pending_pcm.is_empty() {
            std::mem::swap(out, &mut self.pending_pcm);
            self.emitted_frames += (out.len() / self.channels) as u64;
            return Ok(true);
        }
        loop {
            let (packet, trim_frames): (&[u8], u64) = match &mut self.input {
                Av3aInput::Mp4 {
                    source,
                    track,
                    next_sample,
                    pkt_buf,
                    trim_remaining_frames,
                } => {
                    if *next_sample >= track.samples.len() {
                        return Ok(false);
                    }
                    let entry = track.samples[*next_sample];
                    *next_sample += 1;
                    pkt_buf.resize(entry.size as usize, 0);
                    source
                        .seek(SeekFrom::Start(entry.offset))
                        .and_then(|_| source.read_exact(pkt_buf))
                        .map_err(|e| PlaybackError::new("AV3A_READ_FAILED", e.to_string()))?;
                    (pkt_buf.as_slice(), *trim_remaining_frames)
                }
                Av3aInput::Raw {
                    packets,
                    next_packet,
                } => {
                    if *next_packet >= packets.len() {
                        return Ok(false);
                    }
                    let p = &packets[*next_packet];
                    *next_packet += 1;
                    (p.as_slice(), 0)
                }
            };

            let header = FrameHeader::validate_crc(packet)
                .map_err(|e| PlaybackError::new("AV3A_CRC_FAILED", e.to_string()))?;
            let order = wave_channel_order(header.profile)?;
            let pcm = self
                .decoder
                .decode(packet)
                .map_err(|e| PlaybackError::new("AV3A_DECODE_FAILED", e.to_string()))?;

            let ch = usize::from(pcm.channels);
            if ch == 0
                || ch != order.len()
                || pcm.sample_rate != header.sample_rate
                || pcm.channels != header.channels
                || pcm.samples.len() != FrameHeader::SAMPLES as usize * ch
                || pcm.samples.iter().any(|v| !v.is_finite())
            {
                return Err(PlaybackError::new(
                    "AV3A_INVALID_PCM",
                    "AV3A 解码输出了非法的 PCM 布局或 NaN 样本",
                ));
            }
            self.sample_rate = pcm.sample_rate.max(1);
            self.channels = ch;
            self.channel_mask = Some(wave_channel_mask(header.profile)?);

            let total_frames = pcm.samples.len() / ch;
            let skip = (trim_frames as usize).min(total_frames);
            if let Av3aInput::Mp4 {
                trim_remaining_frames,
                ..
            } = &mut self.input
            {
                *trim_remaining_frames = trim_remaining_frames.saturating_sub(skip as u64);
            }
            if skip >= total_frames {
                continue;
            }

            let kept_frames = (total_frames - skip).min(
                ((self.duration_secs * f64::from(self.sample_rate)).round() as u64)
                    .saturating_sub(self.emitted_frames) as usize,
            );
            if kept_frames == 0 {
                return Ok(false);
            }
            out.reserve(kept_frames * ch);
            for frame in pcm.samples[skip * ch..(skip + kept_frames) * ch].chunks_exact(ch) {
                for &src_ch in order {
                    out.push(frame[src_ch]);
                }
            }
            self.emitted_frames += kept_frames as u64;
            return Ok(true);
        }
    }
}

fn wave_channel_mask(profile: Profile) -> Result<u32> {
    wave_channel_order(profile)?;
    let Profile::ChannelBed { configuration } = profile else {
        unreachable!()
    };
    Ok(match configuration {
        0 => 0x4,
        1 => 0x3,
        2 => 0x3f,
        3 => 0x63f,
        7 => 0x503f,
        8 => 0x2d03f,
        9 => 0x563f,
        10 => 0x2d63f,
        _ => unreachable!(),
    })
}

fn raw_packets(data: &[u8]) -> Result<(Vec<Vec<u8>>, FrameHeader)> {
    let mut packets = Vec::new();
    let mut initial: Option<FrameHeader> = None;
    let mut offset = 0;
    while offset < data.len() {
        let header = FrameHeader::parse(&data[offset..])
            .map_err(|e| PlaybackError::new("AV3A_INVALID_STREAM", e.to_string()))?;
        let end = offset + header.frame_bytes();
        let packet = data
            .get(offset..end)
            .ok_or_else(|| PlaybackError::new("AV3A_INVALID_STREAM", "truncated AV3A frame"))?;
        FrameHeader::validate_crc(packet)
            .map_err(|e| PlaybackError::new("AV3A_CRC_FAILED", e.to_string()))?;
        wave_channel_order(header.profile)?;
        if initial.as_ref().is_some_and(|first| {
            first.sample_rate != header.sample_rate || first.profile != header.profile
        }) {
            return Err(PlaybackError::new(
                "AV3A_INVALID_STREAM",
                "AV3A format changed mid-stream",
            ));
        }
        initial.get_or_insert(header);
        packets.push(packet.to_vec());
        offset = end;
    }
    let initial =
        initial.ok_or_else(|| PlaybackError::new("AV3A_INVALID_STREAM", "empty AV3A stream"))?;
    Ok((packets, initial))
}

#[cfg(test)]
mod asset_tests {
    use super::*;

    #[test]
    fn builtin_assets_parse_and_are_cached_without_runtime_configuration() {
        assert_eq!(BUILTIN_MODEL.len(), 79_930);
        assert_eq!(BUILTIN_LSF.len(), LSF_BYTES);
        assert!(parse_assets(BUILTIN_MODEL, BUILTIN_LSF).is_ok());
        let first = assets_with_overrides(&DecoderRuntimeConfig::default(), None, None).unwrap();
        let second = builtin_assets().unwrap();
        assert!(Arc::ptr_eq(&first.model, &second.model));
        assert!(Arc::ptr_eq(&first.lsf, &second.lsf));
    }

    #[test]
    fn explicit_invalid_assets_do_not_fall_back_to_builtin() {
        assert!(parse_assets(&[], BUILTIN_LSF).is_err());
        assert!(parse_assets(BUILTIN_MODEL, &[]).is_err());
        let config = DecoderRuntimeConfig::default();
        assert!(assets_with_overrides(&config, Some(PathBuf::new()), None).is_err());
        assert!(
            assets_with_overrides(&config, Some(PathBuf::new()), Some(PathBuf::new())).is_err()
        );
    }

    #[test]
    fn missing_directory_candidates_use_builtin_but_partial_pairs_are_errors() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("baka-av3a-assets-{}-{suffix}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let config = DecoderRuntimeConfig {
            av3a_asset_dirs: vec![dir.join("missing"), dir.clone()],
        };
        let selected = assets_with_overrides(&config, None, None).unwrap();
        let builtin = builtin_assets().unwrap();
        assert!(Arc::ptr_eq(&selected.model, &builtin.model));
        assert!(Arc::ptr_eq(&selected.lsf, &builtin.lsf));

        std::fs::write(dir.join("model.bin"), BUILTIN_MODEL).unwrap();
        let partial = assets_with_overrides(&config, None, None).err().unwrap();
        std::fs::write(dir.join("lsf.bin"), b"invalid-codebook").unwrap();
        let invalid = assets_with_overrides(&config, None, None).err().unwrap();
        std::fs::remove_file(dir.join("model.bin")).unwrap();
        std::fs::remove_file(dir.join("lsf.bin")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        assert_eq!(partial.code, "AV3A_ASSETS_IO");
        assert_eq!(invalid.code, "AV3A_ASSETS_INVALID");
    }
}
