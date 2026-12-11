//! Pure-Rust DSD / DFF / DST decoder adapter backed by `baka-dsd` (`dsd-file` + `dsd-dst` + `dsd2pcm`).

use super::AudioDecoder;
use crate::source::AudioSource;
use baka_dsd::{DsdContainerKind, DsdPcmDecoder};
use baka_playback::{PlaybackError, Result};

pub struct DsdAudioDecoder {
    inner: DsdPcmDecoder<AudioSource>,
    label: &'static str,
}

impl DsdAudioDecoder {
    pub fn open(source: AudioSource) -> Result<Self> {
        let inner = DsdPcmDecoder::open(source)
            .map_err(|e| PlaybackError::new("DSD_OPEN_FAILED", format!("DSD/DFF 打开失败: {e}")))?;
        let label = match inner.metadata().kind {
            DsdContainerKind::Dsf => "dsf",
            DsdContainerKind::DffPlain => "dff",
            DsdContainerKind::DffDst => "dff-dst",
        };
        Ok(Self { inner, label })
    }
}

impl AudioDecoder for DsdAudioDecoder {
    fn codec_name(&self) -> &'static str {
        self.label
    }

    fn sample_rate(&self) -> u32 {
        self.inner.pcm_sample_rate()
    }

    fn channels(&self) -> usize {
        usize::from(self.inner.channels())
    }

    fn duration_secs(&self) -> f64 {
        self.inner.duration_secs()
    }

    fn position_secs(&self) -> f64 {
        self.inner.position_secs()
    }

    fn seek_secs(&mut self, seconds: f64) -> Result<f64> {
        self.inner
            .seek_seconds(seconds)
            .map_err(|e| PlaybackError::new("DSD_SEEK_FAILED", format!("DSD Seek 失败: {e}")))
    }

    fn next_frame(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        self.inner
            .next_pcm_f32(out)
            .map_err(|e| PlaybackError::new("DSD_DECODE_FAILED", format!("DSD 解码失败: {e}")))
    }
}
