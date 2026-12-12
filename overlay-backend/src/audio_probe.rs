use crate::audio::{rms_dbfs, TARGET_SAMPLE_RATE};

/// Result of checking for the ordered A-B-A cue in system loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputProbe {
    /// The distinctive pattern was found in the loopback recording.
    Confirmed,
    /// The loopback recorded audio, but not this pattern.
    NotDetected,
    /// Nothing reached the loopback recording.
    NoAudio,
}

pub(crate) const PROBE_RATE: u32 = 44_100;
const PROBE_TONE_A_HZ: f32 = 880.0;
const PROBE_TONE_B_HZ: f32 = 1_320.0;
const PROBE_TONE_MS: u32 = 180;
const PROBE_GAP_MS: u32 = 120;
const PROBE_REPEAT_GAP_MS: u32 = 400;
const PROBE_AMPLITUDE: f32 = 0.18;
/// Analysis: 64 ms windows every 16 ms at the 16 kHz capture rate.
const PROBE_WINDOW: usize = 1_024;
const PROBE_HOP: usize = 256;
/// A tone must fill at least 48 ms of windows to count as a run.
const PROBE_MIN_RUN: usize = 3;
/// 480 ms allowed between tone runs (the pattern's own gap is 120 ms). Kept
/// below the 700 ms between the last tone of one repetition and a tone of the
/// next, so a reversed or shifted pattern cannot satisfy the sequence.
const PROBE_MAX_GAP: usize = 30;
/// The whole A-B-A sequence must fit in 1.4 s.
const PROBE_MAX_SPAN: usize = 90;

fn probe_frames(ms: u32) -> usize {
    (PROBE_RATE as usize * ms as usize) / 1000
}

fn push_probe_silence(clip: &mut Vec<i16>, ms: u32) {
    let len = clip.len();
    clip.resize(len + probe_frames(ms) * 2, 0);
}

fn push_probe_tone(clip: &mut Vec<i16>, frequency: f32) {
    let frames = probe_frames(PROBE_TONE_MS);
    let fade = (PROBE_RATE as usize / 100).max(1); // 10 ms click-free edges
    for index in 0..frames {
        let edge = index.min(frames.saturating_sub(1).saturating_sub(index));
        let envelope = (edge as f32 / fade as f32).min(1.0);
        let value = (2.0 * std::f32::consts::PI * frequency * index as f32 / PROBE_RATE as f32)
            .sin()
            * PROBE_AMPLITUDE
            * envelope;
        let sample = (value * f32::from(i16::MAX)) as i16;
        clip.push(sample);
        clip.push(sample);
    }
}

/// The A-B-A cue as interleaved stereo i16 at [`PROBE_RATE`].
pub(crate) fn probe_clip(repetitions: usize) -> Vec<i16> {
    let mut clip = Vec::with_capacity(PROBE_RATE as usize * 3);
    for _ in 0..repetitions {
        push_probe_tone(&mut clip, PROBE_TONE_A_HZ);
        push_probe_silence(&mut clip, PROBE_GAP_MS);
        push_probe_tone(&mut clip, PROBE_TONE_B_HZ);
        push_probe_silence(&mut clip, PROBE_GAP_MS);
        push_probe_tone(&mut clip, PROBE_TONE_A_HZ);
        push_probe_silence(&mut clip, PROBE_REPEAT_GAP_MS);
    }
    clip
}

pub(crate) fn classify_output_probe(pcm: &[i16]) -> OutputProbe {
    if pcm.is_empty() || rms_dbfs(pcm) <= -60.0 {
        OutputProbe::NoAudio
    } else if probe_present(pcm) {
        OutputProbe::Confirmed
    } else {
        OutputProbe::NotDetected
    }
}

/// Goertzel power of one frequency in 16 kHz mono i16 samples.
fn goertzel_power(samples: &[i16], frequency: f32) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * f64::from(frequency) / f64::from(TARGET_SAMPLE_RATE);
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0_f64, 0.0_f64);
    for &sample in samples {
        let value = f64::from(sample) / 32768.0;
        let s0 = value + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    s1 * s1 + s2 * s2 - coeff * s1 * s2
}

/// Classify one analysis window: 1 = probe tone A dominates, 2 = tone B
/// dominates, 0 = silence or anything else. The dominant tone must also hold
/// most of the window's energy, which rejects broadband room audio.
fn probe_window_class(samples: &[i16]) -> u8 {
    let energy: f64 = samples
        .iter()
        .map(|&sample| {
            let value = f64::from(sample) / 32768.0;
            value * value
        })
        .sum();
    if samples.is_empty() || energy <= 0.0 {
        return 0;
    }
    let tone_a = goertzel_power(samples, PROBE_TONE_A_HZ).max(0.0);
    let tone_b = goertzel_power(samples, PROBE_TONE_B_HZ).max(0.0);
    let count = samples.len() as f64;
    let share_a = 2.0 * tone_a / (count * energy);
    let share_b = 2.0 * tone_b / (count * energy);
    // 0.30 leaves room for off-bin scalloping; broadband audio spreads its
    // energy far below this even when one frequency happens to dominate.
    if share_a > 0.30 && share_a > share_b * 3.0 {
        1
    } else if share_b > 0.30 && share_b > share_a * 3.0 {
        2
    } else {
        0
    }
}

/// True when the ordered A-B-A probe pattern is present in a 16 kHz mono
/// recording. Runs shorter than 48 ms are ignored so a single stray tone does
/// not count.
fn probe_present(samples: &[i16]) -> bool {
    if samples.len() < PROBE_WINDOW {
        return false;
    }
    let mut classes = Vec::new();
    let mut offset = 0_usize;
    while offset + PROBE_WINDOW <= samples.len() {
        classes.push(probe_window_class(&samples[offset..offset + PROBE_WINDOW]));
        offset += PROBE_HOP;
    }
    let mut runs = Vec::new();
    let mut start = 0_usize;
    for index in 1..=classes.len() {
        let current = if index == classes.len() {
            u8::MAX
        } else {
            classes[index]
        };
        if current != classes[start] {
            runs.push((classes[start], start, index));
            start = index;
        }
    }
    let runs: Vec<(u8, usize, usize)> = runs
        .into_iter()
        .filter(|(class, start, end)| *class != 0 && *end - *start >= PROBE_MIN_RUN)
        .collect();
    for (first, run_a1) in runs.iter().enumerate() {
        if run_a1.0 != 1 {
            continue;
        }
        for run_b in runs.iter().skip(first + 1) {
            if run_b.0 != 2 || run_b.1.saturating_sub(run_a1.2) > PROBE_MAX_GAP {
                continue;
            }
            for run_a2 in runs.iter().filter(|run| run.1 >= run_b.2) {
                if run_a2.0 == 1
                    && run_a2.1.saturating_sub(run_b.2) <= PROBE_MAX_GAP
                    && run_a2.2.saturating_sub(run_a1.1) <= PROBE_MAX_SPAN
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a 16 kHz mono tone/silence sequence for the probe detector tests.
    fn synth_probe_sequence(segments: &[(f32, u32)]) -> Vec<i16> {
        let rate = TARGET_SAMPLE_RATE as usize;
        let mut out = Vec::new();
        for &(frequency, ms) in segments {
            let frames = rate * ms as usize / 1000;
            for index in 0..frames {
                let value = if frequency <= 0.0 {
                    0.0
                } else {
                    (2.0 * std::f32::consts::PI * frequency * index as f32 / rate as f32).sin()
                        * 0.2
                };
                out.push((value * f32::from(i16::MAX)) as i16);
            }
        }
        out
    }

    #[test]
    fn output_probe_classifies_the_single_generated_cue_and_rejects_a_cut_cue() {
        let clip = probe_clip(1);
        let capture_frames = clip.len() / 2 * TARGET_SAMPLE_RATE as usize / PROBE_RATE as usize;
        let recorded: Vec<i16> = (0..capture_frames)
            .map(|frame| clip[frame * PROBE_RATE as usize / TARGET_SAMPLE_RATE as usize * 2])
            .collect();
        assert_eq!(classify_output_probe(&recorded), OutputProbe::Confirmed);

        let cut_ms = 2 * PROBE_TONE_MS + 2 * PROBE_GAP_MS + 12;
        let cut = cut_ms as usize * TARGET_SAMPLE_RATE as usize / 1000;
        assert_eq!(
            classify_output_probe(&recorded[..cut]),
            OutputProbe::NotDetected
        );
    }

    #[test]
    fn output_probe_hears_its_own_ordered_tone_pattern() {
        let pattern = [
            (PROBE_TONE_A_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_B_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_A_HZ, PROBE_TONE_MS),
            (0.0, PROBE_REPEAT_GAP_MS),
        ];
        let mut captured = synth_probe_sequence(&pattern);
        captured.extend(synth_probe_sequence(&pattern));
        assert!(probe_present(&captured));
    }

    #[test]
    fn output_probe_rejects_room_audio_and_the_reverse_order() {
        let reversed = [
            (PROBE_TONE_B_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_A_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_B_HZ, PROBE_TONE_MS),
            (0.0, PROBE_REPEAT_GAP_MS),
        ];
        let mut order = synth_probe_sequence(&reversed);
        order.extend(synth_probe_sequence(&reversed));
        assert_eq!(classify_output_probe(&order), OutputProbe::NotDetected);

        let room = synth_probe_sequence(&[(320.0, 900), (640.0, 700), (1_800.0, 900)]);
        assert_eq!(classify_output_probe(&room), OutputProbe::NotDetected);
    }

    #[test]
    fn output_probe_distinguishes_silence_from_other_audio() {
        assert_eq!(
            classify_output_probe(&vec![0_i16; TARGET_SAMPLE_RATE as usize]),
            OutputProbe::NoAudio
        );
        assert_eq!(classify_output_probe(&[]), OutputProbe::NoAudio);
    }
}
