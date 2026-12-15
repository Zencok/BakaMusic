//! Application policy for 16-channel PCM: fold to canonical 7.1.4, then
//! apply one finite-memory gain envelope to every output channel.
use std::collections::VecDeque;

pub(super) const MASK: u32 = 0x2d63f;
pub(super) const SPEAKERS: [&str; 12] = [
    "FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR", "TFL", "TFR", "TBL", "TBR",
];
pub(super) type Frame = [f64; 12];
const CEILING: f64 = 0.999; // PCM24 headroom, about -0.009 dBFS.

pub(super) fn fold(input: [f32; 16]) -> Frame {
    let x = input.map(|v| if v.is_finite() { f64::from(v) } else { 0.0 });
    [
        x[0] + 0.875880063 * x[8],
        x[1] + 0.875880063 * x[9],
        x[2],
        x[3],
        x[4] + 0.482418120 * x[8],
        x[5] + 0.482418120 * x[9],
        x[6],
        x[7],
        x[10] + 0.707106769 * x[12],
        x[11] + 0.707106769 * x[13],
        x[14] + 0.707106769 * x[12],
        x[15] + 0.707106769 * x[13],
    ]
}

// Monotonic minima keep work amortized O(1) per frame, not O(sample rate).
fn insert(queue: &mut VecDeque<(u64, f64)>, index: u64, value: f64) {
    while queue.back().is_some_and(|(_, v)| *v >= value) {
        queue.pop_back();
    }
    queue.push_back((index, value));
}

pub(super) struct Renderer {
    attack: u64,
    release: u64,
    next: u64,
    frames: VecDeque<(u64, Frame, f64)>,
    past: VecDeque<(u64, f64)>,
    future: VecDeque<(u64, f64)>,
}

impl Renderer {
    pub(super) fn new(rate: u32, first: u64) -> Self {
        Self {
            attack: (u64::from(rate) * 5 / 1000).max(1),
            release: (u64::from(rate) / 10).max(1),
            next: first,
            frames: VecDeque::new(),
            past: VecDeque::new(),
            future: VecDeque::new(),
        }
    }

    pub(super) fn push(&mut self, input: [f32; 16]) -> Option<(u64, Frame)> {
        let frame = fold(input);
        let peak = frame.iter().fold(0.0f64, |p, v| p.max(v.abs()));
        let target = if peak > CEILING { CEILING / peak } else { 1.0 };
        let index = self.next;
        self.next += 1;
        insert(
            &mut self.future,
            index,
            target + index as f64 / self.attack as f64,
        );
        self.frames.push_back((index, frame, target));
        if self.frames.len() as u64 > self.attack {
            self.drain()
        } else {
            None
        }
    }

    /// Also called at EOS. Returns every buffered frame without adding silence
    /// or shifting timestamps; lookahead changes delivery latency only.
    pub(super) fn drain(&mut self) -> Option<(u64, Frame)> {
        let (index, mut frame, target) = self.frames.pop_front()?;
        while self
            .past
            .front()
            .is_some_and(|(k, _)| *k < index.saturating_sub(self.release))
        {
            self.past.pop_front();
        }
        while self.future.front().is_some_and(|(k, _)| *k < index) {
            self.future.pop_front();
        }
        insert(
            &mut self.past,
            index,
            target - index as f64 / self.release as f64,
        );
        // Minimum of linear 5 ms attack and 100 ms release ramps around each
        // required gain. The current target is an exact cap despite rounding.
        let gain = target.min(
            (self.past.front().unwrap().1 + index as f64 / self.release as f64)
                .min(self.future.front().unwrap().1 - index as f64 / self.attack as f64)
                .clamp(0.0, 1.0),
        );
        for v in &mut frame {
            *v *= gain;
        }
        Some((index, frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_input_impulse_matches_the_independently_measured_matrix() {
        let expected: [&[(usize, f64)]; 16] = [
            &[(0, 1.0)],
            &[(1, 1.0)],
            &[(2, 1.0)],
            &[(3, 1.0)],
            &[(4, 1.0)],
            &[(5, 1.0)],
            &[(6, 1.0)],
            &[(7, 1.0)],
            &[(0, 0.875880063), (4, 0.482418120)],
            &[(1, 0.875880063), (5, 0.482418120)],
            &[(8, 1.0)],
            &[(9, 1.0)],
            &[(8, 0.707106769), (10, 0.707106769)],
            &[(9, 0.707106769), (11, 0.707106769)],
            &[(10, 1.0)],
            &[(11, 1.0)],
        ];
        for (channel, routes) in expected.iter().enumerate() {
            let mut input = [0.0; 16];
            input[channel] = 0.125;
            let mut reference = [0.0; 12];
            for (out, coefficient) in *routes {
                reference[*out] = coefficient * 0.125;
            }
            assert_eq!(fold(input), reference);
        }
        assert_eq!(MASK.count_ones(), 12);
    }

    fn render(input: &[[f32; 16]], first: usize) -> Vec<Frame> {
        let mut renderer = Renderer::new(1000, first as u64);
        let mut result = Vec::new();
        for frame in &input[first..] {
            if let Some((_, output)) = renderer.push(*frame) {
                result.push(output);
            }
            assert!(renderer.frames.len() <= 5);
            assert!(renderer.past.len() <= 101);
            assert!(renderer.future.len() <= 6);
        }
        while let Some((_, output)) = renderer.drain() {
            result.push(output);
        }
        result
    }

    #[test]
    fn linked_gain_preserves_lfe_height_polarity_and_drains_the_last_peak() {
        let mut input = vec![[0.125; 16]; 450];
        input[200] = [1.0; 16];
        input[449] = [-1.0; 16];
        let output = render(&input, 0);
        assert_eq!(output.len(), input.len());
        assert_eq!(output[0], fold(input[0]));
        assert_eq!(output[310], fold(input[310]));
        for (i, frame) in output.iter().enumerate() {
            let mixed = fold(input[i]);
            let gain = frame[0] / mixed[0];
            for ch in 0..12 {
                assert!(frame[ch].abs() <= CEILING + 1e-12);
                assert!((frame[ch] - mixed[ch] * gain).abs() < 1e-12);
            }
        }
        let gains: Vec<_> = output
            .iter()
            .enumerate()
            .map(|(i, f)| f[0] / fold(input[i])[0])
            .collect();
        assert!(gains[198] < 1.0); // anticipates peak, without shifting audio.
        for pair in gains.windows(2) {
            assert!((pair[1] - pair[0]).abs() <= 0.2 + 1e-12);
        }
        // Finite history: restoring >100 ms before a range gives identical PCM.
        let seeked = render(&input, 180);
        assert_eq!(&seeked[120..], &output[300..]);
    }

    #[test]
    fn cancellation_and_nonfinite_samples_do_not_spill_into_other_speakers() {
        let mut input = [0.0; 16];
        input[0] = -(0.875880063f64 * 0.5) as f32;
        input[8] = 0.5;
        input[3] = -0.25;
        input[12] = 0.125;
        input[1] = f32::NAN;
        input[9] = f32::INFINITY;
        let output = render(&[input], 0)[0];
        assert!(output[0].abs() < 1e-7);
        assert_eq!(output[1], 0.0);
        assert_eq!(output[3], -0.25);
        assert_eq!(output[8], output[10]);
        assert_eq!(output[9], 0.0);
        assert!(output.iter().all(|v| v.is_finite()));
    }
}
