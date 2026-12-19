//! Native 7.1.4 and 16-channel Vorbis use Lewton. Other Vorbis stays
//! with Symphonia. The output layout and limiter match the mobile PCM renderer.
use super::{AudioDecoder, surround, symphonia_dec::SharedSource};
use crate::{PlaybackError, Result, source::AudioSource};
use lewton::inside_ogg::OggStreamReader;
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

#[cfg(test)]
#[path = "vorbis_tests.rs"]
mod tests;

pub(super) fn matches_header(head: &[u8]) -> bool {
    // Vorbis I requires the 30-byte identification packet alone on its BOS page.
    head.starts_with(b"OggS\0\x02")
        && head.get(26..28) == Some(&[1, 30])
        && head.get(28..39) == Some(b"\x01vorbis\0\0\0\0")
        && matches!(head.get(39), Some(12 | 16))
}

fn error(e: impl std::fmt::Display) -> PlaybackError {
    PlaybackError::new("VORBIS_DECODE_FAILED", e.to_string())
}

// Bound continued Ogg packets, header reads and page search independently
// of track length. A demuxer call may issue many reads before returning.
const BUDGET: usize = 8 * 1024 * 1024;
struct Input {
    source: SharedSource,
    remaining: Arc<AtomicUsize>,
}
impl Read for Input {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let limit = self.remaining.load(Relaxed).min(buf.len());
        if limit == 0 && !buf.is_empty() {
            return Err(io::Error::other("Vorbis read budget exceeded"));
        }
        let n = self.source.read(&mut buf[..limit])?;
        self.remaining.fetch_sub(n, Relaxed);
        Ok(n)
    }
}
impl Seek for Input {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.source.seek(pos)
    }
}

pub(super) struct Vorbis16 {
    source: SharedSource,
    remaining: Arc<AtomicUsize>,
    stream: OggStreamReader<Input>,
    serial: u32,
    input_channels: usize,
    rate: u32,
    total: u64,
    position: u64,
    retry_page: bool,
    decoded: Option<u64>,
    renderer: surround::Renderer,
}

impl Vorbis16 {
    fn start(
        source: &SharedSource,
        remaining: &Arc<AtomicUsize>,
    ) -> Result<OggStreamReader<Input>> {
        source.lock().map_err(error)?.rewind().map_err(error)?;
        remaining.store(BUDGET, Relaxed);
        OggStreamReader::new(Input {
            source: source.clone(),
            remaining: remaining.clone(),
        })
        .map_err(error)
    }

    pub(super) fn open(mut source: AudioSource) -> Result<Self> {
        let size = source.byte_len().min(27 + 255 + 255 * 255); // maximum Ogg page size
        let mut tail = vec![0; size as usize];
        source
            .seek(SeekFrom::Start(source.byte_len() - size))
            .map_err(error)?;
        source.read_exact(&mut tail).map_err(error)?;
        let source = SharedSource(Arc::new(Mutex::new(source)));
        let remaining = Arc::new(AtomicUsize::new(BUDGET));
        let stream = Self::start(&source, &remaining)?;
        let rate = stream.ident_hdr.audio_sample_rate;
        let serial = stream.stream_serial();
        let input_channels = usize::from(stream.ident_hdr.audio_channels);
        if !matches!(input_channels, 12 | 16) || !(1..=384000).contains(&rate) {
            return Err(error("Invalid multichannel Vorbis format"));
        }
        let total = final_granule(&tail, serial)?;
        Ok(Self {
            source,
            remaining,
            stream,
            serial,
            input_channels,
            rate,
            total,
            position: 0,
            retry_page: false,
            decoded: Some(0),
            renderer: surround::Renderer::new(rate, 0),
        })
    }

    fn check(&self) -> Result<()> {
        self.source
            .lock()
            .and_then(|s| s.check_cancelled())
            .map_err(error)
    }

    fn history_start(&self) -> u64 {
        if self.input_channels == surround::SPEAKERS.len() {
            return self.position;
        }
        self.position
            .saturating_sub(u64::from(self.rate).div_ceil(10))
    }

    fn seek_page(&mut self, granule: u64) -> bool {
        self.remaining.store(BUDGET, Relaxed);
        self.decoded = None;
        self.stream.seek_absgp_pg(granule).is_ok()
    }

    // Sparse pages may end past the required gain history. Try a wider
    // window once before falling back to linear decoding.
    fn recover_preroll(&mut self) -> Result<()> {
        self.check()?;
        let earlier = self.position.saturating_sub(2 * u64::from(self.rate));
        if std::mem::take(&mut self.retry_page) && earlier > 0 && self.seek_page(earlier) {
            return Ok(());
        }
        self.check()?;
        self.stream = Self::start(&self.source, &self.remaining)?;
        self.decoded = Some(0);
        Ok(())
    }

    fn emit(&mut self, index: u64, frame: surround::Frame, out: &mut Vec<f32>) -> Result<()> {
        if index > self.position {
            return Err(error("Vorbis seek left a PCM gap"));
        }
        if index == self.position {
            out.extend(frame.map(|v| v as f32));
            self.position += 1;
        }
        Ok(())
    }
}

impl AudioDecoder for Vorbis16 {
    fn bind_range(&mut self, cancelled: Arc<std::sync::atomic::AtomicBool>) -> bool {
        self.source
            .lock()
            .is_ok_and(|mut s| s.bind_request(cancelled))
    }

    fn validate_first_frame(&self) -> Result<()> {
        let source = self.source.lock().map_err(error)?;
        super::validate_primed_source(&source)
    }

    fn codec_name(&self) -> &'static str {
        "Vorbis"
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> usize {
        surround::SPEAKERS.len()
    }
    fn channel_mask(&self) -> Option<u32> {
        Some(surround::MASK)
    }
    fn duration_secs(&self) -> f64 {
        self.total as f64 / self.rate as f64
    }
    fn position_secs(&self) -> f64 {
        self.position as f64 / self.rate as f64
    }

    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        self.check()?;
        if !seconds.is_finite() {
            return Err(PlaybackError::new(
                "SEEK_FAILED",
                "non-finite seek position",
            ));
        }
        let target = ((seconds * self.rate as f64).round() as u64).min(self.total);
        self.source
            .lock()
            .map_err(error)?
            .validate_revision()
            .map_err(error)?;
        self.position = target;
        self.retry_page = false;
        if target < self.total {
            self.renderer = surround::Renderer::new(self.rate, self.history_start());
            // Allow a half-second page, overlap and 100 ms of gain history.
            let preroll = target.saturating_sub((650 * u64::from(self.rate)).div_ceil(1000));
            if preroll > 0 && self.seek_page(preroll) {
                self.retry_page = true;
            } else {
                self.recover_preroll()?;
            }
        }
        Ok(self.position_secs())
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        out.clear();
        self.check()?;
        if self.position == self.total {
            return Ok(false);
        }
        // Cap malformed zero-length packets and streams without a usable anchor.
        for _ in 0..32768 {
            self.check()?;
            if self.decoded == Some(self.total) {
                while let Some((index, frame)) = self.renderer.drain() {
                    self.emit(index, frame, out)?;
                }
                if self.position != self.total {
                    return Err(error("Truncated Vorbis PCM"));
                }
                break;
            }
            self.remaining.store(BUDGET, Relaxed);
            let packet: Vec<Vec<f32>> = match self.stream.read_dec_packet_generic() {
                Ok(Some(packet)) => packet,
                _ if self.decoded.is_none() => {
                    self.recover_preroll()?;
                    continue;
                }
                Err(e) => return Err(error(e)),
                Ok(None) => return Err(error("Truncated Vorbis stream")),
            };
            if self.stream.stream_serial() != self.serial
                || packet.len() != self.input_channels
                || packet.iter().any(|c| c.len() != packet[0].len())
            {
                return Err(error("Changed Vorbis stream"));
            }
            let frames = packet[0].len();
            if frames == 0 {
                continue;
            }
            // Anchor once, then count decoded samples.
            let start = if let Some(pos) = self.decoded {
                pos
            } else {
                let Some(gp) = self.stream.get_last_absgp() else {
                    continue;
                };
                let Some(pos) = gp
                    .checked_sub(frames as u64)
                    .filter(|&p| p <= self.history_start())
                else {
                    self.recover_preroll()?;
                    continue;
                };
                pos
            };
            let n = (self.total - start).min(frames as u64);
            // Earlier packets only restore Vorbis overlap. The limiter has
            // finite history, so start it at the first required sample.
            let skip = self.history_start().saturating_sub(start).min(n);
            for i in skip as usize..n as usize {
                if self.input_channels == surround::SPEAKERS.len() {
                    // Native 7.1.4 already uses output order. No fold or gain history.
                    let frame = std::array::from_fn(|ch| {
                        let sample = packet[ch][i];
                        if sample.is_finite() {
                            f64::from(sample)
                        } else {
                            0.0
                        }
                    });
                    self.emit(start + i as u64, frame, out)?;
                    continue;
                }
                if let Some((index, frame)) =
                    self.renderer.push(std::array::from_fn(|ch| packet[ch][i]))
                {
                    self.emit(index, frame, out)?;
                }
            }
            self.decoded = Some(start + n);
            if !out.is_empty() {
                break;
            }
        }
        self.check()?;
        if out.is_empty() {
            return Err(error("Vorbis preroll exceeded packet limit"));
        }
        Ok(true)
    }
}
fn final_granule(tail: &[u8], serial: u32) -> Result<u64> {
    for start in 0..tail.len().saturating_sub(26) {
        let p = &tail[start..];
        if !p.starts_with(b"OggS\0")
            || p[5] & 4 == 0
            || u32::from_le_bytes(p[14..18].try_into().unwrap()) != serial
        {
            continue;
        }
        let n = p[26] as usize;
        if p.len() < 27 + n {
            continue;
        }
        let size = 27 + n + p[27..27 + n].iter().map(|b| *b as usize).sum::<usize>();
        if size != p.len() {
            continue;
        }
        let crc = p.iter().enumerate().fold(0u32, |mut crc, (i, b)| {
            crc ^= u32::from(if (22..26).contains(&i) { 0 } else { *b }) << 24;
            for _ in 0..8 {
                crc = if crc & 0x80000000 != 0 {
                    (crc << 1) ^ 0x04c11db7
                } else {
                    crc << 1
                };
            }
            crc
        });
        if crc != u32::from_le_bytes(p[22..26].try_into().unwrap()) {
            continue;
        }
        let samples = u64::from_le_bytes(p[6..14].try_into().unwrap());
        if samples > 0 && samples <= i64::MAX as u64 {
            return Ok(samples);
        }
    }
    Err(error(
        "Ogg requires a complete single-stream EOS page with a valid sample count",
    ))
}
