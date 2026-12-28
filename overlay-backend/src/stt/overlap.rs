//! Experimental local-only work. A hypothesis is not a transcript. Only the
//! original VAD gate can promote a recognition, and only for identical PCM.
use super::silent_tail::SilentTail;
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use tokio::sync::{oneshot, watch};
use transcribe_rs::onnx::gigaam::PreparedPrefix;

pub struct Preview {
    pub text: String,
    pub prefix: bool,
    /// Only an identical final recognition can set this to its segment ID.
    /// Closure without an ID revokes the proposal.
    pub commit: watch::Receiver<Option<u64>>,
}
pub type Offer = Arc<dyn Fn(Preview) + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Normal,
    Features,
    Silence,
    Draft,
    Late,
}

pub(super) struct Plan {
    mode: Mode,
    offer: Option<Offer>,
    elapsed: Arc<AtomicU64>,
    start_after_ms: u64,
    hold_pauses: bool,
}

impl Plan {
    pub(super) fn new(offer: Option<Offer>) -> Self {
        let mode = match std::env::var("SUFLYOR_LIVE_MODE").as_deref() {
            Ok("prepare") => Mode::Features,
            Ok("silence") => Mode::Silence,
            Ok("draft") => Mode::Draft,
            Ok("late") => Mode::Late,
            _ => Mode::Normal,
        };
        Self {
            mode,
            offer,
            elapsed: Arc::default(),
            hold_pauses: std::env::var("SUFLYOR_QA_LIVE_JOIN").as_deref() == Ok("1"),
            start_after_ms: match std::env::var("SUFLYOR_QA_LIVE_START").as_deref() {
                Ok("edge") => 0,
                Ok("400") => 400,
                Ok("600") => 600,
                _ => 200,
            },
        }
    }

    pub(super) fn observe(
        &self,
        utt: &mut Utterance,
        model: &SharedGigaamModel,
        slots: &Arc<tokio::sync::Semaphore>,
        flushing: bool,
        last: &[i16],
    ) {
        if self.mode == Mode::Normal || !utt.had_voice {
            return;
        }
        let state = &mut utt.work;
        state.note_extension(last);
        if flushing || utt.samples.len() < TARGET_SAMPLE_RATE as usize {
            return;
        }
        let quiet = utt.silent_run_ms;
        if self.mode == Mode::Features {
            if quiet >= 200 && state.features.is_none() {
                let (tx, rx) = oneshot::channel();
                state.features = Some(rx);
                let pcm = utt.samples.clone();
                tokio::task::spawn_blocking(move || {
                    if !tx.is_closed() {
                        let _ = tx.send(PreparedPrefix::new(float_samples(&pcm)));
                    }
                });
            }
            return;
        }
        // At most two snapshots during speech, never a queue of partial decodes.
        if self.mode == Mode::Draft && quiet == 0 && self.offer.is_some() {
            state.prefix(
                &utt.samples,
                utt.speech_end_ts_ms.saturating_sub(utt.start_ts_ms),
                model,
                slots,
                &self.offer,
            );
        }
        if quiet < self.start_after_ms
            || state.end.is_some()
            || state.ends_started >= 2
            || self.elapsed.load(Ordering::Relaxed) > 500
            || quiet >= VAD_HANG_MS
        {
            return;
        }
        let last = if quiet == 0 {
            let Some(trailing) = SilentTail::silence(last, TARGET_SAMPLE_RATE as usize / 10) else {
                return;
            };
            trailing
        } else {
            last
        };
        let tail = (VAD_HANG_MS - quiet) as usize * TARGET_SAMPLE_RATE as usize / 1000;
        let Some(plan) = SilentTail::predict(
            utt.samples.len(),
            last,
            tail,
            SYSTEM_MAX_UTTERANCE_SEC as usize * TARGET_SAMPLE_RATE as usize,
        ) else {
            return;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            return;
        };
        let mut pcm = utt.samples.clone();
        pcm.resize(plan.padded_len(), 0);
        if !buffer_likely_speech(&pcm) {
            return;
        }
        let (tx, rx) = oneshot::channel();
        state.ends_started += 1;
        let incomplete = Arc::new(AtomicBool::new(false));
        let hold = self.hold_pauses;
        state.end = Some(Early {
            plan,
            rx,
            incomplete: incomplete.clone(),
        });
        let (claim, commit) = watch::channel(None);
        state.claim = Some(claim);
        let model = model.clone();
        let elapsed = self.elapsed.clone();
        let offer = self
            .offer
            .clone()
            .filter(|_| matches!(self.mode, Mode::Draft | Mode::Late));
        tokio::task::spawn_blocking(move || {
            if tx.is_closed() {
                return;
            }
            let start = Instant::now();
            let text = match model.try_lock() {
                Ok(mut model) => model.transcribe_f32(&float_samples(&pcm)),
                Err(_) => return,
            };
            drop(permit);
            let cost = start.elapsed().as_millis() as u64;
            elapsed.store(cost, Ordering::Relaxed);
            log::info!(
                "live-bench local end {} ms cancelled={}",
                cost,
                tx.is_closed()
            );
            let Ok(text) = text else { return };
            if text.trim().is_empty() || is_likely_hallucination(&text) || tx.is_closed() {
                return;
            }
            if hold && incomplete_tail(&text) {
                incomplete.store(true, Ordering::Release);
                let _ = tx.send(text);
                return;
            }
            // A speculative read of context or a busy local server must never
            // block delivery of the recognized text to the regular VAD path.
            if tx.send(text.clone()).is_ok() {
                if let Some(offer) = offer {
                    offer(Preview {
                        text,
                        prefix: false,
                        commit,
                    });
                }
            }
        });
    }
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

struct Early {
    plan: SilentTail,
    incomplete: Arc<AtomicBool>,
    rx: oneshot::Receiver<String>,
}

#[derive(Default)]
pub(super) struct Work {
    features: Option<oneshot::Receiver<PreparedPrefix>>,
    end: Option<Early>,
    claim: Option<watch::Sender<Option<u64>>>,
    first: Option<oneshot::Receiver<String>>,
    samples_taken: u8,
    ends_started: u8,
}

impl Work {
    fn note_extension(&mut self, last: &[i16]) {
        if self.end.is_some() && last.iter().any(|&s| s != 0) {
            self.end = None;
            self.claim = None;
            log::info!("live-bench discard continuation");
        }
    }

    pub(super) fn wait_for_continuation(&self, quiet_ms: u64, audio: &[i16]) -> bool {
        (VAD_HANG_MS..2000).contains(&quiet_ms)
            && self.end.as_ref().is_some_and(|e| {
                e.incomplete.load(Ordering::Acquire)
                    && audio.len() >= e.plan.padded_len()
                    && e.plan.matches(&audio[..e.plan.padded_len()])
                    && audio[e.plan.padded_len()..].iter().all(|&s| s == 0)
            })
    }

    fn prefix(
        &mut self,
        pcm: &[i16],
        ms: u64,
        model: &SharedGigaamModel,
        slots: &Arc<tokio::sync::Semaphore>,
        offer: &Option<Offer>,
    ) {
        if self.samples_taken >= 2 || ms < [1400, 2400][self.samples_taken as usize] {
            return;
        }
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            return;
        };
        let prev = self.first.take().and_then(|mut rx| rx.try_recv().ok());
        let (tx, rx) = oneshot::channel();
        self.first = Some(rx);
        self.samples_taken += 1;
        let (claim, commit) = watch::channel(None);
        self.claim = Some(claim);
        let offer = offer.clone();
        let model = model.clone();
        let audio = pcm.to_vec();
        tokio::task::spawn_blocking(move || {
            if tx.is_closed() {
                return;
            }
            let started = Instant::now();
            let value = match model.try_lock() {
                Ok(mut model) => model.transcribe_f32(&float_samples(&audio)),
                Err(_) => return,
            };
            drop(permit);
            log::info!(
                "live-bench partial {} ms cancelled={}",
                started.elapsed().as_millis(),
                tx.is_closed()
            );
            let Ok(text) = value else { return };
            if let (Some(old), Some(offer)) = (prev, offer) {
                let stable = agreement(&old, &text);
                if stable.split_whitespace().count() >= 2
                    && !tx.is_closed()
                    && commit.has_changed().is_ok()
                {
                    offer(Preview {
                        text: stable,
                        prefix: true,
                        commit,
                    });
                }
            }
            let _ = tx.send(text);
        });
    }

    pub(super) async fn finish(
        mut self,
        model: SharedGigaamModel,
        audio: Vec<i16>,
        metadata: TranscriptMetadata,
    ) -> Result<String> {
        if let Some(early) = self
            .end
            .take()
            .filter(|e| metadata.flush_reason == FlushReason::Silence && e.plan.matches(&audio))
        {
            if let Ok(text) = early.rx.await {
                if let Some(claim) = self.claim.take() {
                    claim.send_replace(Some(metadata.segment_id));
                }
                log::info!("live-bench reused identical recognition");
                return Ok(text);
            }
        }
        self.claim = None;
        let features = self.features.take().and_then(|mut rx| rx.try_recv().ok());
        tokio::task::spawn_blocking(move || {
            let start = Instant::now();
            let value = if let Some(prefix) = features {
                log::info!("live-bench reused complete mel windows");
                let f32s = float_samples(&audio);
                let mut m = model.lock().unwrap_or_else(|p| p.into_inner());
                match &mut *m {
                    gigaam_shim::Model::V3(v3) => match v3.transcribe_prepared(&f32s, prefix) {
                        Ok(out) => Ok(out.text),
                        Err(_) => {
                            log::warn!("live-bench preparation failed, retry full buffer");
                            m.transcribe_f32(&f32s)
                        }
                    },
                    _ => m.transcribe_f32(&f32s),
                }
            } else {
                gigaam_transcribe(&model, &audio)
            };
            log::info!("live-bench final {} ms", start.elapsed().as_millis());
            value
        })
        .await
        .context("gigaam task join")?
    }
}

fn float_samples(audio: &[i16]) -> Vec<f32> {
    audio.iter().map(|&s| f32::from(s) / 32768.0).collect()
}

fn agreement(a: &str, b: &str) -> String {
    let normalize = |s: &str| s.trim_end_matches(['.', ',', '!', '?']).to_lowercase();
    a.split_whitespace()
        .zip(b.split_whitespace())
        .take_while(|(a, b)| normalize(a) == normalize(b))
        .map(|(_, b)| b)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn partial_word_agreement_preserves_only_confirmed_words() {
        assert_eq!(agreement("Can we keep it", "Can we stop?"), "Can we");
        assert_eq!(
            agreement("Как ускорить?", "как ускорить запуск"),
            "как ускорить"
        );
        assert_eq!(agreement("можно оставить", "нельзя оставить"), "");
        assert_eq!(agreement("five seconds", "seven seconds"), "");
        assert_eq!(agreement("пять минут", "five minutes"), "");
    }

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
    fn only_extend_a_real_pause_for_a_bounded_time() {
        let mut work = Work::default();
        assert!(!work.wait_for_continuation(800, &[0; 8]));
        let active = Arc::new(AtomicBool::new(true));
        let (_tx, rx) = oneshot::channel();
        work.end = Some(Early {
            plan: SilentTail::predict(2, &[0], 4, 10).unwrap(),
            rx,
            incomplete: active.clone(),
        });
        assert!(work.wait_for_continuation(800, &[0; 6]));
        assert!(work.wait_for_continuation(1600, &[0; 9]));
        assert!(!work.wait_for_continuation(2000, &[0; 10]));
        assert!(!work.wait_for_continuation(800, &[0; 5]));
        assert!(!work.wait_for_continuation(800, &[0, 0, 0, 0, 0, 1]));
        assert!(!work.wait_for_continuation(1200, &[0, 0, 0, 0, 0, 0, 1]));
        active.store(false, Ordering::Release);
        assert!(!work.wait_for_continuation(800, &[0; 6]));
    }

    #[tokio::test]
    async fn changing_speech_revokes_an_unpublished_result() {
        let (tx, rx) = oneshot::channel();
        let (claim, mut decision) = watch::channel(None);
        let mut work = Work {
            end: Some(Early {
                plan: SilentTail::predict(2, &[0], 4, 10).unwrap(),
                rx,
                incomplete: Arc::default(),
            }),
            claim: Some(claim),
            ..Work::default()
        };
        work.note_extension(&[0, 0]);
        assert!(!tx.is_closed());
        work.note_extension(&[0, -1]);
        assert!(decision.changed().await.is_err());
        assert!(decision.borrow().is_none());
        assert!(tx.send("late answer".into()).is_err());
    }
}
