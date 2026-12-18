//! Mainstream pure-Rust audio decoding, including Ogg Opus.
use super::AudioDecoder;
use crate::source::AudioSource;
use crate::{PlaybackError, Result};
use std::{
    collections::VecDeque,
    io::{self, Read, Seek, SeekFrom},
    sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
};
use symphonia::core::{
    audio::Channels,
    codecs::{
        audio::{AudioDecoder as SymphDecoder, AudioDecoderOptions, well_known::*},
        registry::CodecRegistry,
    },
    common::Tier,
    errors::Error as SymphError,
    formats::{
        FormatOptions, FormatReader, SeekMode, SeekTo, TrackType, probe::Hint, well_known::*,
    },
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    units::Timestamp,
};

// The demuxer owns its input. Keep access to the same source for request
// cancellation and revision checks even when a seek is served entirely from PCM.
#[derive(Clone)]
pub(super) struct SharedSource(pub(super) Arc<Mutex<AudioSource>>);

impl SharedSource {
    pub(super) fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, AudioSource>> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("audio source poisoned"))
    }
}

impl Read for SharedSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.lock()?.read(out)
    }
}
impl Seek for SharedSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.lock()?.seek(pos)
    }
}
impl MediaSource for SharedSource {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.lock().ok()?.byte_len())
    }
}

// At most 2 MiB per retained decoder, independent of track duration.
const HISTORY_SAMPLES: usize = 512 * 1024;
#[derive(Default)]
struct History {
    samples: VecDeque<f32>,
    end: u64,
    dirty: bool,
}

pub struct SymphoniaAudioDecoder {
    source: SharedSource,
    retain_ranges: bool,
    history: Option<History>,
    #[cfg(test)]
    reopens: usize,
    format: Option<Box<dyn FormatReader>>,
    decoder: Box<dyn SymphDecoder>,
    track_id: u32,
    sample_rate: u32,
    channels: usize,
    duration_secs: f64,
    duration_frames: Option<u64>,
    position_frames: u64,
    #[cfg(test)]
    seek_anchor: u64,
    pending_pcm: Vec<f32>,
    channel_mask: Option<u32>,
    codec_label: &'static str,
}

fn registry() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
        codecs
    })
}

fn wave_mask(channels: &Channels) -> Option<u32> {
    match channels {
        Channels::Positioned(positions) => u32::try_from(positions.bits()).ok(),
        _ => None,
    }
}

impl SymphoniaAudioDecoder {
    pub fn open(source: AudioSource, url_hint: &str) -> Result<Self> {
        let mut hint = Hint::new();
        if let Some(ext) = extract_ext(url_hint) {
            hint.with_extension(&ext);
        }
        let source = SharedSource(Arc::new(Mutex::new(source)));
        let mss = MediaSourceStream::new(Box::new(source.clone()), Default::default());
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| PlaybackError::new("DECODE_PROBE_FAILED", e.to_string()))?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| PlaybackError::new("NO_AUDIO_TRACK", "no audio track"))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| PlaybackError::new("NO_AUDIO_TRACK", "missing audio codec parameters"))?
            .clone();
        let track_id = track.id;
        let sample_rate = params.sample_rate.unwrap_or(44_100);
        let channels = params.channels.as_ref().map_or(2, Channels::count).max(1);
        let duration_secs = track
            .duration
            .zip(track.time_base)
            .map(|(duration, tb)| {
                duration.get() as f64 * f64::from(tb.numer.get()) / f64::from(tb.denom.get())
            })
            .or_else(|| track.num_frames.map(|n| n as f64 / f64::from(sample_rate)))
            .unwrap_or(0.0);
        let duration_frames = track.num_frames.or_else(|| {
            (duration_secs > 0.0).then(|| (duration_secs * f64::from(sample_rate)).round() as u64)
        });
        let duration_secs = duration_frames.map_or(duration_secs, |frames| {
            frames as f64 / f64::from(sample_rate)
        });
        let decoder = registry()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| PlaybackError::new("UNSUPPORTED_CODEC", e.to_string()))?;
        let codec_label = decoder.codec_info().short_name;
        Ok(Self {
            source,
            retain_ranges: matches!(
                params.codec,
                CODEC_ID_AAC
                    | CODEC_ID_OPUS
                    | CODEC_ID_ALAC
                    | CODEC_ID_FLAC
                    | CODEC_ID_VORBIS
                    | CODEC_ID_MP3
                    | CODEC_ID_PCM_S16LE
                    | CODEC_ID_PCM_S24LE
                    | CODEC_ID_PCM_S32LE
            ),
            history: None,
            #[cfg(test)]
            reopens: 0,
            format: Some(format),
            decoder,
            track_id,
            sample_rate,
            channels,
            duration_secs,
            duration_frames,
            position_frames: 0,
            #[cfg(test)]
            seek_anchor: 0,
            pending_pcm: Vec::new(),
            channel_mask: params.channels.as_ref().and_then(wave_mask),
            codec_label,
        })
    }
    fn reopen(&mut self) -> Result<()> {
        // Reprobe the same source to reset all demuxer EOF/parser state. Seeking
        // an exhausted FLAC parser to zero alone can retain its terminal frame.
        #[cfg(test)]
        {
            self.reopens += 1;
        }
        self.format = None;
        let mut stream = MediaSourceStream::new(Box::new(self.source.clone()), Default::default());
        stream
            .seek(SeekFrom::Start(0))
            .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
        let format = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| PlaybackError::new("SEEK_FAILED", "audio track unavailable"))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| {
                PlaybackError::new("SEEK_FAILED", "audio codec parameters unavailable")
            })?;
        self.decoder = registry()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
        self.track_id = track.id;
        self.format = Some(format);
        self.position_frames = 0;
        self.pending_pcm.clear();

        Ok(())
    }

    fn seek_timestamp(&self, target: u64) -> Option<Timestamp> {
        let format = self.format.as_ref()?;
        let track = format.default_track(TrackType::Audio)?;
        let tb = track.time_base?;
        if track.start_ts.get() != 0 || tb.numer.get() != 1 || tb.denom.get() != self.sample_rate {
            return None;
        }
        // AAC's perceptual noise substitution RNG and Opus prediction depend
        // on earlier packets. A fixed preroll cannot restore their state.
        let codec = track.codec_params.as_ref()?.audio()?.codec;
        let preroll = match (format.format_info().format, codec) {
            (FORMAT_ID_FLAC, CODEC_ID_FLAC) | (FORMAT_ID_ISOMP4, CODEC_ID_ALAC) => 0,
            (FORMAT_ID_WAVE, CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S24LE | CODEC_ID_PCM_S32LE) => 0,
            // Accurate MPEG seeking scans headers and locates reservoir references.
            // Leave extra packets for synthesis and overlap history.
            (FORMAT_ID_MP3, CODEC_ID_MP3) => 32 * 1152,
            _ => return None,
        };
        let frame = target.checked_sub(preroll + 1)?;
        Some(Timestamp::new(i64::try_from(frame).ok()?))
    }

    fn seek_packet(&mut self, ts: Timestamp) -> Option<u64> {
        let landing = self
            .format
            .as_mut()?
            .seek(
                SeekMode::Accurate,
                SeekTo::Timestamp {
                    ts,
                    track_id: self.track_id,
                },
            )
            .ok()?;
        let anchor = u64::try_from(landing.actual_ts.get()).ok()?;
        (landing.track_id == self.track_id && landing.actual_ts <= ts).then_some(anchor)
    }

    fn seek_cold(&mut self, target: u64) -> Result<f64> {
        self.reopen()?;
        #[cfg(test)]
        {
            self.seek_anchor = 0;
        }
        if let Some(ts) = self.seek_timestamp(target) {
            if let Some(anchor) = self.seek_packet(ts) {
                self.position_frames = anchor;
                if self.advance_to(target).is_ok() && self.position_frames == target {
                    #[cfg(test)]
                    {
                        self.seek_anchor = anchor;
                    }
                    return Ok(self.position_secs());
                }
            }
            // A failed demuxer seek may already have consumed input.
            self.reopen()?;
        }
        self.advance_to(target)?;
        Ok(self.position_secs())
    }

    fn advance_to(&mut self, target: u64) -> Result<()> {
        let mut pcm = Vec::new();
        while self.position_frames < target && self.decode_next(&mut pcm)? {
            if self.position_frames > target {
                let tail = (self.position_frames - target) as usize * self.channels;
                self.pending_pcm.extend_from_slice(&pcm[pcm.len() - tail..]);
                self.position_frames = target;
            }
        }
        Ok(())
    }
}

impl AudioDecoder for SymphoniaAudioDecoder {
    fn bind_range(&mut self, cancelled: Arc<AtomicBool>) -> bool {
        if !self.retain_ranges
            || !self
                .source
                .lock()
                .is_ok_and(|mut s| s.bind_request(cancelled))
        {
            return false;
        }
        self.history.get_or_insert_with(|| History {
            end: self.position_frames,
            dirty: !self.pending_pcm.is_empty(),
            ..History::default()
        });
        true
    }

    fn validate_first_frame(&self) -> Result<()> {
        let source = self
            .source
            .lock()
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        super::validate_primed_source(&source)
    }

    fn codec_name(&self) -> &'static str {
        self.codec_label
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
        self.position_frames as f64 / f64::from(self.sample_rate.max(1))
    }

    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        if !seconds.is_finite() {
            return Err(PlaybackError::new(
                "SEEK_FAILED",
                "non-finite seek position",
            ));
        }
        let target = if self.duration_secs > 0.0 {
            seconds.clamp(0.0, self.duration_secs)
        } else {
            seconds.max(0.0)
        };
        let target = (target * f64::from(self.sample_rate)).round() as u64;

        let can_jump = self.history.is_some() && self.seek_timestamp(target).is_some();
        if let Some(history) = &mut self.history {
            self.source
                .lock()
                .and_then(|s| {
                    s.check_cancelled()?;
                    s.validate_revision()
                })
                .map_err(|e| PlaybackError::new("SEEK_FAILED", e.to_string()))?;
            let start = history.end - (history.samples.len() / self.channels) as u64;
            // Avoid scanning a long lossless stream when the demuxer can jump.
            let distant =
                target.saturating_sub(history.end) > (HISTORY_SAMPLES / self.channels) as u64;
            if history.dirty || target < start || (distant && can_jump) {
                history.dirty = true;
                if can_jump {
                    let position = self.seek_cold(target)?;
                    self.history = Some(History {
                        end: self.position_frames,
                        ..History::default()
                    });
                    return Ok(position);
                }
                self.reopen()?;
                self.history = Some(History::default());
            } else {
                self.position_frames = target.min(history.end);
            }
            let mut pcm = Vec::new();
            while self.position_frames < target && self.next_frame(&mut pcm)? {}
            self.position_frames = self.position_frames.min(target);
            return Ok(self.position_secs());
        }
        self.seek_cold(target)
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        let Some(mut history) = self.history.take() else {
            out.clear();
            self.source
                .lock()
                .and_then(|s| s.check_cancelled())
                .map_err(|e| PlaybackError::new("DECODE_PACKET_FAILED", e.to_string()))?;
            return self.decode_next(out);
        };
        let result = self.read_retained(&mut history, out);
        history.dirty |= result.is_err();
        self.history = Some(history);
        result
    }
}

impl SymphoniaAudioDecoder {
    fn read_retained(&mut self, history: &mut History, out: &mut Vec<f32>) -> Result<bool> {
        self.source
            .lock()
            .and_then(|s| s.check_cancelled())
            .map_err(|e| PlaybackError::new("DECODE_PACKET_FAILED", e.to_string()))?;
        if history.dirty {
            return Err(PlaybackError::new(
                "SEEK_FAILED",
                "decoder requires a fresh seek",
            ));
        }
        if self.position_frames < history.end {
            let frames = history.end - self.position_frames;
            let start = history.samples.len() - frames as usize * self.channels;
            let count = frames.min(4096);
            out.clear();
            out.extend(
                history
                    .samples
                    .range(start..start + count as usize * self.channels),
            );
            self.position_frames += count;
            return Ok(true);
        }
        let layout = (self.channels, self.sample_rate, self.channel_mask);
        if !self.decode_next(out)? {
            return Ok(false);
        }
        if layout != (self.channels, self.sample_rate, self.channel_mask)
            || out.len() > HISTORY_SAMPLES
        {
            return Err(PlaybackError::new(
                "DECODE_FORMAT_CHANGED",
                "unexpected PCM layout or block size",
            ));
        }
        let limit = HISTORY_SAMPLES / self.channels * self.channels;
        let drop_samples = (history.samples.len() + out.len()).saturating_sub(limit);
        history.samples.drain(..drop_samples);
        history.samples.extend(out.iter().copied());
        history.end = self.position_frames;
        Ok(true)
    }

    fn decode_next(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        if !self.pending_pcm.is_empty() {
            std::mem::swap(out, &mut self.pending_pcm);
            self.position_frames += (out.len() / self.channels) as u64;
            return Ok(true);
        }
        loop {
            if self
                .duration_frames
                .is_some_and(|total| self.position_frames >= total)
            {
                return Ok(false);
            }
            let format = self.format.as_mut().ok_or_else(|| {
                PlaybackError::new("DECODE_PACKET_FAILED", "audio demuxer unavailable")
            })?;
            let packet = match format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(false),
                Err(err) => {
                    return Err(PlaybackError::new("DECODE_PACKET_FAILED", err.to_string()));
                }
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(buffer) => buffer,
                Err(SymphError::ResetRequired) => {
                    self.decoder.reset();
                    return Err(PlaybackError::new(
                        "DECODE_FORMAT_CHANGED",
                        "audio format changed during decoding",
                    ));
                }
                Err(err) => return Err(PlaybackError::new("DECODE_FAILED", err.to_string())),
            };
            let spec = decoded.spec();
            self.sample_rate = spec.rate();
            self.channels = spec.channels().count();
            self.channel_mask = wave_mask(spec.channels());
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            if self.sample_rate == 0 || self.channels == 0 {
                return Err(PlaybackError::new("INVALID_PCM", "invalid audio format"));
            }
            out.resize(decoded.samples_interleaved(), 0.0);
            decoded.copy_to_slice_interleaved(&mut *out);
            if out.iter().any(|s| !s.is_finite()) {
                return Err(PlaybackError::new(
                    "INVALID_PCM",
                    "non-finite decoded audio",
                ));
            }
            // Some codecs perform packet trimming themselves; others expose the
            // full block. Apply trim only when the complete block remains.
            let start = packet.trim_start.get() as usize;
            let end = packet.trim_end.get() as usize;
            let (start, end) =
                if (start > 0 || end > 0) && frames as u64 == packet.block_dur().get() {
                    (start.min(frames), end.min(frames.saturating_sub(start)))
                } else {
                    (0, 0)
                };
            let mut kept = frames - start - end;
            if let Some(total) = self.duration_frames {
                kept = kept.min(total.saturating_sub(self.position_frames) as usize);
            }
            if start > 0 {
                out.copy_within(start * self.channels..(start + kept) * self.channels, 0);
            }
            out.truncate(kept * self.channels);
            if kept == 0 {
                continue;
            }
            self.position_frames += kept as u64;
            return Ok(true);
        }
    }
}

fn extract_ext(url_or_path: &str) -> Option<String> {
    let base = url_or_path.split(['?', '#']).next().unwrap_or(url_or_path);
    let (_, ext) = base.rsplit_once('.')?;
    (ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .then(|| ext.to_ascii_lowercase())
}

#[cfg(test)]
#[path = "symphonia_seek_tests.rs"]
mod seek_tests;
