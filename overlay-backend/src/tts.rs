//! Text-to-speech (read-aloud) — CLIENT for the `suflyor-tts` sidecar process.
//!
//! The neural engine (sherpa-onnx) cannot share a process with our `ort`/GigaAM
//! STT runtime — two statically-linked onnxruntimes collide and crash natively
//! on the second model load. So synthesis + playback live in a separate
//! `suflyor-tts.exe`; this module is a thin client that scans the installed
//! voices (for the Settings chooser) and forwards commands to the sidecar over
//! its stdin (SPEAK/PAUSE/RESUME/STOP/VOICE/RATE).
//!
//! The tile controls and Settings panel use this client API, so they don't care
//! that the engine moved out of process.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child as Proc, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicU16, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;

pub mod byo;

// ===== Engine selection (RC17) =====

/// Read-aloud engine selection (config `tts_engine`). Diarization is NOT
/// affected — it always runs in the Piper sidecar (`suflyor-tts.exe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    /// sherpa-onnx Piper voices in `suflyor-tts.exe` (the default).
    Piper,
    /// Experimental TeraTTSv2 ONNX graphs in `suflyor-teratts.exe`.
    Tera,
}

/// Parse config `tts_engine`: only the exact (case-insensitive) "tera"
/// selects the experimental engine; anything else stays on Piper.
#[must_use]
pub fn parse_engine(raw: &str) -> EngineKind {
    if raw.trim().eq_ignore_ascii_case("tera") {
        EngineKind::Tera
    } else {
        EngineKind::Piper
    }
}

/// Namespaced voice reference stored in config `tts_voice`: `piper:<dir>` or
/// `tera:<style>`. Legacy bare ids (pre-RC17 configs) resolve to Piper, so an
/// existing install keeps speaking with its saved voice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceRef {
    pub engine: EngineKind,
    pub id: String,
}

#[must_use]
pub fn parse_voice_ref(raw: &str) -> VoiceRef {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("tera:") {
        VoiceRef {
            engine: EngineKind::Tera,
            id: rest.trim().to_string(),
        }
    } else if let Some(rest) = raw.strip_prefix("piper:") {
        VoiceRef {
            engine: EngineKind::Piper,
            id: rest.trim().to_string(),
        }
    } else {
        VoiceRef {
            engine: EngineKind::Piper,
            id: raw.to_string(),
        }
    }
}

#[must_use]
pub fn format_voice_ref(voice: &VoiceRef) -> String {
    let prefix = match voice.engine {
        EngineKind::Piper => "piper:",
        EngineKind::Tera => "tera:",
    };
    format!("{prefix}{}", voice.id)
}

/// Parsed READY handshake of the Tera sidecar stdout:
/// `READY engine=tera revision=<hex> voices=<a,b> sample_rate=44100 state=<s>`.
/// Old-style parsers that only prefix-match `READY` keep working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeraReady {
    pub revision: String,
    pub voices: Vec<String>,
    pub sample_rate: u32,
    /// `ready` | `not-installed` | `error`.
    pub state: String,
}

/// Parse one stdout line of the Tera sidecar; None for anything that is not a
/// well-formed READY handshake.
#[must_use]
pub fn parse_ready_line(line: &str) -> Option<TeraReady> {
    let line = line.trim_end_matches(['\r', '\n']);
    if !line.starts_with("READY ") {
        return None;
    }
    let mut engine_ok = false;
    let mut revision = String::new();
    let mut voices = Vec::new();
    let mut sample_rate = 0u32;
    let mut state = String::new();
    for field in line.split_whitespace().skip(1) {
        let (key, value) = field.split_once('=')?;
        match key {
            "engine" => {
                if value != "tera" {
                    return None;
                }
                engine_ok = true;
            }
            "revision" => revision = value.to_string(),
            "voices" => {
                voices = value
                    .split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "sample_rate" => sample_rate = value.parse().ok()?,
            "state" => state = value.to_string(),
            _ => {}
        }
    }
    engine_ok.then_some(TeraReady {
        revision,
        voices,
        sample_rate,
        state,
    })
}

/// STT suppression state. Both read-aloud sidecars clear it from their exact
/// terminal protocol event; the duration deadline remains a crash fallback.
struct SpeakingState {
    until_ms: u64,
    stt_tail_until_ms: u64,
    paused_remaining_ms: u64,
    paused: bool,
    active_generation: u64,
    loading_generation: u64,
    next_generation: u64,
}

static SPEAKING_STATE: Mutex<SpeakingState> = Mutex::new(SpeakingState {
    until_ms: 0,
    stt_tail_until_ms: 0,
    paused_remaining_ms: 0,
    paused: false,
    active_generation: 0,
    loading_generation: 0,
    next_generation: 1,
});

static HOST_PLAYBACK: Mutex<(bool, u64)> = Mutex::new((false, 0));

/// Track host-owned PCM playback, separately from the sidecars' generations.
pub fn set_host_playback_active(active: bool) {
    let mut playback = HOST_PLAYBACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if playback.0 && !active {
        playback.1 = (crate::journal::now_unix_ms() as u64).saturating_add(STT_TAIL_DRAIN_MS);
    }
    playback.0 = active;
}

/// Current read rate (−10..+10), so the speaking-duration estimate scales with
/// speed (a slower rate = longer audio = longer suppression window).
static SPEAK_RATE: AtomicI32 = AtomicI32::new(0);

/// Playback-time speed is independent of synthesis rate. It is stored on each
/// sidecar so a later SPEAK or a respawn preserves the tile player's setting.
const DEFAULT_PLAYBACK_SPEED_PERCENT: u16 = 100;
static PLAYBACK_SPEED_PERCENT: AtomicU16 = AtomicU16::new(DEFAULT_PLAYBACK_SPEED_PERCENT);

fn playback_speed_percent(speed: f32) -> u16 {
    (speed.clamp(0.5, 3.0) * 100.0).round() as u16
}

fn extend_speaking_for_slower_playback(old_percent: u16, new_percent: u16) {
    if new_percent >= old_percent || new_percent == 0 {
        return;
    }
    let now = crate::journal::now_unix_ms() as u64;
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scale = u64::from(old_percent);
    let divisor = u64::from(new_percent);
    if state.until_ms > now {
        let remaining = state.until_ms.saturating_sub(now);
        state.until_ms = now.saturating_add(remaining.saturating_mul(scale) / divisor);
    }
    if state.paused_remaining_ms > 0 {
        state.paused_remaining_ms = state
            .paused_remaining_ms
            .saturating_mul(scale)
            .saturating_div(divisor);
    }
}

fn rewind_extension_ms(seconds: i32, speed_percent: u16) -> u64 {
    if seconds >= 0 || speed_percent == 0 {
        return 0;
    }
    u64::from(seconds.unsigned_abs())
        .saturating_mul(100_000)
        .saturating_div(u64::from(speed_percent))
}

fn extend_speaking_for_rewind(seconds: i32, speed_percent: u16) {
    let extra_ms = rewind_extension_ms(seconds, speed_percent);
    if extra_ms == 0 {
        return;
    }
    let now = crate::journal::now_unix_ms() as u64;
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.paused_remaining_ms > 0 {
        state.paused_remaining_ms = state.paused_remaining_ms.saturating_add(extra_ms);
    } else if state.until_ms > now {
        state.until_ms = state.until_ms.saturating_add(extra_ms);
    }
}

/// True while a read-aloud is (estimated to be) playing through the speakers,
/// or is paused mid-utterance (so the tile can remain in its active state).
#[must_use]
pub fn is_speaking() -> bool {
    let state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.active_generation != 0
        && (state.paused || (crate::journal::now_unix_ms() as u64) < state.until_ms)
}

/// True while the active Tera utterance has been accepted but its first PCM
/// buffer has not reached playback yet.
#[must_use]
pub fn is_loading() -> bool {
    let state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.active_generation != 0 && state.loading_generation == state.active_generation
}

/// Capture arrives in ~200 ms chunks. Keep only STT muted for two final
/// chunks after playback drains; the public speaking state still ends exactly
/// on DONE, while queued loopback audio cannot seed a fresh transcript buffer.
pub fn should_suppress_stt() -> bool {
    let now = crate::journal::now_unix_ms() as u64;
    {
        let playback = HOST_PLAYBACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if playback.0 || now < playback.1 {
            return true;
        }
    }
    let state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (!state.paused && state.active_generation != 0 && now < state.until_ms)
        || now < state.stt_tail_until_ms
}

/// Map a read rate (−10..+10) to a speed multiplier (−10→0.5×, 0→1×, +10→2×) —
/// mirrors the sidecar's `engine::rate_to_speed` so the estimate tracks the
/// actual playback length.
fn rate_to_speed(rate: i32) -> f64 {
    2.0_f64.powf(f64::from(rate.clamp(-10, 10)) / 10.0)
}

/// Mark the read-aloud as playing for an estimated duration. The estimate is
/// deliberately GENEROUS — it errs toward suppressing STT slightly too long
/// rather than letting the TAIL of the speech leak into the transcript (the
/// tester saw read-aloud text appear on the bar AFTER playback):
/// `synth_latency + chars / (base_cps × speed) + tail_cooldown`. `base_cps`
/// (chars/sec at 1×) is intentionally low so the window over- rather than
/// under-shoots; the tail cooldown covers the loopback/mic buffer still in
/// flight after the audio actually stops. A new speak re-extends it; stop clears.
fn mark_speaking_for(chars: usize) -> u64 {
    const BASE_CPS: f64 = 12.0;
    const SYNTH_LATENCY_S: f64 = 1.5;
    const TAIL_COOLDOWN_S: f64 = 2.0;
    let synthesis_speed = rate_to_speed(SPEAK_RATE.load(Ordering::Acquire));
    let playback_speed = f64::from(PLAYBACK_SPEED_PERCENT.load(Ordering::Acquire)) / 100.0;
    let play_s = (chars as f64) / (BASE_CPS * synthesis_speed * playback_speed).max(1.0);
    let secs = SYNTH_LATENCY_S + play_s + TAIL_COOLDOWN_S;
    let until = (crate::journal::now_unix_ms() as u64).saturating_add((secs * 1000.0) as u64);
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let generation = state.next_generation;
    state.next_generation = state.next_generation.wrapping_add(1).max(1);
    state.until_ms = until;
    state.stt_tail_until_ms = 0;
    state.paused_remaining_ms = 0;
    state.paused = false;
    state.active_generation = generation;
    state.loading_generation = 0;
    generation
}

fn mark_loading_generation(generation: u64) {
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.active_generation == generation {
        state.loading_generation = generation;
    }
}

const TERMINAL_WATCHDOG_FACTOR: u64 = 3;
const MIN_TERMINAL_WATCHDOG_MS: u64 = 60_000;

fn terminal_watchdog_until(now_ms: u64, estimated_until_ms: u64) -> u64 {
    let estimated_remaining = estimated_until_ms.saturating_sub(now_ms);
    now_ms.saturating_add(
        estimated_remaining
            .saturating_mul(TERMINAL_WATCHDOG_FACTOR)
            .max(MIN_TERMINAL_WATCHDOG_MS),
    )
}

fn arm_terminal_watchdog(generation: u64) -> bool {
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.active_generation != generation {
        return false;
    }
    let now = crate::journal::now_unix_ms() as u64;
    state.until_ms = terminal_watchdog_until(now, state.until_ms);
    true
}

fn clear_loading_generation(generation: u64) -> bool {
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.loading_generation != generation {
        return false;
    }
    state.loading_generation = 0;
    true
}

#[cfg(test)]
fn clear_speaking() {
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.until_ms = 0;
    state.stt_tail_until_ms =
        (crate::journal::now_unix_ms() as u64).saturating_add(STT_TAIL_DRAIN_MS);
    state.paused_remaining_ms = 0;
    state.paused = false;
    state.active_generation = 0;
    state.loading_generation = 0;
}

/// Clear only the utterance that produced the terminal event. A delayed DONE
/// from an interrupted utterance must never unmute STT over newer playback.
fn clear_speaking_generation(generation: u64) -> bool {
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.active_generation != generation {
        return false;
    }
    state.until_ms = 0;
    state.stt_tail_until_ms =
        (crate::journal::now_unix_ms() as u64).saturating_add(STT_TAIL_DRAIN_MS);
    state.paused_remaining_ms = 0;
    state.paused = false;
    state.active_generation = 0;
    state.loading_generation = 0;
    true
}

fn active_speaking_generation() -> Option<u64> {
    let state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (state.active_generation != 0).then_some(state.active_generation)
}

const STT_TAIL_DRAIN_MS: u64 = 400;

fn paused_remaining(until_ms: u64, now_ms: u64) -> Option<u64> {
    (until_ms != u64::MAX && now_ms < until_ms).then(|| until_ms - now_ms)
}

fn resumed_until(remaining_ms: u64, now_ms: u64) -> Option<u64> {
    (remaining_ms > 0).then(|| now_ms.saturating_add(remaining_ms))
}

fn pause_speaking() {
    let now = crate::journal::now_unix_ms() as u64;
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.active_generation == 0 {
        return;
    }
    state.paused = true;
    if let Some(remaining) = paused_remaining(state.until_ms, now) {
        state.paused_remaining_ms = remaining;
        state.until_ms = 0;
    }
    state.stt_tail_until_ms = now.saturating_add(STT_TAIL_DRAIN_MS);
}

fn resume_speaking() {
    let mut state = SPEAKING_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let remaining = std::mem::take(&mut state.paused_remaining_ms);
    state.paused = false;
    state.stt_tail_until_ms = 0;
    if let Some(until) = resumed_until(remaining, crate::journal::now_unix_ms() as u64) {
        state.until_ms = until;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlaybackEvent {
    Started { id: u64 },
    Playing { id: u64 },
    Done { id: u64 },
    Failed { id: u64, reason: String },
    Rejected { reason: String },
}

/// Parse the non-secret Tera status protocol. READY is handled separately;
/// malformed status lines are rejected rather than affecting suppression.
fn parse_playback_event(line: &str) -> Result<Option<PlaybackEvent>, &'static str> {
    let mut fields = line.trim_end_matches(['\r', '\n']).split_whitespace();
    let Some(kind) = fields.next() else {
        return Ok(None);
    };
    if kind == "READY" {
        return Ok(None);
    }
    if !matches!(kind, "STARTED" | "PLAYING" | "DONE" | "FAILED" | "REJECTED") {
        return Err("unknown-event");
    }
    let mut id = None;
    let mut reason = None;
    for field in fields {
        let Some((key, value)) = field.split_once('=') else {
            return Err("malformed-field");
        };
        if value.is_empty() {
            return Err("empty-field");
        }
        match key {
            "id" if id.is_none() => {
                id = Some(value.parse::<u64>().map_err(|_| "invalid-id")?);
            }
            "reason"
                if reason.is_none()
                    && value
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
            {
                reason = Some(value.to_string());
            }
            _ => return Err("invalid-field"),
        }
    }
    match kind {
        "STARTED" if reason.is_none() => id
            .map(|id| Some(PlaybackEvent::Started { id }))
            .ok_or("missing-id"),
        "PLAYING" if reason.is_none() => id
            .map(|id| Some(PlaybackEvent::Playing { id }))
            .ok_or("missing-id"),
        "DONE" if reason.is_none() => id
            .map(|id| Some(PlaybackEvent::Done { id }))
            .ok_or("missing-id"),
        "FAILED" => match (id, reason) {
            (Some(id), Some(reason)) => Ok(Some(PlaybackEvent::Failed { id, reason })),
            _ => Err("missing-terminal-field"),
        },
        "REJECTED" if id.is_none() => reason
            .map(|reason| Some(PlaybackEvent::Rejected { reason }))
            .ok_or("missing-reason"),
        _ => Err("unexpected-field"),
    }
}

/// Maps the sidecar's per-process utterance ids onto the host suppression
/// generations. The mapping makes delayed terminal events harmless.
#[derive(Default)]
struct PlaybackTracker {
    // None keeps the wire position of a delivered SPEAK stopped before
    // its STARTED/REJECTED arrived. Only failed writes remove a slot.
    pending: VecDeque<Option<u64>>,
    utterances: BTreeMap<u64, u64>,
}

impl PlaybackTracker {
    fn register_speak(&mut self, generation: u64) {
        self.pending.push_back(Some(generation));
    }

    fn cancel_speak(&mut self, generation: u64) -> bool {
        let Some(index) = self
            .pending
            .iter()
            .position(|queued| *queued == Some(generation))
        else {
            return false;
        };
        self.pending.remove(index).is_some()
    }

    fn started(&mut self, id: u64) -> Option<u64> {
        let generation = self.pending.pop_front()??;
        self.utterances.insert(id, generation);
        Some(generation)
    }

    fn terminal(&mut self, id: u64) -> Option<u64> {
        self.utterances.remove(&id)
    }

    fn generation(&self, id: u64) -> Option<u64> {
        self.utterances.get(&id).copied()
    }

    /// Forget a host generation stopped explicitly before the sidecar's DONE
    /// arrives. The delayed terminal line then cannot affect newer playback.
    fn stop_generation(&mut self, generation: u64) -> bool {
        if let Some(slot) = self
            .pending
            .iter_mut()
            .find(|slot| **slot == Some(generation))
        {
            *slot = None;
            return true;
        }
        let sidecar_id = self
            .utterances
            .iter()
            .find_map(|(id, tracked)| (*tracked == generation).then_some(*id));
        sidecar_id
            .and_then(|id| self.utterances.remove(&id))
            .is_some()
    }

    /// SPEAK payload parse failures are the only REJECTED events that can
    /// belong to a registered utterance. Config/control rejections must not
    /// consume a future SPEAK.
    fn rejected(&mut self, reason: &str) -> Option<u64> {
        if !matches!(reason, "invalid-base64" | "invalid-utf8") {
            return None;
        }
        self.pending.pop_front().flatten()
    }

    fn drain_generations(&mut self) -> Vec<u64> {
        let mut generations: Vec<u64> = self.pending.drain(..).flatten().collect();
        generations.extend(std::mem::take(&mut self.utterances).into_values());
        generations
    }
}

fn finish_generation(
    engine: EngineKind,
    generation: Option<u64>,
    event: &str,
    sidecar_id: Option<u64>,
) {
    let Some(generation) = generation else {
        log::warn!("tts: {engine:?} {event} did not match an active protocol id");
        return;
    };
    let cleared = clear_speaking_generation(generation);
    log::info!(
        "tts: {engine:?} terminal event={event} sidecar_id={sidecar_id:?} generation={generation} cleared={cleared}"
    );
}

fn handle_playback_line(engine: EngineKind, playback: &Mutex<PlaybackTracker>, line: &str) {
    let event = match parse_playback_event(line) {
        Ok(Some(event)) => event,
        Ok(None) => return,
        Err(reason) => {
            log::warn!("tts: ignored malformed {engine:?} status reason={reason}");
            return;
        }
    };
    match event {
        PlaybackEvent::Started { id } => {
            let generation = playback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .started(id);
            if let Some(generation) = generation {
                let watchdog_armed = arm_terminal_watchdog(generation);
                log::info!(
                    "tts: {engine:?} STARTED sidecar_id={id} generation={generation} watchdog_armed={watchdog_armed}"
                );
            } else {
                log::warn!("tts: {engine:?} STARTED sidecar_id={id} was not registered");
            }
        }
        PlaybackEvent::Playing { id } => {
            let generation = playback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .generation(id);
            if let Some(generation) = generation {
                let cleared = clear_loading_generation(generation);
                log::info!(
                    "tts: {engine:?} PLAYING sidecar_id={id} generation={generation} loading_cleared={cleared}"
                );
            } else {
                log::warn!("tts: {engine:?} PLAYING sidecar_id={id} was not registered");
            }
        }
        PlaybackEvent::Done { id } => {
            let generation = playback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .terminal(id);
            finish_generation(engine, generation, "done", Some(id));
        }
        PlaybackEvent::Failed { id, reason } => {
            let generation = playback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .terminal(id);
            log::warn!("tts: {engine:?} FAILED sidecar_id={id} reason={reason}");
            finish_generation(engine, generation, "failed", Some(id));
        }
        PlaybackEvent::Rejected { reason } => {
            let generation = playback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .rejected(&reason);
            log::warn!("tts: {engine:?} REJECTED reason={reason}");
            if generation.is_some() {
                finish_generation(engine, generation, "rejected", None);
            }
        }
    }
}

fn handle_playback_eof(engine: EngineKind, playback: &Mutex<PlaybackTracker>) {
    let generations = playback
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain_generations();
    let count = generations.len();
    let mut cleared = false;
    for generation in generations {
        cleared |= clear_speaking_generation(generation);
    }
    log::info!("tts: {engine:?} status EOF tracked={count} cleared={cleared}");
}

/// Markdown → spoken-text cleanup. Read-aloud must voice the WORDS, not the
/// markup: without this the TTS literally said "звёздочка звёздочка" for `**`,
/// read backticks for code, "решётка" for `#`, etc. (tester report on a tile
/// from the mic/PTT path, whose answer is full markdown). Strips block + inline
/// markdown and normalizes whitespace; plain text (selected text / OCR) passes
/// through essentially unchanged.
mod speech_text {
    /// Convert a markdown string into clean text for text-to-speech.
    pub fn to_speech(md: &str) -> String {
        let mut lines: Vec<String> = Vec::new();
        let mut fence = false;
        for raw in md.lines() {
            let t = raw.trim();
            // Code fence ``` / ~~~ — drop the fence line; keep the code inside as
            // plain text (reading the code beats reading the fence markers).
            if t.starts_with("```") || t.starts_with("~~~") {
                fence = !fence;
                continue;
            }
            if fence {
                lines.push(strip_inline(raw));
                continue;
            }
            // Horizontal rule (---, ***, ___) or a table separator (|---|:--:|).
            if is_rule(t) || is_table_separator(t) {
                continue;
            }
            // Block prefixes: heading #, blockquote >, list bullet, table pipes.
            let line = raw.trim_start();
            let line = line.trim_start_matches('#').trim_start();
            let line = line.trim_start_matches('>').trim_start();
            let unbulleted = strip_bullet(line).replace('|', " ");
            lines.push(strip_inline(&unbulleted));
        }
        normalize_ws(&lines.join("\n"))
    }

    fn is_rule(t: &str) -> bool {
        let bare: String = t.chars().filter(|c| !c.is_whitespace()).collect();
        bare.chars().count() >= 3
            && (bare.chars().all(|c| c == '-')
                || bare.chars().all(|c| c == '*')
                || bare.chars().all(|c| c == '_'))
    }

    fn is_table_separator(t: &str) -> bool {
        t.contains('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
    }

    /// Drop a leading list marker: "- ", "* ", "+ ", or an ordered "12. " / "12) ".
    fn strip_bullet(line: &str) -> &str {
        let l = line.trim_start();
        if let Some(rest) = l
            .strip_prefix("- ")
            .or_else(|| l.strip_prefix("* "))
            .or_else(|| l.strip_prefix("+ "))
        {
            return rest;
        }
        let digits: String = l.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() {
            let after = &l[digits.len()..];
            if let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(") "))
            {
                return rest;
            }
        }
        line
    }

    /// Strip inline markdown: links → their text, and drop `*` / `` ` `` / `~`
    /// emphasis & code markers. `_` is LEFT intact — snake_case in dev text is
    /// common and would otherwise lose its underscores.
    fn strip_inline(s: &str) -> String {
        strip_links(s)
            .chars()
            .filter(|&c| c != '*' && c != '`' && c != '~')
            .collect()
    }

    /// Replace `[text](url)` / `![alt](url)` with just the text/alt (a spoken URL
    /// is noise). Anything that doesn't parse as a link is left untouched.
    fn strip_links(s: &str) -> String {
        let b: Vec<char> = s.chars().collect();
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while i < b.len() {
            // An image link starts with '!'; skip it and parse the '[' that follows.
            let open = if b[i] == '!' && i + 1 < b.len() && b[i + 1] == '[' {
                i + 1
            } else {
                i
            };
            if b[open] == '[' {
                if let Some((text, next)) = parse_link(&b, open) {
                    out.push_str(&text);
                    i = next;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        out
    }

    /// Parse `[text](url)` starting at the `[`; return (text, index-after-`)`).
    fn parse_link(b: &[char], open: usize) -> Option<(String, usize)> {
        let close = (open + 1..b.len()).find(|&j| b[j] == ']')?;
        if close + 1 >= b.len() || b[close + 1] != '(' {
            return None;
        }
        let mut depth = 1;
        let mut escaped = false;
        let paren_close = (close + 2..b.len()).find(|&j| {
            if escaped {
                escaped = false;
            } else {
                match b[j] {
                    '\\' => escaped = true,
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
            }
            depth == 0
        })?;
        let text: String = b[open + 1..close].iter().collect();
        Some((text, paren_close + 1))
    }

    /// Collapse intra-line whitespace to single spaces and runs of blank lines to
    /// one, then trim — gives the synthesizer clean word spacing.
    fn normalize_ws(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut blank_run = 0;
        for line in s.lines() {
            let collapsed = crate::text::collapse_ws(line);
            if collapsed.is_empty() {
                blank_run += 1;
                if blank_run <= 1 {
                    out.push('\n');
                }
            } else {
                blank_run = 0;
                out.push_str(&collapsed);
                out.push('\n');
            }
        }
        out.trim().to_string()
    }

    #[cfg(test)]
    mod tests {
        use super::to_speech;

        #[test]
        fn strips_emphasis_and_code() {
            assert_eq!(
                to_speech("Это **жирный** и `код` текст."),
                "Это жирный и код текст."
            );
            assert_eq!(to_speech("совсем *курсив* тут"), "совсем курсив тут");
        }

        #[test]
        fn strips_headings_bullets_links() {
            assert_eq!(
                to_speech("# Заголовок\n- пункт один\n- пункт два"),
                "Заголовок\nпункт один\nпункт два"
            );
            assert_eq!(
                to_speech("См. [ссылку](http://x.com) тут"),
                "См. ссылку тут"
            );
            assert_eq!(
                to_speech("См. [пример](https://example.invalid/a(b)tail) тут"),
                "См. пример тут"
            );
            assert_eq!(to_speech(r"![план](a\)b)"), "план");
            assert_eq!(to_speech("[текст](a(b)"), "[текст](a(b)");
            assert_eq!(to_speech("1. первый\n2. второй"), "первый\nвторой");
        }

        #[test]
        fn drops_table_separator_and_rule() {
            let out = to_speech("| A | B |\n|---|---|\n| 1 | 2 |\n\n---\nдальше");
            assert!(!out.contains('|'), "pipes removed: {out:?}");
            assert!(!out.contains("---"), "rule/separator removed: {out:?}");
            assert!(out.contains('A') && out.contains("дальше"));
        }

        #[test]
        fn keeps_plain_text_and_underscores() {
            assert_eq!(
                to_speech("Привет, мир. Раз два три."),
                "Привет, мир. Раз два три."
            );
            assert_eq!(to_speech("snake_case_name"), "snake_case_name");
        }
    }
}

/// A selectable voice for the Settings chooser. `id` is the on-disk model dir
/// name (stable); `name` is the friendly display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceInfo {
    pub id: String,
    pub name: String,
}

/// A Tera sidecar that crashes this many times in one session is declared
/// unusable; read-aloud falls back to Piper until the app restarts.
const TERA_CRASH_LIMIT: u32 = 3;

/// One engine's sidecar process + its stdin, plus the config to re-apply on
/// respawn. Piper and Tera share the line protocol, so one struct drives both.
struct Sidecar {
    kind: EngineKind,
    exe: PathBuf,
    /// Bare voice id inside this engine's namespace (Piper model dir name or
    /// Tera style id) — re-applied after every respawn.
    voice: String,
    rate: i32,
    /// Pitch-preserving playback speed as the wire protocol's integer percent.
    playback_speed_percent: u16,
    /// Language tag for the Tera sidecar (ignored by Piper).
    lang: String,
    proc: Option<Proc>,
    stdin: Option<ChildStdin>,
    /// Respawns after a detected crash. Past [`TERA_CRASH_LIMIT`] the engine
    /// is bypassed for the rest of the session (fallback stays usable).
    crashes: u32,
    /// Latest READY handshake (Tera only).
    ready: Arc<Mutex<Option<TeraReady>>>,
    /// Per-process protocol ids mapped to host speaking generations.
    playback: Arc<Mutex<PlaybackTracker>>,
}

impl Sidecar {
    /// Ensure a live child exists; (re)spawn if missing/dead and re-apply
    /// LANG/VOICE/RATE/SPEED. Lazy: the first command spawns it, so an idle app that
    /// never reads anything aloud never starts the process. A child found DEAD
    /// here crashed since the last spawn (the only other exit is app shutdown,
    /// which never re-enters `ensure`).
    fn ensure(&mut self) {
        let alive = self
            .proc
            .as_mut()
            .map(|p| matches!(p.try_wait(), Ok(None)))
            .unwrap_or(false);
        if alive {
            return;
        }
        self.record_dead_child(false, "died");
        if self.kind == EngineKind::Tera && self.crashed_out() {
            return;
        }
        if !self.exe.is_file() {
            log::warn!("tts: {:?} sidecar executable not found", self.kind);
            return;
        }
        match spawn_engine_sidecar(&self.exe, self.kind) {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    let engine = self.kind;
                    let slot = self.ready.clone();
                    let playback = Arc::new(Mutex::new(PlaybackTracker::default()));
                    self.playback = playback.clone();
                    let thread_name = match engine {
                        EngineKind::Piper => "piper-status",
                        EngineKind::Tera => "teratts-status",
                    };
                    let _ = std::thread::Builder::new()
                        .name(thread_name.into())
                        .spawn(move || {
                            use std::io::BufRead as _;
                            for line in std::io::BufReader::new(stdout).lines() {
                                let Ok(line) = line else { break };
                                if engine == EngineKind::Tera {
                                    if let Some(parsed) = parse_ready_line(&line) {
                                        if parsed.state == "error" {
                                            crate::teratts_install::request_recheck();
                                        }
                                        if let Ok(mut guard) = slot.lock() {
                                            *guard = Some(parsed);
                                        }
                                        continue;
                                    }
                                }
                                handle_playback_line(engine, &playback, &line);
                            }
                            handle_playback_eof(engine, &playback);
                        });
                }
                self.stdin = child.stdin.take();
                self.proc = Some(child);
                if self.kind == EngineKind::Tera && !self.lang.is_empty() {
                    let lang = self.lang.clone();
                    if !self.write_raw(&format!("LANG {lang}")) {
                        return;
                    }
                }
                if !self.voice.is_empty() {
                    let v = self.voice.clone();
                    if !self.write_raw(&format!("VOICE {v}")) {
                        return;
                    }
                }
                let r = self.rate;
                if !self.write_raw(&format!("RATE {r}")) {
                    return;
                }
                let speed = self.playback_speed_percent;
                self.write_raw(&format!("SPEED {speed}"));
            }
            Err(e) => log::warn!("tts: failed to spawn {:?} sidecar: {e}", self.kind),
        }
    }

    /// Reap a dead or broken-pipe child and count the crash once so repeated
    /// broken pipes still trip [`TERA_CRASH_LIMIT`] and fall back to Piper.
    fn record_dead_child(&mut self, kill_if_running: bool, reason: &str) {
        self.stdin = None;
        if let Some(mut proc) = self.proc.take() {
            if kill_if_running && matches!(proc.try_wait(), Ok(None)) {
                let _ = proc.kill();
            }
            let _ = proc.wait();
            self.crashes = self.crashes.saturating_add(1);
            log::warn!(
                "tts: {:?} sidecar {reason} (crash {})",
                self.kind,
                self.crashes
            );
        }
    }

    /// Too many crashes — bypass this engine for the rest of the session.
    fn crashed_out(&self) -> bool {
        self.crashes >= TERA_CRASH_LIMIT
    }

    /// Write a line without (re)spawning — used internally right after spawn.
    /// Reports whether the line actually reached the child's stdin: a broken
    /// pipe (dead/crashed sidecar) reaps the child, counts the crash, and
    /// reports false so the caller can fall back instead of believing playback started.
    fn write_raw(&mut self, line: &str) -> bool {
        if let Some(si) = self.stdin.as_mut() {
            if writeln!(si, "{line}").and_then(|_| si.flush()).is_ok() {
                return true;
            }
        }
        self.record_dead_child(true, "broken pipe");
        false
    }

    /// Ensure the child is up, then send `line`. Reports delivery.
    fn send(&mut self, line: &str) -> bool {
        self.ensure();
        self.write_raw(line)
    }

    /// Register the host generation before writing SPEAK so even an immediate
    /// STARTED+FAILED response is associated with the correct suppression.
    fn send_tera_speak(&mut self, line: &str, chars: usize) -> bool {
        self.ensure();
        if self.stdin.is_none() {
            return false;
        }
        // The sidecar mutex serialises this mark with the wire order. If two
        // callers race, the newer generation is always the newer SPEAK line.
        let generation = mark_speaking_for(chars);
        mark_loading_generation(generation);
        self.playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .register_speak(generation);
        if self.write_raw(line) {
            return true;
        }
        let cancelled = self
            .playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel_speak(generation);
        if cancelled {
            clear_speaking_generation(generation);
        }
        false
    }

    fn send_piper_speak(&mut self, line: &str, chars: usize) -> bool {
        self.ensure();
        if self.stdin.is_none() {
            return false;
        }
        let generation = mark_speaking_for(chars);
        self.playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .register_speak(generation);
        if self.write_raw(line) {
            return true;
        }
        let cancelled = self
            .playback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel_speak(generation);
        if cancelled {
            clear_speaking_generation(generation);
        }
        false
    }

    /// Deliver `line` only if the child is ALIVE — never respawns. Control
    /// commands (PAUSE/RESUME/STOP) use this: respawning a dead sidecar just
    /// to deliver a control line would boot the whole engine for nothing (a
    /// Tera cold load is hundreds of MB of graphs), and a dead sidecar is not
    /// playing anything anyway. The dead child stays in `proc` so the next
    /// `ensure` still counts the crash.
    fn send_if_alive(&mut self, line: &str) -> bool {
        let alive = self
            .proc
            .as_mut()
            .map(|p| matches!(p.try_wait(), Ok(None)))
            .unwrap_or(false);
        alive && self.write_raw(line)
    }
}

fn speak_command(text: &str) -> String {
    format!(
        "SPEAK {}",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
}

const TARGET_NONE: u8 = 0;
const TARGET_PIPER: u8 = 1;
const TARGET_TERA: u8 = 2;

fn engine_code(kind: EngineKind) -> u8 {
    match kind {
        EngineKind::Piper => 0,
        EngineKind::Tera => 1,
    }
}

fn engine_from_code(code: u8) -> EngineKind {
    if code == 1 {
        EngineKind::Tera
    } else {
        EngineKind::Piper
    }
}

/// Handle to the TTS sidecar client. Cheap to clone. Holds BOTH engine
/// sidecars: the selected one speaks, and Piper stays the automatic fallback
/// whenever Tera is not installed, not ready, or crashes.
#[derive(Clone)]
pub struct Tts {
    /// Selected engine (config `tts_engine`).
    engine: Arc<AtomicU8>,
    /// Which sidecar accepted the last SPEAK — pause/resume/stop route there.
    last_target: Arc<AtomicU8>,
    piper: Arc<Mutex<Sidecar>>,
    tera: Arc<Mutex<Sidecar>>,
    /// Installed Piper voices (the Settings chooser lists the active engine's
    /// voices — see `voices`/`tera_voices`).
    voices: Arc<Vec<VoiceInfo>>,
}

impl Tts {
    /// Build the client: scan installed Piper voices and prepare (but don't
    /// yet spawn) both sidecars. `voice_raw` is the namespaced config value
    /// (`piper:<dir>` / `tera:<style>`; empty/unknown → engine default).
    #[must_use]
    pub fn spawn(engine: EngineKind, voice_raw: Option<String>, rate: i32, lang: &str) -> Self {
        let voices = scan_installed_voices(true);
        let vref = parse_voice_ref(&voice_raw.unwrap_or_default());
        let piper_configured = if vref.engine == EngineKind::Piper {
            vref.id.as_str()
        } else {
            ""
        };
        let piper_voice = pick_voice_id(&voices, piper_configured).unwrap_or_default();
        let tera_voice = if vref.engine == EngineKind::Tera {
            vref.id.clone()
        } else {
            String::new()
        };
        let rate = rate.clamp(-10, 10);
        SPEAK_RATE.store(rate, Ordering::Release);
        let piper = Sidecar {
            kind: EngineKind::Piper,
            exe: sidecar_exe_path(),
            voice: piper_voice,
            rate,
            playback_speed_percent: DEFAULT_PLAYBACK_SPEED_PERCENT,
            lang: String::new(),
            proc: None,
            stdin: None,
            crashes: 0,
            ready: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(PlaybackTracker::default())),
        };
        let tera = Sidecar {
            kind: EngineKind::Tera,
            exe: tera_sidecar_exe_path(),
            voice: tera_voice,
            rate,
            playback_speed_percent: DEFAULT_PLAYBACK_SPEED_PERCENT,
            lang: lang.to_string(),
            proc: None,
            stdin: None,
            crashes: 0,
            ready: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(PlaybackTracker::default())),
        };
        Self {
            engine: Arc::new(AtomicU8::new(engine_code(engine))),
            last_target: Arc::new(AtomicU8::new(TARGET_NONE)),
            piper: Arc::new(Mutex::new(piper)),
            tera: Arc::new(Mutex::new(tera)),
            voices: Arc::new(voices),
        }
    }

    /// The selected engine.
    #[must_use]
    pub fn engine_kind(&self) -> EngineKind {
        engine_from_code(self.engine.load(Ordering::Acquire))
    }

    /// Switch the selected engine at runtime (Settings). Warms the new target
    /// if it is usable.
    pub fn set_engine(&self, kind: EngineKind) {
        self.engine.store(engine_code(kind), Ordering::Release);
        self.warm();
    }

    /// Tera can speak right now: sidecar exe present, model fully installed,
    /// and not crashed-out this session.
    #[must_use]
    pub fn tera_usable(&self) -> bool {
        let process_ok = self
            .tera
            .lock()
            .map(|s| s.exe.is_file() && !s.crashed_out())
            .unwrap_or(false);
        process_ok
            && crate::teratts_install::installed_state()
                == crate::teratts_install::TeraInstalled::Ready
    }

    /// Latest READY handshake of the Tera sidecar (None until it spawned and
    /// answered). For the Settings status line + host tests.
    #[must_use]
    pub fn tera_ready(&self) -> Option<TeraReady> {
        self.tera
            .lock()
            .ok()
            .and_then(|s| s.ready.lock().ok().and_then(|g| g.clone()))
    }

    /// True when read-aloud can speak: the selected engine is usable, or the
    /// Piper fallback is (Tera selected but broken still leaves Piper).
    #[must_use]
    pub fn is_available(&self) -> bool {
        if self.engine_kind() == EngineKind::Tera && self.tera_usable() {
            return true;
        }
        available_on_disk()
    }

    /// The installed Piper voices, for the Settings chooser.
    #[must_use]
    pub fn voices(&self) -> &[VoiceInfo] {
        &self.voices
    }

    /// The pinned Tera voice styles, for the Settings chooser (installed or
    /// not — the install button appears when the model is missing).
    #[must_use]
    pub fn tera_voices() -> Vec<String> {
        crate::teratts_install::manifest()
            .map(|m| {
                m.files
                    .iter()
                    .filter_map(|f| {
                        let path = f.path.strip_prefix("styles/")?;
                        Some(path.split('/').next()?.to_string())
                    })
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn send_tera_speak(&self, line: &str, chars: usize) -> bool {
        self.tera
            .lock()
            .map(|mut sidecar| sidecar.send_tera_speak(line, chars))
            .unwrap_or(false)
    }

    fn send_piper_speak(&self, line: &str, chars: usize) -> bool {
        self.piper
            .lock()
            .map(|mut sidecar| sidecar.send_piper_speak(line, chars))
            .unwrap_or(false)
    }

    /// Deliver a CONTROL line (PAUSE/RESUME/STOP) without ever respawning a
    /// dead sidecar. Reports delivery.
    fn control_to(&self, target: u8, line: &str) -> bool {
        let sidecar = match target {
            TARGET_TERA => &self.tera,
            _ => &self.piper,
        };
        sidecar
            .lock()
            .map(|mut s| s.send_if_alive(line))
            .unwrap_or(false)
    }

    /// Speak `text` now, interrupting any current speech. `text` may be
    /// markdown (a tile answer) — it is cleaned to spoken text first so the
    /// synthesizer voices words, not `**` / backticks / `#`.
    ///
    /// Engine selection + fallback: with `tts_engine = "tera"` the Tera
    /// sidecar speaks when usable AND its stdin accepts the SPEAK line; a
    /// missing engine OR a write failure (sidecar died mid-utterance) falls
    /// back to Piper within the same call. Returns whether playback was
    /// ACCEPTED — both sidecars track a successful wire write until its
    /// matching terminal event. A failed write rolls back its generation, so
    /// a dead engine neither plays nor falsely silences the mic. Callers gate
    /// their "this tile is speaking" state on this.
    pub fn speak(&self, text: &str) -> bool {
        let spoken = prepare_text(text);
        if spoken.trim().is_empty() {
            return false;
        }
        let line = speak_command(&spoken);
        if self.engine_kind() == EngineKind::Tera {
            if self.tera_usable() {
                self.stop_other_engine(TARGET_TERA);
                if self.send_tera_speak(&line, spoken.chars().count()) {
                    self.last_target.store(TARGET_TERA, Ordering::Release);
                    return true;
                }
                log::warn!("tts: Tera sidecar did not accept SPEAK — falling back to Piper");
            } else {
                log::warn!("tts: Tera engine unavailable — falling back to Piper");
            }
        }
        if !available_on_disk() {
            return false;
        }
        self.stop_other_engine(TARGET_PIPER);
        if !self.send_piper_speak(&line, spoken.chars().count()) {
            return false;
        }
        self.last_target.store(TARGET_PIPER, Ordering::Release);
        true
    }
    // A sidecar replaces its own utterance, but cannot silence the other
    // process. Stop the previous target before transferring playback.
    fn stop_other_engine(&self, next: u8) {
        let previous = self.last_target.load(Ordering::Acquire);
        if previous != TARGET_NONE && previous != next {
            self.stop();
        }
    }

    pub fn pause(&self) {
        // Preserve the remaining suppression before telling the sidecar to
        // pause, so a long pause can't let the deadline expire.
        pause_speaking();
        let target = self.last_target.load(Ordering::Acquire);
        if target != TARGET_NONE {
            self.control_to(target, "PAUSE");
        }
    }
    pub fn resume(&self) {
        resume_speaking();
        let target = self.last_target.load(Ordering::Acquire);
        if target != TARGET_NONE {
            self.control_to(target, "RESUME");
        }
    }
    pub fn stop(&self) {
        let target = self.last_target.swap(TARGET_NONE, Ordering::AcqRel);
        // Serialize the generation snapshot with the target's SPEAK/STOP wire
        // order. Otherwise a concurrent newer SPEAK could slip between two
        // sidecar locks and receive this older utterance's STOP.
        let selected = match target {
            TARGET_TERA => Some(&self.tera),
            TARGET_PIPER => Some(&self.piper),
            _ => None,
        };
        let (generation, tracked, delivered) = match selected {
            Some(sidecar) => sidecar
                .lock()
                .map(|mut sidecar| {
                    let generation = active_speaking_generation();
                    let tracked = generation
                        .map(|generation| {
                            sidecar
                                .playback
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .stop_generation(generation)
                        })
                        .unwrap_or(false);
                    let delivered = sidecar.send_if_alive("STOP");
                    (generation, tracked, delivered)
                })
                .unwrap_or((None, false, false)),
            None => (active_speaking_generation(), false, false),
        };
        let cleared = generation.map(clear_speaking_generation).unwrap_or(false);
        log::info!(
            "tts: STOP target={target} generation={generation:?} tracked={tracked} delivered={delivered} cleared={cleared}"
        );
        if target != TARGET_NONE && !delivered {
            // The sidecar is already gone — playback died with it. Never
            // respawn an engine just to deliver STOP to nothing.
            log::debug!("tts: STOP not delivered — target sidecar not running");
        }
    }
    /// Set the read rate (−10…+10, 0 = normal). Applies to the next utterance.
    /// Update both running engines and store it for the next spawn.
    pub fn set_rate(&self, rate: i32) {
        let r = rate.clamp(-10, 10);
        SPEAK_RATE.store(r, Ordering::Release);
        let command = format!("RATE {r}");
        for sidecar in [&self.piper, &self.tera] {
            if let Ok(mut s) = sidecar.lock() {
                s.rate = r;
                s.send_if_alive(&command);
            }
        }
    }
    /// Set pitch-preserving playback speed (0.5–3.0×). The client preserves a
    /// conservative STT suppression deadline when slowing an active read; a
    /// faster speed may remain muted slightly longer but can never leak TTS.
    pub fn set_playback_speed(&self, speed: f32) {
        let next = playback_speed_percent(speed);
        let previous = PLAYBACK_SPEED_PERCENT.swap(next, Ordering::AcqRel);
        extend_speaking_for_slower_playback(previous, next);
        let command = format!("SPEED {next}");
        for sidecar in [&self.piper, &self.tera] {
            if let Ok(mut sidecar) = sidecar.lock() {
                sidecar.playback_speed_percent = next;
                sidecar.send_if_alive(&command);
            }
        }
    }
    /// Seek the active read-aloud relative to its current audible cursor.
    /// Sidecars clamp the request to their retained PCM timeline.
    pub fn seek_seconds(&self, seconds: i32) {
        let seconds = seconds.clamp(-30, 30);
        let target = self.last_target.load(Ordering::Acquire);
        if target != TARGET_NONE && self.control_to(target, &format!("SEEK {seconds}")) {
            extend_speaking_for_rewind(seconds, PLAYBACK_SPEED_PERCENT.load(Ordering::Acquire));
        }
    }
    /// Switch the active voice by its NAMESPACED id (`piper:<dir>` or
    /// `tera:<style>`; a bare legacy id targets Piper).
    pub fn set_voice(&self, id: &str) {
        let vref = parse_voice_ref(id);
        let sidecar = match vref.engine {
            EngineKind::Piper => &self.piper,
            EngineKind::Tera => &self.tera,
        };
        if let Ok(mut s) = sidecar.lock() {
            s.voice = vref.id.clone();
            s.send(&format!("VOICE {}", vref.id));
        }
    }

    /// Spawn the SELECTED engine's sidecar and preload its voice in the
    /// background, so the first `speak` doesn't pay the model-load latency.
    /// Tera only warms when actually usable (a not-installed model must not
    /// spawn a failing sidecar); Piper needs an installed voice.
    pub fn warm(&self) {
        match self.engine_kind() {
            EngineKind::Tera => {
                if self.tera_usable() {
                    if let Ok(mut s) = self.tera.lock() {
                        s.ensure();
                    }
                }
            }
            EngineKind::Piper => {
                if !self.voices.is_empty() {
                    if let Ok(mut s) = self.piper.lock() {
                        s.ensure();
                    }
                }
            }
        }
    }
}

// ===== Process-global handle =====

static GLOBAL: std::sync::OnceLock<std::sync::Mutex<Tts>> = std::sync::OnceLock::new();

/// Initialize the global TTS client ONCE at startup (idempotent). `engine` /
/// `voice_id` / `rate` come from config; `lang` ("ru"/"en") tags Tera speech.
/// Warms the selected sidecar (spawns it + preloads the voice in the
/// background) so the first speak is prompt rather than paying a cold model
/// load. Safe to do eagerly: the sidecars carry their own onnxruntimes, never
/// sharing the host's `ort`/GigaAM binary.
pub fn init(engine: Option<String>, voice_id: Option<String>, rate: i32, lang: &str) {
    let engine = engine.unwrap_or_default();
    let host_playback = matches!(
        engine.as_str(),
        crate::config::SUBSCRIPTION_TTS_ENGINE | crate::zonos::ENGINE
    );
    let tts = Tts::spawn(
        parse_engine(&engine),
        if host_playback { None } else { voice_id },
        rate,
        lang,
    );
    if !host_playback {
        tts.warm();
    }
    let _ = GLOBAL.set(std::sync::Mutex::new(tts));
}

/// Prepare tile Markdown for read-aloud without performing any I/O.
#[must_use]
pub fn prepare_text(text: &str) -> String {
    crate::tts_normalize::normalize_for_speech(&speech_text::to_speech(text))
}

fn with<R>(f: impl FnOnce(&Tts) -> R) -> Option<R> {
    // This process-global mutex serializes public speak/stop calls; the
    // per-sidecar locking in `Tts::stop` additionally pins wire order.
    GLOBAL.get().and_then(|m| m.lock().ok()).map(|t| f(&t))
}

/// Speak `text` now (interrupts current speech). Returns whether playback was
/// ACCEPTED (TTS available + non-empty text) — the STT suppression window is
/// marked only then. False if TTS is uninitialized or unavailable. Callers gate
/// their visible "speaking" state on this so a missing engine isn't shown usable.
pub fn speak(text: &str) -> bool {
    with(|t| t.speak(text)).unwrap_or(false)
}
pub fn pause() {
    with(|t| t.pause());
}
pub fn resume() {
    with(|t| t.resume());
}
pub fn stop() {
    with(|t| t.stop());
}
pub fn set_rate(rate: i32) {
    with(|t| t.set_rate(rate));
}
/// Set pitch-preserving speed for the currently active (or next) read-aloud.
pub fn set_playback_speed(speed: f32) {
    with(|t| t.set_playback_speed(speed));
}
/// Seek the active read-aloud by a relative number of seconds (clamped ±30).
pub fn seek_seconds(seconds: i32) {
    with(|t| t.seek_seconds(seconds));
}
pub fn set_voice(id: &str) {
    with(|t| t.set_voice(id));
}
/// Switch the selected read-aloud engine at runtime (Settings changes).
pub fn set_engine(engine_raw: &str) {
    let kind = parse_engine(engine_raw);
    with(|t| t.set_engine(kind));
}
/// Latest READY handshake of the Tera sidecar (Settings status + tests).
#[must_use]
pub fn tera_ready() -> Option<TeraReady> {
    with(|t| t.tera_ready()).flatten()
}
/// True when the Tera engine can speak right now (exe + installed model +
/// not crashed-out).
#[must_use]
pub fn tera_usable() -> bool {
    with(|t| t.tera_usable()).unwrap_or(false)
}
/// The pinned Tera voice style ids for the Settings chooser.
#[must_use]
pub fn tera_voice_ids() -> Vec<String> {
    Tts::tera_voices()
}
/// Preload the sidecar + voice in the background (called at startup by `init`).
pub fn warm() {
    with(|t| t.warm());
}
/// The installed voices (empty if TTS is unavailable / not yet initialized).
/// `ru` picks the display language of the friendly labels; ids are stable.
#[must_use]
pub fn voices(ru: bool) -> Vec<VoiceInfo> {
    // Re-scan the filesystem (not the init-time cache) so a voice installed
    // mid-session via the «Озвучка» install button appears in the chooser
    // without restarting the app.
    scan_installed_voices(ru)
}
/// Whether at least one voice is installed and the sidecar is present. Re-scans
/// so it flips to true right after the install button finishes.
#[must_use]
pub fn is_available() -> bool {
    with(Tts::is_available).unwrap_or_else(available_on_disk)
}

fn available_on_disk() -> bool {
    !scan_installed_voices(true).is_empty() && sidecar_exe_path().is_file()
}

// ===== Helpers (filesystem only — no sherpa/onnxruntime here) =====

/// Resolve the `suflyor-tts` executable next to the running executable — the PIPER
/// read-aloud path. The diarization client deliberately resolves the same exe
/// through its OWN helper (`crate::diarize::diarization_exe_path`) so the
/// read-aloud and diarization sidecar paths stay independent even when
/// read-aloud moves to the Tera sidecar.
pub(crate) fn sidecar_exe_path() -> PathBuf {
    let name = format!("suflyor-tts{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(&name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Resolve the `suflyor-teratts` executable (experimental TeraTTSv2 sidecar).
/// Never used by diarization.
pub(crate) fn tera_sidecar_exe_path() -> PathBuf {
    let name = format!("suflyor-teratts{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(&name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

#[cfg(test)]
#[test]
fn sidecar_paths_use_the_platform_executable_suffix() {
    let piper = format!("suflyor-tts{}", std::env::consts::EXE_SUFFIX);
    let tera = format!("suflyor-teratts{}", std::env::consts::EXE_SUFFIX);
    assert_eq!(
        sidecar_exe_path().file_name(),
        Some(std::ffi::OsStr::new(&piper))
    );
    assert_eq!(
        tera_sidecar_exe_path().file_name(),
        Some(std::ffi::OsStr::new(&tera))
    );
}

/// Capture a sidecar's stderr (voice-load + synth + first-audio-latency
/// diagnostics) to its own log under `%APPDATA%\suflyor\`, falling back to
/// null. Logs never contain spoken text — the sidecars only print counts/ids.
fn sidecar_stderr(kind: EngineKind) -> Stdio {
    let name = match kind {
        EngineKind::Piper => "suflyor-tts.log",
        EngineKind::Tera => "suflyor-teratts.log",
    };
    if let Some(p) = crate::paths::data_root().map(|d| d.join(name)) {
        if let Ok(f) = crate::paths::open_owner_only_append(&p) {
            return Stdio::from(f);
        }
    }
    Stdio::null()
}

fn spawn_engine_sidecar(exe: &Path, kind: EngineKind) -> std::io::Result<Proc> {
    let mut cmd = Command::new(exe);
    if let Some(root) = crate::tts_install::tts_dir() {
        cmd.env("SUFLYOR_TTS_DIR", root);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(sidecar_stderr(kind));
    let proc = crate::download::no_window(&mut cmd).spawn()?;
    #[cfg(windows)]
    crate::local_ai::assign_to_lifetime_job(&proc);
    Ok(proc)
}

/// Scan the installed voices for the chooser (a subdir with `*.onnx` +
/// `tokens.txt`). Pure filesystem — does not touch the engine.
fn scan_installed_voices(ru: bool) -> Vec<VoiceInfo> {
    let Some(tts_dir) = crate::tts_install::tts_dir() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(&tts_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if crate::tts_install::pack_installed(&path) {
            out.push(VoiceInfo {
                id: name.to_string(),
                name: friendly_name(name, ru),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Choose which voice id to load: configured if installed, else Irina → any
/// Piper → any Russian → first installed. Public so the Settings "Озвучка"
/// dropdown can show the SAME voice the engine actually resolves to when the
/// saved `tts_voice` is empty or points at an uninstalled voice (otherwise the
/// label would show `voices[0]`, which differs from the engine's preference).
#[must_use]
pub fn pick_voice_id(voices: &[VoiceInfo], configured: &str) -> Option<String> {
    if !configured.is_empty() && voices.iter().any(|v| v.id == configured) {
        return Some(configured.to_string());
    }
    for pref in ["irina", "piper", "ru_ru", "ru-ru", "rus"] {
        if let Some(v) = voices
            .iter()
            .find(|v| format!("{} {}", v.id, v.name).to_lowercase().contains(pref))
        {
            return Some(v.id.clone());
        }
    }
    voices.first().map(|v| v.id.clone())
}

fn friendly_name(dir: &str, ru: bool) -> String {
    let d = dir.to_lowercase();
    if ru {
        if d.contains("irina") {
            return "Ирина (ж)".to_string();
        }
        if d.contains("ruslan") {
            return "Руслан (м)".to_string();
        }
        if d.contains("dmitri") {
            return "Дмитрий (м)".to_string();
        }
        if d.contains("denis") {
            return "Денис (м)".to_string();
        }
        if d.contains("mms") {
            return "MMS (рус)".to_string();
        }
    } else {
        if d.contains("irina") {
            return "Irina (F)".to_string();
        }
        if d.contains("ruslan") {
            return "Ruslan (M)".to_string();
        }
        if d.contains("dmitri") {
            return "Dmitri (M)".to_string();
        }
        if d.contains("denis") {
            return "Denis (M)".to_string();
        }
        if d.contains("mms") {
            return "MMS (RU)".to_string();
        }
    }
    dir.to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn pause_and_resume_preserve_a_finite_deadline() {
        assert_eq!(paused_remaining(11_000, 3_000), Some(8_000));
        assert_eq!(resumed_until(8_000, 50_000), Some(58_000));
        assert_eq!(paused_remaining(11_000, 11_000), None);
        assert_eq!(paused_remaining(u64::MAX, 3_000), None);
        assert_eq!(resumed_until(0, 50_000), None);
    }

    #[test]
    fn rate_is_clamped() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        let tts = Tts::spawn(EngineKind::Piper, None, 20, "ru");
        for sidecar in [&tts.piper, &tts.tera] {
            assert_eq!(sidecar.lock().unwrap().rate, 10);
        }
        tts.set_rate(-20);
        for sidecar in [&tts.piper, &tts.tera] {
            let s = sidecar.lock().unwrap();
            assert_eq!(s.rate, -10);
            assert!(s.proc.is_none());
        }
        tts.set_rate(0);
    }

    #[test]
    fn friendly_name_maps_known_voices() {
        assert_eq!(
            friendly_name("vits-piper-ru_RU-irina-medium", true),
            "Ирина (ж)"
        );
        assert_eq!(
            friendly_name("vits-piper-ru_RU-denis-medium", true),
            "Денис (м)"
        );
        assert_eq!(friendly_name("vits-mms-rus", true), "MMS (рус)");
        assert_eq!(friendly_name("custom", true), "custom");
        // English UI: same voices, Latin labels (they used to stay Cyrillic).
        assert_eq!(
            friendly_name("vits-piper-ru_RU-irina-medium", false),
            "Irina (F)"
        );
        assert_eq!(
            friendly_name("vits-piper-ru_RU-ruslan-medium", false),
            "Ruslan (M)"
        );
        assert_eq!(friendly_name("vits-mms-rus", false), "MMS (RU)");
        assert_eq!(friendly_name("custom", false), "custom");
    }

    #[test]
    fn pick_voice_prefers_irina_then_first() {
        let voices = vec![
            VoiceInfo {
                id: "vits-mms-rus".into(),
                name: "MMS (рус)".into(),
            },
            VoiceInfo {
                id: "vits-piper-ru_RU-irina-medium".into(),
                name: "Ирина (ж)".into(),
            },
        ];
        assert_eq!(
            pick_voice_id(&voices, "").as_deref(),
            Some("vits-piper-ru_RU-irina-medium")
        );
        assert_eq!(
            pick_voice_id(&voices, "vits-mms-rus").as_deref(),
            Some("vits-mms-rus")
        );
        assert!(pick_voice_id(&[], "").is_none());
    }

    #[test]
    fn speak_encodes_base64() {
        // The wire format must round-trip arbitrary text (incl. newlines).
        let text = "Привет!\nВторая строка.";
        let command = speak_command(text);
        assert_eq!(command.lines().count(), 1);
        let b64 = command.strip_prefix("SPEAK ").unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .ok()
            .and_then(|b| String::from_utf8(b).ok());
        assert_eq!(decoded.as_deref(), Some(text));
    }

    #[test]
    fn playback_speed_is_protocol_bounded() {
        assert_eq!(playback_speed_percent(0.1), 50);
        assert_eq!(playback_speed_percent(1.0), 100);
        assert_eq!(playback_speed_percent(1.25), 125);
        assert_eq!(playback_speed_percent(9.0), 300);
        assert_eq!(rewind_extension_ms(-10, 100), 10_000);
        assert_eq!(rewind_extension_ms(-10, 200), 5_000);
        assert_eq!(rewind_extension_ms(-10, 50), 20_000);
        assert_eq!(rewind_extension_ms(15, 100), 0);
    }

    // ===== RC17: engine selection, namespaces, handshake, fallback =====

    #[test]
    fn engine_selection_defaults_to_piper() {
        assert_eq!(parse_engine("tera"), EngineKind::Tera);
        assert_eq!(parse_engine("TERA "), EngineKind::Tera);
        assert_eq!(parse_engine("piper"), EngineKind::Piper);
        assert_eq!(parse_engine(""), EngineKind::Piper);
        assert_eq!(parse_engine("garbage"), EngineKind::Piper);
    }

    #[test]
    fn voice_refs_namespace_and_legacy_compat() {
        assert_eq!(
            parse_voice_ref("tera:ru_f1"),
            VoiceRef {
                engine: EngineKind::Tera,
                id: "ru_f1".into()
            }
        );
        assert_eq!(
            parse_voice_ref("piper:vits-piper-ru_RU-irina-medium"),
            VoiceRef {
                engine: EngineKind::Piper,
                id: "vits-piper-ru_RU-irina-medium".into()
            }
        );
        // Legacy bare id (pre-RC17 config) resolves to Piper.
        assert_eq!(
            parse_voice_ref("vits-piper-ru_RU-irina-medium").engine,
            EngineKind::Piper
        );
        assert_eq!(
            format_voice_ref(&parse_voice_ref("tera:ru_f1")),
            "tera:ru_f1"
        );
        assert_eq!(
            format_voice_ref(&parse_voice_ref("piper:irina")),
            "piper:irina"
        );
    }

    #[test]
    fn ready_handshake_parses_capabilities() {
        let line = "READY engine=tera revision=f05ea799 voices=ru_f1,ru_m5 \
                    sample_rate=44100 state=ready";
        let ready = parse_ready_line(line).unwrap();
        assert_eq!(ready.revision, "f05ea799");
        assert_eq!(ready.voices, vec!["ru_f1".to_string(), "ru_m5".to_string()]);
        assert_eq!(ready.sample_rate, 44100);
        assert_eq!(ready.state, "ready");
        // Not-installed state with no voices still parses.
        let empty = parse_ready_line(
            "READY engine=tera revision=abc voices= sample_rate=44100 state=not-installed",
        )
        .unwrap();
        assert!(empty.voices.is_empty());
        assert_eq!(empty.state, "not-installed");
    }

    #[test]
    fn ready_handshake_rejects_foreign_lines() {
        // Legacy suflyor-tts handshake: still just "READY" — must NOT parse
        // as a Tera handshake.
        assert!(parse_ready_line("READY").is_none());
        assert!(parse_ready_line("READY engine=piper").is_none());
        assert!(parse_ready_line("STARTED id=1").is_none());
        assert!(parse_ready_line("").is_none());
        // Missing a required key=value field → malformed.
        assert!(
            parse_ready_line("READY engine=tera revision=x sample_rate=oops state=ready").is_none()
        );
    }

    #[test]
    fn tera_playback_events_parse_strictly() {
        assert_eq!(
            parse_playback_event("STARTED id=7"),
            Ok(Some(PlaybackEvent::Started { id: 7 }))
        );
        assert_eq!(
            parse_playback_event("PLAYING id=7"),
            Ok(Some(PlaybackEvent::Playing { id: 7 }))
        );
        assert_eq!(
            parse_playback_event("DONE id=7"),
            Ok(Some(PlaybackEvent::Done { id: 7 }))
        );
        assert_eq!(
            parse_playback_event("FAILED id=7 reason=synth"),
            Ok(Some(PlaybackEvent::Failed {
                id: 7,
                reason: "synth".into()
            }))
        );
        assert_eq!(
            parse_playback_event("REJECTED reason=invalid-base64"),
            Ok(Some(PlaybackEvent::Rejected {
                reason: "invalid-base64".into()
            }))
        );
        assert_eq!(parse_playback_event("READY engine=tera"), Ok(None));
        for malformed in [
            "STARTED",
            "DONE id=nope",
            "FAILED id=1",
            "REJECTED reason=not safe",
            "UNKNOWN id=1",
        ] {
            assert!(parse_playback_event(malformed).is_err(), "{malformed}");
        }
    }

    #[test]
    fn tera_done_clears_matching_suppression_immediately() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let generation = mark_speaking_for(10_000);
        let tracker = Mutex::new(PlaybackTracker::default());
        tracker.lock().unwrap().register_speak(generation);
        handle_playback_line(EngineKind::Tera, &tracker, "STARTED id=41");
        assert!(is_speaking());
        mark_loading_generation(generation);
        assert!(is_loading());
        handle_playback_line(EngineKind::Tera, &tracker, "PLAYING id=41");
        assert!(!is_loading());
        handle_playback_line(EngineKind::Tera, &tracker, "DONE id=41");
        assert!(!is_speaking());
        assert!(
            should_suppress_stt(),
            "queued capture chunks need the bounded drain tail"
        );
    }

    #[test]
    fn piper_keeps_speaking_until_its_real_done_event() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let generation = mark_speaking_for(10_000);
        let tracker = Mutex::new(PlaybackTracker::default());
        tracker.lock().unwrap().register_speak(generation);

        let now = crate::journal::now_unix_ms() as u64;
        SPEAKING_STATE.lock().unwrap().until_ms = now;
        handle_playback_line(EngineKind::Piper, &tracker, "STARTED id=9");
        assert!(is_speaking());
        pause_speaking();
        SPEAKING_STATE.lock().unwrap().stt_tail_until_ms = 0;
        assert!(is_speaking(), "a tracked paused player remains resumable");
        assert!(!should_suppress_stt(), "paused playback must release STT");
        resume_speaking();
        assert!(is_speaking());
        handle_playback_line(EngineKind::Piper, &tracker, "DONE id=9");
        assert!(!is_speaking());
    }

    #[test]
    fn terminal_watchdog_is_generous_but_finite() {
        let now = 10_000;
        assert_eq!(terminal_watchdog_until(now, now), 70_000);
        assert_eq!(terminal_watchdog_until(now, now + 90_000), 280_000);
    }

    #[test]
    fn missing_terminal_event_eventually_releases_player_and_stt() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let generation = mark_speaking_for(10_000);
        let tracker = Mutex::new(PlaybackTracker::default());
        tracker.lock().unwrap().register_speak(generation);
        handle_playback_line(EngineKind::Piper, &tracker, "STARTED id=10");

        let mut state = SPEAKING_STATE.lock().unwrap();
        state.until_ms = 0;
        state.stt_tail_until_ms = 0;
        drop(state);
        assert!(!is_speaking());
        assert!(!should_suppress_stt());
    }

    #[test]
    fn stale_tera_terminal_cannot_clear_newer_utterance() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let old_generation = mark_speaking_for(10_000);
        let mut tracker = PlaybackTracker::default();
        tracker.register_speak(old_generation);
        tracker.started(1).unwrap();

        let new_generation = mark_speaking_for(10_000);
        tracker.register_speak(new_generation);
        tracker.started(2).unwrap();

        let stale = tracker.terminal(1).unwrap();
        assert!(!clear_speaking_generation(stale));
        assert!(is_speaking());
        assert!(clear_speaking_generation(tracker.terminal(2).unwrap()));
        assert!(!is_speaking());
    }

    #[test]
    fn explicit_tera_stop_forgets_only_its_generation() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let stopped_generation = mark_speaking_for(10_000);
        let tts = Tts::spawn(EngineKind::Tera, Some("tera:ru_f1".into()), 0, "ru");
        {
            let sidecar = tts.tera.lock().unwrap();
            let mut tracker = sidecar.playback.lock().unwrap();
            tracker.register_speak(stopped_generation);
            assert_eq!(tracker.started(7), Some(stopped_generation));
        }
        tts.last_target.store(TARGET_TERA, Ordering::Release);

        tts.stop();
        assert!(!is_speaking());
        assert!(should_suppress_stt(), "STOP keeps the bounded drain tail");
        assert_eq!(
            tts.tera
                .lock()
                .unwrap()
                .playback
                .lock()
                .unwrap()
                .terminal(7),
            None,
            "late DONE must be detached from the stopped generation"
        );
        assert!(
            tts.tera
                .lock()
                .unwrap()
                .playback
                .lock()
                .unwrap()
                .drain_generations()
                .is_empty(),
            "status EOF after STOP must not rediscover the detached generation"
        );

        let newer = mark_speaking_for(10_000);
        assert_ne!(newer, stopped_generation);
        assert!(is_speaking());
        assert!(!clear_speaking_generation(stopped_generation));
        assert!(
            is_speaking(),
            "a stopped generation cannot clear newer speech"
        );
        assert!(clear_speaking_generation(newer));
    }

    #[test]
    fn pause_keeps_ui_active_but_suppresses_only_the_drain_tail() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let generation = mark_speaking_for(10_000);

        pause_speaking();
        assert!(is_speaking(), "a paused tile remains resumable");
        assert!(
            should_suppress_stt(),
            "PAUSE initially drains queued loopback chunks"
        );
        {
            let mut state = SPEAKING_STATE.lock().unwrap();
            assert!(state.paused_remaining_ms > 0);
            assert_eq!(state.until_ms, 0);
            state.stt_tail_until_ms = 0;
        }
        assert!(is_speaking(), "tail expiry must not deactivate the tile");
        assert!(
            !should_suppress_stt(),
            "real meeting audio must flow during a long pause"
        );
        SPEAKING_STATE.lock().unwrap().stt_tail_until_ms = u64::MAX;

        resume_speaking();
        assert!(is_speaking());
        assert!(
            should_suppress_stt(),
            "RESUME restores playback suppression"
        );
        assert_eq!(
            SPEAKING_STATE.lock().unwrap().stt_tail_until_ms,
            0,
            "RESUME discards a stale PAUSE tail"
        );
        assert!(clear_speaking_generation(generation));
    }

    #[test]
    fn tera_failed_rejected_and_eof_clear_only_tracked_speech() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();

        let tracker = Mutex::new(PlaybackTracker::default());
        let engine = EngineKind::Tera;
        let register = || {
            tracker
                .lock()
                .unwrap()
                .register_speak(mark_speaking_for(10_000))
        };
        register();
        handle_playback_line(engine, &tracker, "STARTED id=4");
        handle_playback_line(engine, &tracker, "FAILED id=4 reason=synth");
        assert!(!is_speaking());

        register();
        handle_playback_line(engine, &tracker, "REJECTED reason=unknown-voice");
        assert!(is_speaking(), "config rejection must not consume SPEAK");
        handle_playback_line(engine, &tracker, "REJECTED reason=invalid-base64");
        assert!(!is_speaking());

        register();
        handle_playback_eof(engine, &tracker);
        assert!(!is_speaking());
        assert!(tracker.lock().unwrap().drain_generations().is_empty());
    }

    #[test]
    fn stop_before_started_consumes_only_the_stopped_reply() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        for late_reply in ["STARTED id=1", "REJECTED reason=invalid-utf8"] {
            clear_speaking();
            let tts = Tts::spawn(EngineKind::Tera, None, 0, "ru");
            let tracker = tts.tera.lock().unwrap().playback.clone();
            tracker
                .lock()
                .unwrap()
                .register_speak(mark_speaking_for(100));
            tts.last_target.store(TARGET_TERA, Ordering::Release);
            tts.stop();
            let next = mark_speaking_for(100);
            tracker.lock().unwrap().register_speak(next);
            handle_playback_line(EngineKind::Tera, &tracker, late_reply);
            handle_playback_line(EngineKind::Tera, &tracker, "DONE id=1");
            assert_eq!(active_speaking_generation(), Some(next));
            handle_playback_line(EngineKind::Tera, &tracker, "STARTED id=2");
            assert_eq!(tracker.lock().unwrap().generation(2), Some(next));
            handle_playback_line(EngineKind::Tera, &tracker, "DONE id=2");
            assert!(!is_speaking());
        }
    }

    #[cfg(unix)]
    #[test]
    fn live_engines_share_speed_and_only_the_previous_target_receives_stop() {
        use std::io::Read;
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let tts = Tts::spawn(EngineKind::Piper, None, 0, "ru");
        for sidecar in [&tts.piper, &tts.tera] {
            let mut echo = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut s = sidecar.lock().unwrap();
            s.stdin = echo.stdin.take();
            s.proc = Some(echo);
        }
        tts.last_target.store(TARGET_PIPER, Ordering::Release);
        tts.set_rate(14);
        tts.set_playback_speed(1.25);
        tts.stop_other_engine(TARGET_PIPER);
        tts.stop_other_engine(TARGET_TERA);
        for (sidecar, expected) in [
            (&tts.piper, "RATE 10\nSPEED 125\nSTOP\n"),
            (&tts.tera, "RATE 10\nSPEED 125\n"),
        ] {
            let mut s = sidecar.lock().unwrap();
            s.stdin = None;
            let mut echo = s.proc.take().unwrap();
            let mut output = String::new();
            echo.stdout
                .take()
                .unwrap()
                .read_to_string(&mut output)
                .unwrap();
            assert!(echo.wait().unwrap().success());
            assert_eq!(output, expected);
        }
        tts.set_rate(0);
        tts.set_playback_speed(1.0);
    }

    #[test]
    fn piper_without_terminal_event_keeps_estimate_fallback() {
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        mark_speaking_for(100);
        assert!(is_speaking());
        clear_speaking();
    }

    #[test]
    fn tera_engine_falls_back_when_sidecar_missing() {
        // Test binaries have no suflyor-teratts.exe next to them, so Tera is
        // unusable and a Tera-selected client must NOT report itself usable —
        // the Piper fallback path decides availability.
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        clear_speaking();
        let tts = Tts::spawn(EngineKind::Tera, Some("tera:ru_f1".into()), 0, "ru");
        assert_eq!(tts.engine_kind(), EngineKind::Tera);
        assert!(!tts.tera_usable());
        assert!(!tts.speak("Привет"));
        // A rejected speak must NOT mark the STT suppression window — errors
        // never falsely mark playback as active.
        assert!(!is_speaking());
        tts.set_engine(EngineKind::Piper);
        assert_eq!(tts.engine_kind(), EngineKind::Piper);
    }

    fn missing_exe_sidecar(kind: EngineKind) -> Sidecar {
        Sidecar {
            kind,
            exe: PathBuf::from("definitely-missing-sidecar.exe"),
            voice: String::new(),
            rate: 0,
            playback_speed_percent: DEFAULT_PLAYBACK_SPEED_PERCENT,
            lang: "ru".into(),
            proc: None,
            stdin: None,
            crashes: 0,
            ready: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(PlaybackTracker::default())),
        }
    }

    /// The speaking-window statics are process-global; tests that touch them
    /// serialize here so parallel test threads cannot interleave.
    static SPEAKING_GLOBAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn send_reports_failure_when_the_sidecar_cannot_run() {
        // Write-failure P2: a SPEAK into an un-runnable sidecar must report
        // false (the caller falls back / skips the suppression window)
        // instead of silently pretending the line was delivered.
        let mut sidecar = missing_exe_sidecar(EngineKind::Tera);
        assert!(!sidecar.send("SPEAK aaa"));
        assert!(sidecar.proc.is_none());
        assert!(sidecar.stdin.is_none());
    }

    #[test]
    fn control_commands_never_respawn_a_dead_sidecar() {
        // STOP-dead-sidecar P2: PAUSE/RESUME/STOP deliver only to a LIVE
        // child — a dead/never-spawned sidecar gets no respawn (no pointless
        // engine boot), and the failure is reported so callers can log it.
        let mut sidecar = missing_exe_sidecar(EngineKind::Tera);
        assert!(!sidecar.send_if_alive("STOP"));
        assert!(!sidecar.send_if_alive("PAUSE"));
        assert!(!sidecar.send_if_alive("RESUME"));
        assert!(sidecar.proc.is_none(), "control lines must not spawn");
    }

    #[test]
    fn stop_clears_speaking_even_when_no_sidecar_runs() {
        // The suppression estimate is cleared regardless of delivery, so a
        // dead sidecar cannot leave the mic suppressed.
        let _lock = SPEAKING_GLOBAL_LOCK.lock().unwrap();
        mark_speaking_for(100);
        assert!(is_speaking());
        let tts = Tts::spawn(EngineKind::Piper, None, 0, "ru");
        tts.stop();
        assert!(!is_speaking());
    }

    #[test]
    fn sidecar_logs_create_private_files() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["suflyor-tts.log", "suflyor-teratts.log"] {
            let path = tmp.path().join(name);
            let mut file = crate::paths::open_owner_only_append(&path).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            }
            file.write_all(b"synthetic diagnostic\n").unwrap();
            drop(file);
            assert_eq!(std::fs::read(&path).unwrap(), b"synthetic diagnostic\n");
        }
    }

    #[cfg(unix)]
    #[test]
    fn sidecar_logs_restrict_existing_files_before_appending() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        for name in ["suflyor-tts.log", "suflyor-teratts.log"] {
            for old_mode in [0o644, 0o664] {
                let path = tmp.path().join(name);
                std::fs::write(&path, b"previous diagnostic\n").unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(old_mode)).unwrap();

                let mut file = crate::paths::open_owner_only_append(&path).unwrap();
                assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
                assert_eq!(std::fs::read(&path).unwrap(), b"previous diagnostic\n");
                file.write_all(b"next diagnostic\n").unwrap();
                drop(file);
                assert_eq!(
                    std::fs::read(&path).unwrap(),
                    b"previous diagnostic\nnext diagnostic\n"
                );
            }
        }
    }

    #[test]
    fn crash_limit_bypasses_the_engine() {
        let mut sidecar = Sidecar {
            kind: EngineKind::Tera,
            exe: PathBuf::from("missing.exe"),
            voice: String::new(),
            rate: 0,
            playback_speed_percent: DEFAULT_PLAYBACK_SPEED_PERCENT,
            lang: "ru".into(),
            proc: None,
            stdin: None,
            crashes: 0,
            ready: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(PlaybackTracker::default())),
        };
        assert!(!sidecar.crashed_out());
        sidecar.crashes = TERA_CRASH_LIMIT;
        assert!(sidecar.crashed_out());
    }

    #[test]
    fn broken_pipe_writes_increment_crashes_and_trip_fallback_limit() {
        #[cfg(unix)]
        let (_dir, fake_exe) = {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("fake-teratts.sh");
            std::fs::write(&script, "#!/bin/sh\nexec 0<&-\nexit 1\n").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            (dir, script)
        };
        #[cfg(windows)]
        let fake_exe = {
            let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            PathBuf::from(sys_root).join(r"System32\hostname.exe")
        };

        let mut sidecar = Sidecar {
            kind: EngineKind::Tera,
            exe: fake_exe,
            voice: String::new(),
            rate: 0,
            playback_speed_percent: 100,
            lang: String::new(),
            proc: None,
            stdin: None,
            crashes: 0,
            ready: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(PlaybackTracker::default())),
        };

        for attempt in 1..=TERA_CRASH_LIMIT {
            sidecar.ensure();
            // If initial RATE/SPEED landed in the kernel pipe buffer before the
            // fake process closed stdin, wait for it to exit and write SPEAK so
            // we deterministically exercise `write_raw`'s broken-pipe path.
            if sidecar.proc.is_some() {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while std::time::Instant::now() < deadline {
                    if let Some(p) = sidecar.proc.as_mut() {
                        if matches!(p.try_wait(), Ok(Some(_))) {
                            break;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(
                    !sidecar.write_raw("SPEAK dGVzdA=="),
                    "write to exited sidecar must report broken pipe"
                );
            }
            assert!(sidecar.proc.is_none(), "broken sidecar must be reaped");
            assert!(sidecar.stdin.is_none());
            assert_eq!(
                sidecar.crashes, attempt,
                "broken pipe attempt {attempt} must increment crash counter"
            );
        }

        assert!(
            sidecar.crashed_out(),
            "reaching TERA_CRASH_LIMIT via broken pipe must disable Tera for fallback"
        );
        // Once crashed out, ensure() must not spawn another Tera process.
        sidecar.ensure();
        assert!(sidecar.proc.is_none());
        assert!(!sidecar.send_tera_speak("SPEAK dGVzdA==", 4));
    }
}
