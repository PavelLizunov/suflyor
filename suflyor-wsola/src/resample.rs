//! Linear mono resampling shared by both CPAL playback workers.

use std::collections::VecDeque;

/// Integer phase avoids cumulative rounding across arbitrary input blocks.
/// Interpolation waits for the right neighbour, including at block boundaries.
pub struct ContinuousResampler {
    step: u64,
    period: u64,
    phase: u64,
    previous: Option<f32>,
}

impl ContinuousResampler {
    #[must_use]
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            step: u64::from(src_rate),
            period: u64::from(dst_rate),
            phase: 0,
            previous: None,
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut VecDeque<f32>) {
        if self.step == self.period || self.step == 0 || self.period == 0 {
            output.extend(input.iter().copied());
            return;
        }
        for &next in input {
            if let Some(prev) = self.previous.replace(next) {
                while self.phase < self.period {
                    let fraction = self.phase as f32 / self.period as f32;
                    output.push_back(prev + fraction * (next - prev));
                    self.phase += self.step;
                }
                self.phase -= self.period;
            }
        }
    }

    /// Hold the final edge only when no more input will arrive.
    pub fn finish(&mut self, output: &mut VecDeque<f32>) {
        if let Some(last) = self.previous {
            self.process(&[last], output);
            self.previous = None;
            self.phase = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(input: &[f32], block: usize, src: u32, dst: u32) -> Vec<f32> {
        let mut resampler = ContinuousResampler::new(src, dst);
        let mut output = VecDeque::new();
        for chunk in input.chunks(block) {
            resampler.process(chunk, &mut output);
        }
        resampler.finish(&mut output);
        resampler.finish(&mut output);
        output.into()
    }

    #[test]
    fn interpolation_crosses_block_boundaries_and_flushes_once() {
        assert_eq!(render(&[0.0, 1.0], 1, 1, 2), [0.0, 0.5, 1.0, 1.0]);
        let signal: Vec<f32> = (0..4099).map(|i| (i as f32 * 0.07).sin()).collect();
        for (src, dst) in [
            (44100, 48000),
            (48000, 16000),
            (16000, 16000),
            (44100, 384000),
        ] {
            let whole = render(&signal, signal.len(), src, dst);
            assert_eq!(
                whole.len(),
                (signal.len() * dst as usize).div_ceil(src as usize)
            );
            for block in [1, 37, 2048] {
                assert_eq!(render(&signal, block, src, dst), whole);
            }
        }
    }
}
