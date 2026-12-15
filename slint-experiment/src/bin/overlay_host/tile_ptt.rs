//! Push-to-talk (PTT) ask flow carved out of `tile_ask.rs` (the `tile_ask`
//! split — see `docs/overlay-host-modular-structure-current.md`). The 30s
//! lost-pointer-up watchdog (`spawn_ptt_watchdog`), the generic PTT tile-error
//! helper (`ptt_tile_error`), and the per-PTT ask entrypoint (`fire_ptt_ask`)
//! that records + transcribes off the UI thread then streams the answer into
//! its own tile via the independent `PttStreamSink`. Reached from `main`'s
//! hotkey dispatch through the `use tile_ptt::*;` re-export.
//!
//! NOTE (§7): the crate-root symbols this module uses are imported below.
use super::{
    ai, apply_tile_hwnd_with_monitor, audio, classify_ai_error, fire_followup_ask, fire_regenerate,
    grab_hwnd, journal, live_route, markdown, present_tile_window, refresh_open_tiles,
    resolve_route_endpoint, route_needs_mlx, select_recent_labeled, show_mlx_runtime_error, stt,
    toggle_tile_maximize, user_turn_markdown, warn_if_over_cost_cap, wire_copy, wire_escalate,
    wire_speak, wire_tile_drag, wire_voice_followup, Arc, AskRoute, AtomicBool, ComponentHandle,
    Duration, MarkdownBlock, ModelRc, Ordering, OverlayBarBridge, OverlayBarWindow, PttStreamSink,
    RuntimeEvents, SharedSlintRuntime, SharedString, TileWindow, TileWindows, VecModel,
    AI_STREAM_MAX_TOKENS, CONVO_SEQ, TILE_DISPLAY_SEQ,
};
use overlay_backend::config::SttBackendCfg;
/// Phase E6 v42 — hard cap on a push-to-record hold (30 s). Backstop for a
/// lost pointer-up (alt-tab / focus loss mid-hold): without it the record
/// thread would loop forever on the stop flag and the PTT guard would stay
/// stuck, permanently blocking the feature. Forcing `stop` after the cap
/// makes the thread finish + ship its PCM, which the drain timer uses to
/// self-heal the guard.
pub(crate) fn spawn_ptt_watchdog(stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        stop.store(true, Ordering::Release);
    });
}

fn ptt_initial_copy(is_ru: bool) -> (&'static str, &'static str, &'static str, &'static str) {
    if is_ru {
        (
            "Запись",
            "STT · распознаю…",
            "Расшифровка…",
            "голосовой запрос",
        )
    } else {
        (
            "Recording",
            "STT · transcribing…",
            "Transcribing…",
            "push-to-talk",
        )
    }
}

/// Phase E6 v42 — set a PTT tile's body to an error line. Called from the
/// transcribe task (off the UI thread) so it hops back via the event loop;
/// `slint::Weak` is Send, the strong handle is not.
pub(crate) fn ptt_tile_error(weak: slint::Weak<TileWindow>, msg: &str, is_ru: bool) {
    let msg = msg.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(t) = weak.upgrade() {
            t.set_source_label(SharedString::from(if is_ru {
                "STT · ошибка"
            } else {
                "STT · error"
            }));
            t.set_blocks(ModelRc::new(VecModel::from(vec![MarkdownBlock {
                kind: markdown::kind::PARAGRAPH,
                text: SharedString::from(msg.clone()),
                display_text: SharedString::from(msg),
                lang: SharedString::from(""),
                marked: false,
            }])));
        }
    });
}

/// Phase E6 v42 — push-to-talk ask. Given PCM captured while a record
/// button was held, spawn a placeholder tile, then a tokio task that
/// (1) transcribes via Groq, (2) feeds the text as the explicit
/// `user_question` to `ai::build_request` (rolling transcript = context),
/// (3) streams the answer into the tile via the SAME `current_streaming`
/// slot + `ai:event` path as F9. Mirrors `fire_f9_ask` with a transcribe
/// step prepended; F9 itself is untouched.
// Wiring fn: bridge + events + cfg + runtime + tiles + overlay-weak are all
// distinct shared handles this path needs; bundling them into a struct would
// add indirection without clarifying anything. #B1 added the overlay weak.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fire_ptt_ask(
    recording: (audio::AudioSource, Vec<i16>),
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
) {
    let (source, pcm) = recording;
    let ui_is_ru = cfg.read().ui_is_ru();
    let icon = match source {
        audio::AudioSource::Mic => "mic",
        audio::AudioSource::System => "sys",
    };

    // Ignore trivially short holds (<~0.3 s @ 16 kHz mono = 4800 samples).
    if pcm.len() < 4800 {
        eprintln!(
            "[overlay-host] PTT: hold too short ({} samples) — skipping",
            pcm.len()
        );
        // UI-audit 2026-06-13: a SYSTEM hold that came back essentially EMPTY
        // (loopback returned ~0 samples) used to be silent, so "захватить" read
        // as broken. It almost always means nothing was playing OR the selected
        // output device isn't the one currently producing sound. Surface that on
        // the bar instead of nothing. (A short MIC hold stays silent — fat-finger.)
        if matches!(source, audio::AudioSource::System) && pcm.len() < 1600 {
            if let Some(o) = weak_overlay.upgrade() {
                o.set_status_text(SharedString::from(if ui_is_ru {
                    "системный звук не пойман"
                } else {
                    "system audio not captured"
                }));
                o.set_status_tone(crate::ui::StatusTone::Warning);
            }
        }
        return;
    }

    // ===== 1. Sync placeholder tile =====
    let tile = match TileWindow::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[overlay-host] PTT: TileWindow::new failed: {e}");
            return;
        }
    };
    let seq = TILE_DISPLAY_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let (title, source_label, placeholder, trigger) = ptt_initial_copy(ui_is_ru);
    tile.set_sequence(seq as i32);
    tile.set_tile_title(SharedString::from(format!("{icon} {title}")));
    tile.set_source_label(SharedString::from(source_label));
    tile.set_trigger_label(SharedString::from(format!("{icon} {trigger}")));
    tile.set_trigger_tone(crate::ui::TileTone::Red);
    // Phase E6 v45 — PTT answers are continuable dialogs too.
    let convo_id = CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32;
    tile.set_convo_id(convo_id);
    tile.set_followup_busy(true);
    wire_tile_drag(&tile);
    // Plain text, no hourglass glyph (tofu on the skia font fallback).
    tile.set_blocks(ModelRc::new(VecModel::from(vec![MarkdownBlock {
        kind: markdown::kind::PARAGRAPH,
        text: SharedString::from(placeholder),
        display_text: SharedString::from(placeholder),
        lang: SharedString::from(""),
        marked: false,
    }])));
    let weak_close = tile.as_weak();
    let vec_for_close = tiles.clone();
    let weak_overlay_close = weak_overlay.clone();
    let bridge_for_close = bridge.clone();
    tile.on_close_clicked(move || {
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
        if let Some(t) = weak_pin.upgrade() {
            let new = !t.get_pinned();
            t.set_pinned(new);
        }
    });
    let weak_max = tile.as_weak();
    tile.on_maximize_clicked(move || {
        if let Some(t) = weak_max.upgrade() {
            let Ok(hwnd) = grab_hwnd(t.window()) else {
                return;
            };
            toggle_tile_maximize(hwnd, &t);
        }
    });
    // V0.8.1 — per-tile live route (sticky-cloud after 🧠). PTT starts Text.
    let live = live_route(AskRoute::Text);
    // Phase E6 v45 — continue-dialog follow-ups on PTT answer tiles.
    {
        let weak_fu = tile.as_weak();
        let bridge_fu = bridge.clone();
        let events_fu = events.clone();
        let cfg_fu = cfg.clone();
        let slint_rt_fu = slint_rt.clone();
        let rt_handle_fu = rt_handle.clone();
        let live_fu = live.clone();
        tile.on_followup_submitted(move |q| {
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
    // V0.8.0 (Поток D) — 🧠 escalate to cloud; V0.8.1 — flips `live` to Cloud.
    wire_escalate(
        &tile, convo_id, &live, bridge, events, cfg, slint_rt, rt_handle,
    );
    present_tile_window(&tile);
    apply_tile_hwnd_with_monitor(&tile);
    let weak_for_stream = tile.as_weak();
    let weak_for_title = tile.as_weak();
    let tile_id = tile.get_tile_id();
    tiles.borrow_mut().push(tile);
    refresh_open_tiles(weak_overlay, tiles);

    // ===== 2. Independent per-tile streaming (NOT the shared F9 slot) =====
    // Each PTT is a distinct question whose answer must survive a second rapid
    // PTT, so we stream straight into THIS tile via a PttStreamSink (built in
    // the task once `messages` exist) instead of the single `current_streaming`
    // slot. No supersede, no abort — rapid PTTs no longer clobber each other.

    // ===== 3. Snapshot config + rolling transcript (context) =====
    let (meeting_context, response_language, endpoint_hint, needs_mlx, fast) = {
        let c = cfg.read();
        (
            c.meeting_context.clone(),
            c.response_language.clone(),
            c.ai_endpoint(false),
            route_needs_mlx(AskRoute::Text, &c),
            AskRoute::Text.fast_answers(&c),
        )
    };
    let (stt_backend, stt_language, trigger_keywords) = {
        let c = cfg.read();
        (
            c.stt_backend(),
            c.stt_language.clone(),
            c.trigger_keywords.clone(),
        )
    };
    let transcript_lines: Vec<String> = {
        let s = slint_replay::runtime_state::lock(slint_rt);
        select_recent_labeled(&s.transcript, 8)
    };
    let (journal_for_loop, health_for_stream, scope) = {
        let mut s = slint_replay::runtime_state::lock(slint_rt);
        (
            s.journal.clone(),
            s.health.clone(),
            s.session_request_scope(),
        )
    };

    // ===== 5. Spawn transcribe → ask (detached: never stored in ai_task, so a
    // later F9/PTT/followup can't abort it) =====
    let bridge_for_task = bridge.clone();
    let events_inner = events.clone();
    let cfg_for_task = cfg.clone();
    let slint_rt_for_task = slint_rt.clone();
    let weak_cancelled = weak_for_title.clone();
    let request = async move {
        let whisper_prompt = stt::build_whisper_prompt(&trigger_keywords, &meeting_context);
        let result = if matches!(&stt_backend, SttBackendCfg::Cloud { api_key, .. } if api_key.is_empty())
        {
            Err(anyhow::anyhow!("Groq API key not set (Settings → STT)"))
        } else {
            stt::transcribe_once(
                &stt_backend,
                &pcm,
                stt_language.as_deref(),
                whisper_prompt.as_deref(),
            )
            .await
        };
        let question = match result {
            Ok(q) if !q.trim().is_empty() => q.trim().to_string(),
            Ok(_) => {
                ptt_tile_error(
                    weak_for_title.clone(),
                    if ui_is_ru {
                        "Речь не распознана (тишина?)"
                    } else {
                        "Speech was not recognized (silence?)"
                    },
                    ui_is_ru,
                );
                return;
            }
            Err(e) => {
                if let Some(rate_limit) = e.downcast_ref::<overlay_backend::RateLimit>() {
                    ptt_tile_error(
                        weak_for_title.clone(),
                        &slint_replay::app_state::speech_rate_limit_text(*rate_limit, ui_is_ru),
                        ui_is_ru,
                    );
                    return;
                }
                // SECURITY (review C1/nit) — a self-hosted STT backend's error
                // can carry its endpoint URL; show a generic message (the tile
                // is screen-shared). classify_ai_error covers timeout/refused/
                // auth/etc. without echoing any URL.
                ptt_tile_error(
                    weak_for_title.clone(),
                    &format!(
                        "{}: {}",
                        if ui_is_ru {
                            "Ошибка STT"
                        } else {
                            "STT error"
                        },
                        classify_ai_error(&format!("{e:#}"))
                    ),
                    ui_is_ru,
                );
                return;
            }
        };
        let endpoint = if needs_mlx {
            let cfg_for_resolve = cfg_for_task.clone();
            match tokio::task::spawn_blocking(move || {
                resolve_route_endpoint(AskRoute::Text, &cfg_for_resolve)
            })
            .await
            {
                Ok(Ok(endpoint)) => endpoint,
                Ok(Err(())) | Err(_) => {
                    show_mlx_runtime_error(weak_for_title.clone(), ui_is_ru);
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
        // Reflect the recognised question in the tile chrome.
        {
            let q = question.clone();
            let w = weak_for_title.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(t) = w.upgrade() {
                    t.set_tile_title(SharedString::from(
                        slint_replay::app_state::tile_title_line(&q),
                    ));
                    t.set_source_label(SharedString::from(crate::tile_text::asking_label(
                        ui_is_ru,
                    )));
                    t.set_plain_notice(false);
                }
            });
        }
        // Audit (prompt-context): the LLM prompt carries approved memory + profile.
        // The STT (Whisper) prompt above intentionally stays RAW — Whisper's prompt
        // budget shouldn't hold conversational memory. ТЗ 2026-07-06 (A) — the
        // recognised spoken question selects the RELEVANT facts.
        let llm_context =
            overlay_backend::memory::context_for_meeting(&meeting_context, Some(&question));
        let messages = ai::build_live_request(
            &llm_context,
            &response_language,
            &transcript_lines,
            None,
            Some(&question),
            fast,
        );
        // Per-tile sink: streams this answer into THIS PTT tile and, on Done,
        // folds the turn into its conversation (for follow-ups). Carries the
        // sent messages so the fold has full context. Replaces the shared-slot
        // registration — this is what makes rapid PTTs independent.
        let sink: Arc<dyn RuntimeEvents> = Arc::new(PttStreamSink::new(
            bridge_for_task.clone(),
            events_inner.clone(),
            weak_for_stream,
            convo_id,
            user_turn_markdown(&question),
            messages.clone(),
        ));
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
        // Audit D1 — the SAME purpose must tag the paired AiResponse that
        // ask_stream_loop journals (previously hardcoded "live_ask" there).
        let purpose = "ptt_ask";
        if let Some(j) = journal_for_loop.as_ref() {
            j.write(&journal::JournalEvent::AiRequest {
                unix_ms: journal::now_unix_ms(),
                purpose,
                model: &model,
                system_prompt: &sys_full,
                user_prompt: &usr_full,
                attached_screenshot: false,
                input_tokens_est: ((sys_full.chars().count() + usr_full.chars().count()) as u64)
                    / 4,
            });
        }
        // PTT matches other manual asks: warn before a billable call, then proceed.
        warn_if_over_cost_cap(
            &events_inner,
            &cfg_for_task,
            &slint_rt_for_task,
            cost_free,
            "ptt_ask",
        );
        // PTT streams are independent, so each owns its own cost closure.
        let rt_for_cost = slint_rt_for_task.clone();
        let cost_apply: overlay_backend::runtime::CostApplyFn = Box::new(move |micro| {
            // Local, Codex and the owner's P100 subscription are free; billed
            // cloud is unchanged.
            let micro = if cost_free { 0 } else { micro };
            let mut state = slint_replay::runtime_state::lock(&rt_for_cost);
            state.session_cost_microcents = state.session_cost_microcents.saturating_add(micro);
            overlay_backend::ai::microcents_to_usd(state.session_cost_microcents)
        });
        let t0 = std::time::Instant::now();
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
            sink,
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
    let task = rt_handle.spawn(async move {
        if slint_replay::runtime_state::until_session_changes(scope, request)
            .await
            .is_none()
        {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(tile) = weak_cancelled.upgrade() {
                    tile.set_source_label(SharedString::from(if ui_is_ru {
                        "ai · прервано (сессия изменена)"
                    } else {
                        "ai · interrupted (session changed)"
                    }));
                    tile.set_followup_busy(false);
                }
            });
        }
    });
    super::register_tile_stream(tile_id, task.abort_handle());
}

#[cfg(test)]
mod tests {
    use super::ptt_initial_copy;

    #[test]
    fn ptt_initial_copy_has_both_ui_languages() {
        assert_eq!(
            ptt_initial_copy(false),
            (
                "Recording",
                "STT · transcribing…",
                "Transcribing…",
                "push-to-talk"
            )
        );
        assert_eq!(
            ptt_initial_copy(true),
            (
                "Запись",
                "STT · распознаю…",
                "Расшифровка…",
                "голосовой запрос"
            )
        );
    }
}
