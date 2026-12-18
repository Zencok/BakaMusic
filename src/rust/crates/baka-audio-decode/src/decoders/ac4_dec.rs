//! Pure-Rust AC-4 & A-JOC speaker decoder backed by `baka-ac4-core`.

use super::AudioDecoder;
use crate::{PlaybackError, Result};
use crate::{
    mp4_track::{Mp4AudioTrack, Mp4SampleEntry},
    source::AudioSource,
};
use baka_ac4_core::{
    Ac4Decoder,
    ajoc::render::{RenderOptions, SpeakerLayout},
};
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, atomic::AtomicBool};

enum Ac4Input {
    Mp4 {
        source: AudioSource,
        track: Mp4AudioTrack,
        next_sample: usize,
        pkt_buf: Vec<u8>,
    },
    Raw(super::raw::RawPackets),
}

#[test]
fn indexed_seek_skips_prefix_and_preserves_trimmed_pcm() {
    use crate::mp4_track::Mp4AudioCodec;
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let bytes = include_bytes!("fixtures/ac4-six-frames.ac4").repeat(12);
            let source = || AudioSource::Memory(std::io::Cursor::new(bytes.clone()));
            let mut raw = Ac4AudioDecoder::open_raw(source()).unwrap();
            let mut pcm = Vec::new();
            let mut frame = Vec::new();
            let mut samples = Vec::new();
            let mut offset = 0;
            let mut truncated = bytes.clone();
            truncated.pop();
            let mut fallback =
                Ac4AudioDecoder::open_raw(AudioSource::Memory(std::io::Cursor::new(truncated)))
                    .unwrap();
            assert!(fallback.next_frame(&mut frame).unwrap());
            assert_eq!(fallback.duration_secs(), 0.0);
            assert!(fallback.next_frame(&mut frame).unwrap());
            let mut indexed_duration = 0.0;
            let mut indexed_packets = 0;
            while raw.next_frame(&mut frame).unwrap() {
                if pcm.is_empty() {
                    indexed_duration = raw.duration_secs();
                    indexed_packets = raw.raw_index.as_ref().unwrap().len();
                }
                let Ac4Input::Raw(input) = &raw.input else {
                    unreachable!()
                };
                let size = input.packet.len() as u32;
                samples.push(Mp4SampleEntry {
                    offset,
                    size,
                    is_sync: true,
                    pts_ticks: (pcm.len() / raw.channels) as u64,
                    duration_ticks: (frame.len() / raw.channels) as u32,
                });
                offset += u64::from(size);
                pcm.extend_from_slice(&frame);
            }
            assert_eq!(indexed_packets, samples.len());
            let rate = raw.sample_rate;
            assert_eq!(
                indexed_duration,
                (pcm.len() / raw.channels) as f64 / f64::from(rate)
            );
            let mut track = Mp4AudioTrack {
                codec: Mp4AudioCodec::Ac4,
                fourcc: *b"ac-4",
                timescale: rate,
                duration_ticks: (pcm.len() / raw.channels) as u64 - 17,
                sample_rate: rate,
                channels: raw.channels as u16,
                dec3: None,
                edit_media_start_ticks: 17,
                samples,
            };
            let targets = [
                track.samples[64].pts_ticks - 17,
                track.samples[65].pts_ticks + 31,
                track.samples[48].pts_ticks + 1,
            ];
            raw.seek_secs(0.0).unwrap();
            // A damaged prefix makes accidental linear replay observable.
            let Ac4Input::Raw(input) = &mut raw.input else {
                unreachable!()
            };
            let AudioSource::Memory(cursor) = &mut input.source else {
                unreachable!()
            };
            cursor.get_mut()[0] = 0;
            assert!(raw.bind_range(Arc::new(AtomicBool::new(true))));
            assert!(raw.seek_secs(targets[0] as f64 / f64::from(rate)).is_err());
            for target in [targets[0] + 17, targets[1], targets[2], targets[2]] {
                assert!(raw.bind_range(Default::default()));
                let secs = target as f64 / f64::from(rate);
                assert_eq!(raw.seek_secs(secs).unwrap(), secs);
                assert!(raw.next_frame(&mut frame).unwrap());
                let start = target as usize * raw.channels;
                assert!(frame == pcm[start..start + frame.len()]);
            }
            raw.seek_secs(raw.duration_secs()).unwrap();
            assert!(!raw.next_frame(&mut frame).unwrap());
            track.samples[0].offset = offset;
            let mut decoder = Ac4AudioDecoder::open_mp4(source(), track).unwrap();
            for target in targets {
                decoder.seek_secs(target as f64 / f64::from(rate)).unwrap();
                assert!(decoder.next_frame(&mut frame).unwrap());
                let start = (target as usize + 17) * raw.channels;
                assert!(frame == pcm[start..start + frame.len()]);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

pub struct Ac4AudioDecoder {
    decoder: Ac4Decoder,
    cursor: super::PacketCursor,
    input: Ac4Input,
    raw_index: Option<Vec<Mp4SampleEntry>>,
    planar_pcm: Vec<Vec<f32>>,
    sample_rate: u32,
    channels: usize,
    duration_secs: f64,
    emitted_frames: u64,
    trim_remaining: u64,
    pending_pcm: Vec<f32>,
    channel_mask: Option<u32>,
}

const MAX_PACKETS: usize = 262_144;

// The core emits frame_len_base samples per packet after a global I-frame.
// Keep the first decoded rate (including resampling) only for constant timing.
fn raw_timing(head: &[u8]) -> Option<(usize, u32, bool, u32)> {
    let (header, payload, size) = super::raw::ac4_header(head).ok()?;
    if payload < 4 || !(8..=16 * 1024 * 1024).contains(&size) {
        return None;
    }
    let mut bits = baka_ac4_core::bitreader::BitReader::new(head.get(header..header + 4)?);
    let version = bits.get_bits(2);
    if version == 3 {
        return None;
    }
    let sequence = bits.get_bits(10);
    if bits.get_bits1() != 0 && bits.get_bits(3) != 0 {
        bits.get_bits(2);
    }
    let timing = bits.get_bits(5); // fs_index and frame_rate_index
    Some((size, version << 5 | timing, bits.get_bits1() != 0, sequence))
}

fn scan_raw(raw: &mut super::raw::RawPackets, index: &mut Vec<Mp4SampleEntry>) -> Result<bool> {
    let mut source = &raw.source;
    while let AudioSource::Guarded { inner, .. } = source {
        source = inner;
    }
    if matches!(source, AudioSource::HttpRange(_)) {
        return Ok(false);
    }
    let Some((first_size, timing, true, mut previous)) = raw_timing(&raw.packet) else {
        return Ok(false);
    };
    let duration = index[0].duration_ticks;
    if u32::from(baka_ac4_core::tables::FRAME_LEN_BASE_48KHZ[(timing & 15) as usize]) != duration {
        return Ok(false);
    }
    index[0].is_sync = true;
    let len = raw.source.byte_len();
    let mut offset = first_size as u64;
    let mut cursor = offset;
    let mut head = [0; 11];
    while offset < len {
        if index.len() >= MAX_PACKETS {
            return Ok(false);
        }
        let count = (len - offset).min(head.len() as u64) as usize;
        raw.source
            .seek_relative(offset as i64 - cursor as i64)
            .and_then(|_| raw.source.read_exact(&mut head[..count]))
            .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))?;
        cursor = offset + count as u64;
        let Some((size, current, sync, sequence)) = raw_timing(&head[..count]) else {
            return Ok(false);
        };
        if current != timing
            || size as u64 > len - offset
            || (!sync
                && (sequence > 1020
                    || (previous != 0
                        && sequence != previous + 1
                        && !(previous == 1020 && sequence == 1))))
        {
            return Ok(false);
        }
        previous = sequence;
        index.push(Mp4SampleEntry {
            offset,
            size: size as u32,
            pts_ticks: index.len() as u64 * u64::from(duration),
            duration_ticks: duration,
            is_sync: sync,
        });
        offset += size as u64;
    }
    raw.source
        .validate_revision()
        .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))?;
    Ok(true)
}

impl Ac4AudioDecoder {
    fn read_packet(
        cursor: &mut super::PacketCursor,
        source: &mut AudioSource,
        entry: Mp4SampleEntry,
        buf: &mut Vec<u8>,
    ) -> Result<()> {
        buf.resize(entry.size as usize, 0);
        cursor
            .read_at(source, entry.offset, buf)
            .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))
    }

    // MP4 sync flags may be absent. Let the decoder find a global I-frame,
    // then require eight complete frames of overlap/QMF history before output.
    fn warm_seek(&mut self, target: u64) -> Result<bool> {
        let (source, samples, timescale, edit_ticks, next_sample, pkt_buf) = match &mut self.input {
            Ac4Input::Mp4 {
                source,
                track,
                next_sample,
                pkt_buf,
            } => (
                source,
                &track.samples,
                track.timescale,
                track.edit_media_start_ticks,
                Some(next_sample),
                pkt_buf,
            ),
            Ac4Input::Raw(raw) => {
                let Some(index) = &self.raw_index else {
                    return Ok(false);
                };
                if self.duration_secs == 0.0 {
                    return Ok(false);
                }
                (
                    &mut raw.source,
                    index,
                    self.sample_rate,
                    0,
                    None,
                    &mut raw.packet,
                )
            }
        };
        if timescale == 0 || target == 0 {
            return Ok(false);
        }
        let frames = |ticks: u64| {
            u64::try_from(u128::from(ticks) * u128::from(self.sample_rate) / u128::from(timescale))
                .unwrap_or(u64::MAX)
        };
        let edit = frames(edit_ticks);
        let coded = target.saturating_add(edit);
        let index = samples
            .partition_point(|s| frames(s.pts_ticks) <= coded)
            .saturating_sub(1);
        let start = index.saturating_sub(32);
        if start == 0 || frames(samples[index].pts_ticks) < edit {
            return Ok(false);
        }
        self.decoder.flush();
        // Raw sequential reads bypass the MP4 packet cursor.
        self.cursor = Default::default();
        let mut warmed = 0;
        for entry in &samples[start..index] {
            Self::read_packet(&mut self.cursor, source, *entry, pkt_buf)?;
            match self
                .decoder
                .decode_frame_into(pkt_buf, &mut self.planar_pcm)
            {
                Ok(None) if warmed == 0 => continue,
                Ok(Some(frame))
                    if frame.sample_rate == self.sample_rate
                        && u64::from(entry.duration_ticks) * u64::from(self.sample_rate)
                            == frame.nb_samples as u64 * u64::from(timescale)
                        && self
                            .channel_mask
                            .is_none_or(|mask| frame.channel_mask as u32 == mask) =>
                {
                    warmed += 1
                }
                _ => return Ok(false),
            }
        }
        if warmed < 8 {
            return Ok(false);
        }
        // Raw packets are contiguous. The preceding read ends at the target.
        if let Some(next) = next_sample {
            *next = index;
        }
        self.emitted_frames = frames(samples[index].pts_ticks) - edit;
        self.trim_remaining = 0;
        Ok(true)
    }

    fn build_decoder() -> Result<Ac4Decoder> {
        let mut dec = Ac4Decoder::new()
            .map_err(|e| PlaybackError::new("AC4_INIT_FAILED", format!("AC-4 初始化失败: {e}")))?;
        dec.set_ajoc_render(Some(RenderOptions::new(SpeakerLayout::Surround714)))
            .map_err(|e| {
                PlaybackError::new("AC4_INIT_FAILED", format!("AC-4 A-JOC 渲染配置失败: {e}"))
            })?;
        Ok(dec)
    }

    pub fn open_mp4(source: AudioSource, track: Mp4AudioTrack) -> Result<Self> {
        let decoder = Self::build_decoder()?;
        let duration_secs = track.duration_secs();
        let sample_rate = track.sample_rate;
        let trim_remaining = track
            .edit_media_start_ticks
            .saturating_mul(u64::from(sample_rate))
            / u64::from(track.timescale.max(1));
        Ok(Self {
            decoder,
            cursor: Default::default(),
            input: Ac4Input::Mp4 {
                source,
                track,
                next_sample: 0,
                pkt_buf: Vec::with_capacity(16 * 1024),
            },
            raw_index: None,
            planar_pcm: Vec::new(),
            sample_rate,
            channels: 2,
            duration_secs,
            emitted_frames: 0,
            trim_remaining,
            pending_pcm: Vec::new(),
            channel_mask: None,
        })
    }

    pub fn open_raw(source: AudioSource) -> Result<Self> {
        let decoder = Self::build_decoder()?;
        let duration_secs = 0.0;
        Ok(Self {
            decoder,
            cursor: Default::default(),
            raw_index: source.supports_range_reuse().then(Vec::new),
            input: Ac4Input::Raw(super::raw::RawPackets::new(source)),
            planar_pcm: Vec::new(),
            sample_rate: 48_000,
            channels: 2,
            duration_secs,
            emitted_frames: 0,
            trim_remaining: 0,
            pending_pcm: Vec::new(),
            channel_mask: None,
        })
    }
}

impl Ac4AudioDecoder {
    fn source(&self) -> &AudioSource {
        match &self.input {
            Ac4Input::Raw(raw) => &raw.source,
            Ac4Input::Mp4 { source, .. } => source,
        }
    }
}

impl AudioDecoder for Ac4AudioDecoder {
    fn bind_range(&mut self, cancelled: Arc<AtomicBool>) -> bool {
        match &mut self.input {
            Ac4Input::Raw(raw) => raw.source.bind_request(cancelled),
            Ac4Input::Mp4 { source, .. } => source.bind_request(cancelled),
        }
    }
    fn validate_first_frame(&self) -> Result<()> {
        super::validate_primed_source(self.source())
    }

    fn codec_name(&self) -> &'static str {
        "ac4"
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
        let clamped = if self.duration_secs > 0.0 {
            seconds.clamp(0.0, self.duration_secs)
        } else {
            seconds.max(0.0)
        };
        self.source()
            .check_cancelled()
            .and_then(|_| self.source().validate_revision())
            .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))?;
        self.pending_pcm.clear();
        let target = (clamped * f64::from(self.sample_rate)).round() as u64;
        if !self.warm_seek(target)? {
            self.decoder.flush();
            match &mut self.input {
                Ac4Input::Mp4 {
                    track, next_sample, ..
                } => {
                    *next_sample = 0;
                    self.trim_remaining = track
                        .edit_media_start_ticks
                        .saturating_mul(u64::from(self.sample_rate))
                        / u64::from(track.timescale.max(1));
                }
                Ac4Input::Raw(raw) => {
                    raw.rewind()?;
                    if self.duration_secs == 0.0
                        && let Some(index) = &mut self.raw_index
                    {
                        index.clear();
                    }
                    self.trim_remaining = 0;
                }
            }
            self.emitted_frames = 0;
        }
        let mut pcm = Vec::new();
        while self.emitted_frames < target && self.read_until(&mut pcm, target)? {
            if self.emitted_frames > target {
                let tail = (self.emitted_frames - target) as usize * self.channels;
                self.pending_pcm.extend_from_slice(&pcm[pcm.len() - tail..]);
                self.emitted_frames = target;
            }
        }
        Ok(self.position_secs())
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        self.read_until(out, 0)
    }
}

impl Ac4AudioDecoder {
    fn read_until(&mut self, out: &mut Vec<f32>, target: u64) -> Result<bool> {
        out.clear();
        self.source()
            .check_cancelled()
            .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))?;
        if !self.pending_pcm.is_empty() {
            std::mem::swap(out, &mut self.pending_pcm);
            self.emitted_frames += (out.len() / self.channels) as u64;
            return Ok(true);
        }
        loop {
            let packet_slice: &[u8] = match &mut self.input {
                Ac4Input::Mp4 {
                    source,
                    track,
                    next_sample,
                    pkt_buf,
                } => {
                    if *next_sample >= track.samples.len() {
                        return Ok(false);
                    }
                    let entry = track.samples[*next_sample];
                    Self::read_packet(&mut self.cursor, source, entry, pkt_buf)?;
                    *next_sample += 1;
                    pkt_buf.as_slice()
                }
                Ac4Input::Raw(raw) => {
                    if !raw.next(false)? {
                        self.duration_secs =
                            self.emitted_frames as f64 / f64::from(self.sample_rate);
                        return Ok(false);
                    }
                    raw.packet.as_slice()
                }
            };

            if let Some(frame) = self
                .decoder
                .decode_frame_into(packet_slice, &mut self.planar_pcm)
                .map_err(|e| {
                    PlaybackError::new("AC4_DECODE_FAILED", format!("AC-4 解码失败: {e}"))
                })?
            {
                let ch = self.planar_pcm.len();
                let nb = frame.nb_samples;
                if ch == 0 || nb == 0 {
                    self.raw_index = None;
                    continue;
                }
                // Reuse the duration scan only for stable one-frame-per-packet streams.
                if self.duration_secs == 0.0
                    && let Some(index) = &mut self.raw_index
                {
                    if index.len() >= MAX_PACKETS
                        || (!index.is_empty()
                            && (self.sample_rate != frame.sample_rate
                                || self.channels != ch
                                || self.channel_mask != u32::try_from(frame.channel_mask).ok()))
                    {
                        self.raw_index = None;
                    } else {
                        let offset = index
                            .last()
                            .map_or(0, |entry| entry.offset + u64::from(entry.size));
                        index.push(Mp4SampleEntry {
                            offset,
                            size: packet_slice.len() as u32,
                            pts_ticks: self.emitted_frames,
                            duration_ticks: nb as u32,
                            is_sync: false,
                        });
                    }
                }
                self.sample_rate = frame.sample_rate.max(1);
                self.channels = ch;
                self.channel_mask = u32::try_from(frame.channel_mask)
                    .ok()
                    .filter(|&mask| mask.count_ones() as usize == ch);
                if self.channel_mask.is_none()
                    || self
                        .planar_pcm
                        .iter()
                        .any(|plane| plane.len() < nb || plane.iter().any(|s| !s.is_finite()))
                {
                    return Err(PlaybackError::new(
                        "AC4_INVALID_PCM",
                        "invalid or unanchored AC4 speaker PCM",
                    ));
                }
                if self.duration_secs == 0.0
                    && self.emitted_frames == 0
                    && let Ac4Input::Raw(raw) = &mut self.input
                    && let Some(index) = &mut self.raw_index
                    && index.len() == 1
                {
                    let scanned = scan_raw(raw, index);
                    raw.source
                        .seek(SeekFrom::Start(raw.packet.len() as u64))
                        .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))?;
                    if scanned? {
                        self.duration_secs =
                            (index.len() * nb) as f64 / f64::from(self.sample_rate);
                    } else {
                        index.truncate(1);
                    }
                }
                let skip = self.trim_remaining.min(nb as u64) as usize;
                self.trim_remaining -= skip as u64;
                let mut keep = nb - skip;
                if matches!(self.input, Ac4Input::Mp4 { .. }) {
                    keep = keep.min(
                        ((self.duration_secs * f64::from(self.sample_rate)).round() as u64)
                            .saturating_sub(self.emitted_frames) as usize,
                    );
                }
                if keep == 0 {
                    continue;
                }
                self.emitted_frames += keep as u64;
                if self.emitted_frames > target {
                    interleave(&self.planar_pcm, skip..skip + keep, out);
                }
                return Ok(true);
            } else if self.duration_secs == 0.0 {
                self.raw_index = None;
            }
        }
    }
}

fn interleave(planes: &[Vec<f32>], range: std::ops::Range<usize>, out: &mut Vec<f32>) {
    out.reserve(planes.len() * range.len());
    if let [left, right] = planes {
        for (&l, &r) in left[range.clone()].iter().zip(&right[range]) {
            out.extend_from_slice(&[l, r]);
        }
    } else {
        for i in range {
            for plane in planes {
                out.push(plane[i]);
            }
        }
    }
}

#[test]
fn trimmed_ac4_interleave_keeps_speaker_order() {
    let planes = [vec![0., 1., 2.], vec![3., 4., 5.], vec![6., 7., 8.]];
    let mut out = Vec::new();
    interleave(&planes[..2], 1..3, &mut out);
    assert_eq!(out, [1., 4., 2., 5.]);
    out.clear();
    interleave(&planes, 1..3, &mut out);
    assert_eq!(out, [1., 4., 7., 2., 5., 8.]);
}
