//! Slint-side session orchestrator — analog of src-tauri's
//! `runtime::start_session` + `stop_session`.
//!
//! The Phase B2 plan deferred these as "binary-specific" entry-point
//! orchestrators. This module is the Slint binary's implementation —
//! it uses the same overlay-backend primitives (audio::start_capture,
//! stt::spawn, Journal::open_new_session) but mutates SlintRuntime
//! instead of src-tauri's SharedRuntime and emits via SlintEvents
//! instead of TauriEvents.
//!
//! Threading:
//! - `start_session` is called from the Slint UI thread (e.g. timer
//!   chip click handler).
//! - It synchronously sets up state + spawns 3 tokio tasks:
//!     1. Transcript forwarder — drains STT receiver, updates rt +
//!        UI, calls auto-detector.
//!     2. Health emitter — 2s ticker that snapshots HealthSignals
//!        atomics + emits `health:update`.
//!     3. (Auto-tile detector spawned per transcript line from #1.)
//! - Tasks store their JoinHandles in SlintRuntime for cancellation
//!   on stop_session / restart.
//!
//! All `events.emit("channel", payload)` calls route through the
//! SlintEvents adapter back to UI property setters via
//! `slint::invoke_from_event_loop`.

use crate::runtime_state::{lock, push_transcript_line, SharedSlintRuntime, SlintRuntime};
use anyhow::{Context, Result};
use overlay_backend::audio::{self, AudioChunk, AudioSource, TranscriptLine};
use overlay_backend::config::{SharedConfig, SttBackendCfg};
use overlay_backend::events::{MonitorHint, RuntimeEvents, TileKind, TileSpec};
use overlay_backend::journal::{now_unix_ms, Journal, JournalEvent};
use overlay_backend::recorder::SessionRecorder;
use overlay_backend::semantic_engine::{
    live::{LiveDecision, LiveOptions, LiveSemanticSession},
    SemanticSource,
};
use overlay_backend::stt;
use overlay_backend::{ai, runtime as backend_runtime};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod draft;

const SESSION_SYSTEM_COLLECTOR_MAX_SAMPLES: usize = audio::TARGET_SAMPLE_RATE as usize * 30;
const AUTO_TILE_MAX_TOKENS: u32 = 4096;
const AUTO_TILE_MAX_TOKENS_MLX: u32 = 384;
/// Shared bound for short live answers and their terms line.
const AUTO_TILE_MAX_TOKENS_FAST: u32 = ai::FAST_ANSWER_MAX_TOKENS;

/// Whether auto tiles use the fast-answer prompt. The managed MLX server
/// keeps its own compact prompt.
fn auto_tile_fast(c: &overlay_backend::config::Config) -> bool {
    c.ai_fast_answers && c.ai_provider != "mlx"
}

/// Bumped by each session start; a keep-loaded loop ends when it changes.
static PRIME_SESSION: AtomicU64 = AtomicU64::new(0);

/// Session start: read the fast-answer system prompt into the local server's
/// cache before the first question, and keep it there during the session.
fn prime_live_prompt(cfg: &SharedConfig) {
    let (endpoint, system) = {
        let c = cfg.read();
        if !auto_tile_fast(&c) || c.ai_provider != "local" || c.deep_lock {
            return;
        }
        let endpoint = c.ai_endpoint(false);
        let (system, _) = backend_runtime::build_fast_auto_tile_prompts_with_format(
            draft::format(&c),
            &backend_runtime::Trigger::Question(String::new()),
            &[],
            "",
            &c.response_language,
            c.live_coaching_tiles_enabled,
        );
        (endpoint, system)
    };
    let base_url = endpoint.base_url.clone();
    ai::local_server::set_hot_prompt(endpoint, system, backend_runtime::FAST_USER_HEAD);
    let session_gen = PRIME_SESSION.fetch_add(1, Ordering::SeqCst) + 1;
    tokio::spawn(async move {
        ai::local_server::detect_kind(&base_url).await;
        ai::local_server::prime_hot_prompt().await;
        // Keep an idle server from unloading the model between questions.
        loop {
            ai::local_server::keep_model_loaded().await;
            tokio::time::sleep(Duration::from_secs(240)).await;
            if PRIME_SESSION.load(Ordering::SeqCst) != session_gen
                || !ai::local_server::hot_prompt_active()
            {
                break;
            }
        }
    });
}
/// The answer so far for a streaming auto tile: `{label, text}`.
pub const AUTO_TILE_STREAM_CHANNEL: &str = "auto-tile:stream";
/// The complete answer for a streaming auto tile: `{label, question, answer,
/// highlights, stealth}`.
pub const AUTO_TILE_FILL_CHANNEL: &str = "auto-tile:fill";
/// Close a streaming auto tile that got no answer: `{label}`.
pub const AUTO_TILE_DROP_CHANNEL: &str = "auto-tile:drop";
/// `TileSpec::source` of the tile that waits for its streamed answer.
pub const AUTO_TILE_STREAM_SOURCE: &str = "auto_tile_stream";
/// How often a streaming auto tile is redrawn.
const AUTO_TILE_STREAM_PUSH: Duration = Duration::from_millis(100);
/// Attempts for an auto-tile answer, as the one-shot call it replaced made.
const AUTO_TILE_AI_ATTEMPTS: u32 = 3;

/// What an auto tile asks: the messages, the token limit, and whether a local
/// model must answer without reasoning (fast answers).
struct AutoTileAsk {
    messages: Vec<ai::ChatMessage>,
    max_tokens: u32,
    no_think: bool,
    prepared: Option<tokio::sync::mpsc::Receiver<ai::AiEvent>>,
    turn: Option<draft::Turn>,
}

const NEXT_QUESTION: &str = "next_question";

/// A slower local model can spend several seconds on extra bullets while
/// another confirmed question is waiting. Finish only on a complete line.
/// Never snip a sentence, a code example or previously displayed words.
fn answer_boundary(answer: &str, delta: &str) -> Option<usize> {
    let (end, _) = delta.split_once('\n')?;
    let len = answer.strip_suffix(delta)?.len() + end.len();
    let prefix = answer.get(..len)?.trim_end();
    let line = prefix
        .lines()
        .last()?
        .trim_end_matches(['*', '_', '”', '»']);
    (!prefix.contains("```")
        && line.ends_with(['.', '!'])
        && !line.ends_with("...")
        && line.chars().any(char::is_alphanumeric))
    .then_some(len)
}

/// A queued local request must not cover an earlier answer with an empty
/// window. Keep the existing event sequence once there is text to show.
#[derive(Default)]
struct StreamTile<'a> {
    label: Option<String>,
    pending: Option<&'a (dyn Fn() -> Option<String> + Sync)>,
}

impl StreamTile<'_> {
    fn open(&mut self) {
        if let Some(spawn) = self.pending.take() {
            self.label = spawn();
        }
    }

    fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    fn reveal(&mut self, answer: &str) {
        if self.pending.is_some()
            && backend_runtime::streaming_answer_text(answer)
                .chars()
                .any(char::is_alphanumeric)
        {
            self.open();
        }
    }
}

/// Stream an auto-tile answer, pushing the text so far into the tile `label`.
/// Returns the answer and the provider's finish reason. A failure before any
/// text arrived is retried after 1 s and 2 s, like the one-shot call this
/// replaced; a stopped or restarted session ends the stream early.
async fn stream_auto_tile_answer(
    endpoint: &ai::AiEndpoint,
    mut ask: AutoTileAsk,
    events: &Arc<dyn RuntimeEvents>,
    tile: &mut StreamTile<'_>,
    rt: &SharedSlintRuntime,
    session_gen: u64,
) -> Result<(String, String)> {
    let mut attempt = 1;
    loop {
        if !lock(rt).accepts_request(session_gen)
            || tile
                .label()
                .is_some_and(|label| !events.tile_request_open(label))
        {
            return Ok((String::new(), "cancelled".into()));
        }
        let from_preview = ask.prepared.is_some();
        let rx = if let Some(rx) = ask.prepared.take() {
            rx
        } else if ai::tools::web_enabled() {
            ai::stream_live_chat_endpoint(
                endpoint.clone(),
                ask.messages.clone(),
                ask.max_tokens,
                ask.no_think,
            )
        } else {
            ai::stream_live_chat_endpoint_plain(
                endpoint.clone(),
                ask.messages.clone(),
                ask.max_tokens,
                ask.no_think,
            )
        };
        let mut answer = String::new();
        let mut frames = backend_runtime::StreamFrames::new(rx, AUTO_TILE_STREAM_PUSH);
        let outcome = loop {
            if tile
                .label()
                .is_some_and(|label| !events.tile_request_open(label))
            {
                return Ok((String::new(), "cancelled".into()));
            }
            // Wake up now and then so a stopped session closes the tile even
            // while the request still waits for its first token.
            let received = tokio::time::timeout(AUTO_TILE_STREAM_PUSH * 5, frames.recv()).await;
            // Stop can race with a word, a redraw or even the final buffered
            // event. Never hand stale text back to the caller in any of them.
            let yield_after_line = {
                let state = lock(rt);
                if !state.accepts_request(session_gen) {
                    return Ok((String::new(), "cancelled".into()));
                }
                if draft::retracted(ask.turn.as_ref()) {
                    return Ok((String::new(), "cancelled".into()));
                }
                ask.turn
                    .as_ref()
                    .is_some_and(|turn| turn.has_changed().unwrap_or_default())
            };
            let next = match received {
                Ok(Some(backend_runtime::StreamUpdate::Event(event))) => Some(event),
                Ok(Some(backend_runtime::StreamUpdate::Repaint)) => {
                    tile.reveal(&answer);
                    if let Some(label) =
                        tile.label().filter(|label| events.tile_request_open(label))
                    {
                        events.emit(
                            AUTO_TILE_STREAM_CHANNEL,
                            serde_json::json!({ "label": label, "text": answer }),
                        );
                    }
                    continue;
                }
                Ok(None) => None,
                Err(_) => continue,
            };
            match next {
                Some(ai::AiEvent::Delta { text }) => {
                    answer.push_str(&text);
                    if yield_after_line {
                        if let Some(len) = answer_boundary(&answer, &text) {
                            answer.truncate(len);
                            return Ok((answer, NEXT_QUESTION.into()));
                        }
                    }
                }
                Some(ai::AiEvent::Tool { name, detail }) => {
                    if let Some(label) = tile.label() {
                        events.emit(
                            AUTO_TILE_STREAM_CHANNEL,
                            serde_json::json!({ "label": label, "text": answer, "tool": name, "detail": detail }),
                        );
                    }
                }
                // A newer question replaced this one before it started.
                Some(ai::AiEvent::Done { reason }) if reason == ai::SUPERSEDED_REASON => {
                    return Ok((String::new(), "cancelled".into()));
                }
                // A connection closed before any text is a failure to retry,
                // as a truncated one-shot reply was.
                Some(ai::AiEvent::Done { reason }) if reason == "eof" && answer.is_empty() => {
                    break Err("AI stream closed without an answer".to_string());
                }
                Some(ai::AiEvent::Done { reason }) => break Ok(reason),
                Some(ai::AiEvent::Error {
                    rate_limit: Some(rate_limit),
                    ..
                }) => {
                    return Err(rate_limit.into());
                }
                Some(ai::AiEvent::Error { message, .. }) => break Err(message),
                Some(_) => {}
                None => break Err("AI stream ended without an answer".to_string()),
            }
        };
        // A revoked/failed local preparation isn't a real provider attempt.
        // Fall through immediately without consuming a retry or its backoff.
        if from_preview && answer.is_empty() {
            continue;
        }
        match outcome {
            Ok(reason) => return Ok((answer, reason)),
            Err(message) => {
                let retry = answer.is_empty()
                    && attempt < AUTO_TILE_AI_ATTEMPTS
                    && !ai::is_permanent_ai_error(&message)
                    && lock(rt).accepts_request(session_gen)
                    && tile
                        .label()
                        .is_none_or(|label| events.tile_request_open(label));
                if !retry {
                    return Err(anyhow::anyhow!(message));
                }
                log_warn(&format!(
                    "auto-tile AI attempt {attempt}/{AUTO_TILE_AI_ATTEMPTS} failed — retrying"
                ));
                tokio::time::sleep(Duration::from_millis(1000 << (attempt - 1))).await;
                attempt += 1;
            }
        }
    }
}

#[must_use]
fn auto_tile_max_tokens(is_mlx: bool) -> u32 {
    if is_mlx {
        AUTO_TILE_MAX_TOKENS_MLX
    } else {
        AUTO_TILE_MAX_TOKENS
    }
}

#[must_use]
fn auto_tile_prompt_hash(
    effective_context: &str,
    recent_transcript: &[String],
    live_coaching: bool,
    is_mlx: bool,
) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    effective_context.hash(&mut hasher);
    recent_transcript.hash(&mut hasher);
    live_coaching.hash(&mut hasher);
    is_mlx.hash(&mut hasher);
    hasher.finish()
}

#[must_use]
fn auto_tile_single_flight_required(is_mlx: bool, every_line: bool) -> bool {
    is_mlx || every_line
}

#[must_use]
fn auto_tile_trigger(
    text: &str,
    every_line: bool,
    trigger_keywords: &str,
) -> Option<backend_runtime::Trigger> {
    if !every_line {
        return backend_runtime::detect_trigger(text, trigger_keywords);
    }
    if !backend_runtime::looks_like_real_speech(text) {
        return None;
    }
    Some(backend_runtime::Trigger::Question(
        backend_runtime::extract_question_candidate(text)
            .unwrap_or_else(|| text.trim().to_string()),
    ))
}

const SYSTEM_AUDIO_OWNER_NONE: u8 = 0;
const SYSTEM_AUDIO_OWNER_AUX: u8 = 1;
const SYSTEM_AUDIO_OWNER_SESSION: u8 = 2;
static SYSTEM_AUDIO_OWNER: AtomicU8 = AtomicU8::new(SYSTEM_AUDIO_OWNER_NONE);
static SYSTEM_AUDIO_SESSION_STUCK: AtomicBool = AtomicBool::new(false);
// ponytail: one process-wide gate; split per provider only if parallel MLX inference becomes safe.
static AUTO_TILE_SINGLE_FLIGHT_STATE: AtomicU64 = AtomicU64::new(0);

struct AutoTilePermit<'a> {
    state: &'a AtomicU64,
    busy_state: u64,
}

impl Drop for AutoTilePermit<'_> {
    fn drop(&mut self) {
        let _ = self.state.compare_exchange(
            self.busy_state,
            self.busy_state & !1,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

// Low bit = busy; upper bits keep the newest session generation even while idle.
fn try_acquire_auto_tile(state: &AtomicU64, session_gen: u64) -> Option<AutoTilePermit<'_>> {
    let busy_state = session_gen.wrapping_shl(1) | 1;
    let mut current = state.load(Ordering::Acquire);
    loop {
        let current_gen = current >> 1;
        if current_gen > session_gen || (current_gen == session_gen && current & 1 == 1) {
            return None;
        }
        match state.compare_exchange_weak(current, busy_state, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some(AutoTilePermit { state, busy_state }),
            Err(observed) => current = observed,
        }
    }
}

/// Exclusive standalone probe/PTT ownership. The active session uses the same
/// atomic state, so no check-then-act gap can open a second Core Audio tap.
pub struct SystemAudioAuxGuard;

impl Drop for SystemAudioAuxGuard {
    fn drop(&mut self) {
        let _ = SYSTEM_AUDIO_OWNER.compare_exchange(
            SYSTEM_AUDIO_OWNER_AUX,
            SYSTEM_AUDIO_OWNER_NONE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

#[must_use]
pub fn try_acquire_system_audio_aux() -> Option<SystemAudioAuxGuard> {
    SYSTEM_AUDIO_OWNER
        .compare_exchange(
            SYSTEM_AUDIO_OWNER_NONE,
            SYSTEM_AUDIO_OWNER_AUX,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .ok()
        .map(|_| SystemAudioAuxGuard)
}

struct SystemAudioSessionStartGuard {
    armed: bool,
}

impl SystemAudioSessionStartGuard {
    fn acquire() -> Result<Self> {
        SYSTEM_AUDIO_OWNER
            .compare_exchange(
                SYSTEM_AUDIO_OWNER_NONE,
                SYSTEM_AUDIO_OWNER_SESSION,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map(|_| {
                SYSTEM_AUDIO_SESSION_STUCK.store(false, Ordering::Release);
                Self { armed: true }
            })
            .map_err(|_| anyhow::anyhow!("system audio capture is busy"))
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SystemAudioSessionStartGuard {
    fn drop(&mut self) {
        if self.armed {
            release_system_audio_session();
        }
    }
}

fn release_system_audio_session() {
    if SYSTEM_AUDIO_SESSION_STUCK.load(Ordering::Acquire) {
        return;
    }
    let _ = SYSTEM_AUDIO_OWNER.compare_exchange(
        SYSTEM_AUDIO_OWNER_SESSION,
        SYSTEM_AUDIO_OWNER_NONE,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

/// Probes and push-to-talk share the native tap with the live session.
pub enum SystemAudioInput {
    Standalone(SystemAudioAuxGuard),
    Session(SystemAudioCollector),
}

/// A delayed Stop from a previous meeting must never take the current buffer.
pub struct SystemAudioCollector {
    rt: Option<SharedSlintRuntime>,
    generation: u64,
}

impl SystemAudioCollector {
    /// A meeting can start on the microphone alone. Only acknowledge
    /// system audio after this hold has collected a system chunk.
    #[cfg(target_os = "linux")]
    pub fn has_samples(&self) -> bool {
        self.rt.as_ref().is_some_and(|rt| {
            let state = lock(rt);
            state.session_gen == self.generation
                && state
                    .system_audio_collector
                    .as_ref()
                    .is_some_and(|samples| !samples.is_empty())
        })
    }

    fn take(&mut self) -> Option<Vec<i16>> {
        let rt = self.rt.take()?;
        let mut state = lock(&rt);
        if state.session_gen != self.generation {
            return None;
        }
        state.system_audio_collector.take()
    }

    pub fn finish(mut self) -> Option<Vec<i16>> {
        self.take()
    }
}

impl Drop for SystemAudioCollector {
    fn drop(&mut self) {
        self.take();
    }
}

pub fn system_audio_input(rt: &SharedSlintRuntime) -> Option<SystemAudioInput> {
    let mut state = lock(rt);
    if state.capture_stopping || state.system_audio_collector.is_some() {
        return None;
    }
    if state.capture.is_none() {
        return try_acquire_system_audio_aux().map(SystemAudioInput::Standalone);
    }
    state.system_audio_collector = Some(Vec::new());
    Some(SystemAudioInput::Session(SystemAudioCollector {
        rt: Some(rt.clone()),
        generation: state.session_gen,
    }))
}

fn collect_system_audio(state: &mut SlintRuntime, chunk: &AudioChunk) {
    if !matches!(chunk.source, AudioSource::System) {
        return;
    }
    if let Some(samples) = state.system_audio_collector.as_mut() {
        let remaining = SESSION_SYSTEM_COLLECTOR_MAX_SAMPLES.saturating_sub(samples.len());
        samples.extend(chunk.pcm_i16.iter().take(remaining).copied());
    }
}

/// Start an audio→STT→transcript session. Drops any prior session
/// first (aborts old tasks + clears state).
///
/// Wire from the Slint binary's session-start trigger (timer chip
/// click, hotkey, or auto-on-launch). Caller MUST be inside a tokio
/// runtime context (the function spawns tasks via tokio::spawn).
///
/// # Errors
/// Returns Err if cfg has empty `groq_api_key` (STT can't run) or
/// `audio::start_capture` fails (WASAPI device problem).
pub fn start_session(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    rt: SharedSlintRuntime,
) -> Result<()> {
    start_session_inner(events, cfg, rt, None, |_| Ok(()))
}

/// Link a new journal to the previous meeting. The UI supplies the context
/// update so that a failed device or STT check never changes the profile.
pub fn start_session_with_recovery(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    rt: SharedSlintRuntime,
    recovered_from: String,
    seed: impl FnOnce(&SharedConfig) -> Result<()>,
) -> Result<()> {
    {
        let state = lock(&rt);
        anyhow::ensure!(
            state.capture.is_none() && state.journal.is_none() && !state.capture_stopping,
            "A session is already active"
        );
    }
    start_session_inner(events, cfg, rt, Some(recovered_from), seed)
}

fn prepare_session_start<T>(
    rt: &SharedSlintRuntime,
    open_capture: impl FnOnce() -> Result<T>,
    on_ready: impl FnOnce() -> Result<()>,
) -> Result<(SystemAudioSessionStartGuard, T)> {
    // A restart must release its previous capture before claiming ownership.
    let prior_capture = {
        let mut s = lock(rt);
        let capture = s.capture.take();
        if capture.is_some() {
            s.system_audio_collector = None;
            s.abort_session_tasks();
        }
        capture
    };
    if prior_capture.is_some() {
        drop(prior_capture);
        release_system_audio_session();
        stt::reset_gigaam_cache();
    }
    let system_audio_owner = SystemAudioSessionStartGuard::acquire()?;
    let capture = open_capture()?;
    anyhow::ensure!(!lock(rt).capture_stopping, "Session start cancelled");
    // Do not hold the runtime lock while saving a recovered profile.
    on_ready()?;

    // A rejected start leaves the stopped session's Summary source intact.
    {
        let mut s = lock(rt);
        s.system_audio_collector = None;
        s.transcript.clear();
        // v0.12.0 — the Summary accumulator resets at session START (not
        // stop) so the Summary button keeps working between Стоп and the
        // next Старт.
        s.full_transcript.clear();
        s.full_transcript_truncated = false;
        // A fresh session always starts un-paused (the bar's Pause chip resets
        // its own AppState flag in the timer handler).
        s.paused = false;
        s.semantic_session = None;
        s.auto_semantic = None;
        // v0.22.0 — clear the previous session's auto-name + its latches/throttle.
        s.session_name = None;
        s.session_name_requested = false;
        s.session_name_inflight = false;
        s.session_name_at_ms = 0;
        s.session_name_at_len = 0;
        s.last_transcript_ms = 0;
        s.session_cost_microcents = 0;
        // Cancel independent manual asks before replacing their session context.
        s.cancel_session_requests();
        // New session generation — invalidates any in-flight auto-tile task
        // from a prior session (it bails post-AI-call on the gen mismatch).
        s.session_gen = s.session_gen.wrapping_add(1);
        s.abort_session_tasks();
        // Reset health atomics so first emit shows "idle" not stale-down.
        s.health.last_audio_frame_ms.store(0, Ordering::Relaxed);
        s.health.last_stt_ok_ms.store(0, Ordering::Relaxed);
        s.health.last_ai_ok_ms.store(0, Ordering::Relaxed);
        // V0.8.0 (Поток A) — also clear the AI-error marker + the error-tile
        // debounce, else a session that ended on an AI failure would open the
        // NEXT session already showing "AI недоступен" (stale err >= ok=0).
        s.health.last_ai_err_ms.store(0, Ordering::Relaxed);
        s.last_ai_error_tile_ms = 0;
        // Suflyor E2 — seed the per-source mic clock with the session start
        // (NOT 0): a mic that fails to open/capture never bumps it, so it ages
        // through the standard 15s/60s thresholds on `snapshot` instead of
        // hiding behind the system loopback; a healthy mic overwrites the seed
        // with its first chunk. Re-arm the mic-down notice for the new session.
        s.health
            .last_mic_frame_ms
            .store(now_unix_ms() as u64, Ordering::Relaxed);
        s.mic_down_notified = false;
        s.speech_window.clear();
        s.meeting_ending_emitted = false;
        s.recent_questions.clear();
        s.qa_cache.clear();
        s.last_question = None;
        s.last_answer = None;
        if let Some(j) = s.journal.take() {
            // Drop the prior session's journal — drops the Arc<mpsc::Tx>
            // which closes the writer task gracefully. (src-tauri side
            // has close_journal_with_summary for the SessionSummary
            // event; we replicate that pattern in stop_session, not here.)
            drop(j);
        }
    }
    Ok((system_audio_owner, capture))
}

fn start_session_inner(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    rt: SharedSlintRuntime,
    recovered_from: Option<String>,
    seed: impl FnOnce(&SharedConfig) -> Result<()>,
) -> Result<()> {
    let (mic_dev, sys_dev, stt_backend, language) = {
        let c = cfg.read();
        (
            c.mic_capture_device(),
            c.system_capture_device(),
            c.stt_backend(),
            c.stt_language.clone(),
        )
    };
    // QA builds may replay transcript lines instead; then no STT is checked.
    let qa_rx = qa_transcript_source();
    if qa_rx.is_none() {
        match &stt_backend {
            SttBackendCfg::Cloud { api_key, .. } if api_key.trim().is_empty() => {
                anyhow::bail!("Groq API key not set in settings (cfg.groq_api_key empty)");
            }
            SttBackendCfg::Subscription { id, processor }
                if id.trim().is_empty() || processor.trim().is_empty() =>
            {
                anyhow::bail!(
                    "Subscription speech has no confirmed processor; choose it again in setup"
                );
            }
            SttBackendCfg::Gigaam { model_dir } => {
                if let Err(e) = stt::validate_gigaam_dir(model_dir) {
                    anyhow::bail!("GigaAM model dir invalid: {e}");
                }
            }
            _ => {}
        }
    }
    // The previous summary and journal survive a rejected configuration,
    // a busy input or a device that fails to open.
    let backend = match &stt_backend {
        SttBackendCfg::Cloud { .. } => "cloud-groq",
        SttBackendCfg::Subscription { .. } => "cloud-subscription",
        SttBackendCfg::Whisper { .. } => "whisper",
        SttBackendCfg::Gigaam { .. } => "gigaam",
    };
    log_info(&format!("stt backend={backend}"));
    enum Input {
        Replay(tokio::sync::mpsc::Receiver<stt::TranscriptEvent>),
        Devices(
            tokio::sync::mpsc::Receiver<AudioChunk>,
            audio::CaptureHandle,
        ),
    }
    let (mut system_audio_owner, input) = prepare_session_start(
        &rt,
        || match qa_rx {
            Some(rx) => Ok(Input::Replay(rx)),
            None => audio::start_capture(mic_dev, sys_dev)
                .context(
                    "audio::start_capture failed (check mic / system audio devices in Settings)",
                )
                .map(|(rx, handle)| Input::Devices(rx, handle)),
        },
        || seed(&cfg),
    )?;
    let whisper_prompt = {
        let c = cfg.read();
        stt::build_whisper_prompt(&c.trigger_keywords, &c.meeting_context)
    };
    events.emit("cost:update", serde_json::json!({ "session_usd": 0.0_f64 }));

    // ===== 3. Open fresh journal =====
    // v0.15.0 — journal retention from config (was hard-coded 100 / 500 MB):
    // 0 = unlimited for either bound.
    let journal = {
        let (keep, max_mb) = {
            let c = cfg.read();
            (
                c.journal_retention_sessions as usize,
                u64::from(c.journal_max_total_mb),
            )
        };
        match Journal::open_new_session_with_limits(keep, max_mb * 1024 * 1024) {
            Ok(j) => j,
            Err(e) => {
                log_warn(&format!("journal open failed: {e:#}"));
                Journal::default()
            }
        }
    };
    {
        let c = cfg.read();
        // v0.22.x — record the RESOLVED live-answer model, not the raw cloud
        // `ai_model` field: on a LOCAL session the latter is the unused cloud
        // default (e.g. claude-sonnet-4-6), which then mislabeled the session in
        // the archive. The per-turn AiRequest already logs this resolved
        // `ep.model`; recording it here keeps the session headline in lock-step.
        let live_model = c.ai_endpoint(false).model;
        journal.write(&JournalEvent::SessionStart {
            unix_ms: now_unix_ms(),
            meeting_context_chars: c.meeting_context.len(),
            ai_model: &live_model,
            prep_model: &c.prep_model,
            stt_language: c.stt_language.as_deref(),
            response_language: &c.response_language,
            recovered_from_session_id: recovered_from.as_deref(),
        });
    }
    lock(&rt).journal = Some(journal.clone());

    // v0.18.6 — derive + record the session id (the journal-file stem) up front
    // so the Summary button can key its persisted conspect by it EVEN WHEN audio
    // recording is off. Falls back to a timestamp if the stem is unreadable.
    // Kept across Стоп (like full_transcript); the next Старт overwrites it.
    let session_id = journal
        .current_path()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("session_{}", now_unix_ms()));
    lock(&rt).current_session_id = Some(session_id.clone());

    let health = lock(&rt).health.clone();
    let stt_rx = match input {
        Input::Replay(rx) => {
            log_info("QA transcript replaces audio capture and STT");
            rx
        }
        Input::Devices(audio_rx, capture_handle) => {
            // ===== 4b. Pause gate + optional raw-audio recorder (v0.13.0) =====
            // Every chunk now crosses the same pause-aware forwarder before STT,
            // regardless of whether recording is enabled. The recorder feed is
            // non-blocking (drops on overflow), and forwarding to STT keeps the same
            // bounded(128) back-pressure.
            // One atomic snapshot — the enabled flag + both retention bounds are read
            // under a SINGLE lock so a concurrent Settings save can't split the
            // decision across two config states (review v0.15.0).
            let (record_enabled, keep_sessions, keep_days, max_total_mb) = {
                let c = cfg.read();
                (
                    c.record_audio_enabled,
                    c.record_retention_sessions as usize,
                    c.record_retention_days,
                    c.record_max_total_mb,
                )
            };
            let recorder = if record_enabled {
                // Reuse the session id derived above (the conspect + the recordings dir
                // share one key, so a re-Summary from the archive lines up with both).
                match overlay_backend::recorder::SessionRecorder::start(
                    &session_id,
                    keep_sessions,
                    keep_days,
                    max_total_mb,
                ) {
                    Ok(recorder) => {
                        log_info("audio recording started");
                        Some(SessionRecording {
                            recorder,
                            events: events.clone(),
                            ru: cfg.read().ui_is_ru(),
                        })
                    }
                    Err(_) => {
                        // Recording is best-effort: a failure must NOT abort the session.
                        log_warn("audio recording unavailable (continuing without it)");
                        let ru = cfg.read().ui_is_ru();
                        warn_recording(events.as_ref(), ru, true);
                        None
                    }
                }
            } else {
                None
            };
            let stt_audio_rx = forward_audio_chunks(audio_rx, rt.clone(), recorder);

            // ===== 5. Spawn STT pipeline =====
            let offer = (stt::overlap::enabled() && draft::allowed(&cfg.read()))
                .then(|| draft::make_offer(&rt, &cfg));
            let stt_rx = stt::spawn_live(
                stt_audio_rx,
                stt_backend,
                language,
                whisper_prompt,
                health.clone(),
                offer,
            );
            lock(&rt).capture = Some(capture_handle);
            stt_rx
        }
    };
    system_audio_owner.disarm();

    // ===== 6. Spawn health emitter (2s ticker) =====
    let health_for_tick = health.clone();
    let events_for_tick = events.clone();
    let rt_for_tick = rt.clone();
    let cfg_for_tick = cfg.clone();
    let health_task = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        #[cfg(target_os = "macos")]
        let mut fallback_notified = false;
        loop {
            tick.tick().await;
            let now_ms = now_unix_ms() as u64;
            let snap = health_for_tick.snapshot(now_ms);
            #[cfg(target_os = "macos")]
            if !fallback_notified
                && lock(&rt_for_tick)
                    .capture
                    .as_ref()
                    .is_some_and(audio::CaptureHandle::microphone_using_fallback)
            {
                fallback_notified = true;
                let (stealth, ui_is_ru) = {
                    let config = cfg_for_tick.read();
                    (config.stealth_enabled, config.ui_is_ru())
                };
                let (question, answer) = if ui_is_ru {
                    ("Включён резервный микрофон", "Выбранный микрофон недоступен. До конца этого звонка используется системный микрофон по умолчанию. При следующем звонке приложение снова попробует выбранный микрофон.")
                } else {
                    ("Using the backup microphone", "The selected microphone is unavailable. This call uses the system default microphone. The next call will try the selected microphone again.")
                };
                let _ = events_for_tick.spawn_tile_full(
                    TileSpec {
                        question: question.into(),
                        answer: answer.into(),
                        source: "mic_fallback".into(),
                        is_translation: false,
                        highlights: Vec::new(),
                        summary_session: None,
                    },
                    MonitorHint::Auto,
                    stealth,
                    TileKind::Error,
                );
            }
            // Suflyor E2 — a mic that fails to open/capture used to be
            // log-only; now one GENERIC notice tile per failure episode
            // (latched; re-arms on recovery). Same Error-tile machinery as
            // the AI-down notice — no new notification path. The health dot
            // (audio → degraded/down via the per-source fold) covers the
            // transient case; the tile fires only on a sustained "down".
            let (notify_mic_down, mic_recovered) = {
                let mut s = lock(&rt_for_tick);
                let was_notified = s.mic_down_notified;
                let (notify, latch) = mic_notice_decision(snap.mic, was_notified);
                s.mic_down_notified = latch;
                (notify, was_notified && !latch)
            };
            if notify_mic_down {
                log_info("mic health DOWN (no mic frames) — spawning one generic notice tile");
                let (stealth, ui_is_ru) = {
                    let c = cfg_for_tick.read();
                    (c.stealth_enabled, c.ui_is_ru())
                };
                let (question, answer) = mic_down_notice(ui_is_ru);
                let _ = events_for_tick.spawn_tile_full(
                    TileSpec {
                        question: question.into(),
                        answer: answer.into(),
                        source: "mic_error".into(),
                        is_translation: false,
                        highlights: Vec::new(),
                        summary_session: None,
                    },
                    MonitorHint::Auto,
                    stealth,
                    TileKind::Error,
                );
            } else if mic_recovered {
                log_info("mic health recovered (mic frames resumed)");
                let ui_is_ru = cfg_for_tick.read().ui_is_ru();
                events_for_tick.emit("mic:recovered", serde_json::json!({ "ru": ui_is_ru }));
            }
            let payload = serde_json::to_value(&snap).unwrap_or(serde_json::Value::Null);
            events_for_tick.emit("health:update", payload);
            // (speech:coach emit lives in the snapshot_speech_coach
            // helper — Slint binary will wire it in E2 follow-up
            // alongside the speech-coach state migration.)
        }
    });
    lock(&rt).health_task = Some(health_task);

    // ===== 7. Spawn transcript forwarder =====
    let (session_gen, decisions) = {
        let c = cfg.read();
        let mut state = lock(&rt);
        state.semantic_skip_mic = c.detector_skip_mic;
        let queue = c.semantic_uses_question_queue();
        let decisions = if queue || hybrid_auto_enabled(&c) {
            let (session, rx) =
                LiveSemanticSession::start_observed(LiveOptions::from_config(&c, 2));
            if queue {
                state.semantic_session = Some(session);
            } else {
                state.auto_semantic = Some(session);
            }
            Some(rx)
        } else {
            None
        };
        (state.session_gen, decisions)
    };
    let events_for_fwd = events.clone();
    let rt_for_fwd = rt.clone();
    let journal_for_fwd = journal.clone();
    let cfg_for_fwd = cfg.clone();
    // Reset the preview before the forwarder can deliver the first line.
    events.emit(
        "session:started",
        serde_json::json!({ "unix_ms": now_unix_ms() }),
    );

    let forwarder = tokio::spawn(transcript_forwarder(
        stt_rx,
        decisions,
        events_for_fwd,
        cfg_for_fwd,
        rt_for_fwd,
        journal_for_fwd,
        session_gen,
    ));
    lock(&rt).transcript_task = Some(forwarder);

    prime_live_prompt(&cfg);

    Ok(())
}

/// QA builds only: replay transcript lines from the file named by
/// `SUFLYOR_QA_TRANSCRIPT` instead of capturing audio, so the live-answer path
/// can be checked on a machine without audio devices. Each line is
/// `<delay ms>\t<mic|sys>\t<text>`.
#[cfg(feature = "ui-mcp")]
fn qa_transcript_source() -> Option<tokio::sync::mpsc::Receiver<stt::TranscriptEvent>> {
    let path = std::env::var_os("SUFLYOR_QA_TRANSCRIPT")?;
    let text = std::fs::read_to_string(path).ok()?;
    let lines: Vec<(u64, AudioSource, String)> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let delay = parts.next()?.trim().parse().ok()?;
            let source = if parts.next()?.trim() == "mic" {
                AudioSource::Mic
            } else {
                AudioSource::System
            };
            Some((delay, source, parts.next()?.to_string()))
        })
        .collect();
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let started = Instant::now();
        for (index, (delay, source, text)) in lines.into_iter().enumerate() {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            log_info(&format!(
                "QA transcript line sent at unix_ms={} ({} chars)",
                now_unix_ms(),
                text.chars().count()
            ));
            let timestamp_ms = started.elapsed().as_millis() as u64;
            let event = stt::TranscriptEvent {
                source,
                text,
                timestamp_ms,
                segment_id: index as u64 + 1,
                flush_reason: stt::FlushReason::Silence,
                speech_end_ts_ms: timestamp_ms,
            };
            if tx.send(event).await.is_err() {
                return;
            }
        }
        // Keep the session running after the last line.
        tx.closed().await;
    });
    Some(rx)
}

#[cfg(not(feature = "ui-mcp"))]
fn qa_transcript_source() -> Option<tokio::sync::mpsc::Receiver<stt::TranscriptEvent>> {
    None
}

struct SessionRecording {
    recorder: SessionRecorder,
    events: Arc<dyn RuntimeEvents>,
    ru: bool,
}

fn warn_recording(events: &dyn RuntimeEvents, ru: bool, at_start: bool) {
    let title = match (ru, at_start) {
        (true, true) => "Сессия продолжается без записи звука",
        (true, false) => "Звук сессии записан не полностью",
        (false, true) => "Session continuing without audio recording",
        (false, false) => "Session audio recording incomplete",
    };
    let body = if ru {
        "Проверьте свободное место на диске и доступ к папке записей."
    } else {
        "Check free disk space and access to the recordings folder."
    };
    let _ = events.spawn_tile_full(
        TileSpec {
            question: title.into(),
            answer: body.into(),
            source: "recording".into(),
            ..Default::default()
        },
        MonitorHint::Primary,
        true,
        TileKind::Error,
    );
}

fn forward_audio_chunks(
    mut src_rx: tokio::sync::mpsc::Receiver<AudioChunk>,
    rt: SharedSlintRuntime,
    recorder: Option<SessionRecording>,
) -> tokio::sync::mpsc::Receiver<AudioChunk> {
    let generation = lock(&rt).session_gen;
    let (stt_tx, stt_rx) = tokio::sync::mpsc::channel::<AudioChunk>(128);
    tokio::spawn(async move {
        while let Some(chunk) = src_rx.recv().await {
            {
                let mut state = lock(&rt);
                if state.session_gen != generation || state.capture_stopping {
                    break;
                }
                // Health measures the device, including when its output is muted.
                let now = now_unix_ms() as u64;
                state
                    .health
                    .last_audio_frame_ms
                    .store(now, Ordering::Relaxed);
                if chunk.source == AudioSource::Mic {
                    state.health.last_mic_frame_ms.store(now, Ordering::Relaxed);
                }
                // A probe or push-to-talk hold is separate from continuous recognition.
                collect_system_audio(&mut state, &chunk);
                if !state.accepts_audio(chunk.source) {
                    if chunk.source == AudioSource::System {
                        state.pending_preview = None;
                    }
                    continue;
                }
                if let Some(recorder) = recorder.as_ref() {
                    recorder.recorder.feed_with_tts_mask(
                        &chunk,
                        chunk.source == AudioSource::System
                            && overlay_backend::tts::should_suppress_stt(),
                    );
                }
            }
            let permit = match stt_tx.reserve().await {
                Ok(permit) => permit,
                Err(_) => break,
            };
            // Mute, pause or stop can race a full recognition queue.
            let state = lock(&rt);
            if state.session_gen != generation || state.capture_stopping {
                break;
            }
            if state.accepts_audio(chunk.source) {
                permit.send(chunk);
            }
        }
        if let Some(recording) = recorder {
            // Join the writer on the blocking pool. The session can end while
            // its files flush, without parking a runtime worker or the UI.
            let SessionRecording {
                recorder,
                events,
                ru,
            } = recording;
            if !matches!(
                tokio::task::spawn_blocking(move || recorder.finish()).await,
                Ok(true)
            ) {
                warn_recording(events.as_ref(), ru, false);
            }
        }
    });
    stt_rx
}

/// Transcript forwarder task body. Reads STT events, pushes to
/// rt.transcript (with 80-line cap), writes journal, emits
/// transcript:line to UI, runs meeting-ending detection, and
/// (Phase E4) invokes the auto-tile detector pipeline.
async fn transcript_forwarder(
    mut stt_rx: tokio::sync::mpsc::Receiver<stt::TranscriptEvent>,
    mut decisions: Option<tokio::sync::mpsc::Receiver<LiveDecision>>,
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    rt: SharedSlintRuntime,
    journal: Journal,
    session_gen: u64,
) {
    let mut journal_warned = false;
    loop {
        // Waiting for classification must never suspend audio ingress. The
        // receiver belongs to this forwarder and is dropped with the session.
        let ev = tokio::select! {
            line = stt_rx.recv() => match line { Some(line) => line, None => break },
            result = async { decisions.as_mut()?.recv().await }, if decisions.is_some() => {
                let Some(result) = result else { decisions = None; continue };
                let source = match result.source {
                    SemanticSource::Mic => AudioSource::Mic,
                    SemanticSource::System => AudioSource::System,
                };
                let automatic = {
                    let s = lock(&rt);
                    if !live_result_allowed(&s, session_gen, source, result.epoch) { continue; }
                    s.auto_semantic.is_some()
                };
                journal.write(&JournalEvent::DetectorDecision {
                    unix_ms: now_unix_ms(), text: &result.text,
                    triggered: !result.ready.is_empty(), trigger_kind: Some(result.detector.label()),
                });
                if automatic {
                    for text in result.ready {
                        tokio::spawn(maybe_spawn_auto_tile(events.clone(), cfg.clone(), rt.clone(),
                            journal.clone(), AutoInput { text, source, epoch: Some(result.epoch), proposal: None, revision: None }, session_gen));
                    }
                }
                continue;
            }
        };
        let segment_id = ev.segment_id;
        let line = TranscriptLine {
            source: ev.source,
            text: ev.text.clone(),
            timestamp_ms: ev.timestamp_ms,
        };
        let (legacy_detect, proposal, revision) = {
            let c = cfg.read();
            let local_trial = line.source == AudioSource::System
                && draft::format(&c) == backend_runtime::FastAnswerFormat::Concise;
            let mut s = lock(&rt);
            if s.session_gen != session_gen {
                break;
            }
            let proposal = draft::take(&mut s, line.source, segment_id);
            if !s.accepts_audio(line.source) {
                continue;
            }
            draft::revise_pending(&mut s, &line);
            let detect = detector_allows(line.source, c.detector_skip_mic);
            s.update_semantic_mic_gate(c.detector_skip_mic);
            push_transcript_line(&mut s, line.clone());
            let legacy = if let Some(queue) = &s.semantic_session {
                queue.submit(ev, detect);
                false
            } else if let Some(auto) = &s.auto_semantic {
                // Frequent answers are a live override. Never submit the same
                // line to both the model and the aggressive detector.
                if c.auto_tile_every_line
                    || !c.auto_tiles_enabled
                    || c.deep_lock
                    || c.suppress_tiles
                {
                    auto.invalidate_pending();
                    c.auto_tile_every_line && detect
                } else {
                    auto.submit(ev, detect);
                    false
                }
            } else {
                detect
            };
            let revision = (legacy && local_trial).then(|| draft::revision(&mut s));
            (legacy, proposal, revision)
        };
        // v0.22.0 — drive the background session-namer: first-shot once enough
        // transcript lands, then throttled re-gen as the topic grows (local-only;
        // a cheap no-op on most calls).
        crate::session_namer::maybe_spawn_namer(&rt, &cfg, now_unix_ms());
        if let Err(err) = journal
            .write_async(
                &JournalEvent::TranscriptLine {
                    unix_ms: now_unix_ms(),
                    // F1: the line's AUDIO offset (ms from capture start) — distinct from the
                    // finalize wall-clock above; drives accurate click-to-seek in the player.
                    audio_ms: line.timestamp_ms,
                    source: match line.source {
                        AudioSource::System => "system",
                        AudioSource::Mic => "mic",
                    },
                    text: &line.text,
                },
                Duration::from_millis(250),
            )
            .await
        {
            log_warn(&format!("journal write stalled: {err}"));
            if !journal_warned {
                journal_warned = true;
                let st = journal.status();
                let is_ru = cfg.read().ui_is_ru();
                let (title, body) = if is_ru {
                    (
                        "Сохранение журнала приостановлено".to_string(),
                        format!(
                            "Диск не успевает записывать журнал сессии (не сохранено записей: {}). Проверьте свободное место на диске.",
                            st.unsaved_events.max(1)
                        ),
                    )
                } else {
                    (
                        "Journal saving stalled".to_string(),
                        format!(
                            "Disk is not keeping up with the session journal (unsaved entries: {}). Check free disk space.",
                            st.unsaved_events.max(1)
                        ),
                    )
                };
                let _ = events.spawn_tile_full(
                    TileSpec {
                        question: title,
                        answer: body,
                        source: "journal".to_string(),
                        ..Default::default()
                    },
                    MonitorHint::Primary,
                    true,
                    TileKind::Error,
                );
            }
        }
        // The journal can suspend long enough for the meeting to change.
        if lock(&rt).session_gen != session_gen {
            break;
        }
        let payload = serde_json::to_value(&line).unwrap_or(serde_json::Value::Null);
        events.emit("transcript:line", payload);

        // Meeting-ending detector (system audio only — pre-port
        // semantic). Emit `meeting:ending` exactly once per session.
        if line.source == AudioSource::System && meeting_ending_phrase_match(&line.text) {
            let mut s = lock(&rt);
            if !s.meeting_ending_emitted {
                s.meeting_ending_emitted = true;
                drop(s);
                events.emit("meeting:ending", serde_json::Value::Null);
            }
        }

        // Phase E4 — auto-tile detector. detector_allows mirrors
        // src-tauri's "skip mic when configured" rule so the user can
        // disable self-triggered tiles. The actual ask runs as a
        // tokio task so it doesn't block the forwarder loop.
        if legacy_detect {
            tokio::spawn(maybe_spawn_auto_tile(
                events.clone(),
                cfg.clone(),
                rt.clone(),
                journal.clone(),
                AutoInput {
                    text: line.text,
                    source: line.source,
                    epoch: None,
                    proposal,
                    revision,
                },
                session_gen,
            ));
        }
    }
    log_info("transcript forwarder exit");
}

/// Auto-detector gate — same matrix as src-tauri's `detector_allows`.
/// Returns true if the forwarder should call `maybe_spawn_auto_tile`
/// for this source. `skip_mic=true` means user-side speech does NOT
/// trigger tiles (useful when the user gives long monologues that
/// shouldn't waste AI calls).
#[must_use]
pub fn detector_allows(source: AudioSource, skip_mic: bool) -> bool {
    match source {
        AudioSource::System => true,
        AudioSource::Mic => !skip_mic,
    }
}

/// Phase E6 v12 — convert a detector Trigger into TileSpec.highlights.
/// First slot is a human-readable trigger label rendered as a colored
/// badge in the tile (e.g. "keyword docker", "question snippet"). Empty Vec for
/// no badge (manual F9 / F6 spawns don't go through this helper).
#[must_use]
pub fn trigger_highlights(trigger: &backend_runtime::Trigger) -> Vec<String> {
    match trigger {
        backend_runtime::Trigger::Keyword(kw, _) => vec![format!("keyword {kw}")],
        backend_runtime::Trigger::Question(q) => {
            let snippet: String = q.trim().chars().take(60).collect();
            vec![format!("question {snippet}")]
        }
    }
}

/// Longest question an auto tile shows; a longer line keeps its end, where
/// the question usually is.
const SHOWN_QUESTION_MAX_CHARS: usize = 240;

/// What an auto tile shows as its question: the whole recognised line for a
/// question (the detected clause alone can lose what "it" refers to), the
/// keyword for a keyword.
fn shown_question(trigger: &backend_runtime::Trigger, line: &str) -> String {
    match trigger {
        backend_runtime::Trigger::Question(_) => {
            let line = overlay_backend::text::collapse_ws(line);
            let chars = line.chars().count();
            if chars <= SHOWN_QUESTION_MAX_CHARS {
                line
            } else {
                let tail: String = line
                    .chars()
                    .skip(chars - SHOWN_QUESTION_MAX_CHARS)
                    .collect();
                format!("…{tail}")
            }
        }
        backend_runtime::Trigger::Keyword(kw, _) => kw.clone(),
    }
}

/// Auto-tile rate limit — drop spawn if more than this many tiles
/// fired in the rolling 60s window. Matches src-tauri's MAX_TILES_
/// PER_MIN value to keep cost behavior identical across binaries.
const MAX_TILES_PER_MIN: usize = 6;
/// Aggressive-mode cap (when `cfg.auto_tile_every_line=true`).
/// Phase E6 v19: reduced 20 → 10 after user reported UI freeze even
/// with cycle 22 spawn rate limit. 20/min still floods the spawn
/// queue + each tile holds AI streaming state + memory. 10/min ≈ one
/// tile every 6s which matches realistic interview pacing.
const MAX_TILES_PER_MIN_AGGRESSIVE: usize = 10;
/// QA cache TTL — 10 min matches src-tauri's qa_cache TTL so a
/// long meeting that re-asks the same question gets a cache hit.
const QA_CACHE_TTL_SECS: u64 = 600;
/// QA cache hard cap before half-eviction (matches src-tauri).
const QA_CACHE_MAX_ENTRIES: usize = 256;
/// V0.8.0 (Поток A) — min interval between auto-tile AI-error notice tiles.
/// During a sustained outage the detector fires per transcript line; we spawn
/// at most one "AI недоступен" tile per this window so the user is informed
/// once, not spammed. 20s balances "noticed promptly" vs "not nagging".
const AI_ERROR_TILE_DEBOUNCE_MS: u64 = 20_000;

/// Suflyor E2 — latch decision for the health ticker's mic-down notice tile.
/// Returns `(notify_now, new_latch)`. Fires ONCE when the per-source mic
/// health enters "down"; the latch holds back repeats while the failure
/// persists (the ticker runs every 2s) and re-arms only when the mic reads
/// "ok" again. "idle"/"degraded" leave the latch untouched, so the
/// degraded→down ramp notifies exactly once, at "down". Pure + unit-tested.
#[must_use]
fn mic_notice_decision(mic_state: &str, latch: bool) -> (bool, bool) {
    match mic_state {
        "down" => (!latch, true),
        "ok" => (false, false),
        _ => (false, latch),
    }
}

fn mic_down_notice(ui_is_ru: bool) -> (&'static str, &'static str) {
    if ui_is_ru {
        (
            "Микрофон не слышен",
            "Микрофон не передаёт звук: ваша речь не расшифровывается.\n\nПроверьте Настройки → Аудио → Устройство микрофона и убедитесь, что микрофон не отключён и не занят другим приложением.",
        )
    } else {
        (
            "Microphone unavailable",
            "The microphone is not providing audio, so your speech cannot be transcribed.\n\nCheck Settings → Audio → Microphone device and make sure the microphone is enabled and not used by another app.",
        )
    }
}

fn hybrid_auto_enabled(c: &overlay_backend::config::Config) -> bool {
    c.semantic_uses_local_model() && c.auto_tiles_enabled && !c.auto_tile_every_line
}

fn auto_allowed(c: &overlay_backend::config::Config, source: AudioSource) -> bool {
    c.auto_tiles_enabled
        && !c.suppress_tiles
        && !c.deep_lock
        && detector_allows(source, c.detector_skip_mic)
}

fn live_result_allowed(s: &SlintRuntime, generation: u64, source: AudioSource, epoch: u64) -> bool {
    s.session_gen == generation
        && s.accepts_audio(source)
        && (source != AudioSource::Mic || !s.semantic_skip_mic)
        && s.active_semantic()
            .is_some_and(|session| session.is_current(epoch))
}

fn recent_for_auto(history: &std::collections::VecDeque<TranscriptLine>) -> Vec<String> {
    backend_runtime::select_conversation_lines(history, 8)
        .into_iter()
        .map(|line| {
            let source = match line.source {
                AudioSource::System => "СОБЕСЕДНИК",
                AudioSource::Mic => "ПОЛЬЗОВАТЕЛЬ",
            };
            format!("[{source}] {}", line.text)
        })
        .collect()
}

fn auto_messages(system_prompt: String, prompt: String) -> Vec<ai::ChatMessage> {
    vec![
        ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text(system_prompt),
        },
        ai::ChatMessage {
            role: "user".into(),
            content: ai::MessageContent::Text(prompt),
        },
    ]
}

struct AutoInput {
    proposal: Option<ai::PreparedLiveRequest>,
    revision: Option<draft::Turn>,
    text: String,
    source: AudioSource,
    // Some only for a ready, already classified question.
    epoch: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Accepted,
    Duplicate,
    Limited,
}

fn admit_question(state: &mut SlintRuntime, key: &str, now: Instant, cap: usize) -> Admission {
    admit_in_window(&mut state.recent_questions, key, now, cap)
}

fn admit_in_window(
    recent: &mut std::collections::VecDeque<(String, Instant)>,
    key: &str,
    now: Instant,
    cap: usize,
) -> Admission {
    while recent
        .front()
        .is_some_and(|(_, ts)| now.saturating_duration_since(*ts) >= Duration::from_secs(60))
    {
        recent.pop_front();
    }
    if recent.iter().any(|(q, _)| q == key) {
        return Admission::Duplicate;
    }
    if recent.len() >= cap {
        return Admission::Limited;
    }
    recent.push_back((key.to_owned(), now));
    Admission::Accepted
}

fn visible_auto_answer(answer: &str, fast: bool) -> std::borrow::Cow<'_, str> {
    if fast {
        std::borrow::Cow::Owned(backend_runtime::split_fast_answer(answer).0)
    } else {
        std::borrow::Cow::Borrowed(answer)
    }
}

/// Reject stale work both here and at the host's asynchronous display queue.
async fn maybe_spawn_auto_tile(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    rt: SharedSlintRuntime,
    journal: Journal,
    input: AutoInput,
    session_gen: u64,
) {
    let AutoInput {
        proposal,
        revision,
        text,
        source,
        epoch,
    } = input;
    let allowed = || {
        let c = cfg.read();
        let s = lock(&rt);
        auto_allowed(&c, source)
            && s.session_gen == session_gen
            && s.accepts_audio(source)
            && epoch.is_none_or(|epoch| {
                !c.auto_tile_every_line
                    && s.auto_semantic
                        .as_ref()
                        .is_some_and(|session| session.is_current(epoch))
            })
    };
    if !allowed() {
        return;
    }
    let (
        every_line,
        trigger_keywords,
        endpoint,
        response_language,
        meeting_context,
        cap_usd,
        preferred_monitor,
        stealth,
        is_mlx,
        fast,
        format,
    ) = {
        let c = cfg.read();
        (
            c.auto_tile_every_line,
            c.trigger_keywords.clone(),
            c.ai_endpoint(false),
            c.response_language.clone(),
            c.meeting_context.clone(),
            c.max_session_cost_usd,
            c.tile_monitor_name.clone(),
            c.stealth_enabled,
            c.ai_provider == "mlx",
            auto_tile_fast(&c),
            if revision.is_some() && source == AudioSource::System && epoch.is_none() {
                draft::format(&c)
            } else {
                backend_runtime::FastAnswerFormat::Standard
            },
        )
    };
    if endpoint.requires_bearer() && endpoint.bearer.trim().is_empty() {
        return;
    }
    let model = &endpoint.model;

    // ===== Detector trigger =====
    let trigger = if epoch.is_some() {
        // Model decisions may deliberately have no punctuation or trigger keyword.
        backend_runtime::Trigger::Question(text.clone())
    } else {
        let detected = auto_tile_trigger(&text, every_line, &trigger_keywords);
        let (triggered, trigger_kind): (bool, Option<String>) = match &detected {
            Some(backend_runtime::Trigger::Question(_)) if every_line => {
                (true, Some("every_line".into()))
            }
            Some(backend_runtime::Trigger::Question(_)) => (true, Some("question".into())),
            Some(backend_runtime::Trigger::Keyword(kw, _)) => (true, Some(format!("keyword:{kw}"))),
            None => (false, None),
        };
        journal.write(&JournalEvent::DetectorDecision {
            unix_ms: now_unix_ms(),
            text: &text,
            triggered,
            trigger_kind: trigger_kind.as_deref(),
        });
        let Some(trigger) = detected else { return };
        trigger
    };
    let _single_flight_permit = if auto_tile_single_flight_required(is_mlx, every_line) {
        let Some(permit) = try_acquire_auto_tile(&AUTO_TILE_SINGLE_FLIGHT_STATE, session_gen)
        else {
            log_info("auto-tile skipped: auto-tile request still running");
            return;
        };
        Some(permit)
    } else {
        None
    };

    let cap = if every_line {
        MAX_TILES_PER_MIN_AGGRESSIVE
    } else {
        MAX_TILES_PER_MIN
    };
    let normalized_full = overlay_backend::text::collapse_ws(&text.to_lowercase());
    let concise = format == backend_runtime::FastAnswerFormat::Concise;
    // Keep the confirmed transcript and detector decision. Never start or
    // promote an answer that the speaker explicitly withdrew in that line.
    if concise && draft::withdrawn(&text) {
        return;
    }
    let (admission, turn) = {
        let mut state = lock(&rt);
        if state.session_gen != session_gen || state.paused || draft::retracted(revision.as_ref()) {
            return;
        }
        let admission = admit_question(&mut state, &normalized_full, Instant::now(), cap);
        let turn =
            (concise && admission == Admission::Accepted).then(|| draft::begin_turn(&mut state));
        (admission, turn)
    };
    let allowed = || allowed() && !draft::retracted(turn.as_ref());
    match admission {
        Admission::Duplicate => return,
        Admission::Limited => {
            journal.write(&JournalEvent::RateLimited {
                unix_ms: now_unix_ms(),
                what: "auto_tile",
                text: &text,
            });
            events.emit("tile:rate-limited", serde_json::json!({ "text": text }));
            return;
        }
        Admission::Accepted => {}
    }

    // ===== Prompt inputs + QA cache key =====
    // Collect every prompt-affecting input before lookup so a cached answer cannot
    // outlive transcript grounding, approved memory, coaching, or provider profile.
    let recent_transcript = recent_for_auto(&lock(&rt).transcript);
    let live_coaching = cfg.read().live_coaching_tiles_enabled;
    let effective_context =
        overlay_backend::memory::context_for_meeting(&meeting_context, Some(text.as_str()));
    let prompt_hash = auto_tile_prompt_hash(
        &effective_context,
        &recent_transcript,
        live_coaching,
        is_mlx,
    );
    use std::hash::{Hash, Hasher};
    let mut keyword_hasher = std::collections::hash_map::DefaultHasher::new();
    trigger_keywords.hash(&mut keyword_hasher);
    if concise {
        format.hash(&mut keyword_hasher);
    }
    let kw_hash = keyword_hasher.finish();
    let cache_key: String = format!(
        "m={model};l={response_language};p={is_mlx};f={fast};h={prompt_hash:x};k={kw_hash:x};q={}",
        normalized_full,
    );
    // Current web facts must not reuse a ten-minute answer cached without a lookup.
    let cache_hit: Option<String> = if endpoint.is_local && ai::tools::web_enabled() {
        None
    } else {
        let mut s = lock(&rt);
        if s.session_gen != session_gen || !s.accepts_audio(source) {
            return;
        }
        let now = Instant::now();
        let ttl = Duration::from_secs(QA_CACHE_TTL_SECS);
        s.qa_cache
            .retain(|_, (_, ts)| now.duration_since(*ts) < ttl);
        s.qa_cache.get(&cache_key).map(|(a, _)| a.clone())
    };

    let tile_scope = {
        let mut state = lock(&rt);
        if !state.accepts_request(session_gen) || draft::retracted(turn.as_ref()) {
            return;
        }
        overlay_backend::events::TileScope {
            // This scope closes on a retraction as well as Stop/Start. A
            // normal second question keeps the first queued frame valid.
            session: revision
                .filter(|_| concise)
                .unwrap_or_else(|| state.session_request_scope()),
            fast,
        }
    };
    let spawn = |spec, monitor, kind| {
        events.spawn_session_tile(spec, monitor, stealth, kind, tile_scope.clone())
    };
    let monitor_hint = preferred_monitor
        .filter(|name| !name.is_empty())
        .map_or(MonitorHint::Auto, MonitorHint::Named);
    let question_label = shown_question(&trigger, &text);
    let highlights_for_spec = trigger_highlights(&trigger);
    if let Some(cached_answer) = cache_hit {
        let visible = visible_auto_answer(&cached_answer, fast);
        if visible.trim().is_empty() || !allowed() {
            return;
        }
        {
            let mut s = lock(&rt);
            if s.session_gen != session_gen
                || !s.accepts_audio(source)
                || draft::retracted(turn.as_ref())
            {
                return;
            }
            s.last_question = Some(question_label.clone());
            s.last_answer = Some(visible.into_owned());
        }
        let _ = spawn(
            TileSpec {
                question: question_label,
                answer: cached_answer,
                source: "auto_tile_cached".into(),
                is_translation: false,
                highlights: highlights_for_spec,
                summary_session: None,
            },
            monitor_hint,
            TileKind::Auto,
        );
        return;
    }

    // Variant + counts only — never the question / keyword / transcript-line
    // TEXT (the log is shareable via "Collect logs").
    let trigger_kind = match &trigger {
        backend_runtime::Trigger::Question(q) => format!("question ({} chars)", q.chars().count()),
        backend_runtime::Trigger::Keyword(kw, _) => {
            format!("keyword ({} chars + line)", kw.chars().count())
        }
    };
    log_info(&format!("auto-tile triggered: {trigger_kind}"));

    // ===== Cost cap — BLOCK billed auto-tile spend once over budget =====
    // Local inference, Codex and the owner's remote P100 subscription are
    // cost-free, so this only applies to billed cloud. Auto-tiles are the
    // "spend without an explicit keypress" path, so honour the user's cap here
    // by returning after the notice — manual F9/F6 asks still proceed (that
    // path deliberately only warns). Audit #18: the cap previously warned but
    // proceeded, so it never actually capped.
    if !endpoint.is_cost_free() {
        let current_micro = lock(&rt).session_cost_microcents;
        if let Some(reason) = crate::runtime_state::cost_cap_reason(cap_usd, current_micro) {
            events.emit(
                "cost:cap-hit",
                serde_json::json!({
                    "reason": reason,
                    "source": "auto_tile",
                    "blocking": true,
                }),
            );
            return;
        }
    }

    // ===== Build prompts + AI call =====
    let (system_prompt, prompt) = if fast {
        backend_runtime::build_fast_auto_tile_prompts_with_format(
            format,
            &trigger,
            &recent_transcript,
            &effective_context,
            &response_language,
            live_coaching,
        )
    } else {
        backend_runtime::build_auto_tile_prompts(
            &trigger,
            &recent_transcript,
            &effective_context,
            &response_language,
            live_coaching,
            is_mlx,
        )
    };
    let input_tokens_est = ((system_prompt.chars().count() + prompt.chars().count()) as u64) / 4;
    if !allowed() {
        return;
    }
    let journal = journal.for_ai_request();
    journal.write(&JournalEvent::AiRequest {
        unix_ms: now_unix_ms(),
        purpose: "auto_tile",
        model,
        system_prompt: &system_prompt,
        user_prompt: &prompt,
        attached_screenshot: false,
        input_tokens_est,
    });
    let t0 = Instant::now();
    let max_tokens = if fast {
        AUTO_TILE_MAX_TOKENS_FAST
    } else {
        auto_tile_max_tokens(is_mlx)
    };
    // Keep the fast prompt in the local server's cache between questions;
    // a stopped session or a switch away from fast answers stops that.
    // A question whose session already ended leaves the hot prompt alone.
    if !allowed() {
        return;
    }
    if fast {
        ai::local_server::set_hot_prompt(
            endpoint.clone(),
            system_prompt.clone(),
            backend_runtime::FAST_USER_HEAD,
        );
    } else {
        ai::local_server::clear_hot_prompt();
    }
    let messages = auto_messages(system_prompt, prompt);
    let prepared = proposal.and_then(|p| {
        (fast && draft::allowed(&cfg.read()))
            .then(|| p.confirm(&endpoint, &messages, max_tokens))
            .flatten()
    });
    let open = || {
        if !allowed() {
            return None;
        }
        match spawn(
            TileSpec {
                question: question_label.clone(),
                answer: String::new(),
                source: AUTO_TILE_STREAM_SOURCE.into(),
                is_translation: false,
                highlights: highlights_for_spec.clone(),
                summary_session: None,
            },
            monitor_hint.clone(),
            TileKind::Auto,
        ) {
            Ok(label) => Some(label),
            Err(e) => {
                log_warn(&format!("auto-tile placeholder spawn failed: {e}"));
                None
            }
        }
    };
    let mut tile = StreamTile {
        label: None,
        pending: Some(&open),
    };
    if !concise {
        tile.open();
    }
    let ask = AutoTileAsk {
        messages,
        max_tokens,
        no_think: fast,
        prepared,
        turn: turn.clone(),
    };
    // Background work in the AI queue: a wanted question goes first, and a
    // newer auto-tile question replaces this one while it waits.
    let stream = ai::with_priority(
        ai::AiPriority::AutoTile,
        stream_auto_tile_answer(&endpoint, ask, &events, &mut tile, &rt, session_gen),
    );
    let streamed = draft::until_retracted(turn.as_ref(), stream).await;
    let stream_label = tile.label;
    let drop_placeholder = |events: &Arc<dyn RuntimeEvents>| {
        if let Some(label) = &stream_label {
            events.emit(
                AUTO_TILE_DROP_CHANNEL,
                serde_json::json!({ "label": label }),
            );
        }
    };
    let Some(streamed) = streamed else {
        drop_placeholder(&events);
        return;
    };
    let (answer, finish_reason) = match streamed {
        Ok((_, reason))
            if reason == "cancelled"
                || stream_label
                    .as_deref()
                    .is_some_and(|label| !events.tile_request_open(label)) =>
        {
            drop_placeholder(&events);
            return;
        }
        Ok((t, reason)) => {
            let t = t.trim();
            // The fast prompt answers "—" when the line needs no hint.
            let t = if fast && t == "—" { "" } else { t };
            (t.to_string(), reason)
        }
        Err(e) => {
            // Read the owner first: dropping our placeholder also retires it,
            // which must not look like a user cancel.
            let cancelled = stream_label
                .as_deref()
                .is_some_and(|label| !events.tile_request_open(label));
            drop_placeholder(&events);
            if cancelled {
                return;
            }
            let chain = format!("{e:#}");
            log_warn("auto-tile AI request failed");
            journal.write(&JournalEvent::Error {
                unix_ms: now_unix_ms(),
                module: "auto_tile_ai",
                message: "AI request failed",
            });
            let now = now_unix_ms() as u64;
            let should_notify = {
                let mut s = lock(&rt);
                if s.session_gen != session_gen || !s.accepts_audio(source) {
                    return;
                }
                s.health.last_ai_err_ms.store(now, Ordering::Relaxed);
                if now.saturating_sub(s.last_ai_error_tile_ms) >= AI_ERROR_TILE_DEBOUNCE_MS {
                    s.last_ai_error_tile_ms = now;
                    true
                } else {
                    false
                }
            };
            if should_notify {
                // Generic message — NEVER the raw chain (it carries the local
                // server's LAN IP / base_url; the tile is screen-shared). A
                // deep-locked managed server gets the specific localized
                // notice so the absence of answers reads as deliberate.
                let ui_is_ru = cfg.read().ui_is_ru();
                if let Some(rate_limit) = e.downcast_ref::<overlay_backend::RateLimit>() {
                    let _ = spawn(
                        TileSpec {
                            question: if ui_is_ru {
                                "AI: лимит запросов"
                            } else {
                                "AI rate limit"
                            }
                            .into(),
                            answer: crate::app_state::ai_rate_limit_text(*rate_limit, ui_is_ru),
                            source: "ai_error".into(),
                            is_translation: false,
                            highlights: vec!["AI error".into()],
                            summary_session: None,
                        },
                        MonitorHint::Auto,
                        TileKind::Error,
                    );
                    return;
                }
                if overlay_backend::deep_lock::is_blocked_error(&chain) {
                    let _ = spawn(
                        TileSpec {
                            question: if ui_is_ru {
                                "Локальный AI заблокирован".into()
                            } else {
                                "Local AI is locked".into()
                            },
                            answer: overlay_backend::deep_lock::blocked_notice(ui_is_ru).into(),
                            source: "ai_error".into(),
                            is_translation: false,
                            highlights: vec!["AI error".into()],
                            summary_session: None,
                        },
                        MonitorHint::Auto,
                        TileKind::Error,
                    );
                    return;
                }
                let reason = crate::app_state::ai_error_text(
                    crate::app_state::classify_ai_error(&chain),
                    ui_is_ru,
                );
                let _ = spawn(
                    TileSpec {
                        question: if ui_is_ru {
                            "AI недоступен"
                        } else {
                            "AI unavailable"
                        }
                        .into(),
                        answer: if ui_is_ru {
                            format!(
                                    "**Не получаю ответ от AI:** {reason}\n\nАвто-подсказки приостановлены, пока AI не ответит. Проверьте локальный AI-сервер или AI-мост (Настройки -> Модели ИИ). Можно перезапустить приложение значком «Аварийный перезапуск» на панели."
                                )
                        } else {
                            format!(
                                    "**No answer from the AI:** {reason}\n\nAuto hints are paused until the AI answers. Check the local AI server or the AI bridge (Settings -> AI models). You can restart the app using the 'Emergency restart' icon on the bar."
                                )
                        },
                        source: "ai_error".into(),
                        is_translation: false,
                        highlights: vec!["AI error".into()],
                        summary_session: None,
                    },
                    MonitorHint::Auto,
                    TileKind::Error,
                );
            }
            return;
        }
    };
    let latency_ms = t0.elapsed().as_millis() as u64;

    let output_tokens_est = (answer.chars().count() as u64) / 4;
    let micro = endpoint.billed_microcents(input_tokens_est, output_tokens_est);
    // Check the generation under the same lock as all the writebacks.
    let visible = visible_auto_answer(&answer, fast);
    let (total_usd, show_answer) = {
        let mut s = lock(&rt);
        if !s.accepts_request(session_gen) || draft::retracted(turn.as_ref()) {
            drop(s);
            drop_placeholder(&events);
            return;
        }
        s.health
            .last_ai_ok_ms
            .store(now_unix_ms() as u64, Ordering::Relaxed);
        s.session_cost_microcents = s.session_cost_microcents.saturating_add(micro);
        let show_answer = !visible.trim().is_empty() && s.accepts_audio(source);
        if show_answer {
            s.last_question = Some(question_label.clone());
            s.last_answer = Some(visible.into_owned());
        }
        if show_answer && finish_reason != "eof" && finish_reason != NEXT_QUESTION {
            if s.qa_cache.len() >= QA_CACHE_MAX_ENTRIES {
                let now = Instant::now();
                let mut by_age: Vec<(String, Duration)> = s
                    .qa_cache
                    .iter()
                    .map(|(k, (_, ts))| (k.clone(), now.duration_since(*ts)))
                    .collect();
                by_age.sort_by_key(|(_, age)| std::cmp::Reverse(*age));
                for (k, _) in by_age.into_iter().take(QA_CACHE_MAX_ENTRIES / 2) {
                    s.qa_cache.remove(&k);
                }
            }
            s.qa_cache
                .insert(cache_key, (answer.clone(), Instant::now()));
        }

        (
            ai::microcents_to_usd(s.session_cost_microcents),
            show_answer,
        )
    };
    events.emit(
        "cost:update",
        serde_json::json!({ "session_usd": total_usd }),
    );

    journal.write(&JournalEvent::AiResponse {
        unix_ms: now_unix_ms(),
        purpose: "auto_tile",
        model,
        latency_ms,
        // Provider finish reason, or "next_question" for a completed
        // local line handed off early. Partial replies are never cached.
        finish_reason: &finish_reason,
        text: &answer,
        output_tokens_est,
        cost_microcents: micro,
    });

    if !show_answer {
        drop_placeholder(&events);
        return;
    }
    let answer_for_journal = answer.clone();
    // The streamed tile gets the complete answer in place, with the same
    // dialog wiring a finished auto tile gets; without one (its spawn
    // failed) the tile opens now, as before.
    let finished = match &stream_label {
        Some(label) => {
            events.emit(
                AUTO_TILE_FILL_CHANNEL,
                serde_json::json!({
                    "label": label,
                    "question": question_label,
                    "answer": answer,
                    "highlights": highlights_for_spec,
                    "stealth": stealth,
                }),
            );
            Ok(label.clone())
        }
        None => spawn(
            TileSpec {
                question: question_label.clone(),
                answer,
                source: "auto_tile".into(),
                is_translation: false,
                highlights: highlights_for_spec,
                summary_session: None,
            },
            monitor_hint,
            TileKind::Auto,
        ),
    };
    match finished {
        Ok(label) => {
            journal.write(&JournalEvent::TileSpawn {
                unix_ms: now_unix_ms(),
                label: &label,
                question: &question_label,
                answer: &answer_for_journal,
            });
        }
        Err(e) => log_warn(&format!("auto-tile spawn failed: {e}")),
    }
}

/// Stop the active session: aborts all spawned tasks, drops the
/// capture handle, closes the journal. Returns the transcript
/// snapshot so the caller can pass it to `run_post_meeting_debrief`.
///
/// Phase E5 wiring: caller is expected to invoke `maybe_run_debrief`
/// with the returned snapshot — that helper checks the debrief gate
/// (cfg opt-in + ≥30s session + ≥5 mic lines + AI configured local-or-cloud)
/// and fires `overlay_backend::runtime::run_post_meeting_debrief`.
pub fn stop_session(rt: SharedSlintRuntime, cfg: &SharedConfig) -> Vec<TranscriptLine> {
    stop_session_with_events(rt, cfg, None)
}

pub fn stop_session_with_events(
    rt: SharedSlintRuntime,
    cfg: &SharedConfig,
    events: Option<&Arc<dyn RuntimeEvents>>,
) -> Vec<TranscriptLine> {
    ai::local_server::clear_hot_prompt();
    let mut s = lock(&rt);
    let capture = s.capture.take();
    s.capture_stopping = false;
    #[cfg(target_os = "macos")]
    let system_start_pending = capture
        .as_ref()
        .is_some_and(|capture| capture.request_stop_and_check_native_start());
    #[cfg(not(target_os = "macos"))]
    let system_start_pending = false;
    if system_start_pending {
        // The native TCC call can remain blocked after handle drop. Keep global
        // ownership until process exit rather than permit a second process tap.
        SYSTEM_AUDIO_SESSION_STUCK.store(true, Ordering::Release);
    }
    s.system_audio_collector = None;
    s.semantic_session = None;
    s.auto_semantic = None;
    // Independent manual asks must stop before their journal is closed.
    s.cancel_session_requests();
    // Bump generation so an in-flight auto-tile call from this session
    // discards its result instead of spawning a tile after the stop.
    s.session_gen = s.session_gen.wrapping_add(1);
    s.abort_session_tasks();
    s.health.last_audio_frame_ms.store(0, Ordering::Relaxed);
    s.health.last_stt_ok_ms.store(0, Ordering::Relaxed);
    s.health.last_ai_ok_ms.store(0, Ordering::Relaxed);
    // v0.8.2 (N2) — symmetry with start_session (which resets all five): also
    // clear the AI-error marker + error-tile debounce on stop so health reads
    // clean between sessions (defense-in-depth alongside the M1 gen-guard).
    s.health.last_ai_err_ms.store(0, Ordering::Relaxed);
    s.last_ai_error_tile_ms = 0;
    // Suflyor E2 — zero (NOT seed) so the final post-stop emit reads "idle",
    // and re-arm the mic-down notice for the next session.
    s.health.last_mic_frame_ms.store(0, Ordering::Relaxed);
    s.mic_down_notified = false;
    // Keep the existing cost bound, but apply it to the speaker the coach
    // evaluates. A long answer from the other party must not erase earlier speech.
    let mut snapshot: Vec<_> = s
        .full_transcript
        .iter()
        .rev()
        .filter(|line| line.source == AudioSource::Mic)
        .take(crate::runtime_state::TRANSCRIPT_MAX_LINES)
        .cloned()
        .collect();
    snapshot.reverse();
    s.transcript.clear();
    // v0.12.0 — deliberately NOT clearing s.full_transcript here: the
    // Summary button must still work after Стоп (it resets on the next
    // Старт in start_session_inner).
    let journal = s.journal.take();
    drop(s);
    drop(capture);
    if !system_start_pending {
        release_system_audio_session();
    }
    stt::reset_gigaam_cache();
    // Write the SessionSummary roll-up + SessionStop marker before closing, so
    // the journal has the "how did this session go" one-liner on disk (audit:
    // these were defined + counted but never emitted on the shipping stack).
    if let Some(j) = journal {
        let _ = j.flush(Duration::from_millis(500));
        if let Some(c) = j.snapshot_counters() {
            let now = overlay_backend::journal::now_unix_ms();
            j.write(&overlay_backend::journal::JournalEvent::SessionSummary {
                unix_ms: now,
                duration_ms: now.saturating_sub(c.start_unix_ms),
                transcript_lines: c.transcript_mic + c.transcript_system,
                transcript_mic: c.transcript_mic,
                transcript_system: c.transcript_system,
                detector_triggered: c.detector_triggered,
                detector_skipped: c.detector_skipped,
                ai_requests_total: c.ai_requests_total,
                ai_responses_ok: c.ai_responses_ok,
                ai_errors: c.ai_errors,
                tiles_spawned: c.tiles_spawned,
                rate_limited: c.rate_limited,
                total_cost_microcents: c.total_cost_microcents,
            });
            j.write(&overlay_backend::journal::JournalEvent::SessionStop { unix_ms: now });
        }
        let shutdown_result = j.shutdown(Duration::from_secs(3));
        let status = j.status();
        if let Err(e) = &shutdown_result {
            log_warn(&format!(
                "journal shutdown on stop did not confirm durability: {e:#}"
            ));
        }
        if shutdown_result.is_err() || status.has_unsaved() {
            if let Some(ev) = events {
                let is_ru = cfg.read().ui_is_ru();
                let (title, body) = if is_ru {
                    (
                        "Журнал сессии не сохранён полностью".to_string(),
                        format!(
                            "Не удалось подтвердить запись журнала сессии на диск (не сохранено записей: {}). Проверьте свободное место на диске.",
                            status.unsaved_events.max(1)
                        ),
                    )
                } else {
                    (
                        "Session journal not fully saved".to_string(),
                        format!(
                            "Could not confirm the session journal was written to disk (unsaved entries: {}). Check free disk space.",
                            status.unsaved_events.max(1)
                        ),
                    )
                };
                let _ = ev.spawn_tile_full(
                    TileSpec {
                        question: title,
                        answer: body,
                        source: "journal".to_string(),
                        ..Default::default()
                    },
                    MonitorHint::Primary,
                    true,
                    TileKind::Error,
                );
            }
        }
        let journal_path = j.current_path();
        drop(j);
        // v0.17.2 (тестер P0.1) — project the just-closed session into the
        // archive catalog NOW. The catalog used to be indexed ONLY at app
        // launch (overlay_host.rs reindex_default), so a session finished in
        // the CURRENT run stayed invisible to the F7 archive — and its
        // "↻ Summary" — until a restart. Off the UI thread, best-effort;
        // `index_journal_file` replaces the row wholesale, so a row indexed
        // mid-session (archive opened during the call → status "crashed")
        // is corrected to its final counts + "completed" here.
        if cfg.read().session_archive_enabled {
            if let Some(path) = journal_path {
                std::thread::spawn(move || {
                    // Shutdown above normally made SessionStop durable. Retain
                    // the retries for a shutdown error or transient SQLITE_BUSY.
                    let mut last_err: Option<anyhow::Error> = None;
                    for attempt in 0..4u8 {
                        if attempt > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(400));
                        }
                        let indexed = overlay_backend::persistence::open_default_store().and_then(
                            |mut store| {
                                overlay_backend::persistence::index_journal_file(&mut store, &path)
                            },
                        );
                        match indexed {
                            Ok(Some(sess)) => {
                                let done = sess.status == "completed";
                                log_info(&format!(
                                    "archive: indexed closed session {} ({} lines, {} ai turns, {}{})",
                                    sess.id,
                                    sess.transcript_lines,
                                    sess.ai_turns_count,
                                    sess.status,
                                    if done { "" } else { " — awaiting stop marker" }
                                ));
                                last_err = None;
                                if done {
                                    break;
                                }
                            }
                            // No usable event yet (the journal writer is still
                            // draining the stop marker) — retry on the next pass.
                            Ok(None) => last_err = None,
                            Err(e) => last_err = Some(e),
                        }
                    }
                    if let Some(e) = last_err {
                        eprintln!("[slint-session] WARN: archive index on stop failed: {e:#}");
                    }
                });
            }
        }
    }
    snapshot
}

/// Minimum session duration (≥30s) before debrief considered
/// worthwhile. Matches src-tauri's gate. Stops single-question
/// sessions from running an expensive debrief AI call.
const DEBRIEF_MIN_SESSION_MS: u64 = 30_000;
/// Minimum number of mic-source transcript lines before debrief
/// runs (user must have actually spoken).
const DEBRIEF_MIN_MIC_LINES: usize = 5;

/// Gate-skip reasons that warrant a USER-VISIBLE notice — shared so `debrief_gate`
/// (producer) and `maybe_run_debrief` (the notice mapping) cannot drift apart if
/// the wording changes. The other reasons (disabled / too-short / no-speech) stay
/// silent and need no constant.
const SKIP_AI_NOT_CONFIGURED: &str =
    "AI not configured — enable a provider in Settings → AI models";
const SKIP_NOT_ENOUGH_MIC: &str = "not enough mic lines for meaningful debrief";

/// Phase E5 — gate the debrief call. `Ok(())` means the debrief
/// should fire; `Err(reason)` short-circuits with a log line.
/// Mirrors src-tauri's `should_run_debrief` invariants.
pub fn debrief_gate(
    cfg: &SharedConfig,
    transcript: &[TranscriptLine],
    session_duration_ms: u64,
) -> Result<(), &'static str> {
    let c = cfg.read();
    if !c.post_meeting_debrief_enabled {
        return Err("post-meeting debrief disabled in Settings → 🎯 Coaching");
    }
    // Resolve the ACTIVE provider (local OR cloud) — the SAME `configured` check
    // that powers "AI: ready" in Diagnostics. The old gate tested the raw cloud
    // `ai_bearer`, which is ALWAYS empty for a local-provider user, so their
    // debrief was silently skipped even though `run_post_meeting_debrief` itself
    // already resolves the local endpoint (a local server needs no bearer).
    if !c.readiness().ai.configured {
        return Err(SKIP_AI_NOT_CONFIGURED);
    }
    if session_duration_ms < DEBRIEF_MIN_SESSION_MS {
        return Err("session too short (<30s)");
    }
    let mic_lines = transcript
        .iter()
        .filter(|l| matches!(l.source, AudioSource::Mic))
        .count();
    if mic_lines < DEBRIEF_MIN_MIC_LINES {
        return Err(SKIP_NOT_ENOUGH_MIC);
    }
    Ok(())
}

/// Run coaching in the background for eligible meetings. Report failed
/// requests and missing setup, keeping deliberate skips quiet.
pub fn maybe_run_debrief(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    transcript: Vec<TranscriptLine>,
    session_id: String,
    session_duration_ms: u64,
    rt_handle: &tokio::runtime::Handle,
) {
    match debrief_gate(&cfg, &transcript, session_duration_ms) {
        Ok(()) => {
            log_info(&format!(
                "running post-meeting debrief ({} lines, {}s)",
                transcript.len(),
                session_duration_ms / 1000
            ));
            rt_handle.spawn(async move {
                overlay_backend::runtime::run_post_meeting_debrief(
                    events, cfg, transcript, session_id,
                )
                .await;
            });
        }
        Err(reason) => {
            log_info(&format!("post-meeting debrief skipped: {reason}"));
            // C — surface a NOTICE for the cases the user would expect feedback
            // on; stay silent for "disabled" and trivially-short / no-speech
            // sessions (don't nag on quick test runs).
            let is_ru = cfg.read().ui_is_ru();
            let mic_lines = transcript
                .iter()
                .filter(|l| matches!(l.source, AudioSource::Mic))
                .count();
            let notice: Option<String> = if reason == SKIP_AI_NOT_CONFIGURED {
                Some(if is_ru {
                    "Коучинг включён, но AI не настроен — откройте Настройки → Модели ИИ."
                        .to_string()
                } else {
                    "Coaching is on, but no AI provider is configured — open Settings → AI models."
                        .to_string()
                })
            } else if reason == SKIP_NOT_ENOUGH_MIC && mic_lines >= 1 {
                Some(if is_ru {
                    "Недостаточно вашей речи в этой сессии для разбора.".to_string()
                } else {
                    "Not enough of your speech in this session to build a debrief.".to_string()
                })
            } else {
                None
            };
            if let Some(body) = notice {
                overlay_backend::runtime::spawn_debrief_notice(events.as_ref(), &cfg, body);
            }
        }
    }
}

/// Local meeting-ending phrase detector — same patterns as src-tauri's
/// `meeting_ending_phrase_match`. Duplicated until/unless we move it
/// to overlay-backend in a future cleanup phase. Conservative tuning
/// (multi-word patterns only — no false positives on plain "thanks").
#[must_use]
pub fn meeting_ending_phrase_match(text: &str) -> bool {
    let s = text.to_lowercase();
    let patterns_en = [
        "thanks for your time",
        "thank you for your time",
        "we'll be in touch",
        "we will be in touch",
        "we'll get back to you",
        "we will get back to you",
        "appreciate your time",
        "any final questions",
        "any questions for us",
        "that's all from my side",
        "that wraps it up",
        "let's wrap up",
        "let's call it",
        "have a great rest of your day",
    ];
    let patterns_ru = [
        "спасибо за уделённое время",
        "спасибо за уделенное время",
        "приятно было пообщаться",
        "приятно было поговорить",
        "приятно было познакомиться",
        "будем на связи",
        "свяжемся с вами",
        "ответим в течение",
        "у вас есть вопросы к нам",
        "есть вопросы ко мне",
        "на этом завершим",
        "давайте подытожим",
        "хорошего дня",
        "всего доброго",
    ];
    for p in patterns_en.iter().chain(patterns_ru.iter()) {
        if s.contains(p) {
            return true;
        }
    }
    false
}

fn log_warn(msg: &str) {
    eprintln!("[slint-session] WARN: {msg}");
}
fn log_info(msg: &str) {
    eprintln!("[slint-session] INFO: {msg}");
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests need brevity for Result/Option assertions; runtime stays strict"
)]
mod tests {
    use super::*;

    static SYSTEM_AUDIO_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn recovery_does_not_replace_a_running_session() {
        let rt = crate::runtime_state::shared_runtime();
        lock(&rt).journal = Some(Journal::default());
        let cfg = overlay_backend::config::shared_from(Default::default());
        let result = start_session_with_recovery(
            Arc::new(RecordingEvents::default()),
            cfg,
            rt.clone(),
            "previous".into(),
            |_| panic!("a live meeting must not be modified"),
        );
        assert!(result.unwrap_err().to_string().contains("already active"));
        assert!(lock(&rt).journal.is_some());
    }

    #[test]
    fn rejected_session_start_preserves_previous_transcript_and_bookkeeping() {
        let _guard = SYSTEM_AUDIO_TEST_LOCK.lock().unwrap();
        SYSTEM_AUDIO_SESSION_STUCK.store(false, Ordering::Release);
        SYSTEM_AUDIO_OWNER.store(SYSTEM_AUDIO_OWNER_NONE, Ordering::Release);
        let rt = crate::runtime_state::shared_runtime();
        {
            let mut state = lock(&rt);
            let line = TranscriptLine {
                source: AudioSource::System,
                text: "Previous session transcript".into(),
                timestamp_ms: 123,
            };
            state.transcript.push_back(line.clone());
            state.full_transcript.push_back(line);
            state.full_transcript_truncated = true;
            state.session_name = Some("Previous session".into());
            state.last_question = Some("Previous question".into());
            state.last_answer = Some("Previous answer".into());
            state.session_cost_microcents = 42;
            state.session_gen = 7;
            state.paused = true;
        }
        let previous = lock(&rt).session_request_scope();
        let aux = try_acquire_system_audio_aux().unwrap();
        assert!(prepare_session_start(&rt, || Ok(()), || Ok(())).is_err());
        drop(aux);
        assert!(prepare_session_start::<()>(
            &rt,
            || anyhow::bail!("no input"),
            || panic!("must not update context")
        )
        .is_err());
        assert!(
            prepare_session_start(&rt, || Ok(()), || anyhow::bail!("context rejected")).is_err()
        );
        lock(&rt).capture_stopping = true;
        assert!(prepare_session_start(&rt, || Ok(()), || panic!("already stopped")).is_err());
        lock(&rt).capture_stopping = false;
        {
            let state = lock(&rt);
            assert_eq!(state.transcript.len(), 1);
            assert_eq!(state.full_transcript.len(), 1);
            assert_eq!(state.full_transcript[0].text, "Previous session transcript");
            assert!(state.full_transcript_truncated);
            assert_eq!(state.session_name.as_deref(), Some("Previous session"));
            assert_eq!(state.last_question.as_deref(), Some("Previous question"));
            assert_eq!(state.last_answer.as_deref(), Some("Previous answer"));
            assert_eq!(state.session_cost_microcents, 42);
            assert_eq!(state.session_gen, 7);
            assert!(state.paused);
        }
        assert!(!previous.has_changed().unwrap());
        let (owner, ()) = prepare_session_start(&rt, || Ok(()), || Ok(())).unwrap();
        assert!(previous.has_changed().is_err());
        let state = lock(&rt);
        assert!(state.transcript.is_empty());
        assert!(state.full_transcript.is_empty());
        assert!(!state.full_transcript_truncated);
        assert_eq!(state.session_cost_microcents, 0);
        assert_eq!(state.session_gen, 8);
        assert!(state.last_question.is_none());
        assert!(state.last_answer.is_none());
        assert!(!state.paused);
        drop(state);
        drop(owner);
    }

    #[test]
    fn duplicates_do_not_consume_quota_or_hide_long_distinct_questions() {
        use Admission::*;
        let mut s = SlintRuntime::default();
        let now = Instant::now();
        let cap = MAX_TILES_PER_MIN;
        assert_eq!(admit_question(&mut s, "first", now, cap), Accepted);
        for _ in 0..5 {
            assert_eq!(admit_question(&mut s, "first", now, cap), Duplicate);
        }
        assert_eq!(admit_question(&mut s, "next", now, cap), Accepted);
        let prefix = "какой алгоритм выбрать ".repeat(4);
        for suffix in ["для чтения?", "для записи?"] {
            assert_eq!(
                admit_question(&mut s, &format!("{prefix}{suffix}"), now, cap),
                Accepted
            );
        }
        assert_eq!(s.recent_questions.len(), 4);
        for q in ["five", "six"] {
            assert_eq!(admit_question(&mut s, q, now, cap), Accepted);
        }
        assert_eq!(admit_question(&mut s, "first", now, cap), Duplicate);
        assert_eq!(
            admit_question(&mut s, "seven", now + Duration::from_secs(30), cap),
            Limited
        );
        assert_eq!(
            admit_question(&mut s, "seven", now + Duration::from_secs(60), cap),
            Accepted
        );
        assert_eq!(s.recent_questions.len(), 1);
    }

    #[test]
    fn only_fast_auto_replies_treat_the_last_label_as_metadata() {
        for text in ["Terms:", "**Terms:** Raft", "Термины:  "] {
            assert!(visible_auto_answer(text, true).is_empty());
            assert_eq!(visible_auto_answer(text, false), text);
        }
        assert_eq!(visible_auto_answer("Text.\nTerms: DDL", true), "Text.");
        assert_eq!(visible_auto_answer("Text.\nTerms:", false), "Text.\nTerms:");
    }

    #[tokio::test]
    async fn stale_or_suppressed_semantic_decisions_cannot_open_tiles() {
        let mut c = overlay_backend::config::Config::defaults();
        c.auto_tiles_enabled = true;
        c.semantic_detector_mode = "local_model".into();
        assert!(hybrid_auto_enabled(&c));
        c.auto_tile_every_line = true;
        assert!(!hybrid_auto_enabled(&c));
        c.auto_tile_every_line = false;
        c.deep_lock = true;
        assert!(!auto_allowed(&c, AudioSource::System));
        c.deep_lock = false;
        c.suppress_tiles = true;
        assert!(!auto_allowed(&c, AudioSource::System));
        let mut s = SlintRuntime {
            auto_semantic: Some(LiveSemanticSession::start(LiveOptions {
                route_ready_questions: false,
                detector: overlay_backend::semantic_engine::live::LiveDetectorKind::RulesFallback,
                trigger_keywords: String::new(),
                meeting_context: String::new(),
            })),
            ..SlintRuntime::default()
        };
        assert!(live_result_allowed(&s, 0, AudioSource::Mic, 0));
        s.paused = true;
        assert!(!live_result_allowed(&s, 0, AudioSource::System, 0));
        s.paused = false;
        s.update_semantic_mic_gate(true);
        assert!(!live_result_allowed(&s, 0, AudioSource::Mic, 1));
        assert!(!live_result_allowed(&s, 0, AudioSource::System, 0));
        assert!(live_result_allowed(&s, 0, AudioSource::System, 1));
        s.session_gen += 1;
        assert!(!live_result_allowed(&s, 0, AudioSource::System, 1));
    }

    fn local_auto_test_config() -> SharedConfig {
        let mut c = overlay_backend::config::Config::defaults();
        c.ai_provider = "local".into();
        c.ai_local_base_url = serve_sse(vec![(200, SSE_ANSWER)]);
        c.ai_local_model = "local-model".into();
        c.auto_tiles_enabled = true;
        c.auto_tile_every_line = false;
        c.suppress_tiles = false;
        c.deep_lock = false;
        c.trigger_keywords.clear();
        c.ai_fast_answers = false;
        c.semantic_detector_mode = "local_model".into();
        Arc::new(c.into())
    }

    #[tokio::test]
    #[ignore = "requires T_DECISION_TEST_SERVER and T_DECISION_TEST_MODEL (prepared 0.8B)"]
    async fn live_hybrid_joins_paused_question_and_streams_one_answer() {
        check_joined_answer(
            "Как работает балансировка нагрузки…",
            "в Kubernetes при двух кластерах?",
            stt::FlushReason::Silence,
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "requires T_DECISION_TEST_SERVER and T_DECISION_TEST_MODEL (prepared 0.8B)"]
    async fn live_hybrid_joins_forced_cut_and_recovers_low_confidence_question() {
        check_joined_answer(
            "Как выбрать стратегию деплоя?",
            "Если нельзя останавливать приложение?",
            stt::FlushReason::MaxDuration,
        )
        .await;
    }

    async fn check_joined_answer(first: &str, last: &str, first_flush: stt::FlushReason) {
        use overlay_backend::semantic_engine::{
            live::{LiveDetectorKind, LiveStatus},
            models::SMALL_MODEL,
        };
        let (session, decisions) = LiveSemanticSession::start_observed(LiveOptions {
            route_ready_questions: false,
            detector: LiveDetectorKind::LocalModel {
                executable: std::env::var_os("T_DECISION_TEST_SERVER").unwrap().into(),
                model: std::env::var_os("T_DECISION_TEST_MODEL").unwrap().into(),
                expected_patched_sha256: SMALL_MODEL.patched_sha256.into(),
                threads: 1,
                gpu_offload: false,
            },
            trigger_keywords: String::new(),
            meeting_context: String::new(),
        });
        tokio::time::timeout(Duration::from_secs(60), async {
            while session.snapshot().status == LiveStatus::Loading {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(session.snapshot().status, LiveStatus::Ready);
        let rt = crate::runtime_state::shared_runtime();
        lock(&rt).auto_semantic = Some(session);
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let task = tokio::spawn(transcript_forwarder(
            rx,
            Some(decisions),
            Arc::new(RecordingEvents::default()),
            local_auto_test_config(),
            rt.clone(),
            Journal::default(),
            0,
        ));
        for (id, text) in [(1, first), (2, last), (2, last)] {
            tx.send(stt::TranscriptEvent {
                source: AudioSource::System,
                text: text.into(),
                timestamp_ms: id * 1000,
                segment_id: id,
                flush_reason: if id == 1 {
                    first_flush
                } else {
                    stt::FlushReason::Silence
                },
                speech_end_ts_ms: id * 1000 + 800,
            })
            .await
            .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            while lock(&rt).last_answer.is_none() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        drop(tx);
        task.await.unwrap();
        let state = lock(&rt);
        let snapshot = state.auto_semantic.as_ref().unwrap().snapshot();
        assert_eq!(snapshot.metrics.analyses, 1);
        assert_eq!(snapshot.metrics.duplicates, 1);
        assert_eq!(state.recent_questions.len(), 1);
        assert_eq!(state.last_question, Some(format!("{first} {last}")));
    }

    #[tokio::test]
    async fn model_question_bypasses_legacy_redetection_and_streams_one_answer() {
        let text = "Разберём причины деградации сервиса";
        assert!(auto_tile_trigger(text, false, "").is_none());
        let cfg = local_auto_test_config();
        let rt = crate::runtime_state::shared_runtime();
        lock(&rt).auto_semantic = Some(LiveSemanticSession::start(LiveOptions {
            route_ready_questions: false,
            detector: overlay_backend::semantic_engine::live::LiveDetectorKind::RulesFallback,
            trigger_keywords: String::new(),
            meeting_context: String::new(),
        }));
        let recorder = Arc::new(RecordingEvents::default());
        // Switching to local inference still works after a paid session hit its cap.
        cfg.write().max_session_cost_usd = 1.0;
        lock(&rt).session_cost_microcents = 100_000_000;
        lock(&rt).session_gen = 1;
        for generation in [0, 1, 1] {
            maybe_spawn_auto_tile(
                recorder.clone(),
                cfg.clone(),
                rt.clone(),
                Journal::default(),
                AutoInput {
                    text: text.into(),
                    source: AudioSource::System,
                    epoch: Some(0),
                    proposal: None,
                    revision: None,
                },
                generation,
            )
            .await;
            if generation == 0 {
                assert!(lock(&rt).recent_questions.is_empty());
                assert!(lock(&rt).last_answer.is_none());
            }
        }
        let state = lock(&rt);
        assert_eq!(state.session_cost_microcents, 100_000_000);
        assert_eq!(state.recent_questions.len(), 1);
        assert_eq!(state.last_question.as_deref(), Some(text));
        assert_eq!(state.last_answer.as_deref(), Some("first answer"));
        let events = recorder.0.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|(channel, _)| channel == AUTO_TILE_FILL_CHANNEL)
                .count(),
            1
        );
    }

    #[test]
    fn auto_tile_permit_is_single_flight_per_session() {
        let state = AtomicU64::new(0);
        let first = try_acquire_auto_tile(&state, 1).expect("first session should acquire");
        assert!(try_acquire_auto_tile(&state, 1).is_none());

        let second = try_acquire_auto_tile(&state, 2).expect("new session should supersede old");
        drop(first);
        assert!(try_acquire_auto_tile(&state, 2).is_none());
        assert!(try_acquire_auto_tile(&state, 1).is_none());

        drop(second);
        assert!(try_acquire_auto_tile(&state, 1).is_none());
        assert!(try_acquire_auto_tile(&state, 2).is_some());
    }

    #[test]
    fn auto_tile_cache_hash_tracks_every_prompt_input() {
        let transcript = vec!["[СОБЕСЕДНИК] вопрос".to_string()];
        let base = auto_tile_prompt_hash("context", &transcript, false, false);

        assert_ne!(
            base,
            auto_tile_prompt_hash("changed", &transcript, false, false)
        );
        assert_ne!(
            base,
            auto_tile_prompt_hash("context", &["new line".to_string()], false, false)
        );
        assert_ne!(
            base,
            auto_tile_prompt_hash("context", &transcript, true, false)
        );
        assert_ne!(
            base,
            auto_tile_prompt_hash("context", &transcript, false, true)
        );
    }

    #[test]
    fn auto_tile_policy_and_token_selection_follow_mlx_rules() {
        assert!(auto_tile_single_flight_required(true, false));
        assert!(auto_tile_single_flight_required(true, true));
        assert!(auto_tile_single_flight_required(false, true));
        assert!(!auto_tile_single_flight_required(false, false));

        assert_eq!(auto_tile_max_tokens(true), 384);
        assert_eq!(auto_tile_max_tokens(false), 4096);
    }

    #[test]
    fn aggressive_auto_tile_uses_question_suffix_and_filters_noise() {
        match auto_tile_trigger(
            "Мы закончили обсуждать прошлую тему. Что такое контейнеризация?",
            true,
            "",
        ) {
            Some(backend_runtime::Trigger::Question(question)) => {
                assert_eq!(question, "Что такое контейнеризация?");
            }
            other => panic!("expected extracted question, got {other:?}"),
        }

        let statement = "Сегодня обсуждаем распределённые системы";
        match auto_tile_trigger(statement, true, "") {
            Some(backend_runtime::Trigger::Question(question)) => {
                assert_eq!(question, statement);
            }
            other => panic!("expected whole statement, got {other:?}"),
        }

        assert!(auto_tile_trigger("Ладно", true, "").is_none());
        assert!(auto_tile_trigger("ага ага ага ага", true, "").is_none());
    }

    #[test]
    fn normal_auto_tile_mode_still_delegates_to_detector() {
        match auto_tile_trigger("Сервис использует Kubernetes", false, "Kubernetes")
        {
            Some(backend_runtime::Trigger::Keyword(keyword, line)) => {
                assert_eq!(keyword, "Kubernetes");
                assert_eq!(line, "Сервис использует Kubernetes");
            }
            other => panic!("expected keyword trigger, got {other:?}"),
        }
    }

    #[test]
    fn system_audio_owner_is_atomic_between_session_and_auxiliary_capture() {
        let _guard = SYSTEM_AUDIO_TEST_LOCK.lock().unwrap();
        SYSTEM_AUDIO_SESSION_STUCK.store(false, Ordering::Release);
        SYSTEM_AUDIO_OWNER.store(SYSTEM_AUDIO_OWNER_NONE, Ordering::Release);

        let aux = try_acquire_system_audio_aux().expect("aux should claim the idle owner");
        assert!(SystemAudioSessionStartGuard::acquire().is_err());
        drop(aux);

        let session =
            SystemAudioSessionStartGuard::acquire().expect("session should claim the idle owner");
        assert!(try_acquire_system_audio_aux().is_none());
        drop(session);
        assert_eq!(
            SYSTEM_AUDIO_OWNER.load(Ordering::Acquire),
            SYSTEM_AUDIO_OWNER_NONE
        );
    }

    #[test]
    fn session_restart_releases_prior_owner_and_reacquires() {
        let _guard = SYSTEM_AUDIO_TEST_LOCK.lock().unwrap();
        SYSTEM_AUDIO_SESSION_STUCK.store(false, Ordering::Release);
        SYSTEM_AUDIO_OWNER.store(SYSTEM_AUDIO_OWNER_NONE, Ordering::Release);

        // Simulate a running session holding the owner
        let mut session = SystemAudioSessionStartGuard::acquire().expect("initial session acquire");
        session.disarm(); // Leaves SYSTEM_AUDIO_OWNER as SESSION, simulating running state
        assert_eq!(
            SYSTEM_AUDIO_OWNER.load(Ordering::Acquire),
            SYSTEM_AUDIO_OWNER_SESSION
        );

        // Releasing prior session allows subsequent acquire
        release_system_audio_session();
        let session2 = SystemAudioSessionStartGuard::acquire()
            .expect("restarted session acquire should succeed");
        drop(session2);
        assert_eq!(
            SYSTEM_AUDIO_OWNER.load(Ordering::Acquire),
            SYSTEM_AUDIO_OWNER_NONE
        );
    }

    #[tokio::test]
    async fn audio_forwarder_gates_stt_while_paused_without_recording() {
        use crate::runtime_state::{lock, shared_runtime};

        let rt = shared_runtime();
        lock(&rt).paused = true;
        let (source_tx, source_rx) = tokio::sync::mpsc::channel(1);
        let mut stt_rx = forward_audio_chunks(source_rx, rt.clone(), None);
        source_tx
            .send(AudioChunk {
                source: AudioSource::System,
                pcm_i16: vec![1],
                timestamp_ms: 1,
            })
            .await
            .unwrap();
        drop(source_tx);
        assert!(stt_rx.recv().await.is_none());

        lock(&rt).paused = false;
        let (source_tx, source_rx) = tokio::sync::mpsc::channel(1);
        let mut stt_rx = forward_audio_chunks(source_rx, rt, None);
        source_tx
            .send(AudioChunk {
                source: AudioSource::System,
                pcm_i16: vec![2],
                timestamp_ms: 2,
            })
            .await
            .unwrap();
        drop(source_tx);
        assert_eq!(stt_rx.recv().await.unwrap().timestamp_ms, 2);
        assert!(stt_rx.recv().await.is_none());
    }

    /// Suflyor E5 — a muted mic chunk is dropped at the shared gate BEFORE
    /// STT submission (previously it was transcribed, then discarded), while
    /// system audio keeps flowing. Unmuting restores the mic flow.
    #[tokio::test]
    async fn audio_forwarder_drops_muted_mic_before_stt() {
        use crate::runtime_state::{lock, shared_runtime};

        let rt = shared_runtime();
        lock(&rt).mic_muted = true;
        let (source_tx, source_rx) = tokio::sync::mpsc::channel(4);
        let mut stt_rx = forward_audio_chunks(source_rx, rt.clone(), None);
        source_tx
            .send(AudioChunk {
                source: AudioSource::Mic,
                pcm_i16: vec![1],
                timestamp_ms: 1,
            })
            .await
            .unwrap();
        source_tx
            .send(AudioChunk {
                source: AudioSource::System,
                pcm_i16: vec![2],
                timestamp_ms: 2,
            })
            .await
            .unwrap();
        drop(source_tx);
        let chunk = stt_rx.recv().await.unwrap();
        assert_eq!(chunk.source, AudioSource::System);
        assert!(
            stt_rx.recv().await.is_none(),
            "muted mic must not reach STT"
        );
        let health = lock(&rt)
            .health
            .snapshot(overlay_backend::journal::now_unix_ms() as u64);
        assert_eq!(
            health.audio, "ok",
            "capture health must stay fresh before the mute/STT gates"
        );
        assert_eq!(
            health.mic, "ok",
            "mic health must stay fresh before the mute/STT gates"
        );

        lock(&rt).mic_muted = false;
        let (source_tx, source_rx) = tokio::sync::mpsc::channel(4);
        let mut stt_rx = forward_audio_chunks(source_rx, rt, None);
        source_tx
            .send(AudioChunk {
                source: AudioSource::Mic,
                pcm_i16: vec![3],
                timestamp_ms: 3,
            })
            .await
            .unwrap();
        drop(source_tx);
        assert_eq!(stt_rx.recv().await.unwrap().timestamp_ms, 3);
        assert!(stt_rx.recv().await.is_none());
    }

    fn sample(source: AudioSource, value: i16) -> AudioChunk {
        AudioChunk {
            source,
            pcm_i16: vec![value; 320],
            timestamp_ms: 20,
        }
    }

    #[tokio::test]
    async fn muted_channel_never_reaches_the_recorder_or_stt() {
        use AudioSource::{Mic, System};

        for (muted, live, absent, present) in [
            (Mic, System, "mic.opus", "system.opus"),
            (System, Mic, "system.opus", "mic.opus"),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "suflyor-mute-{}-{}-{muted:?}",
                std::process::id(),
                now_unix_ms()
            ));
            let rt = crate::runtime_state::shared_runtime();
            lock(&rt).mic_muted = muted == Mic;
            lock(&rt).system_muted = muted == System;
            let (tx, rx) = tokio::sync::mpsc::channel(2);
            let mut speech = forward_audio_chunks(
                rx,
                rt.clone(),
                Some(SessionRecording {
                    recorder: SessionRecorder::start_in(dir.clone()).unwrap(),
                    events: Arc::new(RecordingEvents::default()),
                    ru: false,
                }),
            );
            tx.send(sample(muted, 17)).await.unwrap();
            tx.send(sample(live, 31)).await.unwrap();
            drop(tx);
            let chunk = speech.recv().await.unwrap();
            assert_eq!(chunk.source, live);
            assert_eq!(chunk.pcm_i16, vec![31; 320]);
            assert!(speech.recv().await.is_none());
            assert!(dir.join(present).is_file());
            assert!(!dir.join(absent).exists());
            std::fs::remove_dir_all(dir).unwrap();

            lock(&rt).mic_muted = false;
            lock(&rt).system_muted = false;
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let mut speech = forward_audio_chunks(rx, rt, None);
            tx.send(sample(muted, 42)).await.unwrap();
            assert_eq!(speech.recv().await.unwrap().pcm_i16, vec![42; 320]);
        }
    }

    #[tokio::test]
    async fn blocked_forwarder_rechecks_each_input_and_session_before_send() {
        use AudioSource::{Mic, System};
        type RuntimeChange = fn(&mut SlintRuntime);
        let cases: [(AudioSource, RuntimeChange); 5] = [
            (Mic, |s| s.mic_muted = true),
            (System, |s| s.system_muted = true),
            (System, |s| s.paused = true),
            (System, |s| s.capture_stopping = true),
            (System, |s| s.session_gen += 1),
        ];
        for (source, change) in cases {
            let rt = crate::runtime_state::shared_runtime();
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let mut speech = forward_audio_chunks(rx, rt.clone(), None);
            let capacity = speech.max_capacity();
            for _ in 0..capacity {
                tx.send(sample(Mic, 1)).await.unwrap();
            }
            tx.send(sample(source, 2)).await.unwrap();
            // The one-slot input has been consumed, but STT has no room yet.
            drop(tx.reserve().await.unwrap());
            drop(tx);
            change(&mut lock(&rt));
            for _ in 0..capacity {
                assert_eq!(speech.recv().await.unwrap().pcm_i16[0], 1);
            }
            assert!(speech.recv().await.is_none());
        }
    }

    #[tokio::test]
    async fn recording_error_warns_once_and_does_not_interrupt_recognition() {
        let events = Arc::new(RecordingEvents::default());
        let dir = std::env::temp_dir().join(format!(
            "suflyor-rec-failure-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
        std::fs::write(dir.join("mic.opus"), b"prior").unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let mut stt = forward_audio_chunks(
            rx,
            crate::runtime_state::shared_runtime(),
            Some(SessionRecording {
                recorder,
                events: events.clone(),
                ru: true,
            }),
        );
        for source in [AudioSource::Mic, AudioSource::System] {
            tx.send(AudioChunk {
                source,
                pcm_i16: vec![1; 320],
                timestamp_ms: 20,
            })
            .await
            .unwrap();
        }
        drop(tx);
        assert!(stt.recv().await.is_some());
        assert!(stt.recv().await.is_some());
        assert!(stt.recv().await.is_none());
        assert_eq!(std::fs::read(dir.join("mic.opus")).unwrap(), b"prior");
        assert!(dir.join("system.opus").is_file());
        std::fs::remove_dir_all(dir).unwrap();
        let warnings = events.0.lock().unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].0, "recording");
        assert_eq!(warnings[0].1, "Звук сессии записан не полностью");
    }

    /// Suflyor E2 — the mic-down notice fires once per failure episode and
    /// re-arms only on recovery (the health ticker runs every 2s, so the
    /// latch is what keeps a sustained outage at ONE tile).
    #[test]
    fn mic_notice_fires_once_per_down_episode() {
        assert_eq!(mic_notice_decision("ok", false), (false, false));
        // degraded alone never notifies (the health dot covers it).
        assert_eq!(mic_notice_decision("degraded", false), (false, false));
        // First "down" → notify + latch.
        assert_eq!(mic_notice_decision("down", false), (true, true));
        // Sustained down → silent.
        assert_eq!(mic_notice_decision("down", true), (false, true));
        // Recovery re-arms...
        assert_eq!(mic_notice_decision("ok", true), (false, false));
        // ...so the NEXT episode notifies again.
        assert_eq!(mic_notice_decision("down", false), (true, true));
        // idle (between sessions) leaves the latch untouched.
        assert_eq!(mic_notice_decision("idle", true), (false, true));
    }

    #[test]
    fn mic_down_notice_follows_ui_language() {
        assert_eq!(mic_down_notice(false).0, "Microphone unavailable");
        assert!(mic_down_notice(false).1.starts_with("The microphone"));
        assert!(mic_down_notice(false)
            .1
            .contains("Settings → Audio → Microphone device"));
        assert_eq!(mic_down_notice(true).0, "Микрофон не слышен");
        assert!(mic_down_notice(true).1.starts_with("Микрофон"));
        assert!(mic_down_notice(true)
            .1
            .contains("Настройки → Аудио → Устройство микрофона"));
    }

    #[test]
    fn meeting_ending_detects_canonical_patterns() {
        assert!(meeting_ending_phrase_match(
            "Well, thanks for your time today."
        ));
        assert!(meeting_ending_phrase_match("We'll be in touch by Friday."));
        assert!(meeting_ending_phrase_match(
            "Any final questions before we wrap?"
        ));
        assert!(meeting_ending_phrase_match("Let's wrap up here."));
        assert!(meeting_ending_phrase_match("Спасибо за уделённое время!"));
        assert!(meeting_ending_phrase_match("Будем на связи."));
        assert!(meeting_ending_phrase_match("Есть вопросы ко мне?"));
    }

    #[test]
    fn meeting_ending_ignores_mid_interview_thanks() {
        // Conservative: "thanks" alone is not enough; need multi-word
        // wrap-up pattern. Same invariant as src-tauri's test.
        assert!(!meeting_ending_phrase_match("Thanks for explaining that."));
        assert!(!meeting_ending_phrase_match("Спасибо за объяснение."));
        assert!(!meeting_ending_phrase_match(""));
    }

    #[test]
    fn late_finish_cannot_take_the_next_meetings_system_audio() {
        let rt = crate::runtime_state::shared_runtime();
        let collector = |generation| SystemAudioCollector {
            rt: Some(rt.clone()),
            generation,
        };
        let first = collector(1);
        {
            let mut state = lock(&rt);
            state.session_gen = 2;
            state.system_audio_collector = Some(vec![13, 15]);
        }
        let second = collector(2);
        #[cfg(target_os = "linux")]
        {
            assert!(!first.has_samples());
            assert!(second.has_samples());
        }
        assert_eq!(first.finish(), None);
        assert_eq!(second.finish(), Some(vec![13, 15]));
        lock(&rt).system_audio_collector = Some(Vec::new());
        let empty = collector(2);
        #[cfg(target_os = "linux")]
        assert!(!empty.has_samples());
        drop(empty);
        assert!(lock(&rt).system_audio_collector.is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn meeting_hold_only_acknowledges_its_first_complete_system_chunk() {
        let rt = crate::runtime_state::shared_runtime();
        lock(&rt).system_audio_collector = Some(Vec::new());
        let hold = SystemAudioCollector {
            rt: Some(rt.clone()),
            generation: lock(&rt).session_gen,
        };
        let mut empty = sample(AudioSource::System, 0);
        empty.pcm_i16.clear();
        for (chunk, ready) in [
            (sample(AudioSource::Mic, 42), false),
            (empty, false),
            (sample(AudioSource::System, 0), true),
            (sample(AudioSource::System, 7), true),
        ] {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let mut stt = forward_audio_chunks(rx, rt.clone(), None);
            tx.send(chunk).await.unwrap();
            drop(tx);
            while stt.recv().await.is_some() {}
            assert_eq!(hold.has_samples(), ready);
        }
        // Readiness is independent of loudness and must not consume initial silence.
        assert_eq!(
            hold.finish().unwrap(),
            [vec![0; 320], vec![7; 320]].concat()
        );
    }

    #[test]
    fn session_system_collector_is_source_filtered_and_bounded() {
        let mut state = SlintRuntime {
            system_audio_collector: Some(Vec::new()),
            ..Default::default()
        };
        collect_system_audio(
            &mut state,
            &AudioChunk {
                source: AudioSource::Mic,
                pcm_i16: vec![1, 2],
                timestamp_ms: 0,
            },
        );
        assert_eq!(state.system_audio_collector.as_deref(), Some([].as_slice()));
        collect_system_audio(
            &mut state,
            &AudioChunk {
                source: AudioSource::System,
                pcm_i16: vec![3; SESSION_SYSTEM_COLLECTOR_MAX_SAMPLES + 8],
                timestamp_ms: 0,
            },
        );
        assert_eq!(
            state.system_audio_collector.as_ref().map(Vec::len),
            Some(SESSION_SYSTEM_COLLECTOR_MAX_SAMPLES)
        );
    }

    // Stop releases the process-wide audio owner, even on an empty runtime.
    fn stop_test_session(rt: &SharedSlintRuntime) -> Vec<TranscriptLine> {
        let _guard = SYSTEM_AUDIO_TEST_LOCK.lock().unwrap();
        stop_session(rt.clone(), &Default::default())
    }

    #[test]
    fn stop_session_on_empty_rt_returns_empty_snapshot() {
        assert!(stop_test_session(&crate::runtime_state::shared_runtime()).is_empty());
    }

    #[tokio::test]
    async fn stop_session_cancels_a_pending_manual_request_without_late_writeback() {
        let rt = crate::runtime_state::shared_runtime();
        let scope = lock(&rt).session_request_scope();
        let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
        let writer = rt.clone();
        let writeback = async move {
            let answer = answer_rx.await.unwrap();
            let mut state = lock(&writer);
            state.last_answer = Some(answer);
            state.session_cost_microcents += 42;
        };
        let pending = tokio::spawn(crate::runtime_state::until_session_changes(
            scope, writeback,
        ));
        tokio::task::yield_now().await;
        stop_test_session(&rt);
        let _ = answer_tx.send("late answer".into());
        assert_eq!(pending.await.unwrap(), None);
        let state = lock(&rt);
        assert!(state.last_answer.is_none());
        assert_eq!(state.session_cost_microcents, 0);
    }

    #[test]
    fn debrief_retains_earlier_mic_lines_past_a_long_system_reply() {
        let rt = crate::runtime_state::shared_runtime();
        let limit = crate::runtime_state::TRANSCRIPT_MAX_LINES;
        {
            let mut state = lock(&rt);
            for n in 0..(2 * limit + 5) {
                push_transcript_line(
                    &mut state,
                    TranscriptLine {
                        source: if n < limit + 5 {
                            AudioSource::Mic
                        } else {
                            AudioSource::System
                        },
                        text: n.to_string(),
                        timestamp_ms: n as u64,
                    },
                );
            }
        }
        let snapshot = stop_test_session(&rt);
        assert_eq!(snapshot.len(), limit);
        assert!(snapshot.iter().all(|line| line.source == AudioSource::Mic));
        assert_eq!(snapshot[0].timestamp_ms, 5);
        assert_eq!(snapshot[limit - 1].timestamp_ms, (limit + 4) as u64);
        assert_eq!(lock(&rt).full_transcript.len(), 2 * limit + 5);
    }

    #[test]
    fn stop_session_keeps_full_transcript_for_summary() {
        use crate::runtime_state::{lock, push_transcript_line, shared_runtime};
        let rt = shared_runtime();
        {
            let mut s = lock(&rt);
            for i in 0..3u64 {
                push_transcript_line(
                    &mut s,
                    TranscriptLine {
                        source: AudioSource::Mic,
                        text: format!("реплика {i}"),
                        timestamp_ms: i,
                    },
                );
            }
        }
        let snapshot = stop_test_session(&rt);
        assert_eq!(snapshot.len(), 3, "debrief snapshot must be unchanged");
        let s = lock(&rt);
        assert!(s.transcript.is_empty(), "rolling window clears on stop");
        assert_eq!(
            s.full_transcript.len(),
            3,
            "summary source must survive stop"
        );
    }

    /// Serves `responses` in order on a loopback port, one per request.
    fn serve_sse(responses: Vec<(u16, &'static str)>) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for (status, body) in responses {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream);
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut sent = vec![0u8; len];
                let _ = reader.read_exact(&mut sent);
                let mut stream = reader.into_inner();
                let extra = if status == 429 {
                    "Retry-After: 90\r\n"
                } else {
                    ""
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        url
    }

    #[derive(Default)]
    struct RecordingEvents(std::sync::Mutex<Vec<(String, serde_json::Value)>>);

    impl RuntimeEvents for RecordingEvents {
        fn emit(&self, channel: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((channel.to_string(), payload));
        }
        fn spawn_tile_full(
            &self,
            spec: TileSpec,
            _monitor: MonitorHint,
            _stealth: bool,
            kind: TileKind,
        ) -> Result<String, String> {
            if spec.source == "recording" && matches!(kind, TileKind::Error) {
                self.emit("recording", serde_json::json!(spec.question));
            }
            Ok("tile".into())
        }
    }

    struct ClosableEvents(Arc<AtomicBool>);

    impl RuntimeEvents for ClosableEvents {
        fn emit(&self, _channel: &str, _payload: serde_json::Value) {}
        fn tile_request_open(&self, _label: &str) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn spawn_tile_full(
            &self,
            _: TileSpec,
            _: MonitorHint,
            _: bool,
            _: TileKind,
        ) -> Result<String, String> {
            Ok("tile".into())
        }
    }

    #[tokio::test]
    async fn closing_an_auto_tile_retires_a_silent_request_without_retry_or_answer() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = sse_endpoint(format!("http://{}", listener.local_addr().unwrap()));
        let (accepted, ready) = tokio::sync::oneshot::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut bytes = [0; 16384];
            assert!(stream.read(&mut bytes).unwrap() > 0);
            accepted.send(()).unwrap();
            loop {
                match stream.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(e) => panic!("closed auto tile retained its HTTP request: {e}"),
                }
            }
        });
        let open = Arc::new(AtomicBool::new(true));
        let events: Arc<dyn RuntimeEvents> = Arc::new(ClosableEvents(open.clone()));
        let rt: SharedSlintRuntime = Arc::default();
        let task = tokio::spawn(async move {
            stream_auto_tile_answer(
                &endpoint,
                test_ask(),
                &events,
                &mut open_tile("tile"),
                &rt,
                0,
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .unwrap()
            .unwrap();
        open.store(false, Ordering::SeqCst);
        let (answer, reason) = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(answer.is_empty());
        assert_eq!(reason, "cancelled");
        server.join().unwrap();
    }

    const SSE_ANSWER: &str =
        "data: {\"id\":\"a\",\"choices\":[{\"delta\":{\"content\":\"first \"}}]}\n\n\
data: {\"id\":\"a\",\"choices\":[{\"delta\":{\"content\":\"answer\"}}]}\n\n\
data: {\"id\":\"a\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";

    fn sse_endpoint(base_url: String) -> ai::AiEndpoint {
        ai::AiEndpoint {
            protocol: ai::AiProtocol::OpenAiCompatible,
            base_url,
            bearer: String::new(),
            model: "local-model".into(),
            reasoning_effort: None,
            is_local: true,
            local_policy: None,
        }
    }

    #[test]
    fn an_auto_tile_shows_the_whole_line_and_keeps_the_end_of_a_long_one() {
        let line = "Так, хорошо.   Давай про сеть.\nЧем отличается 502 от 503?";
        let q = backend_runtime::Trigger::Question("Чем отличается 502 от 503?".into());
        assert_eq!(
            shown_question(&q, line),
            "Так, хорошо. Давай про сеть. Чем отличается 502 от 503?"
        );
        let long = format!(
            "{} А чем StatefulSet отличается от Deployment?",
            "слово ".repeat(80)
        );
        let shown = shown_question(&q, &long);
        assert!(shown.starts_with('…'));
        assert!(shown.ends_with("отличается от Deployment?"));
        assert_eq!(shown.chars().count(), SHOWN_QUESTION_MAX_CHARS + 1);
        let kw = backend_runtime::Trigger::Keyword("etcd".into(), "у нас etcd".into());
        assert_eq!(shown_question(&kw, "у нас etcd"), "etcd");
    }

    fn open_tile(label: &str) -> StreamTile<'static> {
        StreamTile {
            label: Some(label.into()),
            pending: None,
        }
    }

    #[test]
    fn auto_tile_answer_does_not_cover_a_previous_answer_with_empty_markup() {
        let started = AtomicU64::new(0);
        let spawn = || {
            started.fetch_add(1, Ordering::SeqCst);
            Some("second".into())
        };
        let mut tile = StreamTile {
            label: None,
            pending: Some(&spawn),
        };
        for s in ["", " ", "—", "**", "**—**", "Термины: сеть, очередь"] {
            tile.reveal(s);
            assert!(tile.label().is_none());
        }
        tile.reveal("**420");
        tile.reveal("**420 секунд.");
        assert_eq!(tile.label(), Some("second"));
        assert_eq!(started.load(Ordering::SeqCst), 1);
    }

    fn test_ask() -> AutoTileAsk {
        AutoTileAsk {
            messages: Vec::new(),
            max_tokens: 64,
            no_think: false,
            prepared: None,
            turn: None,
        }
    }

    #[tokio::test]
    async fn auto_tile_answer_releases_the_next_question_only_after_a_finished_line() {
        let rt: SharedSlintRuntime = Arc::default();
        let first = draft::begin_turn(&mut lock(&rt));
        let second = draft::begin_turn(&mut lock(&rt));
        let endpoint = sse_endpoint("http://127.0.0.1:0".into());
        let events: Arc<dyn RuntimeEvents> = Arc::new(RecordingEvents::default());
        for (turn, handed_off) in [(Some(first), true), (Some(second), false), (None, false)] {
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            for part in ["**4", "20 секунд", ".**\n\n-", " Пояснение."] {
                tx.try_send(ai::AiEvent::Delta { text: part.into() })
                    .unwrap();
            }
            tx.try_send(ai::AiEvent::Done {
                reason: "stop".into(),
            })
            .unwrap();
            let ask = AutoTileAsk {
                turn,
                prepared: Some(rx),
                ..test_ask()
            };
            let (answer, reason) =
                stream_auto_tile_answer(&endpoint, ask, &events, &mut open_tile("first"), &rt, 0)
                    .await
                    .unwrap();
            if handed_off {
                assert_eq!(answer, "**420 секунд.**");
                assert_eq!(reason, NEXT_QUESTION);
            } else {
                assert_eq!(answer, "**420 секунд.**\n\n- Пояснение.");
                assert_eq!(reason, "stop");
            }
            assert!(tx.is_closed());
        }
        for part in [
            "Подробности:\n",
            "Что такое SQL?\n",
            "420\n",
            "SQL...\n",
            "```\nкод.\n",
        ] {
            assert_eq!(answer_boundary(part, part), None);
        }
    }

    #[tokio::test]
    async fn closed_local_preparation_without_text_uses_the_ordinary_answer() {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        drop(tx);
        let mut ask = test_ask();
        ask.prepared = Some(rx);
        let endpoint = sse_endpoint(serve_sse(vec![(200, SSE_ANSWER)]));
        let events: Arc<dyn RuntimeEvents> = Arc::new(RecordingEvents::default());
        let rt: SharedSlintRuntime = Arc::default();
        let (text, reason) =
            stream_auto_tile_answer(&endpoint, ask, &events, &mut open_tile("current"), &rt, 0)
                .await
                .unwrap();
        assert_eq!(text, "first answer");
        assert_eq!(reason, "stop");
    }

    #[tokio::test]
    async fn stopped_session_discards_buffered_local_words_even_after_restart() {
        check_stopped_stream(open_tile("old")).await;
        check_stopped_stream(StreamTile {
            label: None,
            pending: Some(&|| panic!("a stopped session revealed an answer")),
        })
        .await;
    }

    async fn check_stopped_stream(mut old_tile: StreamTile<'_>) {
        let recorder = Arc::new(RecordingEvents::default());
        let events: Arc<dyn RuntimeEvents> = recorder.clone();
        let rt: SharedSlintRuntime = Arc::default();
        let endpoint = sse_endpoint("http://127.0.0.1:0".into());
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let mut ask = test_ask();
        ask.prepared = Some(rx);
        let stream = stream_auto_tile_answer(&endpoint, ask, &events, &mut old_tile, &rt, 0);
        tokio::pin!(stream);
        tokio::select! {
            biased;
            _ = &mut stream => panic!("answer before the first word"),
            _ = std::future::ready(()) => {}
        }
        tx.try_send(ai::AiEvent::Delta {
            text: "stale".into(),
        })
        .unwrap();
        tx.try_send(ai::AiEvent::Done {
            reason: "stop".into(),
        })
        .unwrap();
        {
            let mut state = lock(&rt);
            state.begin_stop();
            state.session_gen += 1;
            state.capture_stopping = false;
        }
        assert_eq!(stream.await.unwrap(), (String::new(), "cancelled".into()));
        assert!(recorder.0.lock().unwrap().is_empty());
        assert!(tx.is_closed());
        let state = lock(&rt);
        assert!(state.last_answer.is_none() && state.qa_cache.is_empty());
    }

    /// The auto tile shows the answer while it is written, not after it.
    #[tokio::test]
    async fn auto_tile_answer_streams_into_its_tile() {
        let url = serve_sse(vec![(200, SSE_ANSWER)]);
        let recorder = Arc::new(RecordingEvents::default());
        let events: Arc<dyn RuntimeEvents> = recorder.clone();
        let rt: SharedSlintRuntime = Arc::default();
        let (answer, reason) = stream_auto_tile_answer(
            &sse_endpoint(url),
            test_ask(),
            &events,
            &mut open_tile("tile-7"),
            &rt,
            0,
        )
        .await
        .unwrap();
        assert_eq!(answer, "first answer");
        assert_eq!(reason, "stop");
        let pushed = recorder.0.lock().unwrap().clone();
        let first = pushed
            .iter()
            .find(|(c, _)| c == AUTO_TILE_STREAM_CHANNEL)
            .expect("the first words are pushed to the tile");
        assert_eq!(first.1["label"], "tile-7");
        assert_eq!(first.1["text"], "first ");
    }

    /// A stream that closes before any text counts as a failure and is retried.
    #[tokio::test]
    async fn auto_tile_answer_retries_a_stream_closed_before_any_text() {
        let url = serve_sse(vec![(200, ""), (200, SSE_ANSWER)]);
        let events: Arc<dyn RuntimeEvents> = Arc::new(RecordingEvents::default());
        let rt: SharedSlintRuntime = Arc::default();
        let (answer, reason) = stream_auto_tile_answer(
            &sse_endpoint(url),
            test_ask(),
            &events,
            &mut StreamTile::default(),
            &rt,
            0,
        )
        .await
        .unwrap();
        assert_eq!(answer, "first answer");
        assert_eq!(reason, "stop");
    }

    /// A failure before any text is retried, as the one-shot call was.
    #[tokio::test]
    async fn auto_tile_answer_retries_a_failure_before_any_text() {
        let url = serve_sse(vec![(503, "busy"), (200, SSE_ANSWER)]);
        let events: Arc<dyn RuntimeEvents> = Arc::new(RecordingEvents::default());
        let rt: SharedSlintRuntime = Arc::default();
        let (answer, _) = stream_auto_tile_answer(
            &sse_endpoint(url),
            test_ask(),
            &events,
            &mut StreamTile::default(),
            &rt,
            0,
        )
        .await
        .unwrap();
        assert_eq!(answer, "first answer");
    }

    #[tokio::test]
    async fn auto_tile_answer_stops_on_rate_limit_with_retry_after() {
        let url = serve_sse(vec![(429, "busy"), (200, SSE_ANSWER)]);
        let events: Arc<dyn RuntimeEvents> = Arc::new(RecordingEvents::default());
        let rt: SharedSlintRuntime = Arc::default();
        let error = stream_auto_tile_answer(
            &sse_endpoint(url),
            test_ask(),
            &events,
            &mut StreamTile::default(),
            &rt,
            0,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<overlay_backend::RateLimit>()
                .unwrap()
                .retry_after_secs,
            Some(90)
        );
    }
}
