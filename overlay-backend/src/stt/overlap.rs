//! Overlap local work with the normal VAD hang time. A prediction is never
//! a transcript. Only the original, gated audio can authorize its reuse.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{oneshot, watch};

pub struct Preview {
    pub text: String,
    /// A segment id confirms the text on all the captured PCM.
    /// Closing without one revokes it.
    pub commit: watch::Receiver<Option<u64>>,
}
pub type Offer = Arc<dyn Fn(Preview) + Send + Sync>;

/// The trial used CPU recognition with GigaAM v3 and v4 int8. Keep
/// accelerators out of the speculative path until both interruption and
/// contention with the answer model have been measured there.
pub fn enabled_for(backend: &SttBackendCfg) -> bool {
    let SttBackendCfg::Gigaam { model_dir } = backend else {
        return false;
    };
    if std::env::var("SUFLYOR_LIVE_OVERLAP").as_deref() != Ok("1")
        || !std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4)
    {
        return false;
    }
    use crate::local_ai::GigaamV4Precision;
    match GigaamV4Precision::installed_precision(std::path::Path::new(model_dir)) {
        // v4 uses dedicated CPU sessions regardless of the v3 preference.
        Some(precision) => precision == GigaamV4Precision::Int8,
        None => gigaam_accelerator() == Some(GigaamAccelerator::Cpu),
    }
}

pub(super) struct Plan {
    enabled: bool,
    offer: Option<Offer>,
    last_cost_ms: Arc<AtomicU64>,
}

impl Plan {
    pub(super) fn new(backend: &SttBackendCfg, offer: Option<Offer>) -> Self {
        // A loopback Whisper URL may itself be a proxy. No HTTP or
        // subscription recognizer is eligible, even with a local answer model.
        let enabled = enabled_for(backend);
        Self {
            enabled,
            offer: offer.filter(|_| enabled),
            last_cost_ms: Arc::default(),
        }
    }

    pub(super) fn active(&self) -> bool {
        self.enabled
    }

    pub(super) fn cost_monitor(&self) -> Option<Arc<AtomicU64>> {
        self.active().then(|| self.last_cost_ms.clone())
    }

    /// A short question after a long silent stretch can be dropped as noise,
    /// or cut in two at the ten-second limit. Keep a full VAD tail in front
    /// of the first sound. Never trim quiet speech, pauses or recorded audio.
    pub(super) fn before_first_voice(&self, utt: &mut Utterance, new_samples: usize) {
        // Only change segmentation for the local fast path. In particular,
        // this cannot turn a dropped buffer into an additional paid request.
        if self.offer.is_none() {
            return;
        }
        let keep = TARGET_SAMPLE_RATE as usize * VAD_HANG_MS as usize / 1000;
        let preceding = utt.samples.len().saturating_sub(new_samples);
        if preceding >= keep + GATE_BLOCK {
            let silence = utt.samples[..preceding]
                .iter()
                .take_while(|&&s| s == 0)
                .count();
            let trim = silence.saturating_sub(keep) / GATE_BLOCK * GATE_BLOCK;
            // append() has already updated the running gate. Whole blocks of
            // zero energy change only the count, never the voiced block total,
            // block boundaries or residual energy of a partial block.
            utt.samples.drain(..trim);
            utt.gate.sample_count -= trim;
        }
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(super) fn try_begin(
        &self,
        utt: &mut Utterance,
        model: &SharedGigaamModel,
        slots: &Arc<tokio::sync::Semaphore>,
        last_len: usize,
        rms: f32,
    ) {
        if !utt.had_voice
            || utt.work.early.is_some()
            || utt.work.attempts >= 2
            || self.last_cost_ms.load(Ordering::Relaxed) > 500
        {
            return;
        }
        // Non-zero background always costs a second, independent recognition.
        // It's only useful when a local answer can start while we wait.
        let verify_room_tone = self.offer.is_some();
        let Some(size) = predicted_len(
            utt.samples.len(),
            utt.silent_run_ms,
            last_len,
            rms,
            verify_room_tone,
        ) else {
            return;
        };
        // No queue, no second model. A real recognition always comes first.
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            return;
        };
        let mut pcm = Vec::new();
        if pcm.try_reserve_exact(size).is_err() {
            return;
        }
        pcm.extend_from_slice(&utt.samples);
        pcm.resize(size, 0);
        if !buffer_likely_speech(&pcm) {
            return;
        }
        let Ok(options) = ort::session::RunOptions::new() else {
            return;
        };
        let options = Arc::new(options);
        let predicted = Arc::new(pcm);
        let (tx, rx) = oneshot::channel();
        #[cfg(test)]
        let (locked, entered) = oneshot::channel();
        let (claim, commit) = watch::channel(None);
        let hold_ms = Arc::new(AtomicU64::new(0));
        utt.work.attempts += 1;
        utt.work.early = Some(Early {
            predicted: predicted.clone(),
            verify_room_tone,
            hold_ms: hold_ms.clone(),
            claim,
            rx,
            #[cfg(test)]
            entered,
            _cancel: CancelRun(options.clone()),
        });
        let model = model.clone();
        let last_cost = self.last_cost_ms.clone();
        let offer = self.offer.clone();
        tokio::task::spawn_blocking(move || {
            if tx.is_closed() {
                return;
            }
            let start = std::time::Instant::now();
            let result = match model.try_lock() {
                Ok(mut model) => {
                    #[cfg(test)]
                    let _ = locked.send(());
                    model.cancellable(&float_samples(&predicted), &options)
                }
                Err(_) => return,
            };
            drop(permit);
            let cost = start.elapsed().as_millis() as u64;
            if !tx.is_closed() {
                last_cost.store(cost, Ordering::Relaxed);
            }
            #[cfg(feature = "setup-ui-test")]
            log::info!("STT predecode cost={cost} ms cancelled={}", tx.is_closed());
            let Ok(text) = result else { return };
            if tx.is_closed() {
                return;
            }
            if is_likely_hallucination(&text) {
                // Identical audio will go through the normal output filter.
                // Re-running the same recognition would only occupy the slot.
                let _ = tx.send(text);
                return;
            }
            let limit = if offer.is_some() {
                continuation_limit_ms(&text)
            } else {
                0
            };
            hold_ms.store(limit, Ordering::Release);
            // Context lookup or a busy answer model must not delay the transcript.
            // Playback can start while ORT is busy, before the next captured
            // block gets a chance to drop the buffer at the ingestion gate.
            if tx.send(text.clone()).is_ok()
                && limit == 0
                && matches!(commit.has_changed(), Ok(false))
                && !crate::tts::should_suppress_stt()
            {
                if let Some(offer) = offer {
                    offer(Preview { text, commit });
                }
            }
        });
    }
}

// A quiet background can still contain new speech. It can only authorize
// an early *guess*, never reuse of the decoded audio.
fn can_continue(rms: f32, verify_room_tone: bool) -> bool {
    rms == 0.0 || (verify_room_tone && rms < VAD_RMS_THRESHOLD * 0.4)
}

fn predicted_len(
    heard: usize,
    quiet_ms: u64,
    last_len: usize,
    rms: f32,
    verify_room_tone: bool,
) -> Option<usize> {
    if !(200..VAD_HANG_MS).contains(&quiet_ms)
        || last_len == 0
        || last_len > heard
        || !can_continue(rms, verify_room_tone)
    {
        return None;
    }
    let size = heard
        .checked_add(((VAD_HANG_MS - quiet_ms) * TARGET_SAMPLE_RATE as u64 / 1000) as usize)?;
    (size < SYSTEM_MAX_UTTERANCE_SEC as usize * TARGET_SAMPLE_RATE as usize).then_some(size)
}

// Never shorten the acoustic boundary. A dangling condition gives stronger
// evidence of a pause than a preposition or comma. The 10 s cap still wins.
const OPEN_CONDITION_MS: u64 = 4000;
const OPEN_PHRASE_MS: u64 = 2000;

fn continuation_limit_ms(text: &str) -> u64 {
    // Common case where the speaker has supplied a pronoun but no predicate.
    let lower = text.to_lowercase();
    let mut words = lower
        .split(|c: char| !c.is_alphanumeric())
        .rev()
        .filter(|w| !w.is_empty());
    let pronoun = words.next();
    if matches!(pronoun, Some("если" | "if"))
        || matches!(
            (words.next(), pronoun),
            (
                Some("если"),
                Some(
                    "он" | "она"
                        | "оно"
                        | "её"
                        | "ее"
                        | "его"
                        | "их"
                        | "я"
                        | "мы"
                        | "вы"
                        | "ты"
                        | "они"
                        | "это"
                        | "мне"
                        | "нам"
                        | "вам"
                )
            ) | (
                Some("if"),
                Some("it" | "we" | "i" | "you" | "he" | "she" | "they")
            )
        )
    {
        OPEN_CONDITION_MS
    } else if !text.trim_end().ends_with('?')
        && crate::semantic_engine::speech_needs_continuation(text)
    {
        OPEN_PHRASE_MS
    } else {
        0
    }
}

// Each attempt owns a fresh RunOptions. Termination affects neither the
// shared model nor later utterances, even if the blocking task finishes late.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
struct CancelRun(Arc<ort::session::RunOptions>);

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
impl Drop for CancelRun {
    fn drop(&mut self) {
        let _ = self.0.terminate();
    }
}

struct Early {
    predicted: Arc<Vec<i16>>,
    verify_room_tone: bool,
    hold_ms: Arc<AtomicU64>,
    claim: watch::Sender<Option<u64>>,
    rx: oneshot::Receiver<String>,
    #[cfg(test)]
    entered: oneshot::Receiver<()>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    _cancel: CancelRun,
}

#[derive(Default)]
pub(super) struct Work {
    early: Option<Early>,
    attempts: u8,
    hold_ms: u64,
}

impl Work {
    pub(super) fn mic_interrupted(&mut self) {
        // A nod from the listener doesn't complete the speaker's clause.
        if let Some(early) = self.early.take() {
            self.hold_ms = self.hold_ms.max(early.hold_ms.load(Ordering::Acquire));
        }
    }

    pub(super) fn extend(&mut self, rms: f32, quiet_ms: u64) {
        // A soft onset can break digital silence a block before it crosses
        // the VAD threshold. Revoke the prediction immediately, but retain the
        // evidence of an open clause until real voice resumes or we time out.
        if quiet_ms == 0 {
            self.hold_ms = 0;
        } else if let Some(e) = &self.early {
            self.hold_ms = self.hold_ms.max(e.hold_ms.load(Ordering::Acquire));
        }
        if self
            .early
            .as_ref()
            .is_some_and(|e| !can_continue(rms, e.verify_room_tone))
        {
            self.early = None;
        }
    }

    pub(super) fn wait_for_continuation(&self, quiet_ms: u64) -> bool {
        (VAD_HANG_MS..self.hold_ms).contains(&quiet_ms)
    }

    /// Called before the normal job queues for the one recognizer slot.
    /// Never wait behind an unfinished calculation that cannot be reused.
    pub(super) fn on_boundary(&mut self, audio: &[i16], metadata: TranscriptMetadata) {
        self.early.take_if(|e| {
            metadata.source != AudioSource::System
                || metadata.flush_reason != FlushReason::Silence
                || e.predicted.len() != audio.len()
                || (e.rx.is_empty() && e.predicted.as_slice() != audio)
        });
    }

    async fn confirmed(self, audio: &[i16], metadata: TranscriptMetadata) -> Option<String> {
        let early = self.early?;
        if metadata.source != AudioSource::System
            || metadata.flush_reason != FlushReason::Silence
            || early.predicted.as_slice() != audio
        {
            return None;
        }
        let text = early.rx.await.ok()?;
        early.claim.send_replace(Some(metadata.segment_id));
        Some(text)
    }

    pub(super) async fn finish(
        mut self,
        model: SharedGigaamModel,
        audio: Vec<i16>,
        metadata: TranscriptMetadata,
        cost_monitor: Option<Arc<AtomicU64>>,
    ) -> Result<String> {
        let recheck = self.early.take_if(|e| {
            e.verify_room_tone
                && metadata.source == AudioSource::System
                && metadata.flush_reason == FlushReason::Silence
                && e.predicted.len() == audio.len()
                && e.predicted.as_slice() != audio
        });
        if let Some(text) = self.confirmed(&audio, metadata).await {
            #[cfg(feature = "setup-ui-test")]
            log::info!("STT reused identical recognition");
            return Ok(text);
        }
        // Ordinary decodes also update the budget. A single slow utterance
        // must not disable overlap for the remainder of a long meeting.
        let start = std::time::Instant::now();
        let text = tokio::task::spawn_blocking(move || gigaam_transcribe(&model, &audio))
            .await
            .context("gigaam task join")??;
        if let Some(monitor) = cost_monitor {
            monitor.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        }
        if let Some(early) = recheck {
            let _confirmed = early.check_text(&text, metadata.segment_id);
            #[cfg(feature = "setup-ui-test")]
            log::info!("STT full audio confirmed={_confirmed}");
        }
        Ok(text)
    }
}

impl Early {
    /// Quiet PCM is never treated as if it were digital silence. Only the
    /// independently decoded text of the entire recording can release a guess.
    fn check_text(mut self, final_text: &str, segment: u64) -> bool {
        if self.rx.try_recv().is_ok_and(|prior| prior == final_text) {
            self.claim.send_replace(Some(segment));
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn remote_and_local_http_recognizers_cannot_even_keep_the_draft_callback() {
        for backend in [
            SttBackendCfg::Cloud {
                api_key: String::new(),
                model: "test".into(),
            },
            SttBackendCfg::Subscription {
                id: "test".into(),
                processor: "test".into(),
            },
            SttBackendCfg::Whisper {
                base_url: "http://127.0.0.1:8080/v1".into(),
                bearer: String::new(),
                model: "test".into(),
            },
        ] {
            let plan = Plan::new(&backend, Some(Arc::new(|_| panic!("partial transcript"))));
            assert!(!plan.active());
            assert!(plan.offer.is_none());
            assert!(plan.cost_monitor().is_none());
        }
    }

    #[test]
    fn real_speech_after_silence_survives_without_admitting_isolated_clicks() {
        let mut plan = Plan {
            enabled: true,
            offer: None,
            last_cost_ms: Arc::default(),
        };
        let mut idle = Utterance::default();
        idle.append(&vec![0; GATE_BLOCK * 20]);
        assert!(idle.samples.is_empty());
        idle.append(&[200, 30]);
        plan.before_first_voice(&mut idle, 2);
        assert_eq!(idle.samples.len(), GATE_BLOCK * 20 + 2);
        plan.offer = Some(Arc::new(|_| {}));
        for voiced in [1, 2, 6] {
            let mut u = Utterance::default();
            u.append(&vec![0; GATE_BLOCK * 21]);
            let phrase = vec![500; GATE_BLOCK * voiced];
            u.append(&phrase);
            assert!(!buffer_likely_speech(&u.samples));
            plan.before_first_voice(&mut u, phrase.len());
            u.append(&vec![0; GATE_BLOCK * 4]);
            assert_eq!(u.gate.likely_speech(), voiced == 6);
            assert_eq!(u.gate.likely_speech(), buffer_likely_speech(&u.samples));
            assert_eq!(u.gate.sample_count, u.samples.len());
        }
    }

    #[test]
    fn trimming_idle_audio_preserves_soft_onsets_and_the_partial_gate_block() {
        let plan = Plan {
            enabled: true,
            offer: Some(Arc::new(|_| {})),
            last_cost_ms: Arc::default(),
        };
        let mut u = Utterance::default();
        u.append(&vec![0; GATE_BLOCK * 12 + 37]);
        u.append(&[0, 0, 1, -4, 0, 2]);
        let chunk = [250; 1250];
        u.append(&chunk);
        plan.before_first_voice(&mut u, chunk.len());
        assert_eq!(&u.samples[GATE_BLOCK * 4 + 37..][..6], [0, 0, 1, -4, 0, 2]);
        for more in [&[21; 935][..], &[71; 2031], &[0; 3200]] {
            u.append(more);
            let mut full = SpeechGate::default();
            full.push(&u.samples);
            assert_eq!(u.gate.sample_count, full.sample_count);
            assert_eq!(u.gate.voiced_blocks, full.voiced_blocks);
            assert_eq!(u.gate.energy, full.energy);
            assert_eq!(u.gate.partial_energy, full.partial_energy);
            assert_eq!(u.gate.likely_speech(), full.likely_speech());
        }
    }

    #[test]
    fn an_open_clause_is_not_a_completed_question() {
        assert_eq!(continuation_limit_ms("Сколько секунд в"), OPEN_PHRASE_MS);
        for text in [
            "Как запустить, если",
            "Сколько будет, если её?",
            "What if it...",
        ] {
            assert_eq!(continuation_limit_ms(text), OPEN_CONDITION_MS, "{text}");
        }
        for text in [
            "Что если её нельзя закрывать?",
            "What if it fails?",
            "What is it for?",
            "Какая столица Германии?",
        ] {
            assert_eq!(continuation_limit_ms(text), 0, "{text}");
        }
    }

    #[test]
    fn skip_noise_short_silence_and_forced_cuts() {
        assert_eq!(predicted_len(32000, 200, 3200, 0.0, false), Some(41600));
        for (n, ms, sample) in [
            (32000, 0, 0),
            (32000, 199, 0),
            (32000, 800, 0),
            (32000, 200, 1),
            (32000, 200, -1),
            (150400, 200, 0),
            (usize::MAX, 200, 0),
        ] {
            assert_eq!(predicted_len(n, ms, 1, rms_i16(&[sample]), false), None);
        }
    }

    fn pending() -> (Work, oneshot::Sender<String>, watch::Receiver<Option<u64>>) {
        let (tx, rx) = oneshot::channel();
        let (claim, decision) = watch::channel(None);
        let early = Early {
            predicted: Arc::new(vec![52, -12, 0, 0]),
            verify_room_tone: false,
            hold_ms: Arc::default(),
            rx,
            claim,
            entered: oneshot::channel().1,
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            _cancel: CancelRun(Arc::new(ort::session::RunOptions::new().unwrap())),
        };
        (
            Work {
                early: Some(early),
                attempts: 1,
                hold_ms: 0,
            },
            tx,
            decision,
        )
    }

    fn metadata() -> TranscriptMetadata {
        TranscriptMetadata {
            source: AudioSource::System,
            segment_id: 42,
            flush_reason: FlushReason::Silence,
            timestamp_ms: 100,
            speech_end_ts_ms: 500,
        }
    }

    #[test]
    fn quiet_background_is_only_an_opportunity_to_predict() {
        let background = [12; 3200];
        assert!(predicted_len(32000, 200, background.len(), rms_i16(&background), false).is_none());
        assert_eq!(
            predicted_len(32000, 200, background.len(), rms_i16(&background), true),
            Some(41600)
        );
        for level in [20, -20, 45, 250] {
            assert!(predicted_len(32000, 200, 3200, rms_i16(&[level; 3200]), true).is_none());
        }
        let (mut work, tx, decision) = pending();
        work.early.as_mut().unwrap().verify_room_tone = true;
        work.extend(rms_i16(&background), 400);
        assert!(!tx.is_closed());
        work.extend(rms_i16(&[64; 3200]), 0);
        assert!(tx.is_closed());
        assert!(decision.has_changed().is_err());
    }

    #[test]
    fn changed_pcm_never_waits_for_a_slow_guess_or_promotes_a_different_text() {
        for prior in [None, Some("can"), Some("cannot")] {
            let (mut work, tx, decision) = pending();
            work.early.as_mut().unwrap().verify_room_tone = true;
            if let Some(text) = prior {
                tx.send(text.to_owned()).unwrap();
            }
            let meta = metadata();
            work.on_boundary(&[52, -12, 0, 3], meta);
            if let Some(early) = work.early {
                assert!(prior.is_some());
                assert!(decision.borrow().is_none());
                assert_eq!(
                    early.check_text("cannot", meta.segment_id),
                    prior == Some("cannot")
                );
            } else {
                assert!(prior.is_none());
            }
            assert_eq!(*decision.borrow(), (prior == Some("cannot")).then_some(42));
        }
    }

    #[test]
    fn a_mic_interruption_revokes_work_but_not_an_unfinished_clause() {
        let (mut work, tx, decision) = pending();
        work.early
            .as_ref()
            .unwrap()
            .hold_ms
            .store(OPEN_CONDITION_MS, Ordering::Release);
        work.mic_interrupted();
        assert!(decision.has_changed().is_err());
        assert!(tx.send("late".to_string()).is_err());
        assert!(work.wait_for_continuation(800));
        work.extend(rms_i16(&[81, 65]), 0);
        assert!(!work.wait_for_continuation(800));
    }

    #[test]
    fn quiet_onset_revokes_prediction_without_splitting_the_open_clause() {
        for onset_ms in [600, 800, 1200, 1600, 1800, 2400, 3200, 3800] {
            let (mut work, sender, decision) = pending();
            assert!(!work.wait_for_continuation(800));
            work.early
                .as_ref()
                .unwrap()
                .hold_ms
                .store(OPEN_CONDITION_MS, Ordering::Release);
            for ms in (400..onset_ms).step_by(200) {
                work.extend(rms_i16(&[0, 0]), ms);
                assert_eq!(work.wait_for_continuation(ms), ms >= VAD_HANG_MS);
            }
            work.extend(rms_i16(&[0, 1]), onset_ms);
            assert!(sender.is_closed());
            assert!(decision.borrow().is_none());
            assert!(work.wait_for_continuation(onset_ms.max(VAD_HANG_MS)));
            assert!(!work.wait_for_continuation(OPEN_CONDITION_MS));
            work.extend(rms_i16(&[200, 20]), 0);
            assert!(!work.wait_for_continuation(800));
        }
    }

    #[tokio::test]
    async fn only_the_exact_audio_at_a_real_system_boundary_confirms() {
        for (i, audio) in [
            [52, -12, 0, 0],
            [52, -12, 0, 0],
            [52, -12, 0, 0],
            [52, -12, 0, 1],
            [53, -12, 0, 0],
        ]
        .iter()
        .enumerate()
        {
            let (work, tx, decision) = pending();
            let mut meta = metadata();
            if i == 1 {
                meta.source = AudioSource::Mic;
            }
            if i == 2 {
                meta.flush_reason = FlushReason::MaxDuration;
            }
            tx.send("test".into()).unwrap();
            assert!(decision.borrow().is_none());
            assert_eq!(work.confirmed(audio, meta).await.is_some(), i == 0);
            assert_eq!(*decision.borrow(), (i == 0).then_some(42));
        }
    }

    #[tokio::test]
    async fn continuing_speech_or_drop_rejects_even_a_late_result() {
        for more in [true, false] {
            let (mut work, tx, mut decision) = pending();
            let mut chunk = AudioChunk {
                source: AudioSource::System,
                pcm_i16: vec![0, 0],
                timestamp_ms: 800,
            };
            work.extend(rms_i16(&chunk.pcm_i16), 800);
            assert!(!tx.is_closed());
            if more {
                chunk.pcm_i16[1] = -1;
                work.extend(rms_i16(&chunk.pcm_i16), 800);
            } else {
                drop(work);
            }
            assert!(decision.changed().await.is_err());
            assert!(decision.borrow().is_none());
            assert!(tx.send("late answer".into()).is_err());
        }
    }
    /// Exercise the actual ORT session. The QA runner supplies a public model
    /// directory and a synthetic 16 kHz mono question, never user recordings.
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    #[ignore = "requires SUFLYOR_TEST_GIGAAM and SUFLYOR_TEST_QUESTION"]
    async fn real_decode_yields_to_an_interruption_and_the_next_question() {
        use std::time::{Duration, Instant};
        use tokio::sync::Semaphore;
        let model = shared_gigaam_model(&std::env::var("SUFLYOR_TEST_GIGAAM").unwrap()).unwrap();
        let mut wav =
            hound::WavReader::open(std::env::var("SUFLYOR_TEST_QUESTION").unwrap()).unwrap();
        assert_eq!(wav.spec().sample_rate, TARGET_SAMPLE_RATE);
        assert_eq!(wav.spec().channels, 1);
        let mut audio: Vec<_> = wav.samples::<i16>().map(|v| v.unwrap()).collect();
        audio.extend_from_slice(&[0; 3200]);
        let mut utterance = Utterance {
            samples: audio.clone(),
            had_voice: true,
            silent_run_ms: 200,
            ..Default::default()
        };
        audio.extend_from_slice(&[0; 9600]);
        let reference = gigaam_transcribe(&model, &audio).unwrap();
        assert!(!reference.is_empty());
        let (offered, mut previews) = mpsc::unbounded_channel();
        let plan = Plan {
            enabled: true,
            offer: Some(Arc::new(move |p| {
                offered.send(p).unwrap();
            })),
            last_cost_ms: Arc::default(),
        };
        let slots = Arc::new(Semaphore::new(1));
        let busy = slots.clone().try_acquire_owned().unwrap();
        let start = |utt: &mut Utterance| plan.try_begin(utt, &model, &slots, 3200, 0.0);
        start(&mut utterance);
        assert!(utterance.work.early.is_none());
        drop(busy);
        plan.last_cost_ms.store(501, Ordering::Relaxed);
        start(&mut utterance);
        assert!(utterance.work.early.is_none());
        let text = Work::default()
            .finish(
                model.clone(),
                audio.clone(),
                metadata(),
                plan.cost_monitor(),
            )
            .await
            .unwrap();
        assert_eq!(text, reference);
        assert!(plan.last_cost_ms.load(Ordering::Relaxed) <= 500);
        start(&mut utterance);
        // Polling try_lock here can itself make the non-blocking worker
        // yield. Synchronize with the real lock acquisition instead.
        let entered = &mut utterance.work.early.as_mut().unwrap().entered;
        tokio::time::timeout(Duration::from_secs(3), entered)
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(slots.available_permits(), 0);
        let cancelled_at = Instant::now();
        utterance.work.extend(rms_i16(&[90; 3200]), 0);
        let available = tokio::time::timeout(Duration::from_secs(2), slots.acquire())
            .await
            .unwrap()
            .unwrap();
        eprintln!(
            "ORT slot released in {:?} after cancelling",
            cancelled_at.elapsed()
        );
        drop(available);
        assert!(previews.try_recv().is_err());
        start(&mut utterance);
        let mut next = tokio::time::timeout(Duration::from_secs(3), previews.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(next.commit.borrow().is_none());
        assert_eq!(reference, next.text);
        assert_eq!(
            utterance.work.confirmed(&audio, metadata()).await,
            Some(reference)
        );
        next.commit.changed().await.unwrap();
        assert_eq!(*next.commit.borrow(), Some(42));
        assert_eq!(slots.available_permits(), 1);

        // Simulate playback between the ingestion gate and a late recognition
        // result. Keep the buffer live and wait until every offerer has exited.
        utterance.work = Work::default();
        plan.last_cost_ms.store(0, Ordering::Relaxed);
        crate::tts::set_host_playback_active(true);
        start(&mut utterance);
        drop(plan);
        let leaked = tokio::time::timeout(Duration::from_secs(3), previews.recv()).await;
        crate::tts::set_host_playback_active(false);
        assert!(leaked.unwrap().is_none());
        assert!(!utterance.work.early.unwrap().rx.is_empty());
        assert_eq!(slots.available_permits(), 1);
    }
}
