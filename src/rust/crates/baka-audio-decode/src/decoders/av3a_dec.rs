//! Pure-Rust AV3A (Audio Vivid) decoder with built-in model and codebook assets.
//!
//! Incorporates the Apple/macOS adaptations from `BakaMusicFlutter`:
//! - Explicit MP4 `elst` presentation edit-list trimming so coded decode history and seek
//!   positions stay aligned without CoreAudio/AVFoundation stalls.
//! - Explicit `WAVEFORMATEXTENSIBLE` speaker channel ordering (`wave_layout`) and non-finite
//!   PCM validation.
//! - Built-in `model.bin` + `lsf.bin`, with explicit environment or directory overrides.

use super::DecoderRuntimeConfig;
use crate::source::AudioSource;
use crate::{PlaybackError, Result};
use baka_av3a_core::{FrameHeader, Profile, model::HyperModel, shaping::LsfCodebooks};
use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

#[derive(Clone)]
pub(super) struct Av3aAssets {
    pub(super) model: Arc<HyperModel>,
    pub(super) lsf: Arc<LsfCodebooks>,
}

const BUILTIN_MODEL: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../res/av3a/model.bin"
));
const BUILTIN_LSF: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../res/av3a/lsf.bin"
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

pub(super) fn load_av3a_assets(config: &DecoderRuntimeConfig) -> Result<Av3aAssets> {
    assets_with_overrides(
        config,
        std::env::var_os("BAKA_AV3A_MODEL_PATH").map(PathBuf::from),
        std::env::var_os("BAKA_AV3A_LSF_PATH").map(PathBuf::from),
    )
}

/// Speaker reorder mapping from AV3A coded channel order to WAVE standard channel order
/// (ported directly from `BakaMusicFlutter/rust/crates/baka-proxy/src/av3a_packet.rs`).
pub(super) fn wave_channel_order(profile: Profile) -> Result<&'static [usize]> {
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

pub use super::av3a_mp4::Av3aAudioDecoder;

pub(super) fn index_raw(source: AudioSource) -> Result<(AudioSource, FrameHeader, Vec<u64>)> {
    let mut raw = super::raw::RawPackets::new(source);
    if !raw.next(true)? {
        return Err(PlaybackError::new(
            "AV3A_INVALID_STREAM",
            "empty AV3A stream",
        ));
    }
    let header = FrameHeader::validate_crc(&raw.packet)
        .map_err(|e| PlaybackError::new("AV3A_INVALID_STREAM", e.to_string()))?;
    raw.rewind()?;
    // Establish duration by bounded header discovery, without a whole-track PCM pass.
    let mut offset = 0u64;
    let mut offsets = vec![0];
    let total = raw.source.byte_len();
    let mut head = [0u8; 32];
    while offset < total {
        if offsets.len() > 1_000_000 {
            return Err(PlaybackError::new(
                "AV3A_INVALID_STREAM",
                "AV3A packet index exceeds limit",
            ));
        }
        raw.source
            .seek(SeekFrom::Start(offset))
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        let length = (total - offset).min(32) as usize;
        raw.source
            .read_exact(&mut head[..length])
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        let current = FrameHeader::parse(&head[..length])
            .map_err(|e| PlaybackError::new("AV3A_INVALID_STREAM", e.to_string()))?;
        let size = current.frame_bytes() as u64;
        if size == 0
            || size > 1024 * 1024
            || size > total - offset
            || current.sample_rate != header.sample_rate
            || current.channels != header.channels
            || wave_channel_mask(current.profile)? != wave_channel_mask(header.profile)?
        {
            return Err(PlaybackError::new(
                "AV3A_INVALID_STREAM",
                "AV3A raw frame bounds or format changed",
            ));
        }
        offset += size;
        offsets.push(offset);
    }
    raw.rewind()?;

    Ok((raw.source, header, offsets))
}

pub(super) fn wave_channel_mask(profile: Profile) -> Result<u32> {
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
