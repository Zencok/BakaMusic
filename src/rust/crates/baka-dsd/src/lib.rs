//! Pure-Rust streaming decoder for `.dsf` (Sony DSF) and `.dff` (Philips DSDIFF 1.5,
//! both uncompressed `DSD ` and lossless `DST ` compressed) audio files.
//!
//! Combines `dsd-file`, `dsd-dst`, and `dsd2pcm` (all `MIT OR Apache-2.0`, zero C FFI)
//! into a single seekable `f32` PCM decoder and metadata prober for BakaMusic PC.

use dsd_dst::Decoder as DstDecoder;
use dsd_file::{Container, DsdReader, dff, dsf};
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

enum Payload<R> {
    Plain {
        source: R,
        offset: u64,
        // DSF stores one padded block per channel. DFF is byte-interleaved.
        dsf_block: Option<usize>,
        lsb_first: bool,
        buffer: Vec<u8>,
    },
    Dst(DstStream<R>),
}

struct DstStream<R> {
    source: R,
    end: u64,
    offsets: Vec<u64>,
    index: usize,
    pos: u64,
    frame: Vec<u8>,
}

impl<R: Read + Seek> DstStream<R> {
    // Offsets point just past the preceding padded DSTF. Scan only chunk
    // headers on a cold seek, skipping checksums and other non-audio chunks.
    fn advance(&mut self, max_size: usize, read: bool) -> Result<()> {
        let mut pos = self.pos;
        while self.end - pos >= 12 {
            self.source.seek(SeekFrom::Start(pos))?;
            let mut header = [0; 12];
            self.source.read_exact(&mut header)?;
            let size = u64::from_be_bytes(header[4..].try_into().unwrap());
            pos = (pos + 12)
                .checked_add(size)
                .and_then(|n| n.checked_add(size % 2))
                .filter(|&n| n <= self.end)
                .ok_or_else(|| DsdError::Container("chunk exceeds DST payload".into()))?;
            if &header[..4] != b"DSTF" {
                continue;
            }
            if size == 0 || size > max_size as u64 {
                return Err(DsdError::Container("invalid DST frame size".into()));
            }
            if read {
                self.frame.resize(size as usize, 0);
                self.source.read_exact(&mut self.frame)?;
            }
            self.index += 1;
            self.pos = pos;
            // Cap the lazy cache at 8 MiB, independent of the declared count.
            if self.index == self.offsets.len() && self.index < 1 << 20 {
                self.offsets.push(pos);
            }
            return Ok(());
        }
        Err(DsdError::Container("missing DST audio frame".into()))
    }

    fn seek_frame(&mut self, target: usize, max_size: usize) -> Result<()> {
        self.index = target.min(self.offsets.len() - 1);
        self.pos = self.offsets[self.index];
        while self.index < target {
            self.advance(max_size, false)?;
        }
        Ok(())
    }
}

/// Streaming, seekable DSD/DFF/DST -> interleaved `f32` PCM decoder.
pub struct DsdPcmDecoder<R: Read + Seek> {
    metadata: DsdMetadata,
    reader: Payload<R>,
    sample_count: u64,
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
        let sample_count = dsd_reader.sample_count();
        let total_pcm_frames = sample_count.div_ceil(32);
        let reader = match *dsd_reader.container() {
            Container::Dsf(h) => {
                let block = u64::from(h.block_size);
                if h.payload_bytes_per_channel().div_ceil(block)
                    > h.data_size / block / channels as u64
                {
                    return Err(DsdError::Container("DSF samples exceed data chunk".into()));
                }
                Payload::Plain {
                    source: dsd_reader.into_inner(),
                    offset: dsf::DATA_OFFSET,
                    dsf_block: Some(h.block_size as usize),
                    lsb_first: h.bits_per_sample == 1,
                    buffer: Vec::new(),
                }
            }
            Container::Dff(h) if h.dst_frames.is_none() => Payload::Plain {
                source: dsd_reader.into_inner(),
                offset: h.data_offset,
                dsf_block: None,
                lsb_first: false,
                buffer: Vec::new(),
            },
            Container::Dff(h) => Payload::Dst(DstStream {
                source: dsd_reader.into_inner(),
                end: h
                    .data_offset
                    .checked_add(h.data_size)
                    .ok_or_else(|| DsdError::Container("DST payload overflow".into()))?,
                offsets: vec![h.data_offset],
                index: 0,
                pos: h.data_offset,
                frame: Vec::new(),
            }),
        };

        Ok(Self {
            metadata,
            reader,
            sample_count,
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
        let target = if clamped >= self.duration_secs() {
            self.total_pcm_frames
        } else {
            ((clamped * f64::from(self.pcm_sample_rate())).round() as u64)
                .min(self.total_pcm_frames)
        };
        let channels = self.metadata.channels as usize;
        let start = match &mut self.reader {
            Payload::Plain {
                source,
                offset,
                dsf_block,
                ..
            } => {
                // Standard S1 + HB + F40 span less than 256 input bytes per
                // channel before the centre. Preserve the /32 phase as well as
                // complete DSF blocks, including for unusual odd block sizes.
                let alignment = dsf_block
                    .map_or(1, |block| block / (1 << block.trailing_zeros().min(2)))
                    as u64;
                let start = target.saturating_sub(64) / alignment * alignment;
                let pos = start
                    .checked_mul(4 * channels as u64)
                    .and_then(|n| offset.checked_add(n))
                    .ok_or_else(|| DsdError::Container("DSD seek offset overflow".into()))?;
                source.seek(SeekFrom::Start(pos))?;
                start
            }
            Payload::Dst(reader) => {
                // DST frames decode independently. Align the restart to a
                // whole /32 sample and keep the same FIR history as plain DSD.
                let bytes = (self.dst_scratch.len() / channels) as u64;
                let group = 4 >> bytes.trailing_zeros().min(2);
                let pcm = bytes * group / 4;
                let groups = target.saturating_sub(64) / pcm;
                reader.seek_frame((groups * group) as usize, 2 * self.dst_scratch.len() + 64)?;
                self.dst = Some(
                    DstDecoder::new(self.metadata.dsd_rate, channels)
                        .map_err(|e| DsdError::Dst(e.to_string()))?,
                );
                groups * pcm
            }
        };
        self.decimators = build_decimators(channels)?;
        self.emitted_pcm_frames = start;
        self.input_dsd_samples = start * 32;
        self.flushed = false;
        self.pending_pcm.clear();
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
        loop {
            for ch in &mut self.ch_bytes {
                ch.clear();
            }
            if self.input_dsd_samples >= self.sample_count {
                if self.flushed {
                    return Ok(false);
                }
                self.flushed = true;
                for ch in &mut self.ch_bytes {
                    ch.resize(8192, 0x69);
                }
            } else {
                match &mut self.reader {
                    Payload::Plain {
                        source,
                        dsf_block,
                        lsb_first,
                        buffer,
                        ..
                    } => {
                        let remaining = (self.sample_count - self.input_dsd_samples).div_ceil(8);
                        let take = remaining.min(dsf_block.unwrap_or(4096) as u64) as usize;
                        let stride = dsf_block.unwrap_or(take);
                        buffer.resize(stride * channels, 0);
                        source.read_exact(buffer)?;
                        for (c, bytes) in self.ch_bytes.iter_mut().enumerate() {
                            if dsf_block.is_some() {
                                bytes.extend_from_slice(&buffer[c * stride..c * stride + take]);
                                if *lsb_first {
                                    for byte in bytes {
                                        *byte = byte.reverse_bits();
                                    }
                                }
                            } else {
                                bytes.extend(buffer[c..].iter().step_by(channels));
                            }
                        }
                    }
                    Payload::Dst(reader) => {
                        reader.advance(2 * self.dst_scratch.len() + 64, true)?;
                        let dst = self
                            .dst
                            .as_mut()
                            .ok_or_else(|| DsdError::Dst("missing DST decoder".into()))?;
                        dst.decode(&reader.frame, &mut self.dst_scratch)
                            .map_err(|e| DsdError::Dst(e.to_string()))?;
                        for (c, bytes) in self.ch_bytes.iter_mut().enumerate() {
                            bytes.extend(self.dst_scratch[c..].iter().step_by(channels));
                        }
                    }
                }
                self.input_dsd_samples += self.ch_bytes[0].len() as u64 * 8;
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

    struct Counted(Cursor<Vec<u8>>, std::rc::Rc<std::cell::Cell<usize>>);
    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.set(self.1.get() + n);
            Ok(n)
        }
    }
    impl Seek for Counted {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.0.seek(pos)
        }
    }
    #[test]
    fn plain_seek_bounds_reads_and_matches_stereo_linear_decode() {
        let channels: Vec<Vec<u8>> = [73, 103]
            .into_iter()
            .map(|step| (0..262_145).map(|i| (i * step + i / 13) as u8).collect())
            .collect();
        for bytes in [
            dsf::build_dsf(2_822_400, &channels, None),
            dff::build_dff(2_822_400, &channels, None),
        ] {
            let count = std::rc::Rc::new(std::cell::Cell::new(0));
            let mut dec = DsdPcmDecoder::open(Counted(Cursor::new(bytes), count.clone())).unwrap();
            let mut reference = Vec::new();
            let mut pcm = Vec::new();
            while dec.next_pcm_f32(&mut pcm).unwrap() {
                reference.extend_from_slice(&pcm);
            }
            assert_eq!(reference.len(), 65_537 * 2);
            for target in [64_999, 1024, 32_768, 32_768, 65_536, 0] {
                count.set(0);
                let secs = target as f64 / 88_200.0;
                assert_eq!(dec.seek_seconds(secs).unwrap(), secs);
                assert!(dec.next_pcm_f32(&mut pcm).unwrap());
                assert!(count.get() <= 3 * 8192);
                assert_eq!(pcm, reference[target * 2..target * 2 + pcm.len()]);
            }
            dec.seek_seconds(dec.duration_secs()).unwrap();
            assert!(!dec.next_pcm_f32(&mut pcm).unwrap());
        }
    }

    #[test]
    fn dst_indexes_headers_and_bounds_seek_after_filter_drain() {
        let frames: Vec<Vec<u8>> = (0..96)
            .map(|n| {
                if n % 3 == 1 {
                    // Coded mono frame with one zero predictor tap, one
                    // probability entry and an all-zero arithmetic stream.
                    let mut frame = vec![0; 4704];
                    frame[0] = 0xfc;
                    return frame;
                }
                let mut frame = vec![0];
                frame.extend((0..4704).map(|i| (i * 73 + n * 13) as u8));
                frame
            })
            .collect();
        let bytes = dff::build_dst_dff(2_822_400, 1, &frames, None);
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut dec =
            DsdPcmDecoder::open(Counted(Cursor::new(bytes.clone()), count.clone())).unwrap();
        let mut reference = Vec::new();
        let mut pcm = Vec::new();
        while dec.next_pcm_f32(&mut pcm).unwrap() {
            reference.extend_from_slice(&pcm);
        }
        assert_eq!(reference.len(), 96 * 1176);
        dec = DsdPcmDecoder::open(Counted(Cursor::new(bytes), count.clone())).unwrap();
        for target in [
            95 * 1176,
            90 * 1176 + 64,
            4289,
            1200,
            0,
            reference.len() - 1,
        ] {
            count.set(0);
            dec.seek_seconds(target as f64 / 88_200.0).unwrap();
            let mut rest = Vec::new();
            assert!(dec.next_pcm_f32(&mut pcm).unwrap());
            assert!(count.get() <= 2 * 4705 + if target == 95 * 1176 { 96 * 24 } else { 48 });
            rest.extend_from_slice(&pcm);
            while dec.next_pcm_f32(&mut pcm).unwrap() {
                rest.extend_from_slice(&pcm);
            }
            assert_eq!(rest, reference[target..]);
        }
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
