//! Pure-Rust streaming decoder for `.dsf` (Sony DSF) and `.dff` (Philips DSDIFF 1.5,
//! both uncompressed `DSD ` and lossless `DST ` compressed) audio files.
//!
//! Combines `dsd-file`, `dsd-dst`, and `dsd2pcm` (all `MIT OR Apache-2.0`, zero C FFI)
//! into a single seekable `f32` PCM decoder and metadata prober for BakaMusic PC.

use dsd_dst::Decoder as DstDecoder;
use dsd_file::{DsdReader, Sound, dff, dsf};
use dsd2pcm::decimator::{Cutoff, Decimator, GRID_TO_UNIT, PcmRate};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};
use thiserror::Error;

/// Standard +6 dB SACD/DSD-to-PCM gain compensation (2.0x linear) used by reference DSD players.
const DSD_PCM_GAIN: f64 = 2.0;

#[derive(Debug, Error)]
pub enum DsdError {
    #[error("DSD container error: {0}")]
    Container(String),
    #[error("DST decode error: {0}")]
    Dst(String),
    #[error("DSD decimator error: {0}")]
    Decimator(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported DSD configuration: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, DsdError>;

/// Detected DSD container kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DsdContainerKind {
    Dsf,
    DffPlain,
    DffDst,
}

/// Probed DSD file header metadata.
#[derive(Debug, Clone)]
pub struct DsdMetadata {
    pub kind: DsdContainerKind,
    pub channels: u16,
    /// Native 1-bit DSD sample rate in Hz (e.g. `2_822_400` for DSD64, `5_644_800` for DSD128).
    pub dsd_rate: u32,
    /// Decimated output PCM sample rate in Hz (`dsd_rate / 32`, e.g. `88_200` for DSD64).
    pub pcm_rate: u32,
    pub duration_secs: f64,
    /// Byte offset of an embedded ID3v2 tag in DSF, if present.
    pub id3_offset: Option<u64>,
    /// Raw embedded ID3v2 tag bytes extracted from a DSDIFF (.dff) `ID3 ` chunk, if present.
    pub id3_bytes: Option<Vec<u8>>,
}

/// Fast magic check for DSF (`"DSD "`) or DSDIFF (`"FRM8" ... "DSD "`).
#[inline]
pub fn is_dsd_magic(head: &[u8]) -> bool {
    if head.len() >= 4 && &head[..4] == b"DSD " {
        return true;
    }
    head.len() >= 16 && &head[..4] == b"FRM8" && &head[12..16] == b"DSD "
}

/// Probe DSD header metadata from any seekable reader without decoding audio payload.
pub fn probe_dsd_reader<R: Read + Seek>(reader: &mut R) -> Result<DsdMetadata> {
    reader.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 16];
    reader.read_exact(&mut magic)?;
    reader.seek(SeekFrom::Start(0))?;
    if &magic[..4] == b"DSD " {
        let hdr = dsf::read_header(reader).map_err(|e| DsdError::Container(e.to_string()))?;
        let dsd_rate = hdr.sample_rate;
        let pcm_rate = (dsd_rate / 32).max(1);
        let id3_offset = (hdr.metadata_offset > 0).then_some(hdr.metadata_offset);
        Ok(DsdMetadata {
            kind: DsdContainerKind::Dsf,
            channels: hdr.channels as u16,
            dsd_rate,
            pcm_rate,
            duration_secs: hdr.duration_secs(),
            id3_offset,
            id3_bytes: None,
        })
    } else if &magic[..4] == b"FRM8" && &magic[12..16] == b"DSD " {
        let hdr = dff::read_header(reader).map_err(|e| DsdError::Container(e.to_string()))?;
        let dsd_rate = hdr.sample_rate;
        let pcm_rate = (dsd_rate / 32).max(1);
        let kind = if hdr.dst_frames.is_some() {
            DsdContainerKind::DffDst
        } else {
            DsdContainerKind::DffPlain
        };
        let id3_bytes = dff::find_id3(reader, 1024 * 1024).ok().flatten();
        reader.seek(SeekFrom::Start(0))?;
        Ok(DsdMetadata {
            kind,
            channels: hdr.channels,
            dsd_rate,
            pcm_rate,
            duration_secs: hdr.duration_secs(),
            id3_offset: None,
            id3_bytes,
        })
    } else {
        Err(DsdError::Unsupported(
            "not a DSF or DSDIFF (.dff) stream".into(),
        ))
    }
}

/// Probe DSD header metadata from a local file path.
pub fn probe_dsd_file(path: &Path) -> Result<DsdMetadata> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    probe_dsd_reader(&mut reader)
}

/// Streaming, seekable DSD/DFF/DST -> interleaved `f32` PCM decoder.
pub struct DsdPcmDecoder<R: Read + Seek> {
    metadata: DsdMetadata,
    reader: Option<DsdReader<R>>,
    dst: Option<DstDecoder>,
    decimators: Vec<Decimator>,
    dst_scratch: Vec<u8>,
    ch_bytes: Vec<Vec<u8>>,
    ch_pcm: Vec<Vec<f64>>,
    emitted_pcm_frames: u64,
    total_pcm_frames: u64,
    input_dsd_samples: u64,
    flushed: bool,
    pending_pcm: Vec<f32>,
}

impl<R: Read + Seek> DsdPcmDecoder<R> {
    /// Open a `.dsf` or `.dff` (plain DSD or DST-compressed) stream for PCM decoding.
    pub fn open(mut source: R) -> Result<Self> {
        let metadata = probe_dsd_reader(&mut source)?;
        if metadata.channels == 0 || metadata.channels > 6 {
            return Err(DsdError::Unsupported(format!(
                "unsupported DSD channel count {}",
                metadata.channels
            )));
        }
        source.seek(SeekFrom::Start(0))?;
        let dsd_reader = DsdReader::new(source).map_err(|e| DsdError::Container(e.to_string()))?;

        let dst = if metadata.kind == DsdContainerKind::DffDst {
            Some(
                DstDecoder::new(metadata.dsd_rate, metadata.channels as usize)
                    .map_err(|e| DsdError::Dst(e.to_string()))?,
            )
        } else {
            None
        };
        let dst_scratch = dst
            .as_ref()
            .map(|d| vec![0u8; d.frame_bytes()])
            .unwrap_or_default();

        let channels = metadata.channels as usize;
        let decimators = build_decimators(channels)?;
        let total_pcm_frames = dsd_reader.sample_count().div_ceil(32);

        Ok(Self {
            metadata,
            reader: Some(dsd_reader),
            dst,
            decimators,
            dst_scratch,
            ch_bytes: vec![Vec::with_capacity(8192); channels],
            ch_pcm: vec![Vec::with_capacity(2048); channels],
            emitted_pcm_frames: 0,
            total_pcm_frames,
            input_dsd_samples: 0,
            flushed: false,
            pending_pcm: Vec::new(),
        })
    }

    pub fn metadata(&self) -> &DsdMetadata {
        &self.metadata
    }

    pub fn pcm_sample_rate(&self) -> u32 {
        self.metadata.pcm_rate
    }

    pub fn channels(&self) -> u16 {
        self.metadata.channels
    }

    pub fn duration_secs(&self) -> f64 {
        self.metadata.duration_secs
    }

    pub fn position_secs(&self) -> f64 {
        self.emitted_pcm_frames as f64 / self.metadata.pcm_rate.max(1) as f64
    }

    /// Seek to `target_secs` (clamped to `[0.0, duration_secs]`) and return actual seeked position.
    pub fn seek_seconds(&mut self, target_secs: f64) -> Result<f64> {
        if !target_secs.is_finite() {
            return Err(DsdError::Unsupported("non-finite seek position".into()));
        }
        let clamped = target_secs.clamp(0.0, self.metadata.duration_secs.max(0.0));
        let mut inner = self
            .reader
            .take()
            .ok_or_else(|| DsdError::Container("DSD reader unavailable".into()))?
            .into_inner();
        inner.seek(SeekFrom::Start(0))?;
        let fresh = DsdReader::new(inner).map_err(|e| DsdError::Container(e.to_string()))?;

        let channels = self.metadata.channels as usize;
        self.reader = Some(fresh);
        self.decimators = build_decimators(channels)?;
        if self.dst.is_some() {
            self.dst = Some(
                DstDecoder::new(self.metadata.dsd_rate, channels)
                    .map_err(|e| DsdError::Dst(e.to_string()))?,
            );
        }
        self.emitted_pcm_frames = 0;
        self.input_dsd_samples = 0;
        self.flushed = false;
        self.pending_pcm.clear();
        let target = ((clamped * f64::from(self.pcm_sample_rate())).round() as u64)
            .min(self.total_pcm_frames);
        // Rebuild FIR/DST history exactly. Retain the target's partial PCM block;
        // skipping container chunks both overshoots seeks and loses filter context.
        let mut pcm = Vec::new();
        while self.emitted_pcm_frames < target && self.next_pcm_f32(&mut pcm)? {
            if self.emitted_pcm_frames > target {
                let tail_frames = (self.emitted_pcm_frames - target) as usize;
                self.pending_pcm
                    .extend_from_slice(&pcm[pcm.len() - tail_frames * channels..]);
                self.emitted_pcm_frames = target;
            }
        }
        Ok(self.position_secs())
    }

    /// Decode the next chunk of interleaved `f32` PCM into `out`.
    /// Returns `Ok(true)` if samples were produced, `Ok(false)` at clean EOF.
    pub fn next_pcm_f32(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        let channels = self.metadata.channels as usize;
        if !self.pending_pcm.is_empty() {
            std::mem::swap(out, &mut self.pending_pcm);
            self.emitted_pcm_frames += (out.len() / channels) as u64;
            return Ok(true);
        }
        if self.emitted_pcm_frames >= self.total_pcm_frames {
            return Ok(false);
        }
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| DsdError::Container("DSD reader unavailable".into()))?;

        loop {
            let next = reader
                .next_sound()
                .map_err(|e| DsdError::Container(e.to_string()))?;
            let interleaved_dsd: &[u8] = match next {
                Some(Sound::Dsd(bytes)) => {
                    self.input_dsd_samples += (bytes.len() / channels * 8) as u64;
                    bytes
                }
                Some(Sound::Dst(frame)) => {
                    let dst = self.dst.as_mut().ok_or_else(|| {
                        DsdError::Dst("DST frame encountered without DST decoder".into())
                    })?;
                    dst.decode(frame, &mut self.dst_scratch)
                        .map_err(|e| DsdError::Dst(e.to_string()))?;
                    self.input_dsd_samples += (self.dst_scratch.len() / channels * 8) as u64;
                    &self.dst_scratch
                }
                None => {
                    if self.input_dsd_samples < reader.sample_count() {
                        return Err(DsdError::Container("truncated DSD audio payload".into()));
                    }
                    if self.flushed {
                        return Ok(false);
                    }
                    self.flushed = true;
                    self.dst_scratch.resize(8192 * channels, 0x69);
                    self.dst_scratch.fill(0x69);
                    &self.dst_scratch
                }
            };

            let frames_of_bytes = interleaved_dsd.len() / channels;
            if frames_of_bytes == 0 {
                continue;
            }

            // De-interleave MSB-first DSD bytes per channel
            for ch in &mut self.ch_bytes {
                ch.clear();
                ch.reserve(frames_of_bytes);
            }
            for step in interleaved_dsd.chunks_exact(channels) {
                for (c, &b) in step.iter().enumerate() {
                    self.ch_bytes[c].push(b);
                }
            }

            let mut min_pcm_len = usize::MAX;
            for c in 0..channels {
                self.ch_pcm[c].clear();
                self.decimators[c].push(&self.ch_bytes[c], &mut self.ch_pcm[c]);
                min_pcm_len = min_pcm_len.min(self.ch_pcm[c].len());
            }

            if min_pcm_len == 0 {
                continue;
            }
            min_pcm_len =
                min_pcm_len.min((self.total_pcm_frames - self.emitted_pcm_frames) as usize);

            let scale = GRID_TO_UNIT * DSD_PCM_GAIN;
            out.reserve(min_pcm_len * channels);
            for i in 0..min_pcm_len {
                for ch_buf in &self.ch_pcm {
                    let s = (ch_buf[i] * scale).clamp(-1.0, 1.0) as f32;
                    out.push(s);
                }
            }
            self.emitted_pcm_frames += min_pcm_len as u64;
            return Ok(true);
        }
    }
}

fn build_decimators(channels: usize) -> Result<Vec<Decimator>> {
    let mut out = Vec::with_capacity(channels);
    for _ in 0..channels {
        let dec = Decimator::new(PcmRate::Hz88200, Cutoff::Standard)
            .map_err(|e| DsdError::Decimator(e.to_string()))?;
        out.push(dec);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn decodes_and_seeks_synthetic_dsf_and_dff() {
        // 16384 DSD bytes per channel (~46 ms of DSD64 silence pattern 0x69)
        let left = vec![0x69u8; 16_384];
        let right = vec![0x69u8; 16_384];

        let dsf_bytes = dsd_file::dsf::build_dsf(2_822_400, &[left.clone(), right.clone()], None);
        assert!(is_dsd_magic(&dsf_bytes));
        let mut dec = DsdPcmDecoder::open(Cursor::new(dsf_bytes)).expect("open DSF");
        assert_eq!(dec.channels(), 2);
        assert_eq!(dec.pcm_sample_rate(), 88_200);
        assert!(dec.duration_secs() > 0.04);

        let mut pcm = Vec::new();
        let mut total_samples = 0usize;
        while dec.next_pcm_f32(&mut pcm).expect("decode DSF chunk") {
            total_samples += pcm.len();
            assert!(pcm.iter().all(|s| s.is_finite() && s.abs() < 0.05));
        }
        assert!(
            total_samples > 2000,
            "expected decoded PCM samples, got {total_samples}"
        );

        let pos = dec.seek_seconds(0.02).expect("seek DSF");
        assert!(pos >= 0.01);

        // Also test DSDIFF (.dff)
        let dff_bytes = dsd_file::dff::build_dff(2_822_400, &[left, right], None);
        assert!(is_dsd_magic(&dff_bytes));
        let mut dff_dec = DsdPcmDecoder::open(Cursor::new(dff_bytes)).expect("open DFF");
        assert_eq!(dff_dec.metadata().kind, DsdContainerKind::DffPlain);
        assert!(dff_dec.next_pcm_f32(&mut pcm).expect("decode DFF chunk"));
        assert!(!pcm.is_empty());
    }

    #[test]
    fn seek_matches_linear_pcm_at_sub_block_offsets_and_eof_drains_filter() {
        let channel: Vec<u8> = (0..18_004).map(|i| (i * 73 + i / 13) as u8).collect();
        let bytes = dsd_file::dsf::build_dsf(5_644_800, &[channel], None);
        let mut dec = DsdPcmDecoder::open(Cursor::new(bytes)).unwrap();
        assert_eq!(dec.pcm_sample_rate(), 176_400);
        let mut reference = Vec::new();
        let mut pcm = Vec::new();
        while dec.next_pcm_f32(&mut pcm).unwrap() {
            reference.extend_from_slice(&pcm);
        }
        assert_eq!(reference.len(), 18_004 / 4);
        for target in [1, 99, 1051, 3407] {
            let actual = dec.seek_seconds(target as f64 / 176_400.0).unwrap();
            assert!((actual - target as f64 / 176_400.0).abs() < 1e-10);
            let mut rest = Vec::new();
            while dec.next_pcm_f32(&mut pcm).unwrap() {
                rest.extend_from_slice(&pcm);
            }
            assert_eq!(rest, reference[target..]);
        }
        dec.seek_seconds(dec.duration_secs()).unwrap();
        assert!(!dec.next_pcm_f32(&mut pcm).unwrap());
        assert!(dec.seek_seconds(f64::NAN).is_err());
    }

    #[test]
    fn truncated_dsf_audio_is_an_error() {
        let mut bytes = dsd_file::dsf::build_dsf(2_822_400, &[vec![0x69; 8192]], None);
        bytes.truncate(bytes.len() - 5000);
        let mut dec = DsdPcmDecoder::open(Cursor::new(bytes)).unwrap();
        let mut pcm = Vec::new();
        assert!(dec.next_pcm_f32(&mut pcm).is_err());
    }
}
