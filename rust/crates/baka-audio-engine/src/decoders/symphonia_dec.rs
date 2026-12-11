//! Mainstream pure-Rust audio decoding, including Ogg Opus.
use super::AudioDecoder;
use crate::source::AudioSource;
use baka_playback::{PlaybackError, Result};
use std::{
    io::{Seek, SeekFrom},
    sync::OnceLock,
};
use symphonia::core::{
    audio::Channels,
    codecs::{
        audio::{AudioDecoder as SymphDecoder, AudioDecoderOptions},
        registry::CodecRegistry,
    },
    common::Tier,
    errors::Error as SymphError,
    formats::{FormatOptions, FormatReader, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

pub struct SymphoniaAudioDecoder {
    format: Option<Box<dyn FormatReader>>,
    decoder: Box<dyn SymphDecoder>,
    track_id: u32,
    sample_rate: u32,
    channels: usize,
    duration_secs: f64,
    position_frames: u64,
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
        let mss = MediaSourceStream::new(Box::new(source), Default::default());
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
        let decoder = registry()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| PlaybackError::new("UNSUPPORTED_CODEC", e.to_string()))?;
        let codec_label = decoder.codec_info().short_name;
        Ok(Self {
            format: Some(format),
            decoder,
            track_id,
            sample_rate,
            channels,
            duration_secs,
            position_frames: 0,
            pending_pcm: Vec::new(),
            channel_mask: params.channels.as_ref().and_then(wave_mask),
            codec_label,
        })
    }
}

impl AudioDecoder for SymphoniaAudioDecoder {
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
        // Replaying preserves MP3 reservoirs, Opus prediction and MDCT history.
        // Reprobe the same source to reset all demuxer EOF/parser state. Seeking
        // an exhausted FLAC parser to zero alone can retain its terminal frame.
        let mut stream = self
            .format
            .take()
            .ok_or_else(|| PlaybackError::new("SEEK_FAILED", "audio demuxer unavailable"))?
            .into_inner();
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
        let target = (target * f64::from(self.sample_rate)).round() as u64;
        let mut pcm = Vec::new();
        while self.position_frames < target && self.next_frame(&mut pcm)? {
            if self.position_frames > target {
                let tail = (self.position_frames - target) as usize * self.channels;
                self.pending_pcm.extend_from_slice(&pcm[pcm.len() - tail..]);
                self.position_frames = target;
            }
        }
        Ok(self.position_secs())
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        if !self.pending_pcm.is_empty() {
            std::mem::swap(out, &mut self.pending_pcm);
            self.position_frames += (out.len() / self.channels) as u64;
            return Ok(true);
        }
        loop {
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
            self.position_frames += frames as u64;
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
