//! AI-ask INITIAL ENTRYPOINTS — the F3 / F6 / F9 hotkey actions that START a
//! fresh ask. Originally carved out of `tile_controller.rs` (Wave 2 of the
//! `tile_controller` split) and since slimmed by the `tile_ask` split (see
//! `docs/overlay-host-modular-structure-current.md`): the route model, the cost
//! helpers, the PTT flow, and the follow-up / escalate flow each moved to a
//! sibling module, leaving this file the INITIAL-ask side only.
//!
//! This module owns:
//!
//! - `fire_f3_reask` — F3 reask of the last Q&A;
//! - `fire_f6_manual_spawn` — F6 manual tile from the recent transcript;
//! - `fire_f9_ask` — F9 / Shift+F9 / typed "✏ Написать" ask (the primary ask).
//!
//! Sibling split modules it leans on (reached through the crate root):
//!
//! - `tile_routes` — `AskRoute` (Text / Vision / Cloud) + its `impl`
//!   (`endpoint` / `max_tokens` / `attaches_screenshot`), the per-tile mutable
//!   `LiveRoute` (sticky-cloud after 🧠 / Shift+F9) + `live_route`;
//! - `tile_followup` — `fire_followup_ask` (in-tile continue-dialog),
//!   `fire_regenerate` (🔄 / 🧠), `wire_escalate` (🧠 cloud), `wire_voice_followup`
//!   (🎤 + `VFU_TX`), and the send-time `reframe_for_send` (the escalate→
//!   follow-up root-cause fix, commit `6ffbc40`);
//! - `tile_ptt` — `fire_ptt_ask` (push-to-talk), `spawn_ptt_watchdog` (the 30 s
//!   lost-pointer-up backstop), `ptt_tile_error`;
//! - `tile_cost` — `warn_if_over_cost_cap`, `cost_cap_reason`,
//!   `select_recent_labeled`.
//!
//! What STAYS in `tile_controller.rs` (the STREAM-WRITE side — which messages
//! get STORED — reached through the crate root): the `OverlayBarBridge` (the
//! SOLE `handle_ai_event` conversation-writer, plus `store_conversation` /
//! `drop_conversation` and the in-flight counters); `StreamingTile` /
//! `ConvoState` / `SpawnTileRequest`; `install_streaming_tile` with
//! `GenGatedEvents` / `gated_events` (the wrong-tile-race generation guard); and
//! `PttStreamSink` / `PttSinkState` (the per-tile PTT stream SINK).
//!
//! SECURITY (unchanged): AI error tiles route the raw error chain through
//! `classify_ai_error` → a generic message, so the local AI server's LAN IP:port
//! can never leak into a screen-shared tile.
//!
//! Imports: explicit `use super::{…}` (narrowed from the original extraction
//! glob).
use super::{
    ai, apply_tile_hwnd_with_monitor, cost_cap_reason, fire_followup_ask, fire_regenerate,
    gated_events, grab_hwnd, install_streaming_tile, journal, live_route, present_tile_window,
    refresh_open_tiles, resolve_route_endpoint, route_needs_mlx, select_recent_labeled,
    semantic_answer_callback, semantic_transcript_context, show_mlx_runtime_error,
    spawn_mlx_runtime_error, sync_live_tile_registry, to_md_blocks, toggle_tile_maximize,
    user_turn_markdown, wire_copy, wire_escalate, wire_speak, wire_tile_drag, wire_voice_followup,
    Arc, AskRoute, ComponentHandle, ModelRc, MonitorHint, Ordering, OverlayBarBridge,
    OverlayBarWindow, PttStreamSink, RuntimeEvents, SharedSlintRuntime, SharedString,
    StreamingTile, TileAnswerCallback, TileKind, TileSpec, TileStreamOwner, TileWindow,
    TileWindows, VecModel, AI_STREAM_MAX_TOKENS, CONVO_SEQ, TILE_DISPLAY_SEQ,
};
use overlay_backend::semantic_engine::live::SelectedQuestion;
use slint_replay::runtime_state::{lock, until_session_changes};

/// Phase E3 slice 3 — F3 reask handler.
///
/// Snapshots SlintRuntime into ReaskInputs, spawns the ported
/// `reask_last` async fn, applies the outcome writeback
/// (session_cost plus last_qa) under the rt lock, then emits
/// `cost:update` so the bar updates. Wire-for-wire equivalent of
/// src-tauri's reask_last shim but using SlintEvents and
/// SharedSlintRuntime instead of TauriEvents and SharedRuntime.
pub(crate) fn fire_f3_reask(
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
) {
    let (inputs, scope, session_gen) = {
        let mut s = slint_replay::runtime_state::lock(slint_rt);
        let inputs = overlay_backend::runtime::ReaskInputs {
            last_question: s.last_question.clone(),
            last_answer: s.last_answer.clone(),
            recent_transcript_iconized: overlay_backend::runtime::select_conversation_lines(
                &s.transcript,
                10,
            )
            .into_iter()
            .map(|l| {
                let icon = match l.source {
                    overlay_backend::audio::AudioSource::System => "sys",
                    overlay_backend::audio::AudioSource::Mic => "mic",
                };
                format!("{icon} {}", l.text)
            })
            .collect(),
            journal: s.journal.clone(),
            health: s.health.clone(),
        };
        (inputs, s.session_request_scope(), s.session_gen)
    };
    // The key must visibly react: with nothing to re-ask, say so in a notice
    // tile instead of doing nothing.
    if inputs.last_question.is_none() || inputs.last_answer.is_none() {
        let (is_ru, stealth, preferred_monitor) = {
            let c = cfg.read();
            (c.ui_is_ru(), c.stealth_enabled, c.tile_monitor_name.clone())
        };
        let (title, msg) = nothing_to_reask_copy(is_ru);
        let hint = match preferred_monitor.as_deref() {
            Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
            _ => MonitorHint::Auto,
        };
        if let Err(e) = events.spawn_tile_full(
            TileSpec {
                question: title.to_string(),
                answer: msg.to_string(),
                source: "reask".into(),
                is_translation: false,
                highlights: vec![],
                summary_session: None,
            },
            hint,
            stealth,
            TileKind::Error,
        ) {
            eprintln!("[overlay-host] F3 notice tile spawn failed: {e}");
        }
        return;
    }
    let events_c = events.clone();
    let cfg_c = cfg.clone();
    let rt_c = slint_rt.clone();
    let request = async move {
        let needs_mlx = {
            let config = cfg_c.read();
            route_needs_mlx(AskRoute::Text, &config)
        };
        let cfg_for_resolve = cfg_c.clone();
        if needs_mlx
            && !matches!(
                tokio::task::spawn_blocking(move || {
                    resolve_route_endpoint(AskRoute::Text, &cfg_for_resolve)
                })
                .await,
                Ok(Ok(_))
            )
        {
            spawn_mlx_runtime_error(&events_c, &cfg_c);
            return;
        }
        let outcome = overlay_backend::runtime::reask_last(events_c.clone(), cfg_c, inputs).await;
        if let Some(out) = outcome {
            let total = {
                let mut s = slint_replay::runtime_state::lock(&rt_c);
                if s.session_gen != session_gen {
                    return;
                }
                s.session_cost_microcents = s
                    .session_cost_microcents
                    .saturating_add(out.cost_microcents_delta);
                s.last_question = Some(out.display_question);
                s.last_answer = Some(out.answer_trimmed);
                overlay_backend::ai::microcents_to_usd(s.session_cost_microcents)
            };
            events_c.emit("cost:update", serde_json::json!({ "session_usd": total }));
        }
    };
    rt_handle.spawn(slint_replay::runtime_state::until_session_changes(
        scope, request,
    ));
}

/// Phase E3 slice 3 — F6 manual spawn handler.
///
/// Snapshots rt into ManualSpawnInputs (recent 8 labeled lines +
/// last line + cost cap), spawns the ported `manual_spawn_tile`
/// async fn, applies outcome writeback. Same shape as F3 reask.
pub(crate) fn fire_f6_manual_spawn(
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
) {
    let (inputs, scope, session_gen) = {
        let mut s = slint_replay::runtime_state::lock(slint_rt);
        let recent = select_recent_labeled(&s.transcript, 8);
        let last_line = s.transcript.back().cloned();
        // A cost-free route (local, Codex, the owner's P100 subscription) must
        // not carry a monetary cap warning into the tile.
        let (cap_usd, cost_free) = {
            let c = cfg.read();
            (c.max_session_cost_usd, c.ai_endpoint(false).is_cost_free())
        };
        let cost_cap = if cost_free {
            None
        } else {
            cost_cap_reason(cap_usd, s.session_cost_microcents)
        };
        let inputs = overlay_backend::runtime::ManualSpawnInputs {
            recent_transcript_labeled: recent,
            last_line,
            cost_cap_reason: cost_cap,
            journal: s.journal.clone(),
            health: s.health.clone(),
        };
        (inputs, s.session_request_scope(), s.session_gen)
    };
    let events_c = events.clone();
    let cfg_c = cfg.clone();
    let rt_c = slint_rt.clone();
    let request = async move {
        let needs_mlx = {
            let config = cfg_c.read();
            route_needs_mlx(AskRoute::Text, &config)
        };
        let cfg_for_resolve = cfg_c.clone();
        if needs_mlx
            && !matches!(
                tokio::task::spawn_blocking(move || {
                    resolve_route_endpoint(AskRoute::Text, &cfg_for_resolve)
                })
                .await,
                Ok(Ok(_))
            )
        {
            spawn_mlx_runtime_error(&events_c, &cfg_c);
            return;
        }
        let outcome =
            overlay_backend::runtime::manual_spawn_tile(events_c.clone(), cfg_c, inputs).await;
        if let Some(out) = outcome {
            let total = {
                let mut s = slint_replay::runtime_state::lock(&rt_c);
                if s.session_gen != session_gen {
                    return;
                }
                s.session_cost_microcents = s
                    .session_cost_microcents
                    .saturating_add(out.cost_microcents_delta);
                s.last_question = Some(out.display_question);
                s.last_answer = Some(out.answer_trimmed);
                overlay_backend::ai::microcents_to_usd(s.session_cost_microcents)
            };
            events_c.emit("cost:update", serde_json::json!({ "session_usd": total }));
        }
    };
    rt_handle.spawn(slint_replay::runtime_state::until_session_changes(
        scope, request,
    ));
}

fn nothing_to_reask_copy(is_ru: bool) -> (&'static str, &'static str) {
    if is_ru {
        (
            "Повторный вопрос (F3)",
            "Пока нечего переспрашивать. Сначала задайте вопрос (F9) и дождитесь ответа — F3 уточнит его.",
        )
    } else {
        (
            "Re-ask (F3)",
            "Nothing to re-ask yet. Ask a question first (F9) and wait for the answer; F3 then refines it.",
        )
    }
}

/// The question F3 re-asks when an F9 answer had no transcript line to name.
fn fallback_question(is_ru: bool) -> &'static str {
    if is_ru {
        "Вопрос по встрече"
    } else {
        "Meeting question"
    }
}

/// Stores a finished manual ask as the last question and answer, so F3 has
/// something to re-ask. Sits inside the generation gate: a superseded stream
/// is dropped before it reaches this sink. An answer that finished just before
/// a newer ask replaced it may still be stored; it is a complete answer, and
/// the newer ask overwrites it when it finishes.
struct RememberAnswer {
    inner: Arc<dyn RuntimeEvents>,
    rt: SharedSlintRuntime,
    question: String,
    answer: std::sync::Mutex<String>,
}

impl RuntimeEvents for RememberAnswer {
    fn tile_request_open(&self, label: &str) -> bool {
        self.inner.tile_request_open(label)
    }

    fn emit(&self, channel: &str, payload: serde_json::Value) {
        if channel == "ai:event" {
            match payload.get("type").and_then(serde_json::Value::as_str) {
                Some("delta") => {
                    if let Some(text) = payload.get("text").and_then(serde_json::Value::as_str) {
                        self.answer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push_str(text);
                    }
                }
                Some("done") => {
                    let answer = self
                        .answer
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .trim()
                        .to_string();
                    if !answer.is_empty() {
                        let mut s = slint_replay::runtime_state::lock(&self.rt);
                        s.last_question = Some(self.question.clone());
                        s.last_answer = Some(answer);
                    }
                }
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

fn missing_cloud_auth_copy(is_ru: bool) -> (&'static str, &'static str) {
    if is_ru {
        (
            "Облачный запрос (Shift+F9)",
            "Облачный AI не настроен. Добавьте токен доступа в Настройки → AI-провайдеры и повторите Shift+F9.",
        )
    } else {
        (
            "Cloud ask (Shift+F9)",
            "Cloud AI is not configured. Add its access token in Settings → AI providers, then press Shift+F9 again.",
        )
    }
}

/// Phase E3 slice 2 — F9 ask handler.
///
/// Runs on the Slint UI thread (called from the hotkey poll Timer
/// closure). Synchronously creates a placeholder TileWindow, registers
/// its Weak in the bridge's `current_streaming` slot so subsequent
/// `ai:event` payloads from `ask_stream_loop` land in this tile, then
/// spawns a tokio task that:
///   1. Snapshots cfg + transcript + screenshot under brief rt locks.
///   2. Builds messages via `ai::build_request` (same prompt builder
///      the src-tauri ask shim uses).
///   3. Writes `JournalEvent::AiRequest`.
///   4. Aborts any in-flight `ai_task` (rapid-F9 protection — matches
///      src-tauri behavior).
///   5. Starts `ai::stream_chat` → gets the receiver.
///   6. Builds the `cost_apply` closure (locks rt, accumulates
///      session_cost, returns new USD total).
///   7. Spawns `overlay_backend::runtime::ask_stream_loop` which drives
///      the stream + emits per-Delta `ai:event` payloads back through
///      `SlintEvents` → `OverlayBarBridge::handle_ai_event` → tile
///      body re-renders live.
///
/// Wire-parity invariants matched to src-tauri:
/// - F9 always proceeds even when over budget (cost:cap-hit is a warn
///   chip, not a gate).
/// - last_screenshot is CONSUMED (taken) on F9 so it ships once.
/// - In-flight ai_task aborted BEFORE the new spawn.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fire_f9_ask(
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
    // V0.8.0 (Поток D) — Text for a normal F9, Cloud for a Shift+F9 one-shot
    // escalation to the smart cloud model. (Vision isn't used here — F8 has its
    // own path.)
    route: AskRoute,
    // V0.8.3 — Some(text) = a typed "✏ Написать" question: answer it DIRECTLY
    // (no live-transcript / screenshot context). None = a normal F9/Shift+F9 ask
    // built from the transcript. Lets the text-input window reuse this whole
    // tile-create + stream + cost + journal + follow-up pipeline.
    typed_question: Option<String>,
) {
    fire_f9_ask_inner(
        bridge,
        events,
        cfg,
        slint_rt,
        rt_handle,
        tiles,
        weak_overlay,
        route,
        typed_question,
        None,
    );
}

struct SemanticNewTile {
    session_gen: u64,
    transcript: Vec<String>,
    on_answer: TileAnswerCallback,
}

#[allow(
    clippy::too_many_arguments,
    dead_code,
    reason = "Questions queue controls are wired in Stage 3"
)]
pub(crate) fn fire_semantic_new_tile_ask(
    selected: &SelectedQuestion,
    session_gen: u64,
    on_answer: Option<TileAnswerCallback>,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
) -> Option<i32> {
    let question = selected.preview.question.text.trim();
    if question.is_empty() {
        return None;
    }
    fire_f9_ask_inner(
        bridge,
        events,
        cfg,
        slint_rt,
        rt_handle,
        tiles,
        weak_overlay,
        AskRoute::Text,
        Some(question.to_string()),
        Some(SemanticNewTile {
            session_gen,
            transcript: semantic_transcript_context(selected),
            on_answer: semantic_answer_callback(
                slint_rt,
                session_gen,
                selected.preview.id,
                on_answer,
            ),
        }),
    )
}

#[allow(clippy::too_many_arguments)]
fn fire_f9_ask_inner(
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
    route: AskRoute,
    typed_question: Option<String>,
    semantic: Option<SemanticNewTile>,
) -> Option<i32> {
    let semantic_scope = if let Some(semantic) = &semantic {
        let mut state = lock(slint_rt);
        if state.session_gen != semantic.session_gen {
            return None;
        }
        Some(state.session_request_scope())
    } else {
        None
    };
    let missing_cloud_auth = {
        let c = cfg.read();
        (!route.has_required_auth(&c))
            .then(|| (c.ui_is_ru(), c.tile_monitor_name.clone(), c.stealth_enabled))
    };
    if let Some((is_ru, preferred_monitor, stealth)) = missing_cloud_auth {
        let (title, answer) = missing_cloud_auth_copy(is_ru);
        let monitor = match preferred_monitor.as_deref() {
            Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
            _ => MonitorHint::Auto,
        };
        if let Err(e) = events.spawn_tile_full(
            TileSpec {
                question: title.into(),
                answer: answer.into(),
                source: "shift_f9".into(),
                is_translation: false,
                highlights: vec![],
                summary_session: None,
            },
            monitor,
            stealth,
            TileKind::Error,
        ) {
            eprintln!("[overlay-host] Shift+F9 notice tile spawn failed: {e}");
        }
        return None;
    }

    let is_text = typed_question.is_some();
    // ===== 1. Sync placeholder tile creation =====
    let tile = match TileWindow::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[overlay-host] F9: TileWindow::new failed: {e}");
            return None;
        }
    };
    // Phase E6 fix — share the same display-sequence counter so F9
    // tiles get a unique #N label in line with auto-tiles + manual_
    // spawn tiles (previously stuck at #0).
    let seq = TILE_DISPLAY_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    tile.set_sequence(seq as i32);
    let tile_is_ru = cfg.read().ui_is_ru();
    let title = if semantic.is_some() {
        slint_replay::app_state::tile_title_line(typed_question.as_deref().unwrap_or_default())
    } else {
        crate::tile_text::ask_title(is_text, tile_is_ru).to_string()
    };
    tile.set_tile_title(SharedString::from(title));
    tile.set_source_label(SharedString::from(crate::tile_text::asking_label(
        tile_is_ru,
    )));
    tile.set_plain_notice(false);
    // Phase E6 v12 — purple trigger badge for manual F9 ask so user
    // sees which tile came from a hotkey vs auto-detector. V0.8.0 (Поток D):
    // a CLOUD-escalated ask (Shift+F9) gets a distinct 🧠 cloud badge so the
    // user sees THIS answer came from the cloud model (egress is visible).
    // V0.8.3 — a typed "✏ Написать" ask gets its own green badge.
    if is_text {
        tile.set_trigger_label(SharedString::from(crate::tile_text::text_ask_badge(
            tile_is_ru,
        )));
        tile.set_trigger_tone(crate::ui::TileTone::Green);
    } else if route == AskRoute::Cloud {
        tile.set_trigger_label(SharedString::from(crate::tile_text::cloud_ask_badge(
            tile_is_ru,
        )));
        tile.set_trigger_tone(crate::ui::TileTone::Sky);
    } else {
        tile.set_trigger_label(SharedString::from(crate::tile_text::f9_ask_badge(
            tile_is_ru,
        )));
        tile.set_trigger_tone(crate::ui::TileTone::Violet);
    }
    // Phase E6 v45 — this tile carries a conversation, so it shows the
    // continue-dialog input. busy=true until the first answer completes.
    let convo_id = CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32;
    tile.set_convo_id(convo_id);
    tile.set_followup_busy(true);
    wire_tile_drag(&tile);
    // Plain text, no hourglass glyph (tofu on the skia font fallback).
    let initial_prefix = typed_question
        .as_deref()
        .map(user_turn_markdown)
        .unwrap_or_default();
    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&format!(
        "{initial_prefix}{}",
        crate::tile_text::asking_body(tile_is_ru)
    )))));
    let weak_close = tile.as_weak();
    let vec_for_close = tiles.clone();
    let weak_overlay_close = weak_overlay.clone();
    let bridge_for_close = bridge.clone();
    tile.on_close_clicked(move || {
        eprintln!("[overlay-host] tile (F9) close_clicked fired");
        if let Some(t) = weak_close.upgrade() {
            bridge_for_close.cancel_tile_request(&t);
            // Closing the tile that's being read aloud must silence it.
            super::stop_if_speaking(t.get_convo_id());
            // FIX #8 — prune this tile's conversation (no-op if none).
            bridge_for_close.drop_conversation(t.get_convo_id());
            let sequence = t.get_sequence();
            let _ = t.hide();
            slint_replay::win32::force_hide(t.window());
            vec_for_close
                .borrow_mut()
                .retain(|item| item.get_sequence() != sequence);
            refresh_open_tiles(&weak_overlay_close, &vec_for_close);
        }
    });
    let weak_pin = tile.as_weak();
    tile.on_pin_clicked(move || {
        eprintln!("[overlay-host] tile (F9) pin_clicked fired");
        if let Some(t) = weak_pin.upgrade() {
            let new = !t.get_pinned();
            t.set_pinned(new);
        }
    });
    let weak_max = tile.as_weak();
    tile.on_maximize_clicked(move || {
        eprintln!("[overlay-host] tile (F9) maximize_clicked fired");
        if let Some(t) = weak_max.upgrade() {
            let Ok(hwnd) = grab_hwnd(t.window()) else {
                return;
            };
            toggle_tile_maximize(hwnd, &t);
        }
    });
    // V0.8.1 — shared per-tile live route (Text/Cloud). Shift+F9 seeds Cloud;
    // 🧠-escalate flips it to Cloud; the continuation surfaces below read it at
    // click time so the conversation stays sticky-cloud after one escalation.
    let live = live_route(route);
    // Phase E6 v45 — continue-dialog: a follow-up question reuses this
    // tile's conversation + streams the reply below the thread.
    {
        let weak_fu = tile.as_weak();
        let bridge_fu = bridge.clone();
        let events_fu = events.clone();
        let cfg_fu = cfg.clone();
        let slint_rt_fu = slint_rt.clone();
        let rt_handle_fu = rt_handle.clone();
        let live_fu = live.clone();
        tile.on_followup_submitted(move |q| {
            // V0.8.1 — read the LIVE route at click time (Cloud after 🧠 or
            // Shift+F9, else Text).
            fire_followup_ask(
                (convo_id, q.to_string()),
                weak_fu.clone(),
                &bridge_fu,
                &events_fu,
                &cfg_fu,
                &slint_rt_fu,
                &rt_handle_fu,
                live_fu.get(),
            );
        });
    }
    // V5 — 🔄 regenerate, available on every answer tile (re-runs via the text
    // endpoint for F9/PTT tiles, vision endpoint for F8 tiles).
    tile.set_can_regenerate(true);
    {
        let weak_re = tile.as_weak();
        let bridge_re = bridge.clone();
        let events_re = events.clone();
        let cfg_re = cfg.clone();
        let slint_rt_re = slint_rt.clone();
        let rt_handle_re = rt_handle.clone();
        let live_re = live.clone();
        tile.on_regenerate_clicked(move || {
            fire_regenerate(
                convo_id,
                weak_re.clone(),
                &bridge_re,
                &events_re,
                &cfg_re,
                &slint_rt_re,
                &rt_handle_re,
                live_re.get(),
            );
        });
    }
    // V5 — 🎤 voice follow-up. Reads the live route (sticky-cloud aware).
    wire_voice_followup(&tile, convo_id, live.clone(), cfg);
    wire_copy(&tile, convo_id, bridge);
    wire_speak(&tile, convo_id, bridge);
    // V0.8.0 (Поток D) — 🧠 escalate to cloud (only shown if the answer is local).
    // V0.8.1 — also flips `live` to Cloud so the rest of the dialog stays cloud.
    wire_escalate(
        &tile, convo_id, &live, bridge, events, cfg, slint_rt, rt_handle,
    );
    present_tile_window(&tile);
    apply_tile_hwnd_with_monitor(&tile);
    let tile_id = tile.get_tile_id();
    let weak_for_stream = tile.as_weak();
    let weak_for_mlx_error = weak_for_stream.clone();
    tiles.borrow_mut().push(tile);
    refresh_open_tiles(weak_overlay, tiles);
    sync_live_tile_registry(slint_rt, bridge);

    // ===== 2. Register the tile in the bridge's streaming slot =====
    // request_messages is filled once `messages` is built below (before
    // the stream task spawns, so no event can fold an empty history).
    let generation = if semantic.is_none() {
        Some(install_streaming_tile(
            bridge,
            StreamingTile {
                weak: weak_for_stream.clone(),
                accumulated: String::new(),
                prefix: initial_prefix.clone(),
                convo_id,
                request_messages: Vec::new(),
            },
        ))
    } else {
        None
    };

    // ===== 3. Snapshot cfg + cost-cap + transcript + screenshot =====
    let (
        endpoint_hint,
        meeting_context,
        response_language,
        cap_usd,
        local_vision,
        p100_text,
        ui_is_ru,
        needs_mlx,
        fast,
    ) = {
        let c = cfg.read();
        // V0.8.0 (Поток D) — route picks the endpoint: normal F9 = Text (local
        // or cloud per provider), Shift+F9 = Cloud (smart model, one-shot).
        let endpoint = route.endpoint(&c);
        let needs_mlx = route_needs_mlx(route, &c);
        let local_vision = if needs_mlx {
            c.same_text_model_accepts_images_declared()
        } else {
            overlay_backend::local_ai::local_vision_enabled(
                &c,
                &overlay_backend::local_ai::default_root(),
            )
        };
        (
            endpoint,
            c.meeting_context.clone(),
            c.response_language.clone(),
            c.max_session_cost_usd,
            local_vision,
            // The P100 gateway is text-only: a normal F9 must not carry a
            // screenshot to it. Shift+F9 still targets the separate cloud
            // bridge, so keep its existing route behavior.
            route == AskRoute::Text && c.text_route_rejects_screenshots(),
            c.ui_is_ru(),
            needs_mlx,
            route.fast_answers(&c),
        )
    };
    let is_local_hint = endpoint_hint.is_local;
    // Cost-free routes (local, Codex, the owner's P100 subscription) never
    // trip the monetary soft cap; billed cloud keeps the existing warning.
    if !endpoint_hint.is_cost_free() {
        let current_micro = slint_replay::runtime_state::lock(slint_rt).session_cost_microcents;
        if let Some(reason) = cost_cap_reason(cap_usd, current_micro) {
            events.emit(
                "cost:cap-hit",
                serde_json::json!({
                    "reason": reason,
                    "source": "live_ask",
                    "blocking": false,
                }),
            );
        }
    }

    let (transcript_lines, screenshot, last_line, owner) = if let Some(semantic) = semantic {
        let owner = Arc::new(TileStreamOwner {
            runtime: slint_rt.clone(),
            session_gen: semantic.session_gen,
            tile_id,
            append: false,
            question: typed_question.clone().unwrap_or_default(),
            preserve_rendered: None,
            on_answer: std::sync::Mutex::new(Some(semantic.on_answer)),
        });
        (semantic.transcript, None, None, Some(owner))
    } else {
        let mut s = slint_replay::runtime_state::lock(slint_rt);
        let lines = select_recent_labeled(&s.transcript, 8);
        let shot = s.last_screenshot.take();
        // Taken under the same lock as the lines the request is built from.
        let last_line = s
            .transcript
            .iter()
            .rev()
            .find(|line| line.source == overlay_backend::audio::AudioSource::System)
            .or_else(|| s.transcript.back())
            .map(|line| line.text.clone());
        (lines, shot, last_line, None)
    };
    // What F3 re-asks after this answer: the typed text, or the line the ask is about.
    let remembered_question = typed_question
        .clone()
        .or(last_line)
        .unwrap_or_else(|| fallback_question(ui_is_ru).to_string());
    // A local TEXT model can't accept an image_url part — drop the
    // screenshot unless the user flagged the local model as vision-capable.
    // The P100 gateway is text-only, so its normal ask never carries one.
    let screenshot = if matches!(endpoint_hint.protocol, ai::AiProtocol::CodexSubscription)
        || p100_text
        || (is_local_hint && !local_vision)
    {
        None
    } else {
        screenshot
    };
    let attached_screenshot = screenshot.is_some();
    let fast = fast && !attached_screenshot;

    let (journal_for_loop, health_for_stream) = {
        let s = slint_replay::runtime_state::lock(slint_rt);
        (s.journal.clone(), s.health.clone())
    };
    // ===== 4. Cancel in-flight (UI thread, immediate — same as before) =====
    if generation.is_some() {
        let mut s = slint_replay::runtime_state::lock(slint_rt);
        if let Some(h) = s.ai_task.take() {
            h.abort();
        }
    }

    // `context_for_meeting` is a blocking SQLite read, so the prompt is built on a
    // worker and the slot-fill + journal + stream spawn return to the event loop.
    // The generation guard drops this ask if a newer one superseded it mid-read.
    // ТЗ 2026-07-06 (A) — a typed ✏ question selects the RELEVANT facts; a plain
    // F9 keeps the recency block.
    let bridge_for_work = bridge.clone();
    let events_for_work = events.clone();
    let cfg_for_work = cfg.clone();
    let slint_rt_for_work = slint_rt.clone();
    let rt_handle_for_work = rt_handle.clone();
    std::thread::spawn(move || {
        let endpoint = if needs_mlx {
            match resolve_route_endpoint(route, &cfg_for_work) {
                Ok(endpoint) => endpoint,
                Err(()) => {
                    if owner.is_some() {
                        TileStreamOwner::on_tile(
                            owner,
                            weak_for_mlx_error,
                            convo_id,
                            true,
                            move |tile, _| {
                                show_mlx_runtime_error(tile.as_weak(), ui_is_ru);
                            },
                        );
                    } else {
                        show_mlx_runtime_error(weak_for_mlx_error, ui_is_ru);
                    }
                    return;
                }
            }
        } else {
            endpoint_hint
        };
        let is_local = endpoint.is_local;
        let cost_free = endpoint.is_cost_free();
        let protocol = endpoint.protocol;
        let base_url = endpoint.base_url;
        let bearer = endpoint.bearer;
        let model = endpoint.model;
        let reasoning_effort = endpoint.reasoning_effort;
        let local_policy = endpoint.local_policy;
        // BLOCKING — off the event loop: fold in approved memory + build prompt.
        let meeting_context = overlay_backend::memory::context_for_meeting(
            &meeting_context,
            typed_question.as_deref(),
        );
        // V0.8.3 — a typed "✏ Написать" question is answered DIRECTLY (the typed
        // text IS the question; no live-transcript / screenshot noise). A normal
        // F9 ask is built from the live transcript as before.
        let messages = match typed_question.as_deref() {
            Some(q) => ai::build_live_request(
                &meeting_context,
                &response_language,
                if owner.is_some() {
                    &transcript_lines
                } else {
                    &[]
                },
                None,
                Some(q),
                fast,
            ),
            None => ai::build_live_request(
                &meeting_context,
                &response_language,
                &transcript_lines,
                screenshot.as_deref(),
                None,
                fast,
            ),
        };
        let sys_full = messages
            .first()
            .and_then(|m| match &m.content {
                ai::MessageContent::Text(t) => Some(t.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let usr_full = match messages.get(1).map(|m| &m.content) {
            Some(ai::MessageContent::Text(t)) => t.clone(),
            Some(ai::MessageContent::Parts(parts)) => parts
                .iter()
                .find_map(|p| match p {
                    ai::ContentPart::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default(),
            None => String::new(),
        };
        let input_tokens_est = ((sys_full.chars().count() + usr_full.chars().count()) as u64) / 4;
        // The request and response must carry the same journal purpose.
        let purpose = if is_text { "text_ask" } else { "live_ask" };
        let _ = slint::invoke_from_event_loop(move || {
            // A newer ask may have superseded this one while the worker ran; the
            // generation check skips the fill/stream so the latest ask wins (the
            // same invariant gated_events enforces on the stream's emits).
            if !super::tile_request_open(tile_id)
                || generation.is_some_and(|generation| {
                    bridge_for_work.stream_gen.load(Ordering::SeqCst) != generation
                })
            {
                return;
            }
            if let Some(owner) = &owner {
                if !owner.is_current() {
                    TileStreamOwner::on_tile(
                        Some(owner.clone()),
                        weak_for_stream,
                        convo_id,
                        true,
                        |_, _| {},
                    );
                    return;
                }
            }
            // Phase E6 v45 — record the sent messages in the streaming slot so
            // AiEvent::Done can fold this turn into the tile's conversation for
            // follow-ups. Filled before the stream task spawns → no race.
            if generation.is_some() {
                let mut slot = match bridge_for_work.current_streaming.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                if let Some(s) = slot.as_mut() {
                    s.request_messages = messages.clone();
                }
            }
            if let Some(j) = journal_for_loop.as_ref() {
                j.write(&journal::JournalEvent::AiRequest {
                    unix_ms: journal::now_unix_ms(),
                    purpose,
                    model: &model,
                    system_prompt: &sys_full,
                    user_prompt: &usr_full,
                    attached_screenshot,
                    input_tokens_est,
                });
            }
            let rt_for_cost = slint_rt_for_work.clone();
            let semantic_gen = owner.as_ref().map(|owner| owner.session_gen);
            let cost_apply: overlay_backend::runtime::CostApplyFn = Box::new(move |micro| {
                // Local, Codex and the owner's P100 subscription are free; the
                // billed cloud path is unchanged.
                let micro = if cost_free { 0 } else { micro };
                let mut s = slint_replay::runtime_state::lock(&rt_for_cost);
                if semantic_gen.is_none_or(|generation| generation == s.session_gen) {
                    s.session_cost_microcents = s.session_cost_microcents.saturating_add(micro);
                }
                overlay_backend::ai::microcents_to_usd(s.session_cost_microcents)
            });
            let t0 = std::time::Instant::now();
            let events_for_task: Arc<dyn RuntimeEvents> = if let Some(owner) = owner {
                Arc::new(
                    PttStreamSink::new(
                        bridge_for_work.clone(),
                        events_for_work.clone(),
                        weak_for_stream,
                        convo_id,
                        initial_prefix,
                        messages.clone(),
                    )
                    .owned(owner),
                )
            } else if let Some(generation) = generation {
                gated_events(
                    &bridge_for_work,
                    Arc::new(RememberAnswer {
                        inner: events_for_work.clone(),
                        rt: slint_rt_for_work.clone(),
                        question: remembered_question,
                        answer: std::sync::Mutex::new(String::new()),
                    }),
                    generation,
                )
            } else {
                return;
            };
            // CRITICAL: `ai::stream_chat` internally calls `tokio::spawn`, which
            // panics with "there is no reactor running" off a tokio thread; the
            // rt_handle.spawn future provides the runtime context.
            let task = rt_handle_for_work.spawn(async move {
                let request = async move {
                    let ai_rx = ai::stream_live_chat_endpoint(
                        ai::AiEndpoint {
                            protocol,
                            base_url,
                            bearer,
                            model: model.clone(),
                            reasoning_effort,
                            is_local,
                            local_policy,
                        },
                        messages,
                        AI_STREAM_MAX_TOKENS,
                        fast,
                    );
                    overlay_backend::runtime::ask_stream_loop(
                        events_for_task,
                        ai_rx,
                        model,
                        purpose,
                        cost_free,
                        sys_full,
                        usr_full,
                        journal_for_loop,
                        health_for_stream,
                        t0,
                        cost_apply,
                    )
                    .await;
                };
                if let Some(scope) = semantic_scope {
                    until_session_changes(scope, request).await;
                } else {
                    request.await;
                }
            });
            super::register_tile_stream(tile_id, task.abort_handle());
            if generation.is_some() {
                lock(&slint_rt_for_work).ai_task = Some(task);
            }
        });
    });
    Some(seq as i32)
}

#[cfg(test)]
mod tests {
    use super::{missing_cloud_auth_copy, nothing_to_reask_copy, RememberAnswer, RuntimeEvents};
    use std::sync::Arc;

    fn remember(
        question: &str,
    ) -> (
        RememberAnswer,
        slint_replay::runtime_state::SharedSlintRuntime,
    ) {
        let rt = slint_replay::runtime_state::shared_runtime();
        let sink = RememberAnswer {
            inner: Arc::new(overlay_backend::events::Noop),
            rt: rt.clone(),
            question: question.to_string(),
            answer: std::sync::Mutex::new(String::new()),
        };
        (sink, rt)
    }

    #[test]
    fn the_f3_notice_has_both_ui_languages() {
        assert_eq!(nothing_to_reask_copy(false).0, "Re-ask (F3)");
        assert!(nothing_to_reask_copy(true).1.starts_with("Пока нечего"));
    }

    #[test]
    fn a_finished_ask_becomes_the_last_question_and_answer() {
        let (sink, rt) = remember("What is an index?");
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "start", "id": "1" }),
        );
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "delta", "text": " An index " }),
        );
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "delta", "text": "speeds up reads.\n" }),
        );
        assert!(slint_replay::runtime_state::lock(&rt).last_answer.is_none());
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "done", "reason": "stop" }),
        );
        let s = slint_replay::runtime_state::lock(&rt);
        assert_eq!(s.last_question.as_deref(), Some("What is an index?"));
        assert_eq!(s.last_answer.as_deref(), Some("An index speeds up reads."));
    }

    #[test]
    fn a_failed_or_empty_ask_is_not_remembered() {
        let (sink, rt) = remember("q");
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "delta", "text": "partial" }),
        );
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "error", "message": "x" }),
        );
        assert!(slint_replay::runtime_state::lock(&rt)
            .last_question
            .is_none());
        let (sink, rt) = remember("q");
        sink.emit(
            "ai:event",
            serde_json::json!({ "type": "done", "reason": "stop" }),
        );
        assert!(slint_replay::runtime_state::lock(&rt).last_answer.is_none());
    }

    #[test]
    fn cloud_auth_notice_has_both_ui_languages() {
        assert_eq!(missing_cloud_auth_copy(false).0, "Cloud ask (Shift+F9)");
        assert!(missing_cloud_auth_copy(false).1.starts_with("Cloud AI"));
        assert!(missing_cloud_auth_copy(false)
            .1
            .contains("Settings → AI providers"));
        assert_eq!(
            missing_cloud_auth_copy(true).0,
            "Облачный запрос (Shift+F9)"
        );
        assert!(missing_cloud_auth_copy(true).1.starts_with("Облачный AI"));
        assert!(missing_cloud_auth_copy(true)
            .1
            .contains("Настройки → AI-провайдеры"));
    }
}
