//! Pure-Rust E-AC-3 & Dolby Digital Plus JOC decoder backed by `baka-eac3` (OpenJOC).

use super::AudioDecoder;
use crate::{mp4_track::Mp4AudioTrack, source::AudioSource};
use baka_eac3::NativeEac3Decoder;
use baka_playback::{PlaybackError, Result};
use std::io::{Read, Seek, SeekFrom};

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
    channel_mask: Option<u32>,
}

impl Eac3AudioDecoder {
    pub fn open_mp4(source: AudioSource, track: Mp4AudioTrack) -> Result<Self> {
        let decoder = NativeEac3Decoder::new()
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
            channel_mask: None,
        })
    }

    pub fn open_raw(source: AudioSource) -> Result<Self> {
        let decoder = NativeEac3Decoder::new()
            .map_err(|e| PlaybackError::new("EAC3_INIT_FAILED", e.to_string()))?;
        Ok(Self {
            decoder,
            input: Eac3Input::Raw {
                source,
                raw_buf: vec![0u8; 64],
                eof_sent: false,
            },
            sample_rate: 48_000,
            channels: 2,
            duration_secs: 0.0,
            emitted_frames: 0,
            trim_remaining: 0,
            codec_trim_applied: false,
            pending_pcm: Vec::new(),
            channel_mask: None,
        })
    }
}

impl AudioDecoder for Eac3AudioDecoder {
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
        self.decoder
            .reset()
            .map_err(|e| PlaybackError::new("EAC3_RESET_FAILED", e.to_string()))?;
        match &mut self.input {
            Eac3Input::Mp4 {
                track,
                next_sample,
                eof_sent,
                ..
            } => {
                *next_sample = 0;
                *eof_sent = false;
                self.trim_remaining = track
                    .edit_media_start_ticks
                    .saturating_mul(u64::from(self.sample_rate))
                    / u64::from(track.timescale.max(1));
            }
            Eac3Input::Raw {
                source, eof_sent, ..
            } => {
                source
                    .seek(SeekFrom::Start(0))
                    .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
                *eof_sent = false;
                self.trim_remaining = 0;
            }
        }
        self.emitted_frames = 0;
        self.codec_trim_applied = false;
        self.pending_pcm.clear();
        let mut pcm = Vec::new();
        let target = (clamped * f64::from(self.sample_rate)).round() as u64;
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
            if let Some(frame) = self.decoder.receive_frame() {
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
                for samples in frame.interleaved_f32
                    [skip * self.channels..(skip + keep) * self.channels]
                    .chunks_exact(self.channels)
                {
                    out.extend(order.iter().map(|&channel| samples[channel]));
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
                    *next_sample += 1;
                    pkt_buf.resize(entry.size as usize, 0);
                    source
                        .seek(SeekFrom::Start(entry.offset))
                        .and_then(|_| source.read_exact(pkt_buf))
                        .map_err(|e| PlaybackError::new("EAC3_READ_FAILED", e.to_string()))?;
                    self.decoder
                        .push_bytes(pkt_buf)
                        .map_err(|e| PlaybackError::new("EAC3_DECODE_FAILED", e.to_string()))?;
                }
                Eac3Input::Raw {
                    source,
                    raw_buf,
                    eof_sent,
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
