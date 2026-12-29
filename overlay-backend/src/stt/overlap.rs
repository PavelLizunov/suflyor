//! Overlap local work with the normal VAD hang time. A prediction is never
//! a transcript. Only the original, gated audio can authorize its reuse.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::{oneshot, watch};

pub struct Preview {
    pub text: String,
    /// A segment id confirms the exact PCM. Closing without one revokes it.
    pub commit: watch::Receiver<Option<u64>>,
}
pub type Offer = Arc<dyn Fn(Preview) + Send + Sync>;

pub(super) struct Plan {
    enabled: bool,
    offer: Option<Offer>,
    last_cost_ms: Arc<AtomicU64>,
}

impl Plan {
    pub(super) fn new(offer: Option<Offer>) -> Self {
        Self {
            enabled: std::env::var("SUFLYOR_LIVE_OVERLAP").as_deref() == Ok("1")
                && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4),
            offer,
            last_cost_ms: Arc::default(),
        }
    }

    pub(super) fn active(&self) -> bool {
        self.enabled
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    pub(super) fn try_begin(
        &self,
        utt: &mut Utterance,
        model: &SharedGigaamModel,
        slots: &Arc<tokio::sync::Semaphore>,
        last: &[i16],
    ) {
        if !utt.had_voice
            || utt.work.early.is_some()
            || utt.work.attempts >= 2
            || self.last_cost_ms.load(Ordering::Relaxed) > 500
        {
            return;
        }
        let Some(size) = predicted_len(utt.samples.len(), utt.silent_run_ms, last) else {
            return;
        };
        // No queue, no second model. A real recognition always comes first.
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            return;
        };
        let mut pcm = Vec::with_capacity(size);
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
        let (claim, commit) = watch::channel(None);
        let incomplete = Arc::new(AtomicBool::new(false));
        utt.work.attempts += 1;
        utt.work.early = Some(Early {
            predicted: predicted.clone(),
            incomplete: incomplete.clone(),
            claim,
            rx,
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
                Ok(mut model) => model.cancellable(&float_samples(&predicted), &options),
                Err(_) => return,
            };
            drop(permit);
            let cost = start.elapsed().as_millis() as u64;
            last_cost.store(cost, Ordering::Relaxed);
            log::debug!("STT predecode cost={cost} ms cancelled={}", tx.is_closed());
            let Ok(text) = result else { return };
            if is_likely_hallucination(&text) || tx.is_closed() {
                return;
            }
            let open = incomplete_tail(&text);
            incomplete.store(open, Ordering::Release);
            // Context lookup or a busy answer model must not delay the transcript.
            if tx.send(text.clone()).is_ok() && !open && !commit.has_changed().unwrap_or(true) {
                if let Some(offer) = offer {
                    offer(Preview { text, commit });
                }
            }
        });
    }
}

fn predicted_len(heard: usize, quiet_ms: u64, last: &[i16]) -> Option<usize> {
    if !(200..VAD_HANG_MS).contains(&quiet_ms)
        || last.is_empty()
        || last.len() > heard
        || last.iter().any(|&s| s != 0)
    {
        return None;
    }
    let size = heard
        .checked_add(((VAD_HANG_MS - quiet_ms) * TARGET_SAMPLE_RATE as u64 / 1000) as usize)?;
    (size < SYSTEM_MAX_UTTERANCE_SEC as usize * TARGET_SAMPLE_RATE as usize).then_some(size)
}

fn incomplete_tail(text: &str) -> bool {
    if crate::semantic_engine::speech_needs_continuation(text) {
        return true;
    }
    // Common case where the speaker has supplied a pronoun but no predicate.
    let lower = text.to_lowercase();
    let mut words = lower
        .split(|c: char| !c.is_alphanumeric())
        .rev()
        .filter(|w| !w.is_empty());
    let pronoun = words.next();
    matches!(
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
    incomplete: Arc<AtomicBool>,
    claim: watch::Sender<Option<u64>>,
    rx: oneshot::Receiver<String>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    _cancel: CancelRun,
}

#[derive(Default)]
pub(super) struct Work {
    early: Option<Early>,
    attempts: u8,
}

impl Work {
    pub(super) fn cancel(&mut self) {
        self.early = None;
    }

    pub(super) fn extend(&mut self, chunk: &AudioChunk) {
        if self.early.is_some() && chunk.pcm_i16.iter().any(|&s| s != 0) {
            self.cancel();
        }
    }

    pub(super) fn wait_for_continuation(&self, quiet_ms: u64, audio: &[i16]) -> bool {
        (VAD_HANG_MS..2000).contains(&quiet_ms)
            && self.early.as_ref().is_some_and(|e| {
                e.incomplete.load(Ordering::Acquire)
                    && audio
                        .strip_prefix(e.predicted.as_slice())
                        .is_some_and(|extra| extra.iter().all(|&s| s == 0))
            })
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
        self,
        model: SharedGigaamModel,
        audio: Vec<i16>,
        metadata: TranscriptMetadata,
    ) -> Result<String> {
        if let Some(text) = self.confirmed(&audio, metadata).await {
            log::debug!("STT reused identical recognition");
            return Ok(text);
        }
        tokio::task::spawn_blocking(move || gigaam_transcribe(&model, &audio))
            .await
            .context("gigaam task join")?
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn an_open_clause_is_not_a_completed_question() {
        for text in [
            "Как запустить, если",
            "Сколько будет, если её?",
            "What if it...",
        ] {
            assert!(incomplete_tail(text), "{text}");
        }
        for text in [
            "Что если её нельзя закрывать?",
            "What if it fails?",
            "Какая столица Германии?",
        ] {
            assert!(!incomplete_tail(text), "{text}");
        }
    }

    #[test]
    fn skip_noise_short_silence_and_forced_cuts() {
        assert_eq!(predicted_len(32000, 200, &[0; 3200]), Some(41600));
        for (n, ms, sample) in [
            (32000, 0, 0),
            (32000, 199, 0),
            (32000, 800, 0),
            (32000, 200, 1),
            (32000, 200, -1),
            (150400, 200, 0),
            (usize::MAX, 200, 0),
        ] {
            assert_eq!(predicted_len(n, ms, &[sample]), None);
        }
    }

    fn pending() -> (Work, oneshot::Sender<String>, watch::Receiver<Option<u64>>) {
        let (tx, rx) = oneshot::channel();
        let (claim, decision) = watch::channel(None);
        let early = Early {
            predicted: Arc::new(vec![52, -12, 0, 0]),
            incomplete: Arc::default(),
            rx,
            claim,
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            _cancel: CancelRun(Arc::new(ort::session::RunOptions::new().unwrap())),
        };
        (
            Work {
                early: Some(early),
                attempts: 1,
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
    fn only_extend_an_open_clause_for_a_bounded_time() {
        let (work, _, _) = pending();
        let pcm = [52, -12, 0, 0, 0];
        assert!(!work.wait_for_continuation(800, &pcm));
        work.early
            .as_ref()
            .unwrap()
            .incomplete
            .store(true, Ordering::Release);
        assert!(work.wait_for_continuation(800, &pcm[..4]));
        assert!(work.wait_for_continuation(1600, &pcm));
        assert!(!work.wait_for_continuation(2000, &pcm));
        assert!(!work.wait_for_continuation(800, &pcm[..3]));
        assert!(!work.wait_for_continuation(800, &[52, -12, 0, 0, -1]));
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
            work.extend(&chunk);
            assert!(!tx.is_closed());
            if more {
                chunk.pcm_i16[1] = -1;
                work.extend(&chunk);
            } else {
                drop(work);
            }
            assert!(decision.changed().await.is_err());
            assert!(decision.borrow().is_none());
            assert!(tx.send("late answer".into()).is_err());
        }
    }
}
