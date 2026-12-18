//! Pure-Rust DSD / DFF / DST decoder adapter backed by `baka-dsd` (`dsd-file` + `dsd-dst` + `dsd2pcm`).

use super::{AudioDecoder, symphonia_dec::SharedSource};
use crate::source::AudioSource;
use crate::{PlaybackError, Result};
use baka_dsd::{DsdContainerKind, DsdPcmDecoder};
use std::sync::{Arc, Mutex};

pub struct DsdAudioDecoder {
    inner: DsdPcmDecoder<SharedSource>,
    source: SharedSource,
    label: &'static str,
}

impl DsdAudioDecoder {
    pub fn open(source: AudioSource) -> Result<Self> {
        let source = SharedSource(Arc::new(Mutex::new(source)));
        let inner = DsdPcmDecoder::open(source.clone())
            .map_err(|e| PlaybackError::new("DSD_OPEN_FAILED", format!("DSD/DFF 打开失败: {e}")))?;
        let label = match inner.metadata().kind {
            DsdContainerKind::Dsf => "dsf",
            DsdContainerKind::DffPlain => "dff",
            DsdContainerKind::DffDst => "dff-dst",
        };
        Ok(Self {
            inner,
            label,
            source,
        })
    }
}

impl AudioDecoder for DsdAudioDecoder {
    fn validate_first_frame(&self) -> Result<()> {
        let source = self
            .source
            .lock()
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        super::validate_primed_source(&source)
    }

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
        out.clear();
        self.source
            .lock()
            .and_then(|s| s.check_cancelled())
            .map_err(|e| PlaybackError::new("DSD_DECODE_FAILED", e.to_string()))?;
        self.inner
            .next_pcm_f32(out)
            .map_err(|e| PlaybackError::new("DSD_DECODE_FAILED", format!("DSD 解码失败: {e}")))
    }
}
