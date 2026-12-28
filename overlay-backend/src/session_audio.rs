//! Load + downmix a session's saved recordings for in-app playback (ТЗ2b).
//!
//! Mix separate Opus or legacy WAV tracks on the same 16 kHz timeline.
//! Timestamp padding preserves idle gaps. Devices can start at slightly
//! different times, and older recordings may already have shortened gaps.

use crate::audio::AudioSource;
use crate::recorder::TtsMaskSpan;
use crate::recording_storage::plain_metadata;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// A crash before the first flush leaves a zero-length file. Dropping an
/// unfinished writer can also leave just its two single-packet Ogg headers
/// (28 bytes of framing per page, 19-byte OpusHead and 23-byte OpusTags).
/// Do not shadow an older playable WAV with an empty replacement.
fn has_payload(path: &Path) -> bool {
    let header_bytes = if path.extension().is_some_and(|ext| ext == "opus") {
        2 * 28 + 19 + 23
    } else {
        44
    };
    plain_metadata(path, false).is_ok_and(|meta| meta.len() > header_bytes)
}

/// Resolve one saved channel, preferring its Ogg Opus file when present and
/// otherwise retaining the legacy per-track WAV independently.
pub(crate) fn track_path(session_dir: &Path, stem: &str) -> Option<PathBuf> {
    let opus = session_dir.join(format!("{stem}.opus"));
    if has_payload(&opus) {
        return Some(opus);
    }
    let wav = session_dir.join(format!("{stem}.wav"));
    if !has_payload(&wav) {
        return None;
    }
    crate::recorder::wait_for_startup_repair();
    Some(wav)
}

/// Sum two i16 PCM channels into one (clamped to i16), padding the shorter with
/// silence so the mix is as long as the longer channel.
#[must_use]
pub fn mix_pcm(a: &[i16], b: &[i16]) -> Vec<i16> {
    let n = a.len().max(b.len());
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let s =
            i32::from(a.get(i).copied().unwrap_or(0)) + i32::from(b.get(i).copied().unwrap_or(0));
        out.push(s.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
    }
    out
}

/// A fixed playback gain per source, measured over active 100 ms windows.
/// Silence must not make a less talkative speaker seem quieter; a bounded gain
/// also avoids turning a nearly silent microphone into amplified background noise.
fn playback_gain(pcm: &[i16], sample_rate: u32) -> f64 {
    let window = (sample_rate as usize / 10).max(1);
    if pcm.len() < window {
        return 1.0;
    }
    let energy: Vec<f64> = pcm
        .chunks(window)
        .map(|chunk| chunk.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / chunk.len() as f64)
        .collect();
    let peak = energy.iter().copied().fold(0.0_f64, f64::max);
    let gate = (peak * 0.01).max(100.0_f64.powi(2));
    let (sum, count) = energy
        .iter()
        .filter(|&&e| e >= gate)
        .fold((0.0, 0usize), |(sum, count), &e| (sum + e, count + 1));
    if count == 0 {
        return 1.0;
    }
    // About -20 dBFS active speech, with at most +18 dB of amplification.
    (3276.8 / (sum / count as f64).sqrt()).clamp(0.25, 8.0)
}

/// Balance the saved channels only in the playback buffer, then leave peak
/// headroom for overlapping voices. The stored audio and STT/diarization inputs stay unchanged.
fn mix_playback_pcm(mut longer: Vec<i16>, mut shorter: Vec<i16>, sample_rate: u32) -> Vec<i16> {
    // Reuse the longer channel. A separate hour-long 16 kHz mix costs 115 MB.
    if longer.len() < shorter.len() {
        std::mem::swap(&mut longer, &mut shorter);
    }
    let gain = playback_gain(&longer, sample_rate);
    let other_gain = playback_gain(&shorter, sample_rate);
    let mix = |i: usize, value: i16| {
        f64::from(value) * gain + f64::from(shorter.get(i).copied().unwrap_or(0)) * other_gain
    };
    let peak = longer
        .iter()
        .enumerate()
        .map(|(i, &s)| mix(i, s).abs())
        .fold(0.0_f64, f64::max);
    let headroom = (30_000.0 / peak.max(1.0)).min(1.0);
    for (i, sample) in longer.iter_mut().enumerate() {
        *sample = (mix(i, *sample) * headroom).round() as i16;
    }
    longer
}

/// Silence the union of one source's app-TTS intervals overlapping this PCM
/// window. Duration is kept, so transcript timecodes do not move.
pub fn silence_tts_spans(
    pcm: &mut [i16],
    spans: &[TtsMaskSpan],
    source: AudioSource,
    window_start: u64,
) -> usize {
    let window_end = window_start.saturating_add(pcm.len() as u64);
    let mut ranges: Vec<(usize, usize)> = spans
        .iter()
        .filter(|span| span.source == source)
        .filter_map(|span| {
            let start = span.start_sample.max(window_start);
            let end = span.end_sample.min(window_end);
            (start < end).then(|| {
                (
                    (start - window_start) as usize,
                    (end - window_start) as usize,
                )
            })
        })
        .collect();
    ranges.sort_unstable();
    let mut masked = 0;
    let mut cursor = 0;
    for (start, end) in ranges {
        let start = start.max(cursor);
        if start >= end {
            continue;
        }
        pcm[start..end].fill(0);
        masked += end - start;
        cursor = end;
    }
    masked
}

/// Read one 16-bit WAV into PCM + its sample rate; `None` if absent/unreadable.
/// Lenient on a torn trailing sample (playback can tolerate one dropped frame),
/// but stops at the first decode error so a corrupt header cannot spin through
/// billions of missing samples.
fn read_wav_i16(path: &Path) -> Option<(Vec<i16>, u32)> {
    plain_metadata(path, false).ok()?;
    let reader = hound::WavReader::open(path).ok()?;
    let sr = reader.spec().sample_rate;
    let samples = reader.into_samples::<i16>().map_while(Result::ok).collect();
    Some((samples, sr))
}

/// Read one Ogg Opus channel into PCM; `None` if absent/unreadable.
fn read_opus_i16(path: &Path) -> Option<Vec<i16>> {
    let mut reader = crate::recording_opus::Reader::open(path).ok()?;
    reader.read_chunk(usize::MAX).ok()
}

/// Read one saved track into PCM + its sample rate, preferring Opus per track.
fn read_track_i16(session_dir: &Path, stem: &str) -> Option<(Vec<i16>, u32)> {
    let path = track_path(session_dir, stem)?;
    if path.extension().and_then(|ext| ext.to_str()) == Some("opus") {
        read_opus_i16(&path).map(|pcm| (pcm, crate::recorder::SAMPLE_RATE))
    } else {
        read_wav_i16(&path)
    }
}

/// Mixed playback PCM for a session's recordings dir (`<dir>/mic.opus` or
/// `<dir>/mic.wav` plus the system counterpart). Either channel may be absent
/// (→ silence); at least one must exist. Returns (mixed i16 PCM, sample_rate).
/// Test seam for [`load_mixed_session_audio`].
///
/// # Errors
/// When both channels are unreadable or the sample rates differ.
pub fn load_mixed_from_dir(session_dir: &Path) -> Result<(Vec<i16>, u32)> {
    plain_metadata(session_dir, true)?;
    let mic = read_track_i16(session_dir, "mic");
    let sys = read_track_i16(session_dir, "system");
    if let (Some((_, mic_rate)), Some((_, sys_rate))) = (&mic, &sys) {
        if mic_rate != sys_rate {
            bail!("recording sample rates differ: {mic_rate} Hz vs {sys_rate} Hz");
        }
    }
    let Some(sample_rate) = mic.as_ref().or(sys.as_ref()).map(|(_, r)| *r) else {
        bail!("no recordings to play");
    };
    let mut mic_pcm = mic.map(|(s, _)| s).unwrap_or_default();
    let mut sys_pcm = sys.map(|(s, _)| s).unwrap_or_default();
    match crate::recorder::load_tts_mask_in(session_dir) {
        Ok(spans) if sample_rate == crate::recorder::SAMPLE_RATE => {
            silence_tts_spans(&mut mic_pcm, &spans, AudioSource::Mic, 0);
            silence_tts_spans(&mut sys_pcm, &spans, AudioSource::System, 0);
        }
        Ok(spans) if !spans.is_empty() => {
            log::warn!("session audio: ignored TTS mask for unexpected sample rate {sample_rate}");
        }
        Ok(_) => {}
        Err(error) => {
            log::warn!("session audio: ignored malformed TTS mask: {error:#}");
        }
    }
    Ok((mix_playback_pcm(mic_pcm, sys_pcm, sample_rate), sample_rate))
}

pub(crate) fn session_dir_in(root: &Path, session_id: &str) -> Option<std::path::PathBuf> {
    if !crate::session_admin::is_safe_id(session_id) {
        return None;
    }
    plain_metadata(root, true).ok()?;
    let dir = root.join(session_id);
    plain_metadata(&dir, true).ok()?;
    Some(dir)
}

/// True if the session has at least one saved recording channel — a CHEAP fs
/// metadata check without loading audio, used to show/hide the player UI
/// vs. the "Аудио не сохранено" note (ТЗ2b). Empty/unsafe id → false.
#[must_use]
pub fn session_has_recordings(session_id: &str) -> bool {
    let Ok(root) = crate::recorder::recordings_dir() else {
        return false;
    };
    let Some(d) = session_dir_in(&root, session_id) else {
        return false;
    };
    has_tracks_in(&d)
}

/// Cheap archive-list check for either channel, ignoring links and mask-only directories.
#[must_use]
pub fn has_tracks_in(dir: &Path) -> bool {
    plain_metadata(dir, true).is_ok()
        && ["mic.opus", "system.opus", "mic.wav", "system.wav"]
            .iter()
            .any(|name| has_payload(&dir.join(name)))
}

/// Mixed playback PCM for an archived session by id (its `recordings/<id>/`).
///
/// # Errors
/// When the recordings dir can't be resolved or neither channel exists.
pub fn load_mixed_session_audio(session_id: &str) -> Result<(Vec<i16>, u32)> {
    let root = crate::recorder::recordings_dir()?;
    let Some(dir) = session_dir_in(&root, session_id) else {
        bail!("invalid recording session id");
    };
    load_mixed_from_dir(&dir)
}

/// Duration (ms) of a recordings dir's `system.opus` or `system.wav`, read
/// from the container/header (cheap — no sample decode). Diarization aligns
/// speaker segments to the system recording's timeline, so comparing this
/// against the transcript's wall-clock span tells a wall-clock-padded recording
/// (post-D0.5) from a legacy one that ran short by its idle gaps. `None` when
/// the file is absent/unreadable. Test seam for [`system_recording_ms`].
#[must_use]
pub fn system_recording_ms_in_dir(session_dir: &Path) -> Option<i64> {
    plain_metadata(session_dir, true).ok()?;
    let path = track_path(session_dir, "system")?;
    if path.extension().and_then(|ext| ext.to_str()) == Some("opus") {
        let reader = crate::recording_opus::Reader::open(&path).ok()?;
        let samples = i128::from(reader.len_samples());
        return Some((samples * 1000 / i128::from(crate::recorder::SAMPLE_RATE)) as i64);
    }
    let reader = hound::WavReader::open(path).ok()?;
    let sr = reader.spec().sample_rate;
    Some(ms_for_sample(reader.duration() as usize, sr))
}

/// [`system_recording_ms_in_dir`] for an archived session by id.
#[must_use]
pub fn system_recording_ms(session_id: &str) -> Option<i64> {
    let root = crate::recorder::recordings_dir().ok()?;
    let dir = session_dir_in(&root, session_id)?;
    system_recording_ms_in_dir(&dir)
}

/// Sample index for a session-relative offset (ms) at `sample_rate`, clamped to
/// `[0, total]` so a click past the end seeks to the end, never out of bounds
/// even if an old timestamp is outside the recording timeline.
#[must_use]
pub fn sample_for_ms(ms: i64, sample_rate: u32, total: usize) -> usize {
    if ms <= 0 {
        return 0;
    }
    let s = i128::from(ms) * i128::from(sample_rate) / 1000;
    s.min(total as i128) as usize
}

/// Session-relative offset (ms) for a sample index at `sample_rate` (0 → 0). The
/// inverse of [`sample_for_ms`]; drives the player's current-time readout.
#[must_use]
pub fn ms_for_sample(sample: usize, sample_rate: u32) -> i64 {
    if sample_rate == 0 {
        return 0;
    }
    i64::try_from(sample as i128 * 1000 / i128::from(sample_rate)).unwrap_or(i64::MAX)
}

/// Session-relative START offset (ms) of utterance `i`. PREFERS the persisted
/// per-line `audio_ms` (ms from audio-capture start, on sessions recorded after
/// the audio_ms migration) — this removes the STT-FINALIZE lag that made the old
/// wall-clock basis seconds late. The recorder pads pauses using timestamps.
/// Capture starts and chunk boundaries can still differ across devices, and
/// older recordings may already have shortened gaps.
/// When `audio_ms` is absent (old sessions), falls back to a wall-clock
/// approximation: utterances are stamped at FINALIZE (≈ the line's END), so a
/// line's START ≈ the PREVIOUS line's timestamp and the first line = the session
/// origin. Returns `None` only when NEITHER is available (no audio_ms AND no usable
/// session start) → the caller shows no timecode and seeks to 0. `utts` is the full
/// chronological slice; `i` indexes it.
#[must_use]
pub fn line_start_offset_ms(
    utts: &[crate::persistence::Utterance],
    i: usize,
    session_start_ms: Option<i64>,
) -> Option<i64> {
    // Accurate: the stored audio offset for this line.
    if let Some(Some(a)) = utts.get(i).map(|u| u.audio_ms) {
        return Some(a.max(0));
    }
    // Fallback (old sessions, no audio_ms): prev-line finalize wall-clock; first
    // line = the session origin.
    let origin = session_start_ms.filter(|&ms| ms > 0)?;
    match i {
        0 => Some(0),
        _ => utts
            .get(i - 1)
            .map(|p| p.unix_ms.saturating_sub(origin).max(0)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) fn write_test_wav(
    path: &Path,
    samples: impl IntoIterator<Item = i16>,
    sample_rate: u32,
) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for s in samples {
        w.write_sample(s).unwrap();
    }
    w.finalize().unwrap();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn line_start_offset_prefers_audio_ms_else_prev_timestamp() {
        use crate::persistence::Utterance;
        let mk = |ms: i64, audio: Option<i64>| Utterance {
            session_id: "s".into(),
            unix_ms: ms,
            source: "system".into(),
            text: String::new(),
            audio_ms: audio,
        };
        // ACCURATE path: audio_ms present → returned directly (clamped ≥0),
        // regardless of unix_ms / session start.
        let rec = vec![
            mk(30_000, Some(0)),
            mk(135_000, Some(4_200)),
            mk(140_000, Some(9_900)),
        ];
        assert_eq!(line_start_offset_ms(&rec, 0, Some(1_000)), Some(0));
        assert_eq!(line_start_offset_ms(&rec, 1, Some(1_000)), Some(4_200));
        assert_eq!(line_start_offset_ms(&rec, 2, Some(1_000)), Some(9_900));

        // FALLBACK (old sessions, audio_ms None): prev-line finalize − origin;
        // first line = origin (00:00), NOT its own 29s finalize.
        let old = vec![mk(30_000, None), mk(135_000, None), mk(140_000, None)];
        let start = Some(1_000);
        assert_eq!(line_start_offset_ms(&old, 0, start), Some(0));
        assert_eq!(line_start_offset_ms(&old, 1, start), Some(29_000));
        assert_eq!(line_start_offset_ms(&old, 2, start), Some(134_000));
        // Neither audio_ms nor a usable origin → None (no timecode, seek 0).
        assert_eq!(line_start_offset_ms(&old, 1, None), None);
        assert_eq!(line_start_offset_ms(&old, 1, Some(0)), None);
        let damaged = [mk(i64::MIN, None), mk(1, None)];
        assert_eq!(line_start_offset_ms(&damaged, 1, start), Some(0));
    }

    #[test]
    fn sample_ms_mapping_roundtrips_and_clamps() {
        let sr = 16_000;
        assert_eq!(sample_for_ms(0, sr, 100_000), 0);
        assert_eq!(sample_for_ms(-5, sr, 100_000), 0); // negative offset → start
        assert_eq!(sample_for_ms(1000, sr, 100_000), 16_000); // 1s = sr samples
        assert_eq!(sample_for_ms(1000, sr, 8_000), 8_000); // past end → clamp to total
        assert_eq!(sample_for_ms(1_i64 << 60, sr, 8_000), 8_000);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(ms_for_sample(usize::MAX, 1), i64::MAX);
        assert_eq!(ms_for_sample(16_000, sr), 1000);
        assert_eq!(ms_for_sample(0, sr), 0);
        assert_eq!(ms_for_sample(8_000, 0), 0); // sample_rate guard
        for &ms in &[0_i64, 250, 1500, 37_000] {
            // round-trips for offsets that divide evenly at 16 kHz
            let s = sample_for_ms(ms, sr, usize::MAX);
            assert_eq!(ms_for_sample(s, sr), ms);
        }
    }

    #[test]
    fn mix_clamps_and_pads() {
        assert_eq!(mix_pcm(&[100, 200], &[100, 200]), vec![200, 400]);
        assert_eq!(mix_pcm(&[30000], &[30000]), vec![i16::MAX]); // clamp +
        assert_eq!(mix_pcm(&[-30000], &[-30000]), vec![i16::MIN]); // clamp -
        assert_eq!(mix_pcm(&[100], &[100, 50, 25]), vec![200, 50, 25]); // pad
        assert_eq!(mix_pcm(&[], &[]), Vec::<i16>::new());
    }

    fn write_wav(path: &Path, samples: &[i16]) {
        write_test_wav(path, samples.iter().copied(), 16_000);
    }

    #[test]
    fn load_mixed_sums_channels_and_errors_when_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(load_mixed_from_dir(dir).is_err()); // neither channel → Err
        write_wav(&dir.join("mic.wav"), &[100, 200]);
        write_wav(&dir.join("system.wav"), &[10, 20, 30]);
        let (pcm, sr) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(sr, 16_000);
        assert_eq!(pcm, vec![110, 220, 30]); // summed + padded
    }

    #[test]
    fn system_recording_ms_reads_header_duration() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(system_recording_ms_in_dir(dir), None); // absent → None
        write_wav(&dir.join("system.wav"), &vec![0i16; 32_000]); // 2s @ 16 kHz
        assert_eq!(system_recording_ms_in_dir(dir), Some(2000));
    }

    #[test]
    fn load_mixed_one_channel_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_wav(&dir.join("mic.wav"), &[5, 6, 7]);
        let (pcm, _) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(pcm, vec![5, 6, 7]); // system silent → mic passes through
    }

    #[test]
    fn tts_mask_clamps_merges_and_filters_sources() {
        let spans = vec![
            TtsMaskSpan {
                source: AudioSource::Mic,
                start_sample: 2,
                end_sample: 6,
            },
            TtsMaskSpan {
                source: AudioSource::Mic,
                start_sample: 4,
                end_sample: 8,
            },
            TtsMaskSpan {
                source: AudioSource::System,
                start_sample: 8,
                end_sample: 99,
            },
        ];
        let mut mic = vec![1; 10];
        assert_eq!(silence_tts_spans(&mut mic, &spans, AudioSource::Mic, 0), 6);
        assert_eq!(mic, vec![1, 1, 0, 0, 0, 0, 0, 0, 1, 1]);

        let mut window = vec![1; 10];
        assert_eq!(
            silence_tts_spans(&mut window, &spans, AudioSource::Mic, 100),
            0
        );
        let cross_window = [TtsMaskSpan {
            source: AudioSource::System,
            start_sample: 95,
            end_sample: 105,
        }];
        assert_eq!(
            silence_tts_spans(&mut window, &cross_window, AudioSource::System, 100),
            5
        );
        assert_eq!(window, vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn playback_balances_active_audio_and_limits_overlapping_peaks() {
        let rate = crate::recorder::SAMPLE_RATE;
        let n = rate as usize / 10;
        let quiet = vec![1_000; n];
        let loud = vec![8_000; n];
        let balanced = mix_playback_pcm(quiet.clone(), loud, rate);
        assert_eq!(balanced, vec![6_554; n]);
        let mut peak = quiet.clone();
        peak[0] = i16::MAX;
        let mixed = mix_playback_pcm(quiet, peak, rate);
        assert_eq!(mixed[0], 30_000);
        assert!(mixed[1..].iter().all(|&value| (1..30_000).contains(&value)));
    }

    #[test]
    fn playback_reuses_the_larger_channel_in_either_order() {
        for system_longer in [true, false] {
            let longer = vec![20_000, -10_000, 20_000];
            let original = longer.as_ptr();
            let shorter = vec![20_000, 10_000];
            let (mic, sys) = if system_longer {
                (shorter, longer)
            } else {
                (longer, shorter)
            };
            let mixed = mix_playback_pcm(mic, sys, 16_000);
            assert_eq!(mixed, [30_000, 0, 15_000]);
            assert_eq!(mixed.as_ptr(), original);
        }
    }

    #[test]
    fn mismatched_channel_rates_are_rejected_without_touching_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mic = dir.join("mic.wav");
        let sys = dir.join("system.wav");
        write_test_wav(&mic, [100, 200, 300], 16_000);
        write_test_wav(&sys, [1, 2, 3], 8_000);
        let mic_before = std::fs::read(&mic).unwrap();
        let sys_before = std::fs::read(&sys).unwrap();
        assert!(load_mixed_from_dir(dir).is_err());
        assert_eq!(std::fs::read(&mic).unwrap(), mic_before);
        assert_eq!(std::fs::read(&sys).unwrap(), sys_before);
        std::fs::remove_file(&sys).unwrap();
        assert_eq!(load_mixed_from_dir(dir).unwrap().0, vec![100, 200, 300]);
    }

    #[test]
    fn truncated_header_stops_at_first_missing_sample() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_wav(&dir.join("mic.wav"), &[10, 20, 30, 40]);
        let mut bytes = std::fs::read(dir.join("mic.wav")).unwrap();
        let bogus = u32::MAX - 1;
        bytes[40..44].copy_from_slice(&bogus.to_le_bytes());
        std::fs::write(dir.join("mic.wav"), bytes).unwrap();
        let (pcm, rate) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(pcm, vec![10, 20, 30, 40]);
    }

    #[cfg(unix)]
    #[test]
    fn session_id_cannot_escape_recordings_root() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        write_wav(&outside.join("mic.wav"), &[1, 2, 3]);
        for bad in ["", ".", "..", "../outside", "a/b", "alias"] {
            if bad == "alias" {
                symlink(&outside, root.join("alias")).unwrap();
            }
            assert!(session_dir_in(&root, bad).is_none(), "reject {bad}");
        }
        let valid = root.join("valid");
        std::fs::create_dir_all(&valid).unwrap();
        assert_eq!(session_dir_in(&root, "valid").as_ref(), Some(&valid));
        symlink(outside.join("mic.wav"), valid.join("system.wav")).unwrap();
        write_opus(&outside.join("system.opus"), &[0; 320]);
        symlink(outside.join("system.opus"), valid.join("system.opus")).unwrap();
        assert!(!has_tracks_in(&valid));
        assert!(track_path(&valid, "system").is_none());
        assert!(load_mixed_from_dir(&valid).is_err());
        assert!(system_recording_ms_in_dir(&valid).is_none());
    }

    #[test]
    fn playback_masks_tts_without_changing_timeline_and_malformed_fails_open() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_wav(&dir.join("mic.wav"), &[10, 10, 10, 10, 10]);
        write_wav(&dir.join("system.wav"), &[1, 2, 3, 4, 5]);
        std::fs::write(
            dir.join(crate::recorder::TTS_MASK_FILE),
            "{\"source\":\"system\",\"start_sample\":1,\"end_sample\":4}\n",
        )
        .unwrap();
        let (masked, _) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(
            masked,
            vec![11, 10, 10, 10, 15],
            "masking preserves timecodes"
        );

        std::fs::write(dir.join(crate::recorder::TTS_MASK_FILE), "truncated").unwrap();
        let (raw, _) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(raw, vec![11, 12, 13, 14, 15]);
    }

    fn write_opus(path: &Path, samples: &[i16]) {
        let mut writer = crate::recording_opus::Writer::create(path).unwrap();
        writer.write(samples).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn interrupted_first_page_cannot_hide_a_playable_legacy_recording() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let opus = dir.join("system.opus");
        let wav = dir.join("system.wav");
        let writer = crate::recording_opus::Writer::create(&opus).unwrap();
        assert!(!has_tracks_in(dir));
        drop(writer);
        assert!(!has_tracks_in(dir));
        write_wav(&wav, &[1800; 320]);
        assert!(has_tracks_in(dir));
        assert_eq!(track_path(dir, "system").as_deref(), Some(wav.as_path()));
        assert_eq!(system_recording_ms_in_dir(dir), Some(20));
        assert_eq!(load_mixed_from_dir(dir).unwrap().0.len(), 320);
    }

    #[test]
    fn opus_tracks_are_preferred_per_channel_and_keep_tts_masks() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_opus(&dir.join("mic.opus"), &[0; 6400]);
        write_wav(&dir.join("mic.wav"), &[9000; 6400]);
        let tone: Vec<_> = (0..6400)
            .map(|i| if i % 40 < 20 { 5000 } else { -5000 })
            .collect();
        write_opus(&dir.join("system.opus"), &tone);
        std::fs::write(
            dir.join(crate::recorder::TTS_MASK_FILE),
            r#"{"source":"system","start_sample":1600,"end_sample":4800}"#,
        )
        .unwrap();
        let (masked, sr) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(sr, 16_000);
        assert_eq!(masked.len(), 6400);
        assert!(masked[1600..4800].iter().all(|s| s.unsigned_abs() < 200));
        for part in [&masked[..1600], &masked[4800..]] {
            assert!(part.iter().any(|s| s.unsigned_abs() > 500));
        }
    }

    #[test]
    fn mixed_opus_and_legacy_wav_tracks_independently() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_opus(&dir.join("mic.opus"), &[100, 200]);
        write_wav(&dir.join("system.wav"), &[10, 20, 30]);
        let (pcm, sr) = load_mixed_from_dir(dir).unwrap();
        assert_eq!(sr, 16_000);
        let mic = read_opus_i16(&dir.join("mic.opus")).unwrap();
        assert_eq!(pcm, mix_pcm(&mic, &[10, 20, 30]));
    }

    #[test]
    fn system_recording_ms_prefers_opus_duration_over_legacy_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_opus(&dir.join("system.opus"), &vec![0i16; 32_000]);
        write_wav(&dir.join("system.wav"), &vec![0i16; 16_000]);
        assert_eq!(system_recording_ms_in_dir(dir), Some(2000));
    }
}
