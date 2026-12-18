//! Bounded WavPack PCM member-set streaming. No correction sidecar is opened.
use super::AudioDecoder;
use crate::{PlaybackError, Result, source::AudioSource};
use oxideav_wavpack::{self as wv, WavPackBlockHeader};
use std::io::{Read, Seek, SeekFrom};

const MAX_SET_BYTES: usize = 32 * 1024 * 1024;
const MAX_SET_SAMPLES: u64 = 4 * 1024 * 1024;
const MAX_CHANNELS: usize = 32;
const MAX_METADATA_BLOCKS: usize = 1024;
const MAX_METADATA_ITEMS: usize = 65_536;

fn invalid(message: impl Into<String>) -> PlaybackError {
    PlaybackError::new("WAVPACK_DECODE", message)
}
fn codec_error(error: wv::Error) -> PlaybackError {
    invalid(error.to_string())
}
fn io_error(error: std::io::Error) -> PlaybackError {
    PlaybackError::new("SOURCE_IO", format!("WavPack source: {error}"))
}
fn unsupported(message: &str) -> PlaybackError {
    PlaybackError::new("UNSUPPORTED_CODEC", message)
}

// The dependency retains a descriptor for every metadata item. Bound that
// allocation independently of the compressed-byte and decoded-sample budgets.
fn validate_metadata_budget(mut bytes: &[u8]) -> Result<()> {
    let mut count = 0;
    while !bytes.is_empty() {
        count += 1;
        if count > MAX_METADATA_ITEMS || bytes.len() < 2 {
            return Err(invalid("WavPack metadata item limit or truncated header"));
        }
        let large = bytes[0] & 0x80 != 0;
        let header = if large { 4 } else { 2 };
        if bytes.len() < header {
            return Err(invalid("truncated WavPack metadata size"));
        }
        let words = bytes[1] as usize
            | if large {
                (bytes[2] as usize) << 8 | (bytes[3] as usize) << 16
            } else {
                0
            };
        let size = header + words * 2;
        bytes = bytes
            .get(size..)
            .ok_or_else(|| invalid("truncated WavPack metadata"))?;
    }
    Ok(())
}

struct MemberSet {
    bytes: Vec<u8>,
    header: WavPackBlockHeader,
    channels: usize,
}

pub struct WavpackAudioDecoder {
    source: AudioSource,
    rate: u32,
    channels: usize,
    mask: Option<u32>,
    total: u64,
    position: u64,
    float: bool,
    width: u8,
    pending: Option<MemberSet>,
    discard: usize,
    // Validated member-set boundaries, ordered by PCM sample, at most 4096.
    offsets: Vec<(u64, u64)>,
}

impl WavpackAudioDecoder {
    pub fn open(mut source: AudioSource) -> Result<Self> {
        source.seek(SeekFrom::Start(0)).map_err(io_error)?;
        let set = Self::read_set(&mut source, 0, true)?;
        let (block, _) = wv::parse_block(&set.bytes).map_err(codec_error)?;
        let rate = block
            .sample_rate()
            .map_err(codec_error)?
            .filter(|rate| *rate > 0)
            .ok_or_else(|| invalid("missing WavPack sample rate"))?;
        let total = block
            .total_samples_in_file()
            .filter(|total| *total > 0)
            .ok_or_else(|| unsupported("WavPack requires a known nonzero sample count"))?
            as u64;
        if set.header.block_samples as u64 > total {
            return Err(invalid("WavPack block exceeds declared duration"));
        }
        let info = block.channel_info().map_err(codec_error)?;
        let mask = if let Some(info) = info {
            if info.count as usize != set.channels
                || info.mask.count_ones() as usize != set.channels
            {
                return Err(unsupported(
                    "WavPack requires a complete standard speaker mask",
                ));
            }
            Some(info.mask)
        } else if set.channels <= 2 {
            Some(if set.channels == 1 { 4 } else { 3 })
        } else {
            return Err(unsupported(
                "WavPack multichannel stream has no speaker assignment",
            ));
        };
        let float = set.header.flags.float_data;
        let width = set.header.flags.bytes_per_sample();
        Ok(Self {
            source,
            rate,
            channels: set.channels,
            mask,
            total,
            position: 0,
            float,
            width,
            pending: Some(set),
            discard: 0,
            offsets: vec![(0, 0)],
        })
    }

    fn read_header(source: &mut AudioSource) -> Result<([u8; 32], WavPackBlockHeader)> {
        let mut bytes = [0; 32];
        source.read_exact(&mut bytes).map_err(io_error)?;
        let (header, _) = wv::parse_block_header(&bytes).map_err(codec_error)?;
        if header.has_track_id() || header.flags.low_latency_block {
            return Err(unsupported(
                "WavPack multitrack and low-latency modes are unsupported",
            ));
        }
        if header.flags.hybrid {
            return Err(unsupported(
                "Hybrid WavPack and correction sidecars are unsupported",
            ));
        }
        Ok((bytes, header))
    }

    /// Only one set is retained; seeks skip compressed payloads entirely.
    fn read_set(source: &mut AudioSource, expected: u64, payload: bool) -> Result<MemberSet> {
        let mut bytes = Vec::new();
        let mut first: Option<WavPackBlockHeader> = None;
        let mut channels = 0usize;
        let mut compressed = 0usize;
        let mut metadata_blocks = 0;
        loop {
            let (raw, header) = Self::read_header(source)?;
            let size = header.ck_size as u64 + 8;
            let offset = source.stream_position().map_err(io_error)?;
            if offset
                .checked_add(size - 32)
                .is_none_or(|end| end > source.byte_len())
            {
                return Err(invalid("truncated WavPack block"));
            }
            compressed = compressed
                .checked_add(size as usize)
                .filter(|size| *size <= MAX_SET_BYTES)
                .ok_or_else(|| invalid("WavPack compressed member set exceeds limit"))?;
            if header.block_samples == 0 {
                if first.is_some() {
                    return Err(invalid("metadata inside WavPack member set"));
                }
                metadata_blocks += 1;
                if metadata_blocks > MAX_METADATA_BLOCKS {
                    return Err(invalid("too many WavPack metadata blocks"));
                }
                source
                    .seek(SeekFrom::Current((size - 32) as i64))
                    .map_err(io_error)?;
                continue;
            }
            if header.block_index as u64 != expected {
                return Err(invalid("noncontiguous WavPack sample indices"));
            }
            let marker = header.flags.multichannel_marker;
            if let Some(first) = first {
                if marker & 1 != 0
                    || header.block_samples != first.block_samples
                    || (header.total_samples != 0
                        && header.total_samples != wv::TOTAL_SAMPLES_UNKNOWN
                        && first.total_samples != 0
                        && first.total_samples != wv::TOTAL_SAMPLES_UNKNOWN
                        && header.total_samples != first.total_samples)
                    || header.flags.float_data != first.flags.float_data
                    || header.flags.bytes_per_sample() != first.flags.bytes_per_sample()
                    || header.flags.sample_rate_index != first.flags.sample_rate_index
                {
                    return Err(invalid("inconsistent WavPack member set"));
                }
            } else {
                if marker & 1 == 0 {
                    return Err(invalid("missing WavPack initial member"));
                }
                first = Some(header);
            }
            channels += header.flags.channels_in_block() as usize;
            if channels > MAX_CHANNELS
                || header.block_samples as u64 * channels as u64 > MAX_SET_SAMPLES
            {
                return Err(invalid("WavPack decoded member set exceeds limit"));
            }
            if payload {
                let start = bytes.len();
                bytes.resize(start + size as usize, 0);
                bytes[start..start + 32].copy_from_slice(&raw);
                source
                    .read_exact(&mut bytes[start + 32..])
                    .map_err(io_error)?;
                validate_metadata_budget(&bytes[start + 32..])?;
                let (block, _) = wv::parse_block(&bytes[start..]).map_err(codec_error)?;
                for sub in block.sub_blocks() {
                    if let wv::SubBlockId::Unknown(id) = sub.id
                        && (id & 0x20 == 0 || matches!(id, 0x2a | 0x2b))
                    {
                        return Err(unsupported(
                            "WavPack DSD, reordered channels or unknown required metadata are unsupported",
                        ));
                    }
                }
            } else {
                source
                    .seek(SeekFrom::Current((size - 32) as i64))
                    .map_err(io_error)?;
            }
            if marker & 2 != 0 {
                return Ok(MemberSet {
                    bytes,
                    header: first.unwrap(),
                    channels,
                });
            }
        }
    }

    fn validate_set(&self, set: &MemberSet) -> Result<()> {
        if set.channels != self.channels
            || set.header.flags.float_data != self.float
            || set.header.flags.bytes_per_sample() != self.width
            || (set.header.total_samples != 0
                && set.header.total_samples != wv::TOTAL_SAMPLES_UNKNOWN
                && set.header.total_samples as u64 != self.total)
            || set.header.block_index as u64 + set.header.block_samples as u64 > self.total
        {
            return Err(invalid("WavPack stream format changed"));
        }
        Ok(())
    }

    fn remember(&mut self, sample: u64, offset: u64) {
        let stride = self.total.div_ceil(4096);
        if sample < self.total && sample >= self.offsets.last().unwrap().0 + stride {
            self.offsets.push((sample, offset));
        }
    }
}

impl AudioDecoder for WavpackAudioDecoder {
    fn bind_range(&mut self, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
        self.source.bind_request(cancelled)
    }
    fn validate_first_frame(&self) -> Result<()> {
        super::validate_primed_source(&self.source)
    }

    fn codec_name(&self) -> &'static str {
        "WavPack"
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn channel_mask(&self) -> Option<u32> {
        self.mask
    }
    fn duration_secs(&self) -> f64 {
        self.total as f64 / self.rate as f64
    }
    fn position_secs(&self) -> f64 {
        self.position as f64 / self.rate as f64
    }
    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        if !seconds.is_finite() {
            return Err(invalid("WavPack seek must be finite"));
        }
        let target = (seconds.max(0.0) * self.rate as f64)
            .round()
            .min(self.total as f64) as u64;
        self.source.validate_revision().map_err(io_error)?;
        let slot = self
            .offsets
            .partition_point(|&(sample, _)| sample <= target)
            - 1;
        let (mut position, anchor) = self.offsets[slot];
        self.source
            .seek(SeekFrom::Start(anchor))
            .map_err(io_error)?;
        self.pending = None;
        self.discard = 0;
        if target < self.total {
            loop {
                let offset = self.source.stream_position().map_err(io_error)?;
                let set = Self::read_set(&mut self.source, position, false)?;
                self.validate_set(&set)?;
                self.remember(position, offset);
                let end = position + set.header.block_samples as u64;
                if target < end {
                    self.source
                        .seek(SeekFrom::Start(offset))
                        .map_err(io_error)?;
                    let payload = Self::read_set(&mut self.source, position, true)?;
                    if payload.header.block_samples != set.header.block_samples {
                        return Err(invalid("WavPack block length changed during seek"));
                    }
                    self.pending = Some(payload);
                    self.discard = (target - position) as usize;
                    break;
                }
                position = end;
            }
        }
        self.position = target;
        Ok(self.position_secs())
    }
    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        // A guarded source must be consulted even while the first set is buffered.
        let offset = self.source.stream_position().map_err(io_error)?;
        if self.position >= self.total {
            return Ok(false);
        }
        let set = if let Some(set) = self.pending.take() {
            set
        } else {
            let set = Self::read_set(&mut self.source, self.position, true)?;
            self.validate_set(&set)?;
            self.remember(self.position, offset);
            set
        };
        self.validate_set(&set)?;
        for block in wv::iter_blocks(&set.bytes) {
            let block = block.map_err(codec_error)?;
            if block.sample_rate().map_err(codec_error)? != Some(self.rate) {
                return Err(invalid("WavPack sample rate changed"));
            }
            if let Some(info) = block.channel_info().map_err(codec_error)?
                && (info.count as usize != self.channels || Some(info.mask) != self.mask)
            {
                return Err(invalid("WavPack speaker assignment changed"));
            }
        }
        let (decoded, crc_ok) =
            wv::decode_multichannel_stream_muted_bounded(&set.bytes, MAX_SET_SAMPLES)
                .map_err(codec_error)?;
        self.source.stream_position().map_err(io_error)?;
        if !crc_ok {
            return Err(invalid("WavPack PCM checksum mismatch"));
        }
        if decoded.channels != self.channels
            || decoded.samples.len() != set.header.block_samples as usize * self.channels
        {
            return Err(invalid("WavPack output shape mismatch"));
        }
        let scale = 2f64.powi(-(self.width as i32 * 8 - 1)) as f32;
        out.extend(
            decoded
                .samples
                .into_iter()
                .skip(self.discard * self.channels)
                .map(|sample| {
                    if self.float {
                        f32::from_bits(sample as u32)
                    } else {
                        sample as f32 * scale
                    }
                }),
        );
        if out.iter().any(|sample| !sample.is_finite()) {
            out.clear();
            return Err(invalid("nonfinite WavPack PCM samples"));
        }
        self.position = set.header.block_index as u64 + set.header.block_samples as u64;
        self.discard = 0;
        Ok(!out.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Cursor,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    const STEREO: &[u8] = include_bytes!("fixtures/wavpack-stereo.wv");
    fn open(bytes: &[u8]) -> WavpackAudioDecoder {
        WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(bytes.to_vec()))).unwrap()
    }
    fn reference(bytes: &[u8]) -> Vec<f32> {
        let (samples, tail) = bytes.as_chunks::<4>();
        assert!(tail.is_empty());
        samples.iter().copied().map(f32::from_le_bytes).collect()
    }
    #[test]
    fn wavpack_foreign_pcm_matches_reference() {
        for (encoded, expected, channels) in [
            (
                STEREO,
                include_bytes!("fixtures/wavpack-stereo.f32").as_slice(),
                2,
            ),
            (
                include_bytes!("fixtures/wavpack-float.wv").as_slice(),
                include_bytes!("fixtures/wavpack-float.f32").as_slice(),
                1,
            ),
            (
                include_bytes!("fixtures/wavpack-multichannel.wv").as_slice(),
                include_bytes!("fixtures/wavpack-multichannel.f32").as_slice(),
                3,
            ),
            (
                include_bytes!("fixtures/wavpack-mono.wv").as_slice(),
                include_bytes!("fixtures/wavpack-mono.f32").as_slice(),
                1,
            ),
            (
                include_bytes!("fixtures/wavpack-float-stereo.wv").as_slice(),
                include_bytes!("fixtures/wavpack-float-stereo.f32").as_slice(),
                2,
            ),
        ] {
            let mut decoder = open(encoded);
            assert_eq!(decoder.channels(), channels);
            let mut pcm = Vec::new();
            let mut chunk = Vec::new();
            while decoder.next_frame(&mut chunk).unwrap() {
                pcm.extend_from_slice(&chunk);
            }
            assert_eq!(pcm, reference(expected));
            assert_eq!(decoder.position_secs(), decoder.duration_secs());
            let frames = pcm.len() / channels;
            for frame in [frames / 2, frames - 1, 1, 0] {
                decoder
                    .seek_secs(frame as f64 / decoder.sample_rate() as f64)
                    .unwrap();
                assert!(decoder.next_frame(&mut chunk).unwrap());
                assert_eq!(chunk, pcm[frame * channels..frame * channels + chunk.len()]);
            }
        }
    }
    #[test]
    fn repeated_seek_uses_validated_member_offsets() {
        let mut decoder = open(STEREO);
        let seconds = 57_329.0 / f64::from(decoder.rate);
        decoder.seek_secs(seconds).unwrap();
        let mut expected = Vec::new();
        decoder.next_frame(&mut expected).unwrap();
        let AudioSource::Memory(data) = &mut decoder.source else {
            unreachable!()
        };
        data.get_mut()[..4].fill(0);
        decoder.seek_secs(seconds).unwrap();
        let mut actual = Vec::new();
        decoder.next_frame(&mut actual).unwrap();
        assert_eq!(expected, actual);
    }

    #[test]
    fn wavpack_exact_bidirectional_and_end_seek() {
        let expected = reference(include_bytes!("fixtures/wavpack-stereo.f32"));
        let mut decoder = open(STEREO);
        for target in [40_000, 2, 57_329, 0, 22_049, 22_050] {
            let seconds = target as f64 / decoder.sample_rate() as f64;
            assert_eq!(decoder.seek_secs(seconds).unwrap(), seconds);
            let mut chunk = Vec::new();
            assert!(decoder.next_frame(&mut chunk).unwrap());
            assert_eq!(chunk, expected[target * 2..target * 2 + chunk.len()]);
        }
        assert_eq!(decoder.seek_secs(99.0).unwrap(), decoder.duration_secs());
        let mut chunk = vec![1.0];
        assert!(!decoder.next_frame(&mut chunk).unwrap());
        assert!(chunk.is_empty());
        assert!(decoder.seek_secs(f64::NAN).is_err());
    }
    #[test]
    fn wavpack_rejects_truncation_limits_hybrid_and_cancellation() {
        for length in [0, 4, 31, 40, STEREO.len() / 3] {
            let bytes = &STEREO[..length];
            let result =
                WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(bytes.to_vec())));
            if let Ok(mut decoder) = result {
                let mut out = Vec::new();
                loop {
                    match decoder.next_frame(&mut out) {
                        Ok(true) => continue,
                        Err(_) => break,
                        Ok(false) => panic!("truncated stream reached clean EOF"),
                    }
                }
            }
        }
        let mut corrupt = STEREO.to_vec();
        corrupt[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(corrupt))).is_err());
        let mut huge_output = STEREO.to_vec();
        huge_output[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(huge_output))).is_err());
        let mut bad_crc = STEREO.to_vec();
        bad_crc[28] ^= 1;
        assert!(open(&bad_crc).next_frame(&mut Vec::new()).is_err());
        let mut dsd = STEREO.to_vec();
        dsd[32] = 0x0e;
        let error = WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(dsd)))
            .err()
            .unwrap();
        assert_eq!(error.code, "UNSUPPORTED_CODEC");
        let mut unknown_duration = STEREO.to_vec();
        unknown_duration[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(unknown_duration)))
                .err()
                .unwrap()
                .code,
            "UNSUPPORTED_CODEC"
        );
        let mut hybrid = STEREO.to_vec();
        hybrid[24] |= 8;
        let error = WavpackAudioDecoder::open(AudioSource::Memory(Cursor::new(hybrid)))
            .err()
            .unwrap();
        assert_eq!(error.code, "UNSUPPORTED_CODEC");
        let cancelled = Arc::new(AtomicBool::new(false));
        let source =
            AudioSource::Memory(Cursor::new(STEREO.to_vec())).with_cancellation(cancelled.clone());
        let mut decoder = WavpackAudioDecoder::open(source).unwrap();
        cancelled.store(true, Ordering::Release);
        assert!(decoder.next_frame(&mut Vec::new()).is_err());
        assert!(decoder.seek_secs(0.0).is_err());
    }
}
