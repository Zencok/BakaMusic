//! Streaming stereo conversion, band-limited sinc resampling and waveform-aligned time stretching.
use baka_playback::{PlaybackError, Result};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::collections::VecDeque;

/// WAVE channel order: FL FR FC LFE BL BR [SL SR] [height pairs].
/// Layouts without a channel mask cannot distinguish alternative speaker orders.
pub fn downmix_to_stereo(input: &[f32], channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if channels == 0 {
        return;
    }
    for frame in input.chunks_exact(channels) {
        if channels == 1 {
            out.extend_from_slice(&[frame[0], frame[0]]);
            continue;
        }
        if channels == 4 {
            out.extend_from_slice(&[
                frame[0] + frame[2] * std::f32::consts::FRAC_1_SQRT_2,
                frame[1] + frame[3] * std::f32::consts::FRAC_1_SQRT_2,
            ]);
            continue;
        }
        let (mut left, mut right) = (frame[0], frame[1]);
        if channels >= 3 {
            left += frame[2] * std::f32::consts::FRAC_1_SQRT_2;
            right += frame[2] * std::f32::consts::FRAC_1_SQRT_2;
        }
        let no_lfe = channels == 5 || channels == 7;
        if channels >= 4 && !no_lfe {
            left += frame[3] * 0.5;
            right += frame[3] * 0.5;
        }
        let surround = if no_lfe { 3 } else { 4 };
        for (pair, speakers) in frame[surround.min(channels)..].chunks(2).enumerate() {
            let height_start = if channels == 10 { 6 } else { 8 };
            let gain = if surround + pair * 2 >= height_start {
                0.5
            } else {
                std::f32::consts::FRAC_1_SQRT_2
            };
            left += speakers[0] * gain;
            right += speakers.get(1).copied().unwrap_or(speakers[0]) * gain;
        }
        out.extend_from_slice(&[left, right]);
    }
}
/// Mix speakers in ascending WAVE/Symphonia channel-mask bit order.
pub fn downmix_with_mask(input: &[f32], channels: usize, mask: Option<u32>, out: &mut Vec<f32>) {
    if channels == 1 {
        downmix_to_stereo(input, channels, out);
        return;
    }
    let Some(mask) = mask.filter(|mask| mask.count_ones() as usize == channels && channels > 0)
    else {
        downmix_to_stereo(input, channels, out);
        return;
    };
    let mut gains = [[0.0; 2]; 32];
    for (gain, bit) in gains
        .iter_mut()
        .zip((0..32).filter(|bit| mask & (1 << bit) != 0))
    {
        let surround = std::f32::consts::FRAC_1_SQRT_2;
        *gain = match bit {
            0 => [1.0, 0.0],
            1 => [0.0, 1.0],
            2 => [surround, surround],
            3 => [0.5, 0.5],
            4 | 6 | 9 => [surround, 0.0],
            5 | 7 | 10 => [0.0, surround],
            8 => [0.5, 0.5],
            12 | 15 => [0.5, 0.0],
            14 | 17 => [0.0, 0.5],
            _ => [0.5, 0.5],
        };
    }
    out.clear();
    for frame in input.chunks_exact(channels) {
        let (mut left, mut right) = (0.0, 0.0);
        for (sample, gain) in frame.iter().zip(&gains) {
            left += sample * gain[0];
            right += sample * gain[1];
        }
        out.extend_from_slice(&[left, right]);
    }
}
const WINDOW: usize = 1024;
const OVERLAP: usize = 256;
const HOP: usize = WINDOW - OVERLAP;
const SEARCH: usize = 96;
pub struct StereoDsp {
    src_rate: f64,
    dst_rate: f64,
    speed: f64,
    pitch: f64,
    volume: f32,
    gain: f32,
    gain_step: f32,
    input: VecDeque<[f32; 2]>,
    resampled: VecDeque<[f32; 2]>,
    overlap: Vec<[f32; 2]>,
    started: bool,
    analysis: f64,
    sinc: Option<SincFixedIn<f32>>,
    sinc_ratio: f64,
    sinc_delay: usize,
    sinc_input: [[f32; 256]; 2],
    sinc_output: Vec<Vec<f32>>,
    ready: VecDeque<[f32; 2]>,
    previous: [f32; 2],
    expected_frames: f64,
    output_frames: usize,
    finished: bool,
}
impl StereoDsp {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate: f64::from(src_rate.max(1)),
            dst_rate: f64::from(dst_rate.max(1)),
            speed: 1.0,
            pitch: 0.0,
            volume: 1.0,
            gain: 1.0,
            gain_step: gain_step(f64::from(dst_rate.max(1))),
            input: VecDeque::new(),
            resampled: VecDeque::new(),
            overlap: vec![[0.0; 2]; OVERLAP],
            started: false,
            analysis: 0.0,
            sinc: None,
            sinc_ratio: 0.0,
            sinc_delay: 0,
            sinc_input: [[0.0; 256]; 2],
            sinc_output: Vec::new(),
            ready: VecDeque::new(),
            previous: [0.0; 2],
            expected_frames: 0.0,
            output_frames: 0,
            finished: false,
        }
    }
    pub fn set_rates(&mut self, src: u32, dst: u32) {
        self.src_rate = f64::from(src.max(1));
        self.set_output_rate(dst);
    }
    pub fn set_output_rate(&mut self, dst: u32) {
        let rate = f64::from(dst.max(1));
        if rate != self.dst_rate {
            self.dst_rate = rate;
            self.gain_step = gain_step(rate);
        }
    }
    pub fn set_speed(&mut self, speed: f64) {
        if speed.is_finite() {
            self.speed = speed.clamp(0.25, 4.0);
        }
    }
    pub fn set_pitch_semitones(&mut self, pitch: f64) {
        if pitch.is_finite() {
            self.pitch = pitch.clamp(-12.0, 12.0);
        }
    }
    pub fn set_volume(&mut self, volume: f64) {
        if volume.is_finite() {
            self.volume = volume.clamp(0.0, 2.0) as f32;
        }
    }
    pub fn reset(&mut self) {
        self.input.clear();
        self.resampled.clear();
        self.overlap.fill([0.0; 2]);
        self.started = false;
        self.analysis = 0.0;
        self.sinc = None;
        self.sinc_ratio = 0.0;
        self.sinc_delay = 0;
        self.ready.clear();
        self.previous = [0.0; 2];
        self.expected_frames = 0.0;
        self.output_frames = 0;
        self.finished = false;
    }
    pub fn process(&mut self, stereo: &[f32], out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        if self.finished {
            return Ok(());
        }
        self.expected_frames +=
            (stereo.len() / 2) as f64 * self.dst_rate / self.src_rate / self.speed;
        self.input.extend(
            stereo
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| [finite(s[0]), finite(s[1])]),
        );
        self.stretch(false);
        self.resample(false, out)
    }
    /// Drain incomplete stretch windows and interpolation history exactly once.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        if self.finished {
            return Ok(());
        }
        self.stretch(true);
        self.resample(true, out)?;
        self.finished = true;
        Ok(())
    }
    fn stretch(&mut self, finish: bool) {
        let factor = self.speed / 2.0_f64.powf(self.pitch / 12.0);
        if (factor - 1.0).abs() < 1e-9 && !self.started {
            self.resampled.extend(self.input.drain(..));
            return;
        }
        if finish {
            let last = self.input.back().copied().unwrap_or(self.previous);
            let padding = (WINDOW as f64 + HOP as f64 * factor + SEARCH as f64).ceil() as usize;
            self.input.extend(std::iter::repeat_n(last, padding));
        }
        loop {
            let start = if !self.started {
                if self.input.len() < WINDOW {
                    break;
                }
                0
            } else {
                let expected = self.analysis.round() as usize;
                let low = expected.saturating_sub(SEARCH).max(1);
                let high = expected + SEARCH;
                if high + WINDOW > self.input.len() {
                    break;
                }
                let (mut best, mut score) = (low, f64::NEG_INFINITY);
                for candidate in low..=high {
                    let (mut dot, mut a, mut b) = (0.0f64, 0.0f64, 0.0f64);
                    for i in (0..OVERLAP).step_by(4) {
                        for channel in 0..2 {
                            let x = f64::from(self.overlap[i][channel]);
                            let y = f64::from(self.input[candidate + i][channel]);
                            dot += x * y;
                            a += x * x;
                            b += y * y;
                        }
                    }
                    let correlation = dot / (a * b).sqrt().max(1e-20)
                        - candidate.abs_diff(expected) as f64 * 1e-7;
                    if correlation > score {
                        score = correlation;
                        best = candidate;
                    }
                }
                best
            };
            for i in 0..HOP {
                let mut sample = self.input[start + i];
                if self.started && i < OVERLAP {
                    let t = i as f32 / OVERLAP as f32;
                    sample = [
                        self.overlap[i][0] * (1.0 - t) + sample[0] * t,
                        self.overlap[i][1] * (1.0 - t) + sample[1] * t,
                    ];
                }
                self.resampled.push_back(sample);
            }
            for i in 0..OVERLAP {
                self.overlap[i] = self.input[start + HOP + i];
            }
            self.started = true;
            // Use the expected timeline to avoid cumulative tempo drift on periodic audio.
            self.analysis += HOP as f64 * factor;
            let discard = (self.analysis.floor() as usize)
                .saturating_sub(SEARCH)
                .min(self.input.len());
            self.input.drain(..discard);
            self.analysis -= discard as f64;
        }
        if finish {
            self.input.clear();
        }
    }
    fn expected(&self) -> usize {
        self.expected_frames.round() as usize
    }
    fn resample(&mut self, finish: bool, out: &mut Vec<f32>) -> Result<()> {
        let ratio = self.dst_rate / self.src_rate / 2.0_f64.powf(self.pitch / 12.0);
        if !(0.005..=192.0).contains(&ratio) {
            return Err(PlaybackError::new(
                "AUDIO_DSP",
                "Unsupported audio resampling ratio",
            ));
        }
        if (ratio - 1.0).abs() <= 1e-10 {
            self.sinc = None;
            self.sinc_ratio = 0.0;
            self.sinc_delay = 0;
            while let Some(frame) = self.resampled.pop_front() {
                self.previous = frame;
                self.ready.push_back(frame);
            }
        } else {
            if self.sinc.is_none() || (ratio - self.sinc_ratio).abs() > 1e-10 {
                // Rebuild on pitch/rate changes: rubato ratio updates retain the original
                // low-pass filter, which would alias after a large downward ratio change.
                let filter = SincFixedIn::new(
                    ratio,
                    1.0,
                    SincInterpolationParameters {
                        sinc_len: 256,
                        f_cutoff: 0.95,
                        oversampling_factor: 128,
                        interpolation: SincInterpolationType::Cubic,
                        window: WindowFunction::BlackmanHarris2,
                    },
                    256,
                    2,
                )
                .map_err(dsp_error)?;
                self.sinc_delay = filter.output_delay();
                self.sinc_ratio = ratio;
                self.sinc_output = filter.output_buffer_allocate(true);
                self.sinc = Some(filter);
            }
            while self.resampled.len() >= 256 {
                self.sinc_chunk(false)?;
            }
        }
        let expected = self.expected();
        let remaining_expected = expected.saturating_sub(self.output_frames);
        out.reserve(remaining_expected.min(self.ready.len()) * 2);
        while self.output_frames < expected {
            if self.ready.is_empty() {
                if !finish {
                    break;
                }
                if self.sinc.is_some() {
                    // Zero padding flushes the complete FIR tail; exact duration trimming
                    // removes padding and the initial filter latency from the media clock.
                    self.sinc_chunk(true)?;
                } else {
                    self.ready.push_back([0.0; 2]);
                }
                continue;
            }
            let frame = self.ready.pop_front().unwrap();
            self.gain += (self.volume - self.gain) * self.gain_step;
            for sample in frame {
                out.push((sample * self.gain).clamp(-1.0, 1.0));
            }
            self.output_frames += 1;
        }
        Ok(())
    }
    fn sinc_chunk(&mut self, pad: bool) -> Result<()> {
        self.sinc_input[0].fill(0.0);
        self.sinc_input[1].fill(0.0);
        for index in 0..256 {
            match self.resampled.pop_front() {
                Some(frame) => {
                    self.sinc_input[0][index] = frame[0];
                    self.sinc_input[1][index] = frame[1];
                    self.previous = frame;
                }
                None if pad => break,
                None => {
                    return Err(PlaybackError::new(
                        "AUDIO_DSP",
                        "Incomplete resampling input",
                    ));
                }
            }
        }
        let (_, written) = self
            .sinc
            .as_mut()
            .unwrap()
            .process_into_buffer(&self.sinc_input, &mut self.sinc_output, None)
            .map_err(dsp_error)?;
        let skip = self.sinc_delay.min(written);
        self.sinc_delay -= skip;
        self.ready.extend(
            self.sinc_output[0][..written]
                .iter()
                .zip(&self.sinc_output[1][..written])
                .skip(skip)
                .map(|(l, r)| [*l, *r]),
        );
        Ok(())
    }
}
fn gain_step(rate: f64) -> f32 {
    (1.0 - (-1.0 / (0.010 * rate)).exp()) as f32
}
fn finite(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}
fn dsp_error(error: impl std::fmt::Display) -> PlaybackError {
    PlaybackError::new("AUDIO_DSP", error.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    struct CountingAllocator;
    thread_local! {
        static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
    }
    // Count only this test thread so concurrently running decoder tests do not
    // contaminate the steady-state DSP allocation measurement.
    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let _ = ALLOCATIONS.try_with(|count| {
                if let Some(value) = count.get() {
                    count.set(Some(value + 1));
                }
            });
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            let _ = ALLOCATIONS.try_with(|count| {
                if let Some(value) = count.get() {
                    count.set(Some(value + 1));
                }
            });
            unsafe { System.realloc(ptr, layout, size) }
        }
    }
    #[test]
    fn steady_state_downmix_and_resampling_do_not_allocate() {
        let mut dsp = StereoDsp::new(44_100, 48_000);
        let input = [0.1; 512];
        let mut stereo = Vec::new();
        let mut output = Vec::new();
        for _ in 0..128 {
            downmix_with_mask(&input, 2, Some(3), &mut stereo);
            dsp.process(&stereo, &mut output).unwrap();
        }
        ALLOCATIONS.with(|count| count.set(Some(0)));
        let started = std::time::Instant::now();
        for _ in 0..4096 {
            downmix_with_mask(&input, 2, Some(3), &mut stereo);
            dsp.process(&stereo, &mut output).unwrap();
        }
        let allocations = ALLOCATIONS.with(|count| count.replace(None).unwrap());
        eprintln!(
            "4096 x 256-frame blocks: {allocations} allocations, {:?}",
            started.elapsed()
        );
        assert_eq!(allocations, 0);
    }
    #[test]
    fn reused_resampler_buffers_survive_rate_pitch_changes_and_tail_flush() {
        let mut dsp = StereoDsp::new(44_100, 48_000);
        let mut output = Vec::new();
        for (src, dst, pitch) in [
            (44_100, 48_000, 0.0),
            (192_000, 48_000, 12.0),
            (48_000, 48_000, 0.0),
            (48_000, 96_000, -12.0),
        ] {
            dsp.set_rates(src, dst);
            dsp.set_pitch_semitones(pitch);
            assert_eq!(dsp.gain_step, gain_step(f64::from(dst)));
            for _ in 0..32 {
                dsp.process(&[0.1; 512], &mut output).unwrap();
                assert!(output.iter().all(|v| v.is_finite()));
            }
        }
        dsp.finish(&mut output).unwrap();
        assert_eq!(dsp.output_frames, dsp.expected());
        dsp.reset();
        dsp.process(&[0.1; 18], &mut output).unwrap();
        dsp.finish(&mut output).unwrap();
        assert_eq!(dsp.output_frames, dsp.expected());
    }
    fn render(input: &[f32], chunks: usize, speed: f64, pitch: f64) -> Vec<f32> {
        let mut dsp = StereoDsp::new(44_100, 48_000);
        dsp.set_speed(speed);
        dsp.set_pitch_semitones(pitch);
        let mut all = Vec::new();
        let mut out = Vec::new();
        for chunk in input.chunks(chunks * 2) {
            dsp.process(chunk, &mut out).unwrap();
            all.extend_from_slice(&out);
        }
        dsp.finish(&mut out).unwrap();
        all.extend_from_slice(&out);
        dsp.finish(&mut out).unwrap();
        assert!(out.is_empty());
        all
    }
    #[test]
    fn resampling_is_chunk_invariant_and_preserves_short_tails() {
        let input: Vec<_> = (0..4410)
            .flat_map(|i| {
                let v = (i as f32 * 0.05).sin() * 0.5;
                [v, v]
            })
            .collect();
        let single = render(&input, input.len(), 1.0, 0.0);
        let chunks = render(&input, 17, 1.0, 0.0);
        assert_eq!(single.len(), 9600);
        assert_eq!(single.len(), chunks.len());
        assert!(single.iter().zip(chunks).all(|(a, b)| (a - b).abs() < 1e-5));
        assert_eq!(render(&[0.2, 0.2], 1, 1.0, 0.0).len(), 2);
    }
    #[test]
    fn speed_and_pitch_have_independent_durations() {
        let input: Vec<_> = (0..44100)
            .flat_map(|i| {
                let v = (i as f32 * std::f32::consts::TAU * 440.0 / 44100.0).sin() * 0.4;
                [v, v]
            })
            .collect();
        for speed in [0.25, 0.5, 1.0, 2.0, 4.0] {
            for pitch in [-12.0, 0.0, 12.0] {
                let output = render(&input, 257, speed, pitch);
                assert_eq!(
                    output.len(),
                    (48000.0f64 / speed).round() as usize * 2,
                    "speed {speed}, pitch {pitch}"
                );
                assert!(output.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            }
        }
        for (speed, pitch, frequency) in [(2.0, 12.0, 880.0), (2.0, 0.0, 440.0), (1.0, 12.0, 880.0)]
        {
            let output = render(&input, 257, speed, pitch);
            let mono: Vec<_> = output.as_chunks::<2>().0.iter().map(|s| s[0]).collect();
            // Measure the steady signal; FIR start/end ringing near silence is not
            // an audible extra cycle and must not distort the frequency estimate.
            let steady = &mono[mono.len() / 10..mono.len() * 9 / 10];
            let crossings = steady
                .windows(2)
                .filter(|p| p[0] <= 0.0 && p[1] > 0.0)
                .count();
            let measured = crossings as f64 * 48_000.0 / steady.len() as f64;
            assert!(
                (measured - frequency).abs() < frequency * 0.02,
                "speed {speed}, pitch {pitch}: expected {frequency} Hz, got {measured}"
            );
        }
    }
    #[test]
    fn height_and_surround_channels_are_not_lost() {
        for channels in [5, 6, 7, 8, 10, 12] {
            for ch in 0..channels {
                let mut frame = vec![0.0; channels];
                frame[ch] = 0.1;
                let mut out = Vec::new();
                downmix_to_stereo(&frame, channels, &mut out);
                assert!(out.iter().any(|s| *s > 0.0), "channel {ch}/{channels} lost");
            }
        }
    }
    #[test]
    fn masks_distinguish_left_center_and_height_layouts() {
        let mut out = Vec::new();
        downmix_with_mask(&[0.0, 1.0], 2, Some(0b101), &mut out);
        assert_eq!(out, vec![std::f32::consts::FRAC_1_SQRT_2; 2]);
        downmix_with_mask(&[1.0, 0.0], 2, Some((1 << 12) | (1 << 14)), &mut out);
        assert_eq!(out, vec![0.5, 0.0]);
    }
    #[test]
    fn sinc_downsampling_rejects_out_of_band_aliases() {
        let mut dsp = StereoDsp::new(192_000, 48_000);
        let input: Vec<_> = (0..19_200)
            .flat_map(|i| {
                let value = (i as f32 * std::f32::consts::TAU * 70_000.0 / 192_000.0).sin() * 0.5;
                [value, value]
            })
            .collect();
        let mut output = Vec::new();
        let mut all = Vec::new();
        for chunk in input.chunks(1024) {
            dsp.process(chunk, &mut output).unwrap();
            all.extend_from_slice(&output);
        }
        dsp.finish(&mut output).unwrap();
        all.extend_from_slice(&output);
        assert_eq!(all.len(), 9_600);
        let rms = (all[512..all.len() - 512]
            .iter()
            .map(|s| f64::from(*s).powi(2))
            .sum::<f64>()
            / (all.len() - 1024) as f64)
            .sqrt();
        assert!(
            rms < 0.001,
            "out-of-band tone aliased into output: rms {rms}"
        );
    }
    #[test]
    fn live_speed_change_preserves_previous_output_duration() {
        let mut dsp = StereoDsp::new(48_000, 48_000);
        let mut output = Vec::new();
        let mut frames = 0;
        for speed in [1.0, 2.0, 0.5] {
            dsp.set_speed(speed);
            for _ in 0..48 {
                dsp.process(&vec![0.1; 2000], &mut output).unwrap();
                frames += output.len() / 2;
            }
        }
        dsp.finish(&mut output).unwrap();
        frames += output.len() / 2;
        assert_eq!(frames, 48_000 + 24_000 + 96_000);
    }
    #[test]
    fn unity_ratio_bypasses_sinc_resampler_without_dropping_samples() {
        let mut dsp = StereoDsp::new(48_000, 48_000);
        let input: Vec<f32> = (0..1024)
            .flat_map(|i| [i as f32 * 1e-4, -(i as f32 * 1e-4)])
            .collect();
        let mut out = Vec::new();
        dsp.process(&input, &mut out).unwrap();
        assert_eq!(out.len(), input.len());
        assert!(dsp.sinc.is_none());
        dsp.finish(&mut out).unwrap();
        assert!(out.is_empty());
    }
}
