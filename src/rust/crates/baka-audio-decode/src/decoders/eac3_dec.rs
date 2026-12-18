//! Pure-Rust E-AC-3 & Dolby Digital Plus JOC decoder backed by `baka-eac3` (OpenJOC).

use super::AudioDecoder;
use crate::{PlaybackError, Result};
use crate::{mp4_track::Mp4AudioTrack, source::AudioSource};
use baka_eac3::NativeEac3Decoder;
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};

const UNIT_FRAMES: u64 = 1536;
const INDEX_STRIDE: u64 = 16 * UNIT_FRAMES;
const MAX_OFFSETS: usize = 1 << 20;
const HISTORY_SAMPLES: usize = (8 << 20) / size_of::<f32>();

fn raw_index(source: &mut AudioSource) -> std::io::Result<(f64, Vec<u64>)> {
    let mut inner = &*source;
    while let AudioSource::Guarded { inner: wrapped, .. } = inner {
        inner = wrapped;
    }
    // Opening a network stream must not fetch its entire body.
    if matches!(inner, AudioSource::HttpRange(_)) || !source.supports_range_reuse() {
        return Ok(Default::default());
    }
    let len = source.byte_len();
    let mut buffer = vec![0; 64 * 1024];
    let mut start = 0;
    let mut end = 0;
    let mut offset = 0;
    let mut frames = 0u64;
    let mut profile = None;
    let mut offsets = Vec::new();
    while offset < len {
        source.check_cancelled()?;
        // A single syncframe is at most 4096 bytes plus next-header lookahead.
        if end - start < 4096 + 8 && offset + ((end - start) as u64) < len {
            buffer.copy_within(start..end, 0);
            end -= start;
            start = 0;
            let limit = (len - offset).min(buffer.len() as u64) as usize;
            source.read_exact(&mut buffer[end..limit])?;
            end = limit;
        }
        let eos = offset + (end - start) as u64 == len;
        let Some((size, current)) = baka_eac3::inspect_raw_unit(&buffer[start..end], eos) else {
            return Ok(Default::default());
        };
        if profile.replace(current).is_some_and(|old| old != current) {
            return Ok(Default::default());
        }
        // JOC's gain tail cancels its presentation trim, but renderer history
        // cannot be restored by starting at an arbitrary syncframe.
        if !current.is_joc && frames.is_multiple_of(INDEX_STRIDE) && offsets.len() < MAX_OFFSETS {
            offsets.push(offset);
        }
        frames += UNIT_FRAMES;
        offset += size as u64;
        start += size;
    }
    source.check_cancelled()?;
    source.validate_revision()?;
    Ok((frames as f64 / 48000.0, offsets))
}

// Keep the renderer at the decoded frontier. Replaying post-trim WAVE
// samples behind it never perturbs its gain, object or filter state.
#[derive(Default)]
struct PcmHistory {
    samples: VecDeque<f32>,
    end: u64,
}

enum Eac3Input {
    Mp4 {
        source: AudioSource,
        track: Mp4AudioTrack,
        next_sample: usize,
        pkt_buf: Vec<u8>,
        eof_sent: bool,
    },
    Raw {
        source: AudioSource,
        raw_buf: Vec<u8>,
        offsets: Vec<u64>,
        base_offset: u64,
        eof_sent: bool,
    },
}

pub struct Eac3AudioDecoder {
    decoder: NativeEac3Decoder,
    input: Eac3Input,
    sample_rate: u32,
    channels: usize,
    duration_secs: f64,
    emitted_frames: u64,
    trim_remaining: u64,
    codec_trim_applied: bool,
    pending_pcm: Vec<f32>,
    history: PcmHistory,
    cursor: super::PacketCursor,
    channel_mask: Option<u32>,
}

impl Eac3AudioDecoder {
    fn source(&mut self) -> &mut AudioSource {
        match &mut self.input {
            Eac3Input::Mp4 { source, .. } | Eac3Input::Raw { source, .. } => source,
        }
    }

    pub fn open_mp4(source: AudioSource, track: Mp4AudioTrack) -> Result<Self> {
        let decoder = if track.fourcc == *b"ec-3" {
            let bytes = track.dec3.as_deref().ok_or_else(|| {
                PlaybackError::new("EAC3_CONFIG_INVALID", "ec-3 sample entry requires dec3")
            })?;
            let config = baka_eac3::validate_dec3(bytes)
                .map_err(|e| PlaybackError::new("EAC3_CONFIG_INVALID", e.to_string()))?;
            NativeEac3Decoder::with_config(config)
        } else {
            NativeEac3Decoder::new()
        }
        .map_err(|e| PlaybackError::new("EAC3_INIT_FAILED", e.to_string()))?;
        let duration_secs = track.duration_secs();
        let sample_rate = track.sample_rate;
        let channels = usize::from(track.channels);
        let trim_remaining = track
            .edit_media_start_ticks
            .saturating_mul(u64::from(sample_rate))
            / u64::from(track.timescale.max(1));
        Ok(Self {
            decoder,
            input: Eac3Input::Mp4 {
                source,
                track,
                next_sample: 0,
                pkt_buf: Vec::with_capacity(16 * 1024),
                eof_sent: false,
            },
            sample_rate,
            channels,
            duration_secs,
            emitted_frames: 0,
            trim_remaining,
            codec_trim_applied: false,
            pending_pcm: Vec::new(),
            history: PcmHistory::default(),
            cursor: Default::default(),
            channel_mask: None,
        })
    }

    pub fn open_raw(mut source: AudioSource) -> Result<Self> {
        let (duration_secs, offsets) = raw_index(&mut source)
            .and_then(|index| source.rewind().map(|_| index))
            .map_err(|e| PlaybackError::new("EAC3_READ_FAILED", e.to_string()))?;
        let decoder = NativeEac3Decoder::new()
            .map_err(|e| PlaybackError::new("EAC3_INIT_FAILED", e.to_string()))?;
        Ok(Self {
            decoder,
            input: Eac3Input::Raw {
                source,
                raw_buf: vec![0u8; 64],
                offsets,
                base_offset: 0,
                eof_sent: false,
            },
            sample_rate: 48_000,
            channels: 2,
            duration_secs,
            emitted_frames: 0,
            trim_remaining: 0,
            codec_trim_applied: false,
            pending_pcm: Vec::new(),
            history: PcmHistory::default(),
            cursor: Default::default(),
            channel_mask: None,
        })
    }
}

impl AudioDecoder for Eac3AudioDecoder {
    fn bind_range(&mut self, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
        self.source().bind_request(cancelled)
    }

    fn validate_first_frame(&self) -> Result<()> {
        let source = match &self.input {
            Eac3Input::Mp4 { source, .. } | Eac3Input::Raw { source, .. } => source,
        };
        super::validate_primed_source(source)
    }

    fn codec_name(&self) -> &'static str {
        "eac3"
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
            .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
        self.source()
            .validate_revision()
            .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
        let target = (clamped * f64::from(self.sample_rate)).round() as u64;
        let earliest = self.history.end - (self.history.samples.len() / self.channels) as u64;
        if !self.history.samples.is_empty()
            && target >= earliest
            && (target <= self.history.end || matches!(self.input, Eac3Input::Raw { .. }))
        {
            self.pending_pcm.clear();
            self.emitted_frames = target.min(self.history.end);
            return self.advance_to(target);
        }
        self.history.samples.clear();
        self.history.end = 0;
        self.cursor = Default::default();
        self.decoder
            .reset()
            .map_err(|e| PlaybackError::new("EAC3_RESET_FAILED", e.to_string()))?;
        self.emitted_frames = 0;
        match &mut self.input {
            Eac3Input::Mp4 {
                track,
                next_sample,
                eof_sent,
                ..
            } => {
                // Warm up overlap and JOC rendering from a preceding sync packet.
                // Keep the final trim in PCM frames to avoid MP4 tick rounding.
                let (index, _, _) = track.seek_plan(clamped, 16);
                *next_sample = index;
                *eof_sent = false;
                let frames = |ticks: u64| {
                    ticks.saturating_mul(u64::from(self.sample_rate))
                        / u64::from(track.timescale.max(1))
                };
                let edit = frames(track.edit_media_start_ticks);
                let start = track.samples.get(index).map_or_else(
                    || edit.saturating_add((clamped * f64::from(self.sample_rate)).round() as u64),
                    |sample| frames(sample.pts_ticks),
                );
                self.trim_remaining = edit.saturating_sub(start);
                self.emitted_frames = start.saturating_sub(edit);
            }
            Eac3Input::Raw {
                source,
                eof_sent,
                offsets,
                base_offset,
                ..
            } => {
                // One full non-JOC unit restores the previous transform block's
                // delay and window switch. JOC has no independent PCM anchors.
                let slot = (target.saturating_sub(UNIT_FRAMES) / INDEX_STRIDE)
                    .min(offsets.len().saturating_sub(1) as u64);
                *base_offset = offsets.get(slot as usize).copied().unwrap_or(0);
                self.emitted_frames = slot * INDEX_STRIDE;
                source
                    .seek(SeekFrom::Start(*base_offset))
                    .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
                *eof_sent = false;
                self.trim_remaining = 0;
            }
        }
        self.codec_trim_applied = false;
        self.pending_pcm.clear();
        let position = self.advance_to(target)?;
        if matches!(self.input, Eac3Input::Mp4 { .. }) && self.source().supports_range_reuse() {
            // Never expose the warmup packets as reference PCM. Only the
            // samples after the requested presentation point are reusable.
            self.history.samples.clear();
            self.history.samples.extend(&self.pending_pcm);
            self.history.end =
                self.emitted_frames + (self.pending_pcm.len() / self.channels) as u64;
        }
        Ok(position)
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        self.read_checked(out, 0)
    }
}

impl Eac3AudioDecoder {
    fn read_checked(&mut self, out: &mut Vec<f32>, target: u64) -> Result<bool> {
        out.clear();
        self.source()
            .check_cancelled()
            .map_err(|e| PlaybackError::new("EAC3_READ_FAILED", e.to_string()))?;
        let result = self.read_frame(out, target);
        if result.is_err() {
            self.history = PcmHistory::default();
            self.cursor = Default::default();
        }
        result
    }

    fn advance_to(&mut self, target: u64) -> Result<f64> {
        let mut pcm = Vec::new();
        while self.emitted_frames < target && self.read_checked(&mut pcm, target)? {
            if self.emitted_frames > target {
                let tail = (self.emitted_frames - target) as usize * self.channels;
                self.pending_pcm.extend_from_slice(&pcm[pcm.len() - tail..]);
                self.emitted_frames = target;
            }
        }
        Ok(self.position_secs())
    }

    fn read_frame(&mut self, out: &mut Vec<f32>, target: u64) -> Result<bool> {
        if !self.pending_pcm.is_empty() {
            std::mem::swap(out, &mut self.pending_pcm);
            self.emitted_frames += (out.len() / self.channels) as u64;
            return Ok(true);
        }
        if self.emitted_frames < self.history.end {
            let left = self.history.end - self.emitted_frames;
            let count = left.min(UNIT_FRAMES);
            let start = self.history.samples.len() - left as usize * self.channels;
            out.extend(
                self.history
                    .samples
                    .range(start..start + count as usize * self.channels),
            );
            self.emitted_frames += count;
            return Ok(true);
        }
        loop {
            if let Some(frame) = self.decoder.receive_frame() {
                if let Eac3Input::Raw {
                    source,
                    offsets,
                    base_offset,
                    ..
                } = &mut self.input
                    && let Some(relative) = frame.unit_offset
                    && offsets.len() < MAX_OFFSETS
                    && self.emitted_frames == offsets.len() as u64 * INDEX_STRIDE
                    && source.supports_range_reuse()
                {
                    offsets.push(*base_offset + relative);
                }
                self.sample_rate = frame.sample_rate.max(1);
                self.channels = frame.channel_labels.len().max(1);
                if !self.codec_trim_applied {
                    self.trim_remaining += self
                        .decoder
                        .output_info()
                        .map_or(0, |i| i.presentation_trim_samples as u64);
                    self.codec_trim_applied = true;
                }
                let skip = self.trim_remaining.min(frame.sample_count as u64) as usize;
                self.trim_remaining -= skip as u64;
                let mut keep = frame.sample_count - skip;
                if matches!(self.input, Eac3Input::Mp4 { .. }) {
                    let total = (self.duration_secs * f64::from(self.sample_rate)).round() as u64;
                    keep = keep.min(total.saturating_sub(self.emitted_frames) as usize);
                }
                if keep == 0 {
                    continue;
                }
                self.emitted_frames += keep as u64;
                let (mask, order) = wave_order(&frame.channel_labels)?;
                self.channel_mask = Some(mask);
                // Raw JOC seeks still need replay history. MP4 warmup never
                // contributes to that history, so skip its channel permutation.
                if self.emitted_frames <= target && matches!(self.input, Eac3Input::Mp4 { .. }) {
                    return Ok(true);
                }
                let input =
                    &frame.interleaved_f32[skip * self.channels..(skip + keep) * self.channels];
                super::append_wave_pcm(out, input, &order);
                if (matches!(self.input, Eac3Input::Mp4 { .. }) || frame.unit_offset.is_none())
                    && self.source().supports_range_reuse()
                {
                    let samples = &mut self.history.samples;
                    let tail = &out[out.len().saturating_sub(HISTORY_SAMPLES)..];
                    samples.drain(..(samples.len() + tail.len()).saturating_sub(HISTORY_SAMPLES));
                    samples.extend(tail);
                    self.history.end = self.emitted_frames;
                }
                return Ok(true);
            }

            match &mut self.input {
                Eac3Input::Mp4 {
                    source,
                    track,
                    next_sample,
                    pkt_buf,
                    eof_sent,
                } => {
                    if *next_sample >= track.samples.len() {
                        if *eof_sent {
                            return Ok(false);
                        }
                        self.decoder
                            .finish()
                            .map_err(|e| PlaybackError::new("EAC3_DECODE_FAILED", e.to_string()))?;
                        *eof_sent = true;
                        continue;
                    }
                    let entry = track.samples[*next_sample];
                    pkt_buf.resize(entry.size as usize, 0);
                    self.cursor
                        .read_at(source, entry.offset, pkt_buf)
                        .map_err(|e| PlaybackError::new("EAC3_READ_FAILED", e.to_string()))?;
                    *next_sample += 1;
                    self.decoder
                        .push_bytes(pkt_buf)
                        .map_err(|e| PlaybackError::new("EAC3_DECODE_FAILED", e.to_string()))?;
                }
                Eac3Input::Raw {
                    source,
                    raw_buf,
                    eof_sent,
                    ..
                } => {
                    if *eof_sent {
                        self.duration_secs =
                            self.emitted_frames as f64 / f64::from(self.sample_rate);
                        return Ok(false);
                    }
                    let n = source
                        .read(raw_buf)
                        .map_err(|e| PlaybackError::new("EAC3_READ_FAILED", e.to_string()))?;
                    if n == 0 {
                        *eof_sent = true;
                        self.decoder
                            .finish()
                            .map_err(|e| PlaybackError::new("EAC3_DECODE_FAILED", e.to_string()))?;
                    } else {
                        self.decoder
                            .push_bytes(&raw_buf[..n])
                            .map_err(|e| PlaybackError::new("EAC3_DECODE_FAILED", e.to_string()))?;
                    }
                }
            }
        }
    }
}

pub(super) fn wave_order(labels: &[String]) -> Result<(u32, Vec<usize>)> {
    let mut speakers = Vec::with_capacity(labels.len());
    let mut mask = 0u32;
    for (index, label) in labels.iter().enumerate() {
        let bit = match label.as_str() {
            "L" | "FL" => 0,
            "R" | "FR" => 1,
            "C" | "FC" => 2,
            "LFE" | "LFE1" => 3,
            "Lb" | "BL" | "Lrs" => 4,
            "Rb" | "BR" | "Rrs" => 5,
            "Lc" | "FLC" => 6,
            "Rc" | "FRC" => 7,
            "Cs" | "BC" => 8,
            "Ls" | "SL" | "SiL" | "Lss" => 9,
            "Rs" | "SR" | "SiR" | "Rss" => 10,
            "Ts" | "TC" => 11,
            "TFL" | "Ltf" | "TpFL" => 12,
            "TFC" | "TpFC" => 13,
            "TFR" | "Rtf" | "TpFR" => 14,
            "TBL" | "Ltr" | "TpBL" => 15,
            "TBC" | "TpBC" => 16,
            "TBR" | "Rtr" | "TpBR" => 17,
            _ => {
                return Err(PlaybackError::new(
                    "EAC3_UNSUPPORTED_LAYOUT",
                    format!("unsupported speaker label {label}"),
                ));
            }
        };
        if mask & (1 << bit) != 0 {
            return Err(PlaybackError::new(
                "EAC3_UNSUPPORTED_LAYOUT",
                "duplicate speaker label",
            ));
        }
        mask |= 1 << bit;
        speakers.push((bit, index));
    }
    speakers.sort_unstable();
    Ok((mask, speakers.into_iter().map(|(_, index)| index).collect()))
}

#[test]
fn indexed_seek_skips_distant_packets_and_matches_linear_pcm() {
    let bytes = include_bytes!("../../../baka-proxy/tests/fixtures/alac/tone-eac3.m4a");
    let source = || AudioSource::Memory(std::io::Cursor::new(bytes.to_vec()));
    let mut track = crate::mp4_track::parse_mp4_audio_track(&mut source())
        .unwrap()
        .unwrap();
    let entries = track.samples.clone();
    track.samples.clear();
    let mut ticks = 0;
    for mut entry in entries.into_iter().cycle().take(64) {
        entry.pts_ticks = ticks;
        ticks += u64::from(entry.duration_ticks);
        track.samples.push(entry);
    }
    track.edit_media_start_ticks = 100;
    track.duration_ticks = ticks - 100;
    let mut linear = Eac3AudioDecoder::open_mp4(source(), track.clone()).unwrap();
    let mut pcm = Vec::new();
    let mut frame = Vec::new();
    while linear.next_frame(&mut frame).unwrap() {
        pcm.extend_from_slice(&frame);
    }
    track.samples[0].offset = bytes.len() as u64;
    let mut indexed = Eac3AudioDecoder::open_mp4(source(), track).unwrap();
    for target in [72001, 48013] {
        indexed.seek_secs(target as f64 / 48000.0).unwrap();
        assert!(indexed.next_frame(&mut frame).unwrap());
        let start = target * linear.channels();
        assert_eq!(frame.as_slice(), &pcm[start..start + frame.len()]);
        // Repeating the same seek must not fetch any preroll packets.
        indexed.source().seek(SeekFrom::Start(0)).unwrap();
        indexed.seek_secs(target as f64 / 48000.0).unwrap();
        assert!(indexed.next_frame(&mut frame).unwrap());
        assert_eq!(indexed.source().stream_position().unwrap(), 0);
        assert_eq!(frame.as_slice(), &pcm[start..start + frame.len()]);
    }
}

#[test]
fn raw_index_matches_linear_pcm_with_bounded_preroll() {
    let bytes = include_bytes!("../../../baka-proxy/tests/fixtures/alac/tone-eac3.m4a");
    let track = crate::mp4_track::parse_mp4_audio_track(&mut AudioSource::Memory(
        std::io::Cursor::new(bytes.to_vec()),
    ))
    .unwrap()
    .unwrap();
    let mut raw = Vec::new();
    for entry in track.samples.iter().cycle().take(68) {
        let start = entry.offset as usize;
        raw.extend_from_slice(&bytes[start..start + entry.size as usize]);
    }
    let mut large = AudioSource::Memory(std::io::Cursor::new(raw.repeat(5)));
    assert!(large.byte_len() > 65536);
    let (duration, offsets) = raw_index(&mut large).unwrap();
    assert_eq!(duration, 340.0 * 1536.0 / 48000.0);
    assert_eq!(offsets.len(), 22);
    large.rewind().unwrap();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    assert!(Eac3AudioDecoder::open_raw(large.with_cancellation(cancelled)).is_err());
    let mut truncated = raw.clone();
    truncated.pop();
    let fallback =
        Eac3AudioDecoder::open_raw(AudioSource::Memory(std::io::Cursor::new(truncated))).unwrap();
    assert_eq!(fallback.duration_secs(), 0.0);
    assert!(matches!(fallback.input, Eac3Input::Raw { offsets, .. } if offsets.is_empty()));
    let mut decoder =
        Eac3AudioDecoder::open_raw(AudioSource::Memory(std::io::Cursor::new(raw))).unwrap();
    assert_eq!(decoder.duration_secs(), 68.0 * 1536.0 / 48000.0);
    assert!(matches!(&decoder.input, Eac3Input::Raw { offsets, .. } if offsets.len() == 5));
    assert_eq!(decoder.source().stream_position().unwrap(), 0);
    let mut linear = Vec::new();
    let mut frame = Vec::new();
    while decoder.next_frame(&mut frame).unwrap() {
        linear.extend_from_slice(&frame);
    }
    let total = linear.len() / decoder.channels();
    for target in [total - 1, 34 * 1536, total, 0, 51 * 1536 + 17] {
        assert!(decoder.bind_range(Default::default()));
        let seconds = target as f64 / 48000.0;
        assert_eq!(decoder.seek_secs(seconds).unwrap(), seconds);
        let Eac3Input::Raw { base_offset, .. } = &decoder.input else {
            unreachable!()
        };
        assert_eq!(*base_offset != 0, target != 0);
        let mut start = target * decoder.channels();
        while decoder.next_frame(&mut frame).unwrap() {
            assert!(frame == linear[start..start + frame.len()]);
            start += frame.len();
        }
        assert_eq!(start, linear.len());
    }
}

#[test]
fn raw_joc_replays_recent_pcm_without_rereading_and_resumes_live_decode() {
    let bytes = include_bytes!("../../../baka-eac3/tests/fixtures/synthetic-joc.ec3");
    let open = || {
        Eac3AudioDecoder::open_raw(AudioSource::Memory(std::io::Cursor::new(bytes.to_vec())))
            .unwrap()
    };
    let mut reference = open();
    let mut pcm = Vec::new();
    let mut frame = Vec::new();
    while reference.next_frame(&mut frame).unwrap() {
        pcm.extend_from_slice(&frame);
    }
    let mut decoder = open();
    assert_eq!(decoder.duration_secs(), reference.duration_secs());
    assert!(matches!(&decoder.input, Eac3Input::Raw { offsets, .. } if offsets.is_empty()));
    decoder.seek_secs(0.6).unwrap();
    let frontier = decoder.source().stream_position().unwrap();
    assert!(
        decoder.bind_range(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true
        )))
    );
    assert!(decoder.seek_secs(0.3).is_err());
    assert!(decoder.bind_range(Default::default()));
    for target in [17013, 25337, 12007] {
        decoder.seek_secs(target as f64 / 48000.0).unwrap();
        assert!(decoder.next_frame(&mut frame).unwrap());
        assert_eq!(decoder.source().stream_position().unwrap(), frontier);
        let start = target * decoder.channels();
        assert_eq!(frame.as_slice(), &pcm[start..start + frame.len()]);
    }
    let token = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    assert!(decoder.bind_range(token.clone()));
    decoder.seek_secs(0.3).unwrap();
    token.store(true, std::sync::atomic::Ordering::Release);
    assert!(decoder.next_frame(&mut frame).is_err());
    assert!(frame.is_empty());
    assert!(decoder.bind_range(Default::default()));
    let target = 39123;
    decoder.seek_secs(target as f64 / 48000.0).unwrap();
    let mut start = target * decoder.channels();
    while decoder.next_frame(&mut frame).unwrap() {
        assert!(frame == pcm[start..start + frame.len()]);
        start += frame.len();
    }
    assert_eq!(start, pcm.len());
}
