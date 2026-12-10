//! Tile controller: the tile-streaming / conversation-WRITE machinery
//! (Phase 7a of the `overlay_host.rs` modularization — see
//! `docs/overlay-host-modularization-plan.md` §5.10). Wave 2 of the
//! `tile_controller` split carved the ASK-INITIATION side (the route model + the
//! `fire_*`/`wire_*` ask/follow-up/escalate entrypoints + the cost-cap helpers)
//! out into `tile_ask.rs`; what's left here is the STREAM-WRITE side — which
//! messages get STORED into a tile's conversation.
//!
//! This module owns the host-side conversational-tile pipeline:
//!
//! - the `OverlayBarBridge` (the `SlintUiBridge`/`RuntimeEvents` sink that routes
//!   `ai:event`/`transcript`/`cost`/`health`/`session` updates to the bar and
//!   spawns tile windows) plus its conversation map, with `handle_ai_event` the
//!   SOLE conversation-writer (`store_conversation`, `drop_conversation`);
//! - the streaming-tile install + generation gating
//!   (`install_streaming_tile` + `GenGatedEvents`/`gated_events` +
//!   `StreamingTile`), the wrong-tile-race guard: a superseded stream's emits
//!   are DROPPED so a buffered delta from a torn-down stream can't fold into the
//!   now-current tile (the `tile_ask.rs` ask entrypoints register through these);
//! - the per-PTT independent sink (`PttStreamSink`/`PttSinkState`) so two rapid
//!   push-to-talk asks don't clobber each other (`fire_ptt_ask`, in `tile_ask.rs`,
//!   constructs it via the crate-root glob);
//! - `StreamingTile`/`ConvoState`/`SpawnTileRequest` + the conversation map
//!   eviction backstop (`conversations_evict_keys`, `CONVO_SEQ`,
//!   `CONVERSATIONS_MAX_ENTRIES`).
//!
//! What MOVED to `tile_ask.rs` (reached here / there through the crate-root
//! glob): the route model (`AskRoute`/`LiveRoute`/`live_route`), the ask
//! entrypoints (`fire_f3_reask`/`fire_f6_manual_spawn`/`fire_f9_ask`/
//! `fire_ptt_ask`), the follow-up/escalate flow (`fire_followup_ask`/
//! `fire_regenerate`/`wire_escalate`/`wire_voice_followup` + its `VFU_TX`
//! drain sender), the PTT helpers (`spawn_ptt_watchdog`/`ptt_tile_error`), and
//! the cost/transcript helpers (`warn_if_over_cost_cap`/`cost_cap_reason`/
//! `select_recent_labeled`).
//!
//! What STAYS in `overlay_host.rs` (reached here through the glob below):
//! - `fn main` (constructs the `OverlayBarBridge`, owns the hotkey DISPATCH +
//!   bar-chip wiring + the spawn-tile / voice-follow-up drain timers — all of
//!   which call the moved `fire_*` / `wire_*` / `install_streaming_tile` via the
//!   `use tile_controller::*;` / `use tile_ask::*;` re-exports);
//! - `to_md_blocks` (markdown→blocks, also used by `vision_capture.rs`);
//! - the mic guard (`try_acquire_mic` / `release_mic` / `MIC_BUSY`, shared with
//!   the wizard + Settings dictation);
//! - the shared tuning constants (`AI_STREAM_MAX_TOKENS`, `HWND_GRAB_DELAY_MS`,
//!   `TILE_DEFAULT_W` / `TILE_DEFAULT_H`) and window/help/palette/Settings glue.
//!
//! SECURITY (unchanged by this move): AI error tiles route the raw error chain
//! through `classify_ai_error` → a generic message, so the local AI server's LAN
//! IP:port can never leak into a screen-shared tile.
//!
//! NOTE (§7): this mechanical move imports the parent crate-root via
//! `use super::*;` (the moved code reaches `TileWindow`/`OverlayBarWindow`, the
//! win32 helpers, the runtime/journal/health glue, `to_md_blocks`, the mic
//! guard, and `classify_ai_error` through it). That is intentional for the
//! extraction; the imports get narrowed in a later pass.
use super::{
    ai, classify_ai_error, to_md_blocks, to_md_blocks_streaming, tokio_mpsc, Arc, AtomicBool,
    AtomicU64, ModelRc, MonitorHint, Ordering, OverlayBarWindow, RuntimeEvents, SharedSlintRuntime,
    SharedString, SlintUiBridge, TileKind, TileSpec, TileWindow, TileWindows, VecModel,
};
use overlay_backend::semantic_engine::OpenTileSummary;
use slint_replay::runtime_state::lock;

/// Phase E6 v45 — monotonic conversation id for the in-tile continue-dialog
/// feature. Each F9/PTT tile that supports follow-ups gets a unique id.
pub(crate) static CONVO_SEQ: AtomicU64 = AtomicU64::new(0);

/// FIX #8 — hard cap on the per-tile `conversations` map (a ConvoState holds
/// the full chat history plus rendered markdown). The map is pruned on tile
/// close and at the MAX_LIVE_TILES eviction, so in normal use it tracks roughly
/// the live tiles only; this cap is a backstop against any path that drops a
/// tile without a reachable convo_id. Mirrors `qa_cache`'s bounded eviction
/// (256, half-evicted when full). Because `convo_id` is monotonic (CONVO_SEQ),
/// the LOWEST ids are the OLDEST, so evicting those first naturally keeps the
/// currently-open tiles' state.
const CONVERSATIONS_MAX_ENTRIES: usize = 256;

/// FIX #8 — given the current conversation keys, pick the oldest half to evict
/// (lowest `convo_id` = oldest, since the ids are monotonic). Pure + testable;
/// mirrors `qa_cache`'s `take(MAX/2)` half-eviction. Returns the ids to remove.
pub(crate) fn conversations_evict_keys(keys: &[i32], max: usize) -> Vec<i32> {
    let mut ids = keys.to_vec();
    ids.sort_unstable();
    ids.truncate(max / 2);
    ids
}

/// Matches the existing auto-tile error debounce.
const CAP_NOTICE_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(20);

/// Pure event-to-tile mapping, testable without a live Slint window.
pub(crate) fn cost_cap_notice_spec(payload: &serde_json::Value) -> Option<(TileSpec, TileKind)> {
    let reason = payload.get("reason")?.as_str()?.trim();
    if reason.is_empty() {
        return None;
    }
    let source = payload
        .get("source")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("ask");
    Some((
        TileSpec {
            question: "Cost limit".into(),
            answer: reason.to_string(),
            source: format!("cost_cap_{source}"),
            is_translation: false,
            highlights: vec![],
            summary_session: None,
        },
        TileKind::Error,
    ))
}

/// Install `new_tile` as the active streaming tile, FIRST clearing the
/// slot's previous occupant. The single `current_streaming` slot is shared
/// across F9/PTT/follow-up; starting a new stream aborts the prior task,
/// which then emits no Done/Error — so without this the superseded tile
/// would keep `followup-busy = true` (a permanently dead input). Must run
/// on the UI thread (every ask path registers from a UI-thread callback or
/// timer), so the direct `upgrade()` + setter is safe.
pub(crate) fn install_streaming_tile(
    bridge: &Arc<OverlayBarBridge>,
    new_tile: StreamingTile,
) -> u64 {
    // Bump the stream generation: any still-running prior stream is now
    // "stale" and its GenGatedEvents wrapper will drop further emits.
    let generation = bridge.stream_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let new_convo = new_tile.convo_id;
    let mut slot = match bridge.current_streaming.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(old) = slot.take() {
        // Re-enable only a DIFFERENT tile — the new one is intentionally
        // busy until its own answer completes.
        if old.convo_id != new_convo {
            if let Some(t) = old.weak.upgrade() {
                t.set_followup_busy(false);
                t.set_source_label(SharedString::from(crate::tile_text::superseded_label(
                    bridge.cfg.read().ui_is_ru(),
                )));
            }
        }
    }
    *slot = Some(new_tile);
    generation
}

/// RuntimeEvents wrapper that drops a SUPERSEDED AI stream's emits. Each
/// ask captures `my_gen` (the generation current when it installed its
/// tile); the next ask bumps `current` via `install_streaming_tile`. Once
/// `my_gen != current` this stream is stale, so its emits — including a
/// buffered `ai:event` Delta delivered after `JoinHandle::abort` but before
/// the loop's next `.await` — are discarded instead of folding into the
/// now-current tile. Closes the wrong-tile race the bare abort leaves open.
struct GenGatedEvents {
    inner: Arc<dyn RuntimeEvents>,
    my_gen: u64,
    bridge: Arc<OverlayBarBridge>,
    in_flight: AtomicBool,
}

impl GenGatedEvents {
    fn finish(&self) {
        if self.in_flight.swap(false, Ordering::SeqCst) {
            self.bridge.dec_ai_in_flight();
        }
    }
}

impl Drop for GenGatedEvents {
    fn drop(&mut self) {
        self.finish();
    }
}

impl RuntimeEvents for GenGatedEvents {
    fn tile_request_open(&self, label: &str) -> bool {
        self.inner.tile_request_open(label)
    }

    fn emit(&self, channel: &str, payload: serde_json::Value) {
        if self.my_gen != self.bridge.stream_gen.load(Ordering::SeqCst) {
            self.finish();
            return;
        }
        if channel == "ai:event" {
            match payload.get("type").and_then(serde_json::Value::as_str) {
                Some("start") if !self.in_flight.swap(true, Ordering::SeqCst) => {
                    self.bridge.inc_ai_in_flight();
                }
                Some("done" | "error") => self.finish(),
                _ => {}
            }
        }
        self.inner.emit(channel, payload);
    }
    fn spawn_tile_full(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String> {
        self.inner.spawn_tile_full(spec, monitor, stealth, kind)
    }
}

/// Wrap `inner` so a stream spawned at `generation` stops emitting once a
/// newer ask supersedes it.
pub(crate) fn gated_events(
    bridge: &Arc<OverlayBarBridge>,
    inner: Arc<dyn RuntimeEvents>,
    generation: u64,
) -> Arc<dyn RuntimeEvents> {
    Arc::new(GenGatedEvents {
        inner,
        my_gen: generation,
        bridge: bridge.clone(),
        in_flight: AtomicBool::new(false),
    })
}

/// Per-tile streaming sink for push-to-talk asks. F9 shares the single
/// `current_streaming` slot and SUPERSEDES the prior stream (latest-wins, which
/// is correct for a re-ask). PTT is different: each push is a distinct question
/// whose answer must survive — two rapid PTTs must NOT clobber each other. So a
/// PTT streams its answer straight into ONE specific tile (no shared slot, no
/// abort), reusing the bridge's conversation map (for follow-ups) and in-flight
/// pulse counter. Mirrors `OverlayBarBridge::handle_ai_event` but bound to a
/// fixed tile instead of "whatever is in the slot".
pub(crate) struct PttStreamSink {
    bridge: Arc<OverlayBarBridge>,
    inner: Arc<dyn RuntimeEvents>,
    tile: slint::Weak<TileWindow>,
    convo_id: i32,
    state: std::sync::Mutex<PttSinkState>,
    last_render: std::sync::Mutex<std::time::Instant>,
    in_flight: std::sync::atomic::AtomicBool,
    owner: Option<Arc<TileStreamOwner>>,
    terminal: AtomicBool,
}

pub(crate) type TileAnswerCallback = Box<dyn FnOnce(i32) + Send>;

pub(crate) struct TileStreamOwner {
    pub(crate) runtime: SharedSlintRuntime,
    pub(crate) session_gen: u64,
    pub(crate) tile_id: i32,
    pub(crate) append: bool,
    pub(crate) question: String,
    pub(crate) preserve_rendered: Option<String>,
    pub(crate) on_answer: std::sync::Mutex<Option<TileAnswerCallback>>,
}

impl TileStreamOwner {
    pub(crate) fn is_current(&self) -> bool {
        lock(&self.runtime).session_gen == self.session_gen
    }

    pub(crate) fn on_tile(
        owner: Option<Arc<Self>>,
        weak: slint::Weak<TileWindow>,
        convo_id: i32,
        terminal: bool,
        update: impl FnOnce(&TileWindow, Option<Arc<Self>>) + Send + 'static,
    ) {
        let _ = slint::invoke_from_event_loop(move || {
            let Some(tile) = weak.upgrade() else { return };
            if tile.get_convo_id() != convo_id || !super::tile_request_open(tile.get_tile_id()) {
                return;
            }
            if let Some(owner) = &owner {
                if tile.get_tile_id() != owner.tile_id {
                    return;
                }
                if !owner.is_current() {
                    if terminal {
                        if let Some(previous) = &owner.preserve_rendered {
                            super::tile_followup::render_followup_body(
                                &tile,
                                to_md_blocks(previous),
                            );
                        }
                        tile.set_followup_busy(false);
                    }
                    return;
                }
            }
            update(&tile, owner);
        });
    }
}

pub(crate) fn semantic_answer_callback(
    runtime: &SharedSlintRuntime,
    session_gen: u64,
    question_id: u64,
    callback: Option<TileAnswerCallback>,
) -> TileAnswerCallback {
    let runtime = runtime.clone();
    Box::new(move |tile_number| {
        {
            let state = lock(&runtime);
            if state.session_gen != session_gen {
                return;
            }
            if let Some(semantic) = &state.semantic_session {
                semantic.mark_answered(question_id, tile_number);
            }
        }
        if let Some(callback) = callback {
            callback(tile_number);
        }
    })
}

fn render_tile_stream(tile: &TileWindow, body: Vec<super::MarkdownBlock>, append: bool) {
    if append {
        super::tile_followup::render_followup_body(tile, body);
    } else {
        tile.set_blocks(ModelRc::new(VecModel::from(body)));
    }
}

struct PttSinkState {
    accumulated: String,
    prefix: String,
    request_messages: Vec<ai::ChatMessage>,
}

impl PttStreamSink {
    pub(crate) fn new(
        bridge: Arc<OverlayBarBridge>,
        inner: Arc<dyn RuntimeEvents>,
        tile: slint::Weak<TileWindow>,
        convo_id: i32,
        prefix: String,
        request_messages: Vec<ai::ChatMessage>,
    ) -> Self {
        // Seed last_render in the past so the first delta paints immediately.
        let seeded = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        Self {
            bridge,
            inner,
            tile,
            convo_id,
            state: std::sync::Mutex::new(PttSinkState {
                accumulated: String::new(),
                prefix,
                request_messages,
            }),
            last_render: std::sync::Mutex::new(seeded),
            in_flight: std::sync::atomic::AtomicBool::new(false),
            owner: None,
            terminal: AtomicBool::new(false),
        }
    }

    pub(crate) fn owned(mut self, owner: Arc<TileStreamOwner>) -> Self {
        self.owner = Some(owner);
        self
    }

    fn finish_in_flight(&self) {
        if self.in_flight.swap(false, Ordering::SeqCst) {
            self.bridge.dec_ai_in_flight();
        }
    }
}

impl Drop for PttStreamSink {
    fn drop(&mut self) {
        self.finish_in_flight();
        if self.owner.is_some() && !self.terminal.load(Ordering::Relaxed) {
            self.emit(
                "ai:event",
                serde_json::json!({
                    "type": "error", "message": "Answer stream closed"
                }),
            );
        }
    }
}

impl RuntimeEvents for PttStreamSink {
    fn tile_request_open(&self, label: &str) -> bool {
        self.inner.tile_request_open(label)
    }

    fn emit(&self, channel: &str, payload: serde_json::Value) {
        if channel != "ai:event" {
            self.inner.emit(channel, payload);
            return;
        }
        let Ok(evt) = serde_json::from_value::<ai::AiEvent>(payload) else {
            return;
        };
        match evt {
            ai::AiEvent::Start { .. } => {
                if !self.in_flight.swap(true, Ordering::SeqCst) {
                    self.bridge.inc_ai_in_flight();
                }
            }
            ai::AiEvent::Tool { name, detail } => {
                let ru = self.bridge.cfg.read().ui_is_ru();
                let body = {
                    let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    tool_status_body(&st.prefix, &st.accumulated, &name, &detail, ru)
                };
                TileStreamOwner::on_tile(
                    self.owner.clone(),
                    self.tile.clone(),
                    self.convo_id,
                    false,
                    move |t, owner| {
                        t.set_source_label(SharedString::from(crate::tile_text::tool_label(ru)));
                        render_tile_stream(
                            t,
                            to_md_blocks_streaming(&body),
                            owner.is_some_and(|owner| owner.append),
                        );
                    },
                );
            }
            ai::AiEvent::Delta { text } => {
                // Accumulate the (cheap) push FIRST, then throttle, then clone the
                // O(n) body ONLY when we're actually going to render (audit P2).
                // The 50ms throttle drops ~80% of token deltas; building the full
                // answer string before the check wasted an O(n) copy on each.
                {
                    let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    st.accumulated.push_str(&text);
                }
                {
                    let now = std::time::Instant::now();
                    let mut last = self.last_render.lock().unwrap_or_else(|p| p.into_inner());
                    if now.duration_since(*last) < std::time::Duration::from_millis(50) {
                        return;
                    }
                    *last = now;
                }
                let body = {
                    let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    let answer = if ai::uses_fast_answer_format(&st.request_messages) {
                        overlay_backend::runtime::hide_terms_line_while_streaming(&st.accumulated)
                    } else {
                        st.accumulated.clone()
                    };
                    format!("{}{answer}", st.prefix)
                };
                TileStreamOwner::on_tile(
                    self.owner.clone(),
                    self.tile.clone(),
                    self.convo_id,
                    false,
                    move |t, owner| {
                        render_tile_stream(
                            t,
                            to_md_blocks_streaming(&body),
                            owner.is_some_and(|owner| owner.append),
                        );
                    },
                );
            }
            ai::AiEvent::Done { reason } => {
                self.terminal.store(true, Ordering::Relaxed);
                self.finish_in_flight();
                let (answer, prefix, messages) = {
                    let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    (
                        st.accumulated.clone(),
                        st.prefix.clone(),
                        st.request_messages.clone(),
                    )
                };
                let (shown, terms) = if ai::uses_fast_answer_format(&messages) {
                    overlay_backend::runtime::split_terms_line(&answer)
                } else {
                    (answer.clone(), Vec::new())
                };
                let question = self
                    .owner
                    .as_ref()
                    .map(|owner| owner.question.clone())
                    .unwrap_or_else(|| {
                        messages
                            .iter()
                            .rev()
                            .find(|message| message.role == "user")
                            .map(|message| super::message_text(&message.content))
                            .unwrap_or_default()
                    });
                let rendered = format!("{prefix}{shown}");
                let answer_empty = answer.trim().is_empty();
                // A zero-token Done (some vision servers do this on an
                // unsupported image, or a content filter) would replace the
                // placeholder with an empty body — show a note, not a blank tile.
                let ru = self.bridge.cfg.read().ui_is_ru();
                let final_body = if answer_empty {
                    format!("{prefix}{}", crate::tile_text::empty_answer_note(ru))
                } else {
                    rendered
                };
                let bridge = self.bridge.clone();
                let convo_id = self.convo_id;
                let cfg = self.bridge.cfg.clone();
                let rt_handle = tokio::runtime::Handle::try_current().ok();
                TileStreamOwner::on_tile(
                    self.owner.clone(),
                    self.tile.clone(),
                    convo_id,
                    true,
                    move |t, owner| {
                        if convo_id >= 0 && !answer_empty {
                            let mut messages = messages;
                            messages.push(ai::ChatMessage {
                                role: "assistant".into(),
                                content: ai::MessageContent::Text(answer),
                            });
                            bridge.store_conversation(
                                convo_id,
                                ConvoState::new(messages, final_body.clone()),
                            );
                        }
                        render_tile_stream(
                            t,
                            to_md_blocks(&final_body),
                            owner.as_ref().is_some_and(|owner| owner.append),
                        );
                        if let Some(rt_handle) = rt_handle {
                            super::tile_terms::wire_terms(t, &terms, question, &cfg, &rt_handle);
                        }
                        t.set_source_label(SharedString::from(crate::tile_text::done_label(
                            &reason, ru,
                        )));
                        t.set_followup_busy(false);
                        if let Some(owner) = owner {
                            sync_live_tile_registry(&owner.runtime, &bridge);
                            if !answer_empty {
                                let callback = owner
                                    .on_answer
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .take();
                                if let Some(callback) = callback {
                                    callback(t.get_sequence());
                                }
                            }
                        }
                    },
                );
            }
            ai::AiEvent::Error {
                message,
                rate_limit,
            } => {
                self.terminal.store(true, Ordering::Relaxed);
                self.finish_in_flight();
                // SECURITY (review C1) — the raw error chain embeds the AI
                // base_url (the LOCAL server's LAN IP:port), which would leak
                // into the screen-shared tile. classify_ai_error maps it to a
                // generic &'static str (no URL/IP). Same sanitiser the non-
                // streaming path uses; this streaming path is reached by 🔄
                // regenerate + push-to-talk asks. A deep-locked managed server
                // gets the specific localized notice.
                let blocked = overlay_backend::deep_lock::is_blocked_error(&message);
                let ru = self.bridge.cfg.read().ui_is_ru();
                let safe = if blocked {
                    overlay_backend::deep_lock::blocked_notice(ru)
                } else {
                    slint_replay::app_state::ai_error_text(classify_ai_error(&message), ru)
                };
                let body = if let Some(rate_limit) = rate_limit {
                    slint_replay::app_state::ai_rate_limit_text(rate_limit, ru)
                } else if blocked {
                    safe.to_string()
                } else {
                    crate::tile_text::error_body(safe, ru)
                };
                let append = self.owner.as_ref().is_some_and(|owner| owner.append);
                let body = if append {
                    let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    format!("{}{body}", state.prefix)
                } else {
                    body
                };
                let bridge = self.bridge.clone();
                TileStreamOwner::on_tile(
                    self.owner.clone(),
                    self.tile.clone(),
                    self.convo_id,
                    true,
                    move |t, owner| {
                        render_tile_stream(t, to_md_blocks(&body), append);
                        if let Some(owner) = owner.as_ref().filter(|owner| {
                            rate_limit.is_some() && owner.append && t.get_followup_text().is_empty()
                        }) {
                            t.set_followup_text(SharedString::from(owner.question.as_str()));
                        }
                        t.set_source_label(SharedString::from(crate::tile_text::error_label(ru)));
                        t.set_plain_notice(!append);
                        t.set_followup_busy(false);
                        if let Some(owner) = owner {
                            sync_live_tile_registry(&owner.runtime, &bridge);
                        }
                    },
                );
            }
        }
    }
    fn spawn_tile_full(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String> {
        self.inner.spawn_tile_full(spec, monitor, stealth, kind)
    }
}

// ===== Phase E3 — OverlayBarBridge =====
//
// Implements SlintUiBridge so the ported overlay-backend fns (called
// via SlintEvents) can update the overlay bar UI + spawn tile windows.
// Tile spawning routes through an mpsc channel because slint::invoke_
// from_event_loop requires Send + 'static closures and TileWindow is
// not Send (Rc inside) — a Timer on the UI thread polls the channel
// and creates real TileWindows.
pub(crate) struct OverlayBarBridge {
    pub(crate) overlay_weak: slint::Weak<OverlayBarWindow>,
    /// Live config — lets the streaming error render localize the deep-lock
    /// notice without plumbing a language flag through every ask path.
    pub(crate) cfg: overlay_backend::config::SharedConfig,
    pub(crate) spawn_tx: tokio_mpsc::UnboundedSender<SpawnTileRequest>,
    pub(crate) tile_seq: AtomicU64,
    pub(crate) spawn_generation: AtomicU64,
    pub(crate) auto_requests: Arc<std::sync::Mutex<std::collections::HashMap<String, i32>>>,
    /// Phase E6 v18 — last time we pushed a transcript:line update
    /// to the bar UI. Throttle to MIN_TRANSCRIPT_PUSH_INTERVAL so
    /// fast STT chunks (one every ~200ms in aggressive Whisper mode)
    /// don't flood invoke_from_event_loop and saturate the UI
    /// thread. Drops the IN-BETWEEN updates — user only ever cares
    /// about the LATEST transcript text anyway.
    pub(crate) last_transcript_push: std::sync::Mutex<std::time::Instant>,
    /// Phase E3 slice 2 — weak handle to the in-flight streaming
    /// tile plus per-tile accumulator. F9 ask handler synchronously
    /// creates a placeholder TileWindow, registers its weak here,
    /// then spawns `ask_stream_loop` which streams `ai:event`
    /// payloads back through `forward_event` and these updates land
    /// in THIS tile. Cleared on `AiEvent::Done` or `AiEvent::Error`.
    /// Mutex (not RwLock) because only one streaming tile at a time
    /// (rapid-F9 aborts the prior task).
    pub(crate) current_streaming: std::sync::Mutex<Option<StreamingTile>>,
    /// Phase E6 v11 — count of in-flight AI streams (auto-tiles run
    /// in parallel even though F9 is exclusive). Bar's ai-streaming
    /// flag mirrors `counter > 0`. Incremented on AiEvent::Start,
    /// decremented on AiEvent::Done/Error.
    pub(crate) ai_in_flight: Arc<std::sync::atomic::AtomicI32>,
    /// Phase E6 v45 — per-tile conversations for the in-tile "continue
    /// dialog" feature, keyed by the tile's `convo-id`. Seeded when an
    /// F9/PTT answer completes; read+extended on each follow-up.
    pub(crate) conversations: std::sync::Mutex<std::collections::HashMap<i32, ConvoState>>,
    pub(crate) semantic_tiles: std::sync::Mutex<Option<(u64, Vec<OpenTileSummary>)>>,
    /// E9 — monotonic stream generation. `install_streaming_tile` bumps it
    /// per new ask; each spawned `ask_stream_loop` runs behind a
    /// `GenGatedEvents` wrapper carrying the generation it was spawned at.
    /// A superseded stream (older generation) has its emits DROPPED, so a
    /// buffered `ai:event` from a torn-down stream can't fold into the new
    /// tile (closes the wrong-tile race that `JoinHandle::abort` alone
    /// leaves open until the next .await).
    pub(crate) stream_gen: Arc<AtomicU64>,
    /// E9 — throttle for the streaming tile re-render. The Delta handler
    /// re-parses the WHOLE answer markdown per token; gating it to ~50ms
    /// bounds that cost independent of token speed. The terminal Done/Error
    /// render is never throttled, so the final answer always shows in full.
    pub(crate) last_tile_render: std::sync::Mutex<std::time::Instant>,
    /// Last time a cap event spawned a visible notice tile.
    pub(crate) last_cap_notice: std::sync::Mutex<std::time::Instant>,
}

/// The streaming body with a line saying which lookup runs; the next delta
/// re-renders `prefix + accumulated` and the line goes away.
fn tool_status_body(prefix: &str, accumulated: &str, name: &str, detail: &str, ru: bool) -> String {
    let line = crate::tile_text::tool_body(name, detail, ru);
    if accumulated.trim().is_empty() {
        format!("{prefix}{line}")
    } else {
        format!("{prefix}{accumulated}\n\n{line}")
    }
}

/// Per-streaming-tile state: weak handle + accumulated answer text.
/// Bridge re-renders the full markdown tree on every Delta — cheap
/// at <500 tokens, can be windowed later if needed.
pub(crate) struct StreamingTile {
    pub(crate) weak: slint::Weak<TileWindow>,
    pub(crate) accumulated: String,
    /// Phase E6 v45 (continue-dialog) — rendered markdown of the prior
    /// conversation turns. Each Delta re-renders `prefix + accumulated`
    /// so a follow-up answer appends BELOW the existing thread instead of
    /// replacing it. Empty for the first answer in a tile.
    pub(crate) prefix: String,
    /// Conversation key (mirrors the tile's `convo-id` property). On
    /// `AiEvent::Done` the finished answer is folded into
    /// `OverlayBarBridge::conversations[convo_id]` so the next follow-up
    /// carries full context. `-1` = this stream is not part of a
    /// continuable dialog (nothing is folded).
    pub(crate) convo_id: i32,
    /// The messages SENT for this turn (system + history + this user
    /// turn). On Done we append the assistant answer → the new history.
    pub(crate) request_messages: Vec<ai::ChatMessage>,
}

/// Phase E6 v45 — per-tile conversation, keyed by `convo-id`. Lets the
/// user keep asking inside one tile with full context. `messages` is the
/// running chat history (system + alternating user/assistant); `rendered`
/// is the markdown of the whole thread shown so far (used as the next
/// follow-up's `prefix`).
pub(crate) struct ConvoState {
    pub(crate) messages: Vec<ai::ChatMessage>,
    pub(crate) rendered: String,
    pub last_updated_ms: u64,
}

impl ConvoState {
    pub(crate) fn new(messages: Vec<ai::ChatMessage>, rendered: String) -> Self {
        Self {
            messages,
            rendered,
            last_updated_ms: 0,
        }
    }
}

thread_local! {
    static SEMANTIC_TILE_WINDOWS: std::cell::RefCell<std::rc::Weak<std::cell::RefCell<Vec<TileWindow>>>> =
        const { std::cell::RefCell::new(std::rc::Weak::new()) };
}

pub(crate) fn register_semantic_tile_windows(tiles: &TileWindows) {
    SEMANTIC_TILE_WINDOWS.with(|entry| entry.replace(std::rc::Rc::downgrade(tiles)));
}

pub(crate) fn sync_live_tile_registry(runtime: &SharedSlintRuntime, bridge: &OverlayBarBridge) {
    SEMANTIC_TILE_WINDOWS.with(|entry| {
        let Some(tiles) = entry.borrow().upgrade() else {
            return;
        };
        let Ok(tiles) = tiles.try_borrow() else {
            return;
        };
        sync_open_tiles_to_semantic(runtime, &tiles, bridge);
    });
}

pub(crate) fn collect_open_tile_summaries(
    tiles: &[TileWindow],
    bridge: &OverlayBarBridge,
) -> Vec<OpenTileSummary> {
    let conversations = bridge
        .conversations
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    tiles
        .iter()
        .filter_map(|tile| {
            let tile_id = u64::try_from(tile.get_tile_id()).ok()?;
            let convo_id = tile.get_convo_id();
            if convo_id < 0 || !super::tile_request_open(tile.get_tile_id()) {
                return None;
            }
            let convo = conversations.get(&convo_id);
            let busy = tile.get_followup_busy() || tile.get_voice_recording();
            if convo.is_none() && !busy {
                return None;
            }
            let title = tile.get_tile_title().to_string();
            let question = compact_excerpt(
                convo
                    .and_then(|state| last_turn(state, "user"))
                    .and_then(question_from_prompt)
                    .unwrap_or(&title),
                100,
            );
            let reply = compact_excerpt(
                convo
                    .and_then(|state| last_turn(state, "assistant"))
                    .unwrap_or_default(),
                239 - question.chars().count(),
            );
            let excerpt = if reply.is_empty() {
                question
            } else {
                format!("{question}\n{reply}")
            };
            Some(OpenTileSummary {
                tile_id,
                convo_id,
                tile_number: tile.get_sequence(),
                title,
                excerpt,
                last_updated_ms: convo.map_or(0, |state| state.last_updated_ms),
                busy,
            })
        })
        .collect()
}

fn last_turn<'a>(state: &'a ConvoState, role: &str) -> Option<&'a str> {
    let message = state
        .messages
        .iter()
        .rev()
        .find(|message| message.role == role)?;
    match &message.content {
        ai::MessageContent::Text(text) => Some(text),
        ai::MessageContent::Parts(parts) => parts.iter().find_map(|part| match part {
            ai::ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        }),
    }
}

fn question_from_prompt(prompt: &str) -> Option<&str> {
    let question = if let Some((_, question)) = prompt.rsplit_once("\nПомоги ответить: ")
    {
        question.lines().next()
    } else if let Some(question) = prompt.strip_prefix("Помоги ответить: ") {
        question.lines().next()
    } else if prompt.starts_with("Транскрипт последних реплик") {
        prompt
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("[СОБЕСЕДНИК] "))
    } else {
        prompt.lines().next()
    };
    question.map(str::trim).filter(|text| !text.is_empty())
}

fn compact_excerpt(text: &str, limit: usize) -> String {
    text.split_whitespace()
        .flat_map(|word| word.chars().chain([' ']))
        .take(limit)
        .collect::<String>()
        .trim_end()
        .to_string()
}

pub(crate) fn sync_open_tiles_to_semantic(
    runtime: &SharedSlintRuntime,
    tiles: &[TileWindow],
    bridge: &OverlayBarBridge,
) {
    let generation = {
        let state = lock(runtime);
        state.semantic_session.as_ref().map(|_| state.session_gen)
    };
    let Some(generation) = generation else {
        bridge
            .semantic_tiles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        return;
    };
    let snapshots = collect_open_tile_summaries(tiles, bridge);
    let mut previous = bridge
        .semantic_tiles
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if previous.as_ref().is_some_and(|(gen, old)| {
        *gen == generation
            && old.len() == snapshots.len()
            && old.iter().zip(&snapshots).all(|(old, new)| {
                old.tile_id == new.tile_id
                    && old.convo_id == new.convo_id
                    && old.tile_number == new.tile_number
                    && old.title == new.title
                    && old.excerpt == new.excerpt
                    && old.last_updated_ms == new.last_updated_ms
                    && old.busy == new.busy
            })
    }) {
        return;
    }
    let state = lock(runtime);
    if state.session_gen == generation {
        if let Some(semantic) = &state.semantic_session {
            semantic.set_open_tiles(snapshots.clone());
            *previous = Some((generation, snapshots));
        }
    }
}

/// What a spawn request does with its label.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SpawnAction {
    /// Create a tile.
    New,
    /// Put the complete answer into the streaming auto tile and wire its
    /// dialog the way a finished auto tile is wired.
    Fill,
    /// Close the streaming auto tile: its answer failed or was empty.
    Drop,
}

thread_local! {
    /// Streaming auto tiles by bridge label, until their Fill or Drop.
    /// UI thread only.
    pub(crate) static AUTO_STREAM_TILES: std::cell::RefCell<
        std::collections::HashMap<String, slint::Weak<TileWindow>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    /// Answer text that arrived before its tile was created (latest wins).
    pub(crate) static AUTO_STREAM_EARLY: std::cell::RefCell<
        std::collections::HashMap<String, String>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Most early answers kept for tiles not created yet.
const AUTO_STREAM_EARLY_MAX: usize = 8;

/// Tile-spawn request sent from the bridge (any thread) to the UI
/// poll-Timer running on the Slint main thread. Carries everything
/// needed to construct a TileWindow + render the markdown body.
pub(crate) struct SpawnTileRequest {
    pub(crate) label: String,
    pub(crate) tile_id: i32,
    pub(crate) generation: u64,
    /// New tile, or the end of a streaming auto tile with this label.
    pub(crate) action: SpawnAction,
    pub(crate) spec: TileSpec,
    /// Reserved for Phase E3 follow-up — pass through to a tile-
    /// placement helper that honors MonitorHint::Named (cfg.tile_
    /// monitor_name pin). Today apply_tile_hwnd_with_monitor reads
    /// config directly, so the hint is dropped on this Slint
    /// trajectory. TauriEvents adapter uses it for the React side.
    #[allow(dead_code, reason = "reserved for monitor-name routing")]
    monitor: MonitorHint,
    pub(crate) stealth: bool,
    pub(crate) kind: TileKind,
}

impl OverlayBarBridge {
    /// UI close, bulk close and cap eviction all retire the same request owner.
    pub(crate) fn cancel_tile_request(&self, tile: &TileWindow) {
        let id = tile.get_tile_id();
        super::abort_tile_stream(id);
        self.auto_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, owner| *owner != id);
        AUTO_STREAM_TILES.with(|m| {
            m.borrow_mut()
                .retain(|_, weak| weak.upgrade().is_some_and(|t| t.get_tile_id() != id))
        });
        let mut slot = self
            .current_streaming
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if slot
            .as_ref()
            .and_then(|s| s.weak.upgrade())
            .is_some_and(|t| t.get_tile_id() == id)
        {
            self.stream_gen.fetch_add(1, Ordering::SeqCst);
            slot.take();
        }
    }

    pub(crate) fn cancel_pending_tiles(&self) {
        let mut requests = self.auto_requests.lock().unwrap_or_else(|p| p.into_inner());
        self.spawn_generation.fetch_add(1, Ordering::SeqCst);
        requests.clear();
    }

    /// FIX #8 — store a tile's conversation, keeping the map bounded. When at
    /// the cap, evict the oldest half by `convo_id` (monotonic → lowest = oldest)
    /// BEFORE inserting, mirroring `qa_cache`'s half-eviction. The eviction is a
    /// backstop only — the primary prune is `drop_conversation` on tile close /
    /// MAX_LIVE_TILES eviction, so an open tile (which has one of the highest
    /// ids) is never the one dropped here.
    pub(crate) fn store_conversation(&self, convo_id: i32, mut state: ConvoState) {
        state.last_updated_ms =
            u64::try_from(overlay_backend::journal::now_unix_ms()).unwrap_or(u64::MAX);
        let mut convos = match self.conversations.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if convos.len() >= CONVERSATIONS_MAX_ENTRIES && !convos.contains_key(&convo_id) {
            let keys: Vec<i32> = convos.keys().copied().collect();
            for id in conversations_evict_keys(&keys, CONVERSATIONS_MAX_ENTRIES) {
                convos.remove(&id);
            }
        }
        convos.insert(convo_id, state);
    }

    /// FIX #8 — drop a tile's conversation when the tile is closed or evicted.
    /// No-op for a non-conversational tile (`convo_id < 0`, the tile.slint
    /// default) or one that never had an answer folded in. Keeps the map from
    /// growing one entry per completed answer for the life of the session.
    pub(crate) fn drop_conversation(&self, convo_id: i32) {
        if convo_id < 0 {
            return;
        }
        let mut convos = match self.conversations.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        convos.remove(&convo_id);
    }

    /// Route a cap event into the existing error-tile queue, with spam control.
    fn handle_cost_cap_hit(&self, payload: serde_json::Value) {
        let Some((spec, kind)) = cost_cap_notice_spec(&payload) else {
            return;
        };
        {
            let now = std::time::Instant::now();
            let mut last = match self.last_cap_notice.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if now.duration_since(*last) < CAP_NOTICE_DEBOUNCE {
                return;
            }
            *last = now;
        }
        eprintln!("[overlay-bridge] cost:cap-hit: {payload}");
        let _ = self.schedule_spawn_tile(spec, MonitorHint::Auto, false, kind);
    }

    /// Handle `ai:event` separately because it needs to look up the
    /// `current_streaming` slot (per-call mutable state) before
    /// scheduling the UI mutation. Mutex is released BEFORE the
    /// invoke_from_event_loop call so the UI thread isn't blocked
    /// on the lock if the same code path re-enters.
    /// Draw the answer so far into a streaming auto tile.
    fn handle_auto_tile_stream(&self, payload: serde_json::Value) {
        let label = payload
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let text = payload
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if !SlintUiBridge::tile_request_open(self, &label) {
            return;
        }
        let text = if let Some(name) = payload.get("tool").and_then(|v| v.as_str()) {
            let detail = payload
                .get("detail")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            tool_status_body("", &text, name, detail, self.cfg.read().ui_is_ru())
        } else {
            text
        };
        let requests = self.auto_requests.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if !requests
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(&label)
            {
                return;
            }
            let tile = AUTO_STREAM_TILES.with(|m| m.borrow().get(&label).map(slint::Weak::upgrade));
            match tile {
                Some(Some(t)) => {
                    let shown = overlay_backend::runtime::hide_terms_line_while_streaming(&text);
                    t.set_blocks(ModelRc::new(VecModel::from(to_md_blocks_streaming(&shown))));
                }
                // Closed by the user: nothing to draw.
                Some(None) => {}
                // Not created yet: the spawn timer draws it on creation.
                None => AUTO_STREAM_EARLY.with(|m| {
                    let mut m = m.borrow_mut();
                    if m.len() >= AUTO_STREAM_EARLY_MAX && !m.contains_key(&label) {
                        m.clear();
                    }
                    m.insert(label, text);
                }),
            }
        });
    }

    /// Queue the end of a streaming auto tile behind its creation: both go
    /// through the spawn channel, so a Fill or Drop never overtakes its tile.
    fn handle_auto_tile_end(&self, channel: &str, payload: serde_json::Value) {
        let text = |key: &str| {
            payload
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let action = if channel == slint_replay::slint_session::AUTO_TILE_FILL_CHANNEL {
            SpawnAction::Fill
        } else {
            SpawnAction::Drop
        };
        let highlights = payload
            .get("highlights")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let label = text("label");
        let (tile_id, generation) = {
            let requests = self.auto_requests.lock().unwrap_or_else(|p| p.into_inner());
            let Some(tile_id) = requests.get(&label).copied() else {
                return;
            };
            (tile_id, self.spawn_generation.load(Ordering::SeqCst))
        };
        let req = SpawnTileRequest {
            label,
            tile_id,
            generation,
            action,
            spec: TileSpec {
                question: text("question"),
                answer: text("answer"),
                source: "auto_tile".into(),
                is_translation: false,
                highlights,
                summary_session: None,
            },
            monitor: MonitorHint::Auto,
            stealth: payload
                .get("stealth")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            kind: TileKind::Auto,
        };
        if let Err(e) = self.spawn_tx.send(req) {
            eprintln!("[overlay-bridge] auto tile {channel} not queued: {e}");
        }
    }

    fn handle_ai_event(&self, payload: serde_json::Value) {
        let Ok(evt) = serde_json::from_value::<ai::AiEvent>(payload) else {
            return;
        };
        match evt {
            ai::AiEvent::Delta { text } => {
                // Accumulate the (cheap) push FIRST, throttle, then build the O(n)
                // `prefix+accumulated` body ONLY when we actually render (audit P2).
                // ~80% of token deltas are dropped by the 50ms throttle; the old
                // order paid a full format!() copy on every dropped delta.
                {
                    let mut slot = match self.current_streaming.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let Some(stream) = slot.as_mut() else {
                        return; // No active stream; drop the delta.
                    };
                    stream.accumulated.push_str(&text);
                }
                // Throttle the full-answer re-parse to ~50ms. The text is
                // already accumulated above; a skipped delta just defers its
                // repaint, and the terminal Done render shows the full answer.
                {
                    let now = std::time::Instant::now();
                    let mut last = match self.last_tile_render.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    if now.duration_since(*last) < std::time::Duration::from_millis(50) {
                        return;
                    }
                    *last = now;
                }
                // Past the throttle — snapshot the tile handle AND body together
                // under ONE lock so a concurrent stream swapping the slot can't
                // pair stream-A's tile with stream-B's body (review NIT). `prefix`
                // is empty for the first answer, non-empty after a follow-up. The
                // stream may have just finished (Done took the slot) between locks
                // → skip; Done renders the final.
                let (weak, body) = {
                    let slot = match self.current_streaming.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let Some(stream) = slot.as_ref() else {
                        return;
                    };
                    (
                        stream.weak.clone(),
                        format!(
                            "{}{}",
                            stream.prefix,
                            if ai::uses_fast_answer_format(&stream.request_messages) {
                                overlay_backend::runtime::hide_terms_line_while_streaming(
                                    &stream.accumulated,
                                )
                            } else {
                                stream.accumulated.clone()
                            }
                        ),
                    )
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(tile) = weak.upgrade() else {
                        return;
                    };
                    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks_streaming(&body))));
                });
            }
            ai::AiEvent::Done { reason } => {
                // Take the finished stream out of the slot, then fold its
                // answer into the tile's conversation so the next follow-up
                // carries full context.
                let finished = {
                    let mut slot = match self.current_streaming.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    slot.take()
                };
                if let Some(stream) = finished {
                    // An EMPTY answer means the model emitted a tool call (e.g. a
                    // web-search tool the cloud bridge offers) instead of text —
                    // which this text-stream client can't execute, so the tile
                    // would otherwise render blank ("найди в интернете…" → nothing).
                    // Show a generic note (no endpoint/tool internals) and do NOT
                    // fold an empty assistant turn into the conversation.
                    let ru = self.cfg.read().ui_is_ru();
                    let answer_empty = stream.accumulated.trim().is_empty();
                    let (shown, terms) = if ai::uses_fast_answer_format(&stream.request_messages) {
                        overlay_backend::runtime::split_terms_line(&stream.accumulated)
                    } else {
                        (stream.accumulated.clone(), Vec::new())
                    };
                    let question = stream
                        .request_messages
                        .iter()
                        .rev()
                        .find(|message| message.role == "user")
                        .map(|message| super::message_text(&message.content))
                        .unwrap_or_default();
                    // Final body — used for the conversation snapshot AND the
                    // terminal render below (which is never throttled).
                    let final_body = if answer_empty {
                        let note = if ru {
                            "_(Модель не вернула текст — вероятно, запросила \
                            инструмент вроде веб-поиска, который в этом режиме не \
                            поддерживается. Переформулируйте вопрос без «найди/загугли».)_"
                        } else {
                            "_(The model returned no text. It probably asked for a tool \
                            such as web search, which this mode does not support. \
                            Rephrase the question without asking it to search.)_"
                        };
                        if stream.prefix.is_empty() {
                            note.to_string()
                        } else {
                            format!("{}\n\n{note}", stream.prefix)
                        }
                    } else {
                        format!("{}{shown}", stream.prefix)
                    };
                    if stream.convo_id >= 0 && !answer_empty {
                        let mut messages = stream.request_messages;
                        messages.push(ai::ChatMessage {
                            role: "assistant".into(),
                            content: ai::MessageContent::Text(stream.accumulated.clone()),
                        });
                        // FIX #8 — bounded insert (caps + half-evicts the map).
                        self.store_conversation(
                            stream.convo_id,
                            ConvoState::new(messages, final_body.clone()),
                        );
                    }
                    let weak = stream.weak;
                    let cfg = self.cfg.clone();
                    let rt_handle = tokio::runtime::Handle::try_current().ok();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(tile) = weak.upgrade() {
                            // Terminal render — NOT throttled, so the complete
                            // answer always shows even if the throttle skipped
                            // the last Delta repaint.
                            tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(
                                &final_body,
                            ))));
                            if let Some(rt_handle) = rt_handle {
                                super::tile_terms::wire_terms(
                                    &tile, &terms, question, &cfg, &rt_handle,
                                );
                            }
                            tile.set_source_label(SharedString::from(
                                crate::tile_text::done_label(&reason, ru),
                            ));
                            tile.set_followup_busy(false);
                        }
                    });
                }
            }
            ai::AiEvent::Error {
                message,
                rate_limit,
            } => {
                let captured = {
                    let mut slot = match self.current_streaming.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    slot.take()
                };
                if let Some(stream) = captured {
                    let weak = stream.weak;
                    // SECURITY (review C1) — sanitise: the raw error chain embeds
                    // the LOCAL AI server's LAN IP:port, which would leak into the
                    // screen-shared tile. This streaming path is reached by F9 +
                    // voice follow-up (🎤). classify_ai_error → generic message;
                    // a deep-locked managed server gets the localized notice.
                    let blocked = overlay_backend::deep_lock::is_blocked_error(&message);
                    let ru = self.cfg.read().ui_is_ru();
                    let safe = if blocked {
                        overlay_backend::deep_lock::blocked_notice(ru)
                    } else {
                        slint_replay::app_state::ai_error_text(classify_ai_error(&message), ru)
                    };
                    // Keep any prior thread; append the error below it so a
                    // follow-up failure doesn't wipe the conversation.
                    let err_line = if let Some(rate_limit) = rate_limit {
                        slint_replay::app_state::ai_rate_limit_text(rate_limit, ru)
                    } else if blocked {
                        safe.to_string()
                    } else {
                        crate::tile_text::error_body(safe, ru)
                    };
                    // Only the error itself: no earlier answer worth a memory star.
                    let only_error = stream.prefix.is_empty();
                    let body = if only_error {
                        err_line
                    } else {
                        format!("{}\n\n{err_line}", stream.prefix)
                    };
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(tile) = weak.upgrade() {
                            tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&body))));
                            tile.set_source_label(SharedString::from(
                                crate::tile_text::error_label(ru),
                            ));
                            tile.set_plain_notice(only_error);
                            tile.set_followup_busy(false);
                        }
                    });
                }
            }
            ai::AiEvent::Tool { name, detail } => {
                let ru = self.cfg.read().ui_is_ru();
                let (weak, body) = {
                    let slot = match self.current_streaming.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let Some(stream) = slot.as_ref() else {
                        return;
                    };
                    (
                        stream.weak.clone(),
                        tool_status_body(&stream.prefix, &stream.accumulated, &name, &detail, ru),
                    )
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(tile) = weak.upgrade() {
                        tile.set_source_label(SharedString::from(crate::tile_text::tool_label(ru)));
                        tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks_streaming(
                            &body,
                        ))));
                    }
                });
            }
            // The per-request sink owns its pulse, including cancellation/drop.
            ai::AiEvent::Start { .. } => {}
        }
    }

    /// Increment in-flight AI stream count and push the new state to
    /// the bar's ai-streaming flag (true if > 0).
    fn inc_ai_in_flight(&self) {
        self.ai_in_flight.fetch_add(1, Ordering::SeqCst);
        self.refresh_ai_pulse();
    }

    /// Decrement in-flight AI stream count. Clears the pulse when it
    /// reaches 0. Saturates at 0 in case Done fires without a paired
    /// Start (shouldn't happen but defensive).
    fn dec_ai_in_flight(&self) {
        let _ = self
            .ai_in_flight
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                Some(count.saturating_sub(1).max(0))
            });
        self.refresh_ai_pulse();
    }

    fn refresh_ai_pulse(&self) {
        let weak = self.overlay_weak.clone();
        let count = self.ai_in_flight.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(o) = weak.upgrade() {
                o.set_ai_streaming(count.load(Ordering::SeqCst) > 0);
            }
        });
    }
}

impl SlintUiBridge for OverlayBarBridge {
    fn tile_request_open(&self, label: &str) -> bool {
        self.auto_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(label)
    }

    fn forward_event(&self, channel: String, payload: serde_json::Value) {
        // ai:event has its own path because it needs mutable access
        // to current_streaming before scheduling the UI update.
        if channel == "ai:event" {
            self.handle_ai_event(payload);
            return;
        }
        // Phase E6 v18 — transcript:line throttle. STT in aggressive
        // Whisper mode produces ~5 events/sec; each schedules an
        // invoke_from_event_loop which the UI thread has to drain.
        // After 30s of streaming the queue is hundreds deep and the
        // bar (+ chip click handlers) becomes unresponsive. Drop
        // events that arrive within 200ms of the previous push —
        // user only ever sees the LATEST line anyway.
        if channel == "transcript:line" {
            const MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);
            let now = std::time::Instant::now();
            let mut last = match self.last_transcript_push.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if now.duration_since(*last) < MIN_INTERVAL {
                return;
            }
            *last = now;
        }
        if channel == slint_replay::slint_session::AUTO_TILE_STREAM_CHANNEL {
            self.handle_auto_tile_stream(payload);
            return;
        }
        if channel == slint_replay::slint_session::AUTO_TILE_FILL_CHANNEL
            || channel == slint_replay::slint_session::AUTO_TILE_DROP_CHANNEL
        {
            self.handle_auto_tile_end(&channel, payload);
            return;
        }
        // Route all cap emitters through one visible, debounced notice.
        if channel == "cost:cap-hit" {
            self.handle_cost_cap_hit(payload);
            return;
        }
        if channel == "session:stopped" {
            // Each canceled request releases only its own pulse on Drop.
            self.stream_gen.fetch_add(1, Ordering::SeqCst);
            // M2 — finalize a tile that was still streaming when the session
            // stopped. stop_session aborts the ai_task, so NO Done/Error ever
            // arrives to take the slot or re-enable the tile: the tile would
            // freeze forever on its partial answer with a disabled follow-up,
            // until some LATER F9 happened to supersede the slot. Take the slot
            // here and mark the tile interrupted, preserving whatever streamed
            // so far. We deliberately do NOT fold the partial answer into the
            // conversation — a later follow-up should build on the last COMPLETE
            // turn, not a truncated one (and a never-completed first answer keeps
            // no convo entry, so its follow-up bails cleanly).
            let interrupted = {
                let mut slot = match self.current_streaming.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                slot.take()
            };
            if let Some(stream) = interrupted {
                let body = format!("{}{}", stream.prefix, stream.accumulated);
                let weak = stream.weak;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(tile) = weak.upgrade() {
                        if !body.is_empty() {
                            tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&body))));
                        }
                        tile.set_source_label(SharedString::from(
                            "ai · прервано (сессия остановлена)",
                        ));
                        tile.set_followup_busy(false);
                    }
                });
            }
        }
        let weak = self.overlay_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(o) = weak.upgrade() else {
                return;
            };
            match channel.as_str() {
                "session:started" => {
                    o.set_timer_active(true);
                    o.set_status_text(SharedString::from("recording"));
                    o.set_status_tone(crate::ui::StatusTone::Ok);
                }
                "session:stopped" => {
                    o.set_timer_active(false);
                    o.set_status_text(SharedString::from("idle"));
                    o.set_status_tone(crate::ui::StatusTone::Neutral);
                }
                "health:update" => {
                    // Crude: collapse 3-subsystem state to single
                    // status color until the bar gets dedicated dots.
                    let st = |k: &str| -> Option<&str> {
                        payload.get(k).and_then(serde_json::Value::as_str)
                    };
                    let ai_down = matches!(st("ai"), Some("down"));
                    let any_down = matches!(st("audio"), Some("down"))
                        || matches!(st("stt"), Some("down"))
                        || ai_down;
                    let any_degraded = matches!(st("audio"), Some("degraded"))
                        || matches!(st("stt"), Some("degraded"))
                        || matches!(st("ai"), Some("degraded"));
                    // v0.8.2 (C1 fix, cont.) — gate the down/degraded COLOR on an
                    // active session too (mirrors the TEXT guard below). Else a
                    // stale post-stop {ai:down} tick (queued before the emitter was
                    // aborted) repaints the idle bar red until the next
                    // session:started, leaving "idle" text inside a red pill.
                    if o.get_timer_active() {
                        if any_down {
                            o.set_status_tone(crate::ui::StatusTone::Danger);
                        } else if any_degraded {
                            o.set_status_tone(crate::ui::StatusTone::Warning);
                        } else {
                            // All-clear during a session → restore the green
                            // recording pill. A degraded→ok episode only ever set
                            // the COLOR (never the AI_DOWN_MARK text), so the
                            // text-recovery branch below can't restore it and the
                            // pill would otherwise stay amber until the next
                            // session start/stop.
                            o.set_status_tone(crate::ui::StatusTone::Ok);
                        }
                    }
                    // V0.8.0 (Поток A) — surface AI-down in the bar TEXT, not just
                    // color, so the user knows WHY auto-tiles stopped (the
                    // reported pain). The marker is set/cleared only by this arm,
                    // so we restore the session pill on recovery without
                    // clobbering session:started/stopped's own text.
                    const AI_DOWN_MARK: &str = "AI unavailable";
                    let cur = o.get_status_text();
                    // v0.8.2 (C1 fix) — only SET the mark while a session is
                    // active (timer_active). Without this guard a stale
                    // health:update{ai:down} that the aborted emitter queued just
                    // before stop_session could land AFTER session:stopped set
                    // "idle"; with the emitter now dead nothing would ever clear
                    // it, stranding the bar on "AI недоступен" over an idle
                    // session — exactly when the user stops to go fix the bridge.
                    // The clear branch stays unguarded so it can still tidy up.
                    if ai_down && o.get_timer_active() {
                        if cur != AI_DOWN_MARK {
                            o.set_status_text(SharedString::from(AI_DOWN_MARK));
                        }
                    } else if cur == AI_DOWN_MARK {
                        // Recovered — restore the session pill we overwrote.
                        if o.get_timer_active() {
                            o.set_status_text(SharedString::from("recording"));
                            o.set_status_tone(crate::ui::StatusTone::Ok);
                        } else {
                            o.set_status_text(SharedString::from("idle"));
                            o.set_status_tone(crate::ui::StatusTone::Neutral);
                        }
                    }
                    // ok / idle leaves the prior color alone
                    // (set by session:started / session:stopped).
                }
                "meeting:ending" => {
                    // UI-audit 2026-06-13: dropped the 🏁 flag emoji — the rest
                    // of the chrome is SVG/ASCII. The bar translates this state
                    // word at display (`localized-status` in overlay_bar.slint).
                    o.set_status_text(SharedString::from("wrapping up"));
                }
                "transcript:line" => {
                    // Phase E6 v11 — surface latest STT on bar.
                    // (Throttle handled UPSTREAM in forward_event
                    // before invoke_from_event_loop is scheduled —
                    // see the early return in forward_event.)
                    let text = payload
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let source = payload
                        .get("source")
                        .and_then(|v| v.as_str())
                        .map(|s| match s {
                            "Mic" => "mic",
                            "System" => "sys",
                            _ => "",
                        })
                        .unwrap_or("");
                    let truncated: String = text.chars().take(120).collect();
                    o.set_last_transcript_line(SharedString::from(truncated));
                    o.set_last_transcript_source(SharedString::from(source));
                }
                // These remaining channels have no toast UI yet.
                "tile:error" | "tile:rate-limited" | "speech:coach" => {
                    eprintln!("[overlay-bridge] {channel}: {payload}");
                }
                other => {
                    eprintln!("[overlay-bridge] unknown channel '{other}'");
                }
            }
        });
    }

    fn schedule_spawn_tile(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String> {
        let n = self.tile_seq.fetch_add(1, Ordering::Relaxed);
        let label = format!("slint-tile-{n}");
        let tile_id = super::next_tile_id();
        let generation = {
            let mut requests = self.auto_requests.lock().unwrap_or_else(|p| p.into_inner());
            let generation = self.spawn_generation.load(Ordering::SeqCst);
            if spec.source == slint_replay::slint_session::AUTO_TILE_STREAM_SOURCE {
                requests.insert(label.clone(), tile_id);
            }
            generation
        };
        let req = SpawnTileRequest {
            label: label.clone(),
            tile_id,
            generation,
            action: SpawnAction::New,
            spec,
            monitor,
            stealth,
            kind,
        };
        self.spawn_tx
            .send(req)
            .map_err(|e| format!("tile-spawn channel send failed: {e}"))?;
        Ok(label)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn cap_hit_maps_to_error_notice_tile_with_reason_as_answer() {
        let reason =
            slint_replay::runtime_state::cost_cap_reason(0.10, 100_000_000).expect("over cap");
        let payload =
            serde_json::json!({ "reason": reason, "source": "auto_tile", "blocking": true });
        let (spec, kind) = cost_cap_notice_spec(&payload).expect("spec");
        assert_eq!(kind, TileKind::Error);
        assert_eq!(spec.answer, reason);
        assert_eq!(spec.source, "cost_cap_auto_tile");
        assert_eq!(spec.question, "Cost limit");
        assert!(spec.highlights.is_empty());
        assert!(!spec.is_translation);
        assert!(spec.summary_session.is_none());
    }

    #[test]
    fn cap_hit_without_usable_reason_spawns_nothing() {
        assert!(cost_cap_notice_spec(&serde_json::json!({ "source": "auto_tile" })).is_none());
        assert!(cost_cap_notice_spec(&serde_json::json!({ "reason": 42 })).is_none());
        assert!(cost_cap_notice_spec(&serde_json::json!({ "reason": "  " })).is_none());
    }
}
