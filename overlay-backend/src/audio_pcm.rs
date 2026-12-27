//! Common PCM representation and pure conversions for capture backends.

use serde::Serialize;
#[cfg(any(windows, target_os = "macos", test))]
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Target format for downstream STT.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum AudioSource {
    /// What the other party says, captured from system audio.
    System,
    /// What you say — captured from microphone endpoint.
    Mic,
}

/// An utterance in the rolling transcript.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TranscriptLine {
    pub source: AudioSource,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub source: AudioSource,
    /// 16 kHz mono i16 PCM samples.
    pub pcm_i16: Vec<i16>,
    pub timestamp_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct DeviceList {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
}

#[cfg(any(not(target_os = "linux"), test))]
/// RMS energy of 16-bit PCM samples in dBFS (0 = full-scale, −∞ = silence).
/// Shared by the mic chip + the diagnostics mic/system-audio level checks. A
/// silent room is < −55 dBFS; real speech is > −40 dBFS (threshold −45 dBFS).
#[must_use]
pub fn rms_dbfs(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return f64::NEG_INFINITY;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|s| {
            let v = f64::from(*s) / 32768.0;
            v * v
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt();
    if rms <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * rms.log10()
    }
}

/// Convert mono f32 samples from the device rate to 16 kHz PCM.
/// Interpolate below the target rate and average input intervals above it.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn resample_and_quantise(input: &[f32], ratio: f64) -> Vec<i16> {
    if input.is_empty() || !ratio.is_finite() || ratio < 1.0 / f64::from(TARGET_SAMPLE_RATE) {
        return Vec::new();
    }
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);

    if ratio < 1.0 {
        for i in 0..out_len {
            let position = i as f64 * ratio;
            let index = (position as usize).min(input.len() - 1);
            let left = input[index];
            let right = input.get(index + 1).copied().unwrap_or(left);
            let sample = left + (right - left) * position.fract() as f32;
            out.push((sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
        }
        return out;
    }

    if (ratio - 3.0).abs() < 1e-6 {
        const INV_3: f32 = 1.0 / 3.0;
        let full_chunks = input.len() / 3;
        for i in 0..full_chunks {
            let idx = i * 3;
            let sum = input[idx] + input[idx + 1] + input[idx + 2];
            let mean = sum * INV_3;
            let clamped = mean.clamp(-1.0, 1.0);
            out.push((clamped * i16::MAX as f32) as i16);
        }
        return out;
    }

    for i in 0..out_len {
        let start = (i as f64 * ratio).floor() as usize;
        let end = (((i + 1) as f64 * ratio).floor() as usize).min(input.len());
        if start >= end {
            continue;
        }
        let mean: f32 = input[start..end].iter().copied().sum::<f32>() / (end - start) as f32;
        let clamped = mean.clamp(-1.0, 1.0);
        out.push((clamped * i16::MAX as f32) as i16);
    }
    out
}

/// Timed recordings count from the first successful device start.
/// A push-to-talk release also applies while the device is still starting.
#[cfg(any(windows, target_os = "macos", test))]
#[derive(Clone, Copy)]
pub(crate) enum CaptureLimit<'a> {
    Manual(&'a AtomicBool),
    Timed(Duration),
}

#[cfg(any(windows, target_os = "macos", test))]
impl CaptureLimit<'_> {
    pub(crate) fn next_poll(self, elapsed: Duration, interval: Duration) -> Option<Duration> {
        match self {
            Self::Manual(stop) => (!stop.load(Ordering::Acquire)).then_some(interval),
            Self::Timed(duration) if elapsed < duration => Some(interval.min(duration - elapsed)),
            Self::Timed(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn shared_source_names_match_existing_transcript_json() {
        for (source, label) in [(AudioSource::Mic, "mic"), (AudioSource::System, "system")] {
            let line = TranscriptLine {
                source,
                text: "test".into(),
                timestamp_ms: 123,
            };
            assert_eq!(
                serde_json::to_value(line).unwrap(),
                serde_json::json!({
                    "source": label, "text": "test", "timestamp_ms": 123
                })
            );
        }
    }

    #[test]
    fn timed_capture_starts_at_device_open_and_manual_capture_can_be_precancelled() {
        let poll = Duration::from_millis(20);
        let timed = CaptureLimit::Timed(Duration::from_millis(100));
        assert_eq!(timed.next_poll(Duration::ZERO, poll), Some(poll));
        assert_eq!(
            timed.next_poll(Duration::from_millis(95), poll),
            Some(Duration::from_millis(5))
        );
        assert_eq!(timed.next_poll(Duration::from_millis(100), poll), None);
        let stop = AtomicBool::new(true);
        assert_eq!(
            CaptureLimit::Manual(&stop).next_poll(Duration::ZERO, poll),
            None
        );
    }

    #[test]
    fn rms_dbfs_silence_and_full_scale() {
        // Empty / all-zero → -inf (silence).
        assert_eq!(rms_dbfs(&[]), f64::NEG_INFINITY);
        assert_eq!(rms_dbfs(&[0, 0, 0, 0]), f64::NEG_INFINITY);
        // Full-scale square wave → ~0 dBFS.
        let full = [i16::MAX, i16::MIN, i16::MAX, i16::MIN];
        let d = rms_dbfs(&full);
        assert!(d > -0.5 && d <= 0.0, "full-scale ~0 dBFS, got {d}");
        // A tiny signal sits well below the -45 dBFS speech threshold.
        assert!(
            rms_dbfs(&[10, -10, 10, -10]) < -45.0,
            "tiny signal must read as quiet"
        );
    }

    #[test]
    fn decimator_48k_to_16k_is_3_to_1() {
        let input: Vec<f32> = (0..48).map(|i| (i as f32) / 100.0).collect();
        let out = resample_and_quantise(&input, 3.0);
        // 48 / 3 = 16 samples out
        assert_eq!(out.len(), 16);
    }

    #[test]
    fn decimator_handles_empty() {
        assert!(resample_and_quantise(&[], 3.0).is_empty());
        for ratio in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MIN_POSITIVE] {
            assert!(resample_and_quantise(&[0.5; 16], ratio).is_empty());
        }
    }

    /// INTEGRATION: a 1 kHz sine wave at 48 kHz, decimated 3:1, must still
    /// have its peak in autocorrelation at ~16 samples (= 1 kHz at 16 kHz).
    /// This proves frequency content is preserved — not just length.
    #[test]
    fn decimator_preserves_1khz_sine_frequency() {
        let sample_rate = 48_000.0;
        let target_rate = 16_000.0;
        let freq = 1000.0;
        let n_samples = 9600; // 200 ms
        let input: Vec<f32> = (0..n_samples)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate).sin())
            .collect();

        let out = resample_and_quantise(&input, (sample_rate / target_rate) as f64);
        assert_eq!(out.len(), 3200, "200 ms at 16 kHz = 3200 samples");

        // Autocorrelation: find lag at peak (excluding lag=0). For 1 kHz at
        // 16 kHz, period = 16 samples → peak should be at lag 16 (±1).
        let signal: Vec<f32> = out.iter().map(|&s| s as f32 / i16::MAX as f32).collect();
        let mut best_lag = 0usize;
        let mut best_corr = f32::MIN;
        for lag in 8..=32 {
            let mut corr = 0.0;
            for i in 0..(signal.len() - lag) {
                corr += signal[i] * signal[i + lag];
            }
            if corr > best_corr {
                best_corr = corr;
                best_lag = lag;
            }
        }
        assert!(
            (16i32 - best_lag as i32).abs() <= 1,
            "expected period ≈16 samples (1 kHz at 16 kHz), got lag={best_lag}"
        );
    }

    #[test]
    fn decimator_ratio_one_is_identity_quantisation() {
        // ratio=1.0 means no resampling — output length == input length,
        // and each sample is just quantised to i16.
        let input = vec![0.0_f32, 0.5, -0.5, 1.0, -1.0];
        let out = resample_and_quantise(&input, 1.0);
        assert_eq!(out.len(), input.len());
        // Check sign + approximate magnitude on bounds.
        assert_eq!(out[0], 0);
        assert!(
            (out[3] - i16::MAX).abs() <= 1,
            "max should round to i16::MAX"
        );
    }

    #[test]
    fn decimator_oversaturation_clamped() {
        // f32 input > 1.0 should be clamped, not wrap around to negative.
        let input = vec![2.0_f32, -2.0, 5.5];
        let out = resample_and_quantise(&input, 1.0);
        assert_eq!(out[0], i16::MAX);
        assert_eq!(out[1], i16::MIN + 1, "−1.0 clamp * i16::MAX = i16::MIN+1");
        assert_eq!(out[2], i16::MAX);
    }

    #[test]
    fn decimator_preserves_average_amplitude() {
        let half = (0.5 * i16::MAX as f32) as i16;
        assert_eq!(
            resample_and_quantise(&[0.0, 0.5, 1.0, 0.5, 0.5, 0.5], 3.0),
            [half, half]
        );
    }

    #[test]
    fn lower_native_rates_keep_the_capture_duration() {
        for rate in [8_000_u32, 11_025, 12_000, 16_000, 32_000, 44_100, 48_000] {
            let input = vec![0.5; rate as usize / 5];
            let ratio = f64::from(rate) / f64::from(TARGET_SAMPLE_RATE);
            let out = resample_and_quantise(&input, ratio);
            assert_eq!(out.len(), 3200, "200 ms at {rate} Hz");
            assert!(out.iter().all(|&sample| sample == 16_383));
        }
        assert_eq!(
            resample_and_quantise(&[0.0, 1.0, -1.0], 0.5),
            [0, 16_383, 32_767, 0, -32_767, -32_767]
        );
    }
}
