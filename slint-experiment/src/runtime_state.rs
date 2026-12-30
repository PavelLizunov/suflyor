//! Slint-side runtime state — analog of `src-tauri/src/runtime.rs`
//! `RuntimeState`. Carries everything the overlay-backend ported fns
//! need (transcript, journal, health, last_qa, session_cost) plus
//! Slint-binary-specific bookkeeping (capture handle, in-flight task
//! JoinHandles for cancellation).
//!
//! Design rationale (Phase E1, 2026-05-27):
//!
//! The B2 plan deferred porting `RuntimeState` itself to overlay-backend
//! (would have meant a 25-field shared crate addition for one private
//! mutex). Instead each binary maintains its OWN runtime state with
//! the same shape — the trait-boundary contract is the `*Inputs` /
//! `*Outcome` structs in `overlay_backend::runtime`.
//!
//! Threading model:
//! - UI thread (Slint event loop) reads/writes via `lock()`.
//! - Tokio worker threads read/writes via `lock()` from inside
//!   spawned tasks (transcript forwarder, AI calls).
//! - UI updates from tokio side go through
//!   `slint::invoke_from_event_loop(...)` because Slint property
//!   setters must run on the main thread.

use overlay_backend::audio::{AudioSource, CaptureHandle, TranscriptLine};
use overlay_backend::health::HealthSignals;
use overlay_backend::journal::Journal;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

/// Only used by the local live-answer trial. A new accepted question lets
/// the old one finish a line. An explicit retraction closes *both* channels,
/// including the one still held by tasks and windows waiting to be shown.
pub(crate) struct LiveAnswers {
    pub admitted: tokio::sync::watch::Sender<()>,
    pub revision: tokio::sync::watch::Sender<()>,
}

/// Slint-binary equivalent of src-tauri's `RuntimeState`. Owns the
/// rolling transcript + the active session's journal + the audio
/// capture handle + tokio JoinHandles for cancellation.
#[derive(Default)]
pub struct SlintRuntime {
    /// Active audio capture handle. `None` when no session is running.
    /// Dropping it signals the WASAPI thread to stop.
    pub capture: Option<CaptureHandle>,

    /// PCM copied from the already-owned session system stream for one explicit
    /// bar probe/PTT hold. `None` means no consumer; bounded by the session
    /// helper to 30 seconds at 16 kHz so the realtime forwarder never blocks.
    pub system_audio_collector: Option<Vec<i16>>,

    /// Rolling transcript window — capped at `TRANSCRIPT_MAX_LINES`
    /// (80) entries. Append-only; oldest evicted on overflow.
    pub transcript: VecDeque<TranscriptLine>,
    pub transcript_revision: u64,

    /// v0.12.0 — FULL session transcript. Unlike the 80-line rolling
    /// window above, this accumulates EVERY line of the active session
    /// (bounded at `FULL_TRANSCRIPT_MAX_LINES`) so the Summary button
    /// covers the whole meeting, not just the tail. Cleared on session
    /// START — deliberately NOT on stop, so the button keeps working
    /// between Стоп and the next Старт.
    pub full_transcript: VecDeque<TranscriptLine>,

    /// True once `full_transcript` overflowed and dropped its oldest
    /// lines — the summary then covers the recent majority, not 100%.
    pub full_transcript_truncated: bool,

    /// Last successful AI question shown to the user. Reask reads
    /// this for the F3 "reask the reask" flow.
    pub last_question: Option<String>,

    /// Last successful AI answer (raw markdown). Reask wraps it.
    pub last_answer: Option<String>,

    /// Cumulative session cost in microcents (1e-8 USD). Updated
    /// after every AI call via the shim writeback pattern from
    /// the ported fns (`ReaskOutcome.cost_microcents_delta` etc.).
    pub session_cost_microcents: u64,

    /// Active session's journal handle. `None` between sessions
    /// (or when journal open failed). Cloned cheaply (Arc-backed)
    /// into transcript-forwarder + per-port `*Inputs` snapshots.
    pub journal: Option<Journal>,

    pub semantic_session: Option<overlay_backend::semantic_engine::live::LiveSemanticSession>,
    // Kept distinct so automatic delivery never exposes a second manual queue.
    pub(crate) auto_semantic: Option<overlay_backend::semantic_engine::live::LiveSemanticSession>,
    pub(crate) semantic_skip_mic: bool,

    /// v0.18.6 — the current session's id (the journal-file stem), set at
    /// session start and — like `full_transcript` — deliberately kept across
    /// Стоп until the next Старт overwrites it. The Summary button keys the
    /// persisted conspect by this id so a re-press / retry resumes the SAME
    /// session's summary instead of re-mapping or starting over. `None` only
    /// before the first session of the run.
    pub current_session_id: Option<String>,

    /// Health-signals Arc shared with audio + STT + AI pipelines.
    /// Each subsystem bumps its `last_*_ok_ms` atomic on success;
    /// the 2-second health-emitter task snapshots + emits to UI.
    pub health: Arc<HealthSignals>,

    /// JoinHandle of the transcript-forwarder task spawned by
    /// `start_session`. Aborted on session stop or restart.
    pub transcript_task: Option<tokio::task::JoinHandle<()>>,

    /// JoinHandle of the in-flight F9 ask task (if any). Aborted
    /// on rapid F9 re-press so responses don't stack.
    pub ai_task: Option<tokio::task::JoinHandle<()>>,

    /// Independent manual asks share cancellation only at a session boundary,
    /// never when another question is asked. Dropping the sender cancels waiters.
    pub(crate) session_requests: Option<tokio::sync::watch::Sender<()>>,

    /// JoinHandle of the 2-second health emitter ticker. Aborted
    /// on session stop so it doesn't fire against stale state.
    pub health_task: Option<tokio::task::JoinHandle<()>>,

    /// User choices survive a session restart and changes of audio device.
    pub mic_muted: bool,
    pub system_muted: bool,
    /// Stop takes effect before the background task can finish opening a device.
    pub capture_stopping: bool,

    /// v0.22.0 — true while the session is PAUSED. The audio forwarder + the
    /// transcript forwarder drop their input while set, so nothing is recorded
    /// or transcribed and no auto-tiles fire — but the session stays LIVE: the
    /// recorder WAVs are NOT finalised (Resume appends to the SAME files), the
    /// journal stays open, and `current_session_id` is kept, so Resume
    /// continues the SAME session rather than starting a new one. Manual F9
    /// still answers from the accumulated transcript (by design). Reset to
    /// false on session start; toggled by the bar Pause chip.
    pub paused: bool,

    /// v0.22.0 — the session's auto-generated short title (or user-edited
    /// later), or `None` until the namer produces one. The bar's tick poll
    /// mirrors this into the `session-name` UI property. Reset on session start.
    pub session_name: Option<String>,

    /// v0.22.0 — one-shot latch so the FIRST session name fires at most once.
    /// Set when claimed; reset on session start.
    pub session_name_requested: bool,

    /// v0.22.0 — unix-ms of the most recent transcript line. The auto-namer's
    /// re-gen path reads the gap before a line (a lull) to time a refresh.
    pub last_transcript_ms: u128,

    /// v0.22.0 — unix-ms when the name was last (re)generated; 0 before the
    /// first name. The re-gen throttle measures its interval from here.
    pub session_name_at_ms: u128,

    /// Number of lines from the last naming attempt still in the buffer.
    pub session_name_at_len: usize,

    /// v0.22.0 — true while a namer task (first-shot or re-gen) is in flight, so
    /// at most one runs at a time.
    pub session_name_inflight: bool,

    /// One entry per accepted automatic question, shared by dedup and rate limiting.
    pub(crate) recent_questions: VecDeque<(String, Instant)>,

    /// QA cache for the auto-detector — keys are model+lang+ctx-
    /// hashed question prefixes; values are (answer, insert
    /// timestamp). TTL 10 min, bounded at 256 entries.
    pub qa_cache: HashMap<String, (String, Instant)>,

    /// Pending screenshot data URL — stashed by the screenshot
    /// helper, consumed (taken) on the next F9 ask. None when no
    /// screenshot is pending.
    pub last_screenshot: Option<String>,

    /// Rolling speech-coach window — last 60 seconds of mic-only
    /// (timestamp_ms, words, fillers) tuples. Drives the WPM +
    /// filler-density labels in the overlay.
    pub speech_window: VecDeque<(u64, u32, u32)>,

    /// One-shot guard so the meeting-ending detector emits
    /// `meeting:ending` exactly once per session.
    pub meeting_ending_emitted: bool,

    /// E9 — session generation, bumped on every start/stop. Auto-tile
    /// detector tasks capture it at spawn time and bail after their (long)
    /// AI call if it changed, so a call that outlives its session can't
    /// spawn a stray tile or bill its cost onto the next session.
    pub session_gen: u64,
    pub(crate) pending_preview: Option<overlay_backend::ai::PreparedLiveRequest>,
    pub(crate) live_answers: Option<LiveAnswers>,

    /// V0.8.0 (Поток A) — unix-ms of the last AI-error notice tile spawned by
    /// the auto-tile path. Debounce: during a sustained AI outage the detector
    /// fires once per transcript line, so without this the user would get one
    /// error tile per line. We spawn at most one error tile per
    /// `AI_ERROR_TILE_DEBOUNCE_MS`. Zero = none spawned yet.
    pub last_ai_error_tile_ms: u64,

    /// Suflyor E2 — latch for the mic-down notice tile emitted by the health
    /// ticker (see `slint_session::mic_notice_decision`): ONE generic tile per
    /// failure episode instead of one per 2s tick. Set when the notice spawns;
    /// cleared when the mic health reads "ok" again and on session start/stop.
    pub mic_down_notified: bool,
}

impl SlintRuntime {
    pub(crate) fn accepts_audio(&self, source: AudioSource) -> bool {
        !self.paused
            && !self.capture_stopping
            && match source {
                AudioSource::Mic => !self.mic_muted,
                AudioSource::System => !self.system_muted,
            }
    }

    pub(crate) fn abort_session_tasks(&mut self) {
        for handle in [
            &mut self.transcript_task,
            &mut self.ai_task,
            &mut self.health_task,
        ] {
            if let Some(task) = handle.take() {
                task.abort();
            }
        }
    }

    pub fn active_semantic(
        &self,
    ) -> Option<&overlay_backend::semantic_engine::live::LiveSemanticSession> {
        self.semantic_session
            .as_ref()
            .or(self.auto_semantic.as_ref())
    }

    pub fn update_semantic_mic_gate(&mut self, skip_mic: bool) {
        if self.semantic_skip_mic != skip_mic {
            self.semantic_skip_mic = skip_mic;
            if let Some(semantic) = self.active_semantic() {
                semantic.invalidate_pending();
            }
        }
    }

    /// Manual asks can run outside recording. Stop and the next successful
    /// Start both invalidate the captured generation.
    pub fn accepts_request(&self, generation: u64) -> bool {
        self.session_gen == generation && !self.capture_stopping
    }

    pub fn session_request_scope(&mut self) -> tokio::sync::watch::Receiver<()> {
        self.session_requests
            .get_or_insert_with(|| tokio::sync::watch::channel(()).0)
            .subscribe()
    }

    /// Cancel at the UI boundary, before the background stop can wait
    /// for capture startup, device cleanup or a journal flush.
    pub fn begin_stop(&mut self) {
        self.capture_stopping = true;
        self.cancel_session_requests();
    }

    pub fn cancel_session_requests(&mut self) {
        self.pending_preview = None;
        self.live_answers = None;
        self.session_requests = None;
    }
}

/// Drop the whole pending request on Stop/Start, including its provider receiver.
/// Completion between session boundaries leaves independent asks unaffected.
pub async fn until_session_changes<F: std::future::Future>(
    mut scope: tokio::sync::watch::Receiver<()>,
    request: F,
) -> Option<F::Output> {
    tokio::select! {
        biased;
        _ = scope.changed() => None,
        result = request => Some(result),
    }
}

/// Convenience alias matching src-tauri's `SharedRuntime`.
pub type SharedSlintRuntime = Arc<Mutex<SlintRuntime>>;

/// Construct a fresh, empty `SharedSlintRuntime`.
#[must_use]
pub fn shared_runtime() -> SharedSlintRuntime {
    Arc::new(Mutex::new(SlintRuntime::default()))
}

/// Convenience: lock + return MutexGuard, unwrapping poison errors
/// the same way the existing AppState code does. The Slint binary's
/// pattern (see `overlay_host.rs::on_mic_toggle_clicked`) treats a
/// poisoned mutex as "thread died; salvage the data" rather than
/// propagating up to the UI thread.
pub fn lock(rt: &SharedSlintRuntime) -> std::sync::MutexGuard<'_, SlintRuntime> {
    match rt.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Rolling transcript cap — matches src-tauri's value to keep
/// reask/auto-detector behavior identical across binaries.
pub const TRANSCRIPT_MAX_LINES: usize = 80;

/// Hard bound for the full-session transcript backing the Summary
/// feature (v0.12.0). v0.17.0 (план B, 7-8h workdays): 4000 → 20000
/// lines — covers a full 8+ hour day of active conversation at a few
/// MB of RAM, while still bounding a forgotten running session.
/// Overflow drops the OLDEST lines (the summary keeps covering the
/// recent majority) and raises `full_transcript_truncated`.
pub const FULL_TRANSCRIPT_MAX_LINES: usize = 20000;

/// Push a transcript line into BOTH transcript buffers, evicting
/// oldest on overflow. Caller already holds the rt lock. Single choke
/// point — every STT line flows through here, so the Summary
/// accumulator can't drift from the rolling window.
pub fn push_transcript_line(rt: &mut SlintRuntime, line: TranscriptLine) {
    rt.transcript_revision = rt.transcript_revision.wrapping_add(1);
    rt.full_transcript.push_back(line.clone());
    while rt.full_transcript.len() > FULL_TRANSCRIPT_MAX_LINES {
        rt.full_transcript.pop_front();
        rt.session_name_at_len = rt.session_name_at_len.saturating_sub(1);
        rt.full_transcript_truncated = true;
    }
    push_rolling_line(&mut rt.transcript, line);
}

pub(crate) fn push_rolling_line(history: &mut VecDeque<TranscriptLine>, line: TranscriptLine) {
    history.push_back(line);
    while history.len() > TRANSCRIPT_MAX_LINES {
        history.pop_front();
    }
}

/// Return the shared user-facing reason when the session has reached its cap.
/// ASCII operators avoid tofu in the skia-rendered notice tile.
#[must_use]
pub fn cost_cap_reason(cap_usd: f64, current_microcents: u64) -> Option<String> {
    if cap_usd <= 0.0 {
        return None;
    }
    let current_usd = overlay_backend::ai::microcents_to_usd(current_microcents);
    if current_usd >= cap_usd {
        Some(format!(
            "over budget: ${current_usd:.4} spent >= ${cap_usd:.2} (Settings -> Max cost per session)"
        ))
    } else {
        None
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests need .expect() for invariant-violation messages on Option/Result; runtime code stays strict"
)]
mod tests {
    use super::*;
    use overlay_backend::audio::AudioSource;

    #[test]
    fn shared_runtime_starts_empty() {
        let rt = shared_runtime();
        let s = lock(&rt);
        assert!(s.transcript.is_empty());
        assert!(s.last_question.is_none());
        assert!(s.last_answer.is_none());
        assert_eq!(s.session_cost_microcents, 0);
        assert!(s.journal.is_none());
        assert!(s.capture.is_none());
        assert!(!s.mic_muted);
    }

    #[tokio::test]
    async fn session_boundary_cancels_independent_requests_but_not_the_next_scope() {
        let mut state = SlintRuntime::default();
        let generation = state.session_gen;
        let first = state.session_request_scope();
        let second = state.session_request_scope();
        assert!(state.accepts_request(generation));
        assert!(!state.accepts_request(generation + 1));
        assert!(!first.has_changed().unwrap());
        assert!(!second.has_changed().unwrap());

        state.begin_stop();
        assert_eq!(state.session_gen, generation);
        assert!(!state.accepts_request(generation));
        assert!(first.has_changed().is_err());
        assert!(second.has_changed().is_err());
        // Cancellation wins even if the old provider result is already ready.
        assert_eq!(until_session_changes(first, async { 1 }).await, None);
        assert_eq!(until_session_changes(second, async { 2 }).await, None);

        state.capture_stopping = false;
        state.session_gen += 1;
        assert!(!state.accepts_request(generation));
        assert!(state.accepts_request(generation + 1));
        let next = state.session_request_scope();
        assert_eq!(until_session_changes(next, async { 3 }).await, Some(3));
        let pending = state.session_request_scope();
        let task = tokio::spawn(until_session_changes(pending, std::future::pending::<()>()));
        state.cancel_session_requests();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap(),
            None
        );
    }

    #[test]
    fn push_transcript_line_caps_at_max() {
        let rt = shared_runtime();
        let mut s = lock(&rt);
        for i in 0..(TRANSCRIPT_MAX_LINES + 5) {
            push_transcript_line(
                &mut s,
                TranscriptLine {
                    source: AudioSource::Mic,
                    text: format!("line {i}"),
                    timestamp_ms: i as u64,
                },
            );
        }
        assert_eq!(s.transcript.len(), TRANSCRIPT_MAX_LINES);
        // Newest 80 lines survive — first surviving line should be
        // "line 5" (the first 5 were evicted).
        let first = &s.transcript.front().expect("non-empty").text;
        assert_eq!(first, "line 5");
        let last = &s.transcript.back().expect("non-empty").text;
        assert_eq!(last, &format!("line {}", TRANSCRIPT_MAX_LINES + 4));
        // v0.12.0 — the Summary accumulator kept EVERYTHING (85 < 4000)
        // even though the rolling window evicted the first 5.
        assert_eq!(s.full_transcript.len(), TRANSCRIPT_MAX_LINES + 5);
        assert!(!s.full_transcript_truncated);
        let full_first = &s.full_transcript.front().expect("non-empty").text;
        assert_eq!(full_first, "line 0");
    }

    #[test]
    fn full_transcript_caps_at_max_and_flags_truncation() {
        let rt = shared_runtime();
        let mut s = lock(&rt);
        for i in 0..(FULL_TRANSCRIPT_MAX_LINES + 5) {
            if i == FULL_TRANSCRIPT_MAX_LINES {
                s.session_name_at_len = s.full_transcript.len();
            }
            push_transcript_line(
                &mut s,
                TranscriptLine {
                    source: AudioSource::System,
                    text: format!("line {i}"),
                    timestamp_ms: i as u64,
                },
            );
        }
        assert_eq!(s.full_transcript.len(), FULL_TRANSCRIPT_MAX_LINES);
        assert_eq!(s.full_transcript.len() - s.session_name_at_len, 5);
        assert!(s.full_transcript_truncated);
        // Oldest dropped — coverage shifted to the recent majority.
        let first = &s.full_transcript.front().expect("non-empty").text;
        assert_eq!(first, "line 5");
    }

    #[test]
    fn cost_cap_reason_covers_boundaries_and_ui_text() {
        assert!(cost_cap_reason(0.0, 100_000_000).is_none());
        assert!(cost_cap_reason(-1.0, 100_000_000).is_none());
        assert!(cost_cap_reason(1.0, 99_999_999).is_none());
        let reason = cost_cap_reason(1.0, 100_000_000).expect("at cap");
        assert!(reason.contains("$1.0000 spent >= $1.00"));
        assert!(reason.contains("Settings -> Max cost per session"));
    }
}
