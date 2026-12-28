//! Experimental local-only work. A hypothesis is not a transcript. Only the
//! original VAD gate can promote a recognition, and only for identical PCM.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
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
        if state.end.is_some() && last.iter().any(|&s| s != 0) {
            state.end = None;
            state.claim = None;
            log::info!("live-bench discard continuation");
        }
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
        if quiet == 0
            || state.end.is_some()
            || !last.iter().all(|&s| s == 0)
            || self.elapsed.load(Ordering::Relaxed) > 500
            || quiet >= VAD_HANG_MS
        {
            return;
        }
        let tail = (VAD_HANG_MS - quiet) as usize * TARGET_SAMPLE_RATE as usize / 1000;
        let len = utt.samples.len() + tail;
        if len >= SYSTEM_MAX_UTTERANCE_SEC as usize * TARGET_SAMPLE_RATE as usize {
            return;
        }
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            return;
        };
        let mut pcm = utt.samples.clone();
        pcm.resize(len, 0);
        if !buffer_likely_speech(&pcm) {
            return;
        }
        let (tx, rx) = oneshot::channel();
        state.end = Some(Early { len, rx });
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
            if let Some(offer) = offer {
                offer(Preview {
                    text: text.clone(),
                    prefix: false,
                    commit,
                });
            }
            let _ = tx.send(text);
        });
    }
}

struct Early {
    len: usize,
    rx: oneshot::Receiver<String>,
}

#[derive(Default)]
pub(super) struct Work {
    features: Option<oneshot::Receiver<PreparedPrefix>>,
    end: Option<Early>,
    claim: Option<watch::Sender<Option<u64>>>,
    first: Option<oneshot::Receiver<String>>,
    samples_taken: u8,
}

impl Work {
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
                    && !commit.has_changed().is_err()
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
            .filter(|e| e.len == audio.len() && metadata.flush_reason == FlushReason::Silence)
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
                    gigaam_shim::Model::V3(v3) => v3
                        .transcribe_prepared(&f32s, prefix)
                        .map(|out| out.text)
                        .map_err(Into::into),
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
