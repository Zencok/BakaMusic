//! Raw and MP4 AV3A indexing with one-packet PCM and independent presentation edits.
use super::av3a_dec::{load_av3a_assets, wave_channel_mask, wave_channel_order};
use super::{AudioDecoder, DecoderRuntimeConfig};
use crate::mp4_track::Mp4AudioTrack;
use crate::{PlaybackError, Result, source::AudioSource};
use baka_av3a_container::range::{RangeProbe, RangeTrack};
use baka_av3a_core::{FrameHeader, decoder::Decoder};
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const SEEK_PREROLL: usize = 8;
const RECENT: usize = 4;
const MAX_CHECKPOINTS: usize = 32 - RECENT;

enum Packets {
    Container(RangeTrack),
    Indexed(Mp4AudioTrack),
    Raw(Vec<u64>),
}

impl Packets {
    fn packet_count(&self) -> usize {
        match self {
            Self::Container(track) => track.packet_count(),
            Self::Indexed(track) => track.samples.len(),
            Self::Raw(offsets) => offsets.len() - 1,
        }
    }

    fn location(&self, index: usize) -> Option<(u64, usize)> {
        match self {
            Self::Container(track) => {
                let range = track.packet_range(index)?;
                Some((range.start as u64, range.len()))
            }
            Self::Indexed(track) => {
                let entry = track.samples.get(index)?;
                Some((entry.offset, entry.size as usize))
            }
            Self::Raw(offsets) => {
                let end = *offsets.get(index + 1)?;
                Some((offsets[index], (end - offsets[index]) as usize))
            }
        }
    }
}

#[path = "av3a_timeline.rs"]
mod timeline;
use timeline::{Segment, Timeline};
pub(super) type Av3aMp4Decoder = Av3aAudioDecoder;
pub struct Av3aAudioDecoder {
    source: AudioSource,
    cursor: super::PacketCursor,
    track: Packets,
    decoder: Decoder,
    segments: Vec<Segment>,
    rate: u32,
    channels: usize,
    mask: u32,
    frames: u64,
    position: u64,
    next_packet: usize,
    stride: usize,
    checkpoints: Vec<Decoder>,
    recent: VecDeque<(usize, Decoder, bool)>,
    seeking: bool,
    exact_history: bool,
    cancelled: Option<Arc<AtomicBool>>,
    #[cfg(test)]
    pub(super) packet_decodes: usize,
    packet: Vec<u8>,
    pcm: Vec<f32>,
    pcm_start: u64,
}
fn failure(message: impl ToString) -> PlaybackError {
    PlaybackError::new("AV3A_INVALID_STREAM", message.to_string())
}
impl Av3aAudioDecoder {
    pub fn open_raw(source: AudioSource, config: &DecoderRuntimeConfig) -> Result<Self> {
        let (source, header, offsets) = super::av3a_dec::index_raw(source)?;
        let frames = (offsets.len() - 1) as u64 * u64::from(FrameHeader::SAMPLES);
        Self::from_packets(
            source,
            Packets::Raw(offsets),
            header.sample_rate,
            usize::from(header.channels),
            vec![Segment {
                frames,
                media_start: Some(0),
            }],
            config,
        )
    }

    pub fn open_mp4(
        source: AudioSource,
        track: Mp4AudioTrack,
        config: &DecoderRuntimeConfig,
    ) -> Result<Self> {
        let rate = track.sample_rate;
        let channels = usize::from(track.channels);
        let start = track.edit_media_start_ticks.saturating_mul(u64::from(rate))
            / u64::from(track.timescale.max(1));
        let available =
            (track.samples.len() as u64 * u64::from(FrameHeader::SAMPLES)).saturating_sub(start);
        let frames = available.min((track.duration_secs() * f64::from(rate)).round() as u64);
        Self::from_packets(
            source,
            Packets::Indexed(track),
            rate,
            channels,
            vec![Segment {
                frames,
                media_start: Some(start),
            }],
            config,
        )
    }

    pub fn open(mut source: AudioSource, config: &DecoderRuntimeConfig) -> Result<Self> {
        let total = source.byte_len();
        let mut probe =
            RangeProbe::new(usize::try_from(total).map_err(failure)?).map_err(failure)?;
        let mut timeline = None;
        while let Some(request) = probe.next_request().map_err(failure)? {
            source
                .seek(SeekFrom::Start(request.bytes.start as u64))
                .map_err(failure)?;
            let mut bytes = vec![0; request.bytes.len()];
            source.read_exact(&mut bytes).map_err(failure)?;
            if let Some(found) =
                Timeline::inspect(&bytes, total - request.bytes.start as u64).map_err(failure)?
            {
                timeline = Some(found);
            }
            probe.accept(&request, &bytes).map_err(failure)?;
        }
        let track = probe.into_track().map_err(failure)?;
        let info = track.info();
        let rate = info.sample_rate;
        let channels = usize::from(info.channels);
        let coded_frames = track.packet_count() as u64 * u64::from(FrameHeader::SAMPLES);
        let segments = timeline
            .ok_or_else(|| failure("missing AV3A presentation metadata"))?
            .segments(rate, coded_frames)
            .map_err(failure)?;
        Self::from_packets(
            source,
            Packets::Container(track),
            rate,
            channels,
            segments,
            config,
        )
    }

    fn from_packets(
        source: AudioSource,
        track: Packets,
        rate: u32,
        channels: usize,
        segments: Vec<Segment>,
        config: &DecoderRuntimeConfig,
    ) -> Result<Self> {
        let frames = segments
            .iter()
            .try_fold(0u64, |n, s| n.checked_add(s.frames))
            .ok_or_else(|| failure("AV3A presentation overflow"))?;
        let assets = load_av3a_assets(config)?;
        let mut result = Self {
            source,
            cursor: Default::default(),
            stride: track.packet_count().div_ceil(MAX_CHECKPOINTS).max(1),
            checkpoints: Vec::new(),
            recent: VecDeque::new(),
            seeking: false,
            exact_history: true,
            cancelled: None,
            #[cfg(test)]
            packet_decodes: 0,
            track,
            decoder: Decoder::new(assets.model, assets.lsf),
            segments,
            rate,
            channels,
            mask: 0,
            frames,
            position: 0,
            next_packet: 0,
            packet: Vec::new(),
            pcm: Vec::new(),
            pcm_start: 0,
        };
        // A presentation may start with silence; its layout still comes from coded PCM.
        result.decode_packet(true)?;
        Ok(result)
    }
    fn check_request(&self) -> Result<()> {
        self.source.check_cancelled().map_err(failure)?;
        if self
            .cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err(failure("AV3A range cancelled"));
        }
        Ok(())
    }

    fn decode_packet(&mut self, keep_pcm: bool) -> Result<()> {
        self.check_request()?;
        let (offset, size) = self
            .track
            .location(self.next_packet)
            .ok_or_else(|| failure("AV3A presentation exceeds coded samples"))?;
        if size == 0 || size > 1024 * 1024 {
            return Err(failure("AV3A packet exceeds limit"));
        }
        self.packet.resize(size, 0);
        self.cursor
            .read_at(&mut self.source, offset, &mut self.packet)
            .map_err(failure)?;
        self.check_request()?;
        if let Packets::Container(track) = &self.track {
            track
                .validate_packet(self.next_packet, &self.packet)
                .map_err(failure)?;
        }
        // Decoder::decode checks CRC before advancing noise and synthesis state.
        let header = FrameHeader::parse(&self.packet).map_err(failure)?;
        let order = wave_channel_order(header.profile)?;
        let mask = wave_channel_mask(header.profile)?;
        // Core decode is transactional on failure. Only advance packet/PCM state
        // after all validation succeeds, and reset if post-decode validation fails.
        let frame = self.decoder.decode(&self.packet).map_err(failure)?;
        if frame.sample_rate != self.rate
            || usize::from(frame.channels) != self.channels
            || order.len() != self.channels
            || frame.samples.len() != 1024 * self.channels
            || frame.samples.iter().any(|v| !v.is_finite())
            || (self.mask != 0 && self.mask != mask)
        {
            self.decoder.reset();
            self.next_packet = 0;
            self.exact_history = true;
            self.pcm.clear();
            return Err(failure("AV3A PCM format changed or is invalid"));
        }
        self.mask = mask;
        self.pcm.clear();
        if keep_pcm {
            super::append_wave_pcm(&mut self.pcm, &frame.samples, order);
            self.pcm_start = self.next_packet as u64 * 1024;
        }
        self.next_packet += 1;
        #[cfg(test)]
        {
            self.packet_decodes += 1;
        }
        // Slot n holds state before coded packet (n + 1) * stride.
        // Replaying an earlier range never duplicates a slot.
        if self.exact_history
            && self.next_packet < self.track.packet_count()
            && self.next_packet == (self.checkpoints.len() + 1) * self.stride
            && self.source.supports_range_reuse()
        {
            self.checkpoints.push(self.decoder.clone());
        }
        Ok(())
    }
}
impl AudioDecoder for Av3aAudioDecoder {
    fn bind_range(&mut self, cancelled: Arc<AtomicBool>) -> bool {
        if !self.source.supports_range_reuse() {
            return false;
        }
        self.cancelled = Some(cancelled);
        true
    }
    fn validate_first_frame(&self) -> Result<()> {
        self.check_request()?;
        super::validate_primed_source(&self.source)
    }

    fn codec_name(&self) -> &'static str {
        "av3a"
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn channel_mask(&self) -> Option<u32> {
        Some(self.mask)
    }
    fn duration_secs(&self) -> f64 {
        self.frames as f64 / f64::from(self.rate)
    }
    fn position_secs(&self) -> f64 {
        self.position as f64 / f64::from(self.rate)
    }
    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        self.source.validate_revision().map_err(failure)?;
        if !seconds.is_finite() {
            return Err(failure("non-finite AV3A seek"));
        }
        self.seeking = true;
        self.position = (seconds.max(0.0) * f64::from(self.rate))
            .round()
            .min(self.frames as f64) as u64;
        Ok(self.position_secs())
    }
    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        self.check_request()?;
        if self.position >= self.frames {
            return Ok(false);
        }
        let mut offset = self.position;
        let segment = self
            .segments
            .iter()
            .find(|s| {
                if offset < s.frames {
                    true
                } else {
                    offset -= s.frames;
                    false
                }
            })
            .ok_or_else(|| failure("AV3A presentation segment missing"))?;
        let remaining = segment.frames - offset;
        let count = if let Some(start) = segment.media_start {
            let target = start + offset;
            let packet = (target / 1024) as usize;
            let slots = (packet / self.stride).min(self.checkpoints.len());
            let sparse = slots * self.stride;
            // Never replace nearby exact history, or the live continuation,
            // with an approximate warm snapshot from a previous seek.
            let nearby_exact = packet - sparse <= SEEK_PREROLL
                || (self.exact_history
                    && (self.next_packet..=self.next_packet.saturating_add(SEEK_PREROLL))
                        .contains(&packet));
            let recent = self
                .recent
                .iter()
                .filter(|(n, _, exact)| {
                    *n > sparse
                        && *n <= packet
                        && (*exact || (self.seeking && !nearby_exact && packet - *n < SEEK_PREROLL))
                })
                .max_by_key(|(n, _, exact)| (*exact && packet - *n <= SEEK_PREROLL, *n));
            let resume = recent.map_or(sparse, |(n, _, _)| *n);
            let cached = !self.pcm.is_empty() && packet as u64 == self.pcm_start / 1024;
            if (packet < self.next_packet && !cached) || resume > self.next_packet {
                if let Some((_, state, _)) = recent {
                    self.decoder.clone_from(state);
                } else if slots == 0 {
                    self.decoder.reset();
                } else {
                    self.decoder.clone_from(&self.checkpoints[slots - 1]);
                }
                self.exact_history = recent.is_none_or(|(_, _, exact)| *exact);
                self.next_packet = resume;
                self.pcm.clear();
            }
            // Match interactive AV3A seek_fast. The sample offset is exact, but
            // noise and persistent metadata may differ from linear playback.
            // Keep approximate history out of the sparse exact checkpoints.
            if self.seeking && packet.saturating_sub(self.next_packet) > SEEK_PREROLL {
                self.decoder.reset();
                self.next_packet = packet - SEEK_PREROLL;
                self.exact_history = false;
                self.pcm.clear();
            }
            while self.next_packet < packet {
                self.decode_packet(false)?;
            }
            if self.next_packet == packet {
                if self.seeking
                    && (!self.exact_history || !packet.is_multiple_of(self.stride))
                    && self.source.supports_range_reuse()
                {
                    if let Some(index) = self
                        .recent
                        .iter()
                        .position(|(n, _, exact)| *n == packet && *exact == self.exact_history)
                    {
                        let hit = self.recent.remove(index).unwrap();
                        self.recent.push_back(hit);
                    } else {
                        if self.recent.len() == RECENT {
                            self.recent.pop_front();
                        }
                        self.recent
                            .push_back((packet, self.decoder.clone(), self.exact_history));
                    }
                }
                self.decode_packet(true)?;
            }
            self.seeking = false;
            self.check_request()?;
            let skip = (target - self.pcm_start) as usize;
            let count = remaining.min((1024 - skip) as u64) as usize;
            out.extend_from_slice(&self.pcm[skip * self.channels..(skip + count) * self.channels]);
            count
        } else {
            let count = remaining.min(1024) as usize;
            out.resize(count * self.channels, 0.0);
            count
        };
        self.position += count as u64;
        Ok(true)
    }
}
