//! Pure-Rust AC-4 & A-JOC speaker decoder backed by `baka-ac4-core = 0.2.2`.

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
            while raw.next_frame(&mut frame).unwrap() {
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
            let rate = raw.sample_rate;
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
    input: Ac4Input,
    planar_pcm: Vec<Vec<f32>>,
    sample_rate: u32,
    channels: usize,
    duration_secs: f64,
    emitted_frames: u64,
    trim_remaining: u64,
    pending_pcm: Vec<f32>,
    channel_mask: Option<u32>,
}

impl Ac4AudioDecoder {
    fn read_packet(
        source: &mut AudioSource,
        entry: Mp4SampleEntry,
        buf: &mut Vec<u8>,
    ) -> Result<()> {
        buf.resize(entry.size as usize, 0);
        source
            .seek(SeekFrom::Start(entry.offset))
            .and_then(|_| source.read_exact(buf))
            .map_err(|e| PlaybackError::new("AC4_READ_FAILED", e.to_string()))
    }

    // MP4 sync flags may be absent. Let the decoder find a global I-frame,
    // then require eight complete frames of overlap/QMF history before output.
    fn warm_seek(&mut self, target: u64) -> Result<bool> {
        let Ac4Input::Mp4 {
            source,
            track,
            next_sample,
            pkt_buf,
        } = &mut self.input
        else {
            return Ok(false);
        };
        if track.timescale == 0 || target == 0 {
            return Ok(false);
        }
        let frames = |ticks: u64| {
            u64::try_from(
                u128::from(ticks) * u128::from(self.sample_rate) / u128::from(track.timescale),
            )
            .unwrap_or(u64::MAX)
        };
        let edit = frames(track.edit_media_start_ticks);
        let coded = target.saturating_add(edit);
        let index = track
            .samples
            .partition_point(|s| frames(s.pts_ticks) <= coded)
            .saturating_sub(1);
        let start = index.saturating_sub(32);
        if start == 0 || frames(track.samples[index].pts_ticks) < edit {
            return Ok(false);
        }
        self.decoder.flush();
        let mut warmed = 0;
        for entry in &track.samples[start..index] {
            Self::read_packet(source, *entry, pkt_buf)?;
            match self
                .decoder
                .decode_frame_into(pkt_buf, &mut self.planar_pcm)
            {
                Ok(None) if warmed == 0 => continue,
                Ok(Some(frame))
                    if frame.sample_rate == self.sample_rate
                        && u64::from(entry.duration_ticks) * u64::from(self.sample_rate)
                            == frame.nb_samples as u64 * u64::from(track.timescale)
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
        *next_sample = index;
        self.emitted_frames = frames(track.samples[index].pts_ticks) - edit;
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
            input: Ac4Input::Mp4 {
                source,
                track,
                next_sample: 0,
                pkt_buf: Vec::with_capacity(16 * 1024),
            },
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

impl AudioDecoder for Ac4AudioDecoder {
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
                    self.trim_remaining = 0;
                }
            }
            self.emitted_frames = 0;
        }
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
                    *next_sample += 1;
                    Self::read_packet(source, entry, pkt_buf)?;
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
                    continue;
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
                out.reserve(ch * keep);
                for i in skip..skip + keep {
                    for plane in &self.planar_pcm {
                        out.push(*plane.get(i).unwrap_or(&0.0));
                    }
                }
                self.emitted_frames += keep as u64;
                return Ok(true);
            }
        }
    }
}
