//! F3 and F6 produce completed tiles. F9, typed and queue questions
//! open their own tile before preparing the prompt off the UI thread.
use super::{
    ai, apply_tile_hwnd_with_monitor, cost_cap_reason, present_tile_window, push_live_tile,
    resolve_route_endpoint, route_needs_mlx, select_recent_labeled, semantic_answer_callback,
    semantic_transcript_context, spawn_mlx_runtime_error, sync_live_tile_registry, to_md_blocks,
    user_turn_markdown, wire_tile_drag, Arc, AskRoute, ComponentHandle, ModelRc, MonitorHint,
    Ordering, OverlayBarBridge, OverlayBarWindow, RuntimeEvents, SharedSlintRuntime, SharedString,
    TileAnswerCallback, TileKind, TileSpec, TileStream, TileWindow, TileWindows, VecModel,
    CONVO_SEQ, TILE_DISPLAY_SEQ,
};
use overlay_backend::semantic_engine::live::SelectedQuestion;
use slint_replay::runtime_state::{lock, until_session_changes};

pub(crate) fn fire_f3_reask(
    bridge: &Arc<OverlayBarBridge>,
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
        if s.capture_stopping {
            return;
        }
        (inputs, s.session_request_scope(), s.session_gen)
    };
    let events = bridge.manual_events(scope.clone());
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
                question: title,
                answer: msg,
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
    run_manual(
        ManualAsk::Reask(inputs),
        &events,
        cfg,
        slint_rt,
        rt_handle,
        scope,
        session_gen,
    );
}

pub(crate) fn fire_f6_manual_spawn(
    bridge: &Arc<OverlayBarBridge>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
) {
    let (cap_usd, cost_free) = {
        let c = cfg.read();
        (c.max_session_cost_usd, c.ai_endpoint(false).is_cost_free())
    };
    let (inputs, scope, session_gen) = {
        let mut s = lock(slint_rt);
        let recent = select_recent_labeled(&s.transcript, 8);
        let last_line = s.transcript.back().cloned();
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
        if s.capture_stopping {
            return;
        }
        (inputs, s.session_request_scope(), s.session_gen)
    };
    let events = bridge.manual_events(scope.clone());
    run_manual(
        ManualAsk::Spawn(inputs),
        &events,
        cfg,
        slint_rt,
        rt_handle,
        scope,
        session_gen,
    );
}

enum ManualAsk {
    Reask(overlay_backend::runtime::ReaskInputs),
    Spawn(overlay_backend::runtime::ManualSpawnInputs),
}

fn run_manual(
    ask: ManualAsk,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    runtime: &SharedSlintRuntime,
    handle: &tokio::runtime::Handle,
    scope: tokio::sync::watch::Receiver<()>,
    generation: u64,
) {
    let events = events.clone();
    let cfg = cfg.clone();
    let runtime = runtime.clone();
    let request = async move {
        let needs_mlx = route_needs_mlx(AskRoute::Text, &cfg.read());
        let resolve = cfg.clone();
        if needs_mlx
            && !matches!(
                tokio::task::spawn_blocking(move || resolve_route_endpoint(
                    AskRoute::Text,
                    &resolve
                ))
                .await,
                Ok(Ok(_))
            )
        {
            spawn_mlx_runtime_error(&events, &cfg);
            return;
        }
        let result = match ask {
            ManualAsk::Reask(inputs) => {
                overlay_backend::runtime::reask_last(events.clone(), cfg, inputs)
                    .await
                    .map(|out| {
                        (
                            out.display_question,
                            out.answer_trimmed,
                            out.cost_microcents_delta,
                        )
                    })
            }
            ManualAsk::Spawn(inputs) => {
                overlay_backend::runtime::manual_spawn_tile(events.clone(), cfg, inputs)
                    .await
                    .map(|out| {
                        (
                            out.display_question,
                            out.answer_trimmed,
                            out.cost_microcents_delta,
                        )
                    })
            }
        };
        if let Some((question, answer, cost)) = result {
            let total = {
                let mut state = lock(&runtime);
                if state.session_gen != generation || state.capture_stopping {
                    return;
                }
                state.session_cost_microcents = state.session_cost_microcents.saturating_add(cost);
                state.last_question = Some(question);
                state.last_answer = Some(answer);
                ai::microcents_to_usd(state.session_cost_microcents)
            };
            events.emit("cost:update", serde_json::json!({ "session_usd": total }));
        }
    };
    handle.spawn(until_session_changes(scope, request));
}

fn nothing_to_reask_copy(is_ru: bool) -> (String, String) {
    let ask = crate::hotkeys::label("f9");
    let reask = crate::hotkeys::label("f3");
    if is_ru {
        (
            format!("Повторный вопрос ({reask})"),
            format!("Пока нечего переспрашивать. Сначала задайте вопрос ({ask}) и дождитесь ответа. Затем нажмите {reask}."),
        )
    } else {
        (
            format!("Re-ask ({reask})"),
            format!("Nothing to re-ask yet. Ask a question first ({ask}) and wait for the answer. Then press {reask}."),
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

fn missing_cloud_auth_copy(is_ru: bool, route: AskRoute, typed: bool) -> (String, String) {
    let action = if typed {
        if is_ru {
            "Текстовый вопрос".to_owned()
        } else {
            "Text question".to_owned()
        }
    } else {
        crate::hotkeys::label(if route == AskRoute::Cloud {
            "sf9"
        } else {
            "f9"
        })
    };
    if is_ru {
        (action, "Проверьте доступ и выбранную модель в разделе «Настройки → AI-провайдеры». Затем повторите вопрос.".into())
    } else {
        (
            action,
            "Check access and the selected model in Settings → AI providers, then ask again."
                .into(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn present_answer_tile(
    tile: &TileWindow,
    route: AskRoute,
    can_reask: bool,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    runtime: &SharedSlintRuntime,
    handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    overlay: &slint::Weak<OverlayBarWindow>,
) {
    tile.set_convo_id(CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32);
    tile.set_followup_busy(true);
    wire_tile_drag(tile);
    super::wire_answer_close(tile, bridge, tiles);
    super::wire_answer_dialog(tile, route, can_reask, bridge, events, runtime, handle);
    present_tile_window(tile);
    apply_tile_hwnd_with_monitor(tile);
    push_live_tile(tiles, tile.clone_strong(), overlay);
    sync_live_tile_registry(runtime, bridge);
}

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
    let (generation, transcript, last_line) = {
        let state = lock(slint_rt);
        if state.capture_stopping
            || semantic
                .as_ref()
                .is_some_and(|s| s.session_gen != state.session_gen)
        {
            return None;
        }
        if typed_question.is_some() {
            (state.session_gen, Vec::new(), None)
        } else {
            let last_line = state
                .transcript
                .iter()
                .rev()
                .find(|line| line.source == overlay_backend::audio::AudioSource::System)
                .or_else(|| state.transcript.back())
                .map(|line| line.text.clone());
            (
                state.session_gen,
                select_recent_labeled(&state.transcript, 8),
                last_line,
            )
        }
    };
    let missing_cloud_auth = {
        let c = cfg.read();
        (!route.has_required_auth(&c))
            .then(|| (c.ui_is_ru(), c.tile_monitor_name.clone(), c.stealth_enabled))
    };
    if let Some((is_ru, preferred_monitor, stealth)) = missing_cloud_auth {
        let (title, answer) = missing_cloud_auth_copy(is_ru, route, typed_question.is_some());
        let monitor = match preferred_monitor.as_deref() {
            Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
            _ => MonitorHint::Auto,
        };
        if let Err(e) = events.spawn_tile_full(
            TileSpec {
                question: title,
                answer,
                source: if route == AskRoute::Cloud {
                    "shift_f9"
                } else if typed_question.is_some() {
                    "text_ask"
                } else {
                    "live_ask"
                }
                .into(),
                is_translation: false,
                highlights: vec![],
                summary_session: None,
            },
            monitor,
            stealth,
            TileKind::Error,
        ) {
            eprintln!("[overlay-host] AI access notice tile spawn failed: {e}");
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
    let initial_prefix = typed_question
        .as_deref()
        .map(user_turn_markdown)
        .unwrap_or_default();
    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&format!(
        "{initial_prefix}{}",
        crate::tile_text::asking_body(tile_is_ru)
    )))));
    present_answer_tile(
        &tile,
        route,
        true,
        bridge,
        events,
        slint_rt,
        rt_handle,
        tiles,
        weak_overlay,
    );
    let (transcript, callback) = match semantic {
        Some(selected) => (selected.transcript, Some(selected.on_answer)),
        None => (transcript, None),
    };
    let replace_f9 = callback.is_none();
    let mut stream = TileStream::new(&tile, bridge, events, slint_rt, generation, None, callback);
    stream.prefix = initial_prefix;
    stream.question = typed_question
        .clone()
        .or(last_line)
        .unwrap_or_else(|| fallback_question(tile_is_ru).to_string());
    stream.remember = replace_f9;
    let (endpoint, context, language, needs_mlx, fast) = {
        let c = cfg.read();
        (
            route.endpoint(&c),
            c.meeting_context.clone(),
            c.response_language.clone(),
            route_needs_mlx(route, &c),
            route.fast_answers(&c),
        )
    };
    let cfg = cfg.clone();
    stream.start(rt_handle, replace_f9, move |mut stream| async move {
        let prepared = tokio::task::spawn_blocking(move || {
            let context =
                overlay_backend::memory::context_for_meeting(&context, typed_question.as_deref());
            let messages = ai::build_live_request(
                &context,
                &language,
                &transcript,
                None,
                typed_question.as_deref(),
                fast,
            );
            let endpoint = if needs_mlx {
                resolve_route_endpoint(route, &cfg)
            } else {
                Ok(endpoint)
            };
            (endpoint, messages)
        })
        .await;
        let Ok((endpoint, messages)) = prepared else {
            return;
        };
        let Ok(endpoint) = endpoint else {
            stream.history = messages;
            stream.mlx_failed();
            return;
        };
        let purpose = if is_text { "text_ask" } else { "live_ask" };
        stream
            .send(endpoint, messages, purpose, route.max_tokens(), fast)
            .await;
    });
    Some(seq as i32)
}

#[cfg(test)]
mod tests {
    use super::{missing_cloud_auth_copy, nothing_to_reask_copy, AskRoute};

    #[test]
    fn the_f3_notice_has_both_ui_languages() {
        assert_eq!(nothing_to_reask_copy(false).0, "Re-ask (F3)");
        assert!(nothing_to_reask_copy(true).1.starts_with("Пока нечего"));
    }

    #[test]
    fn auth_notice_names_only_the_action_that_failed() {
        for ru in [true, false] {
            let (normal, hint) = missing_cloud_auth_copy(ru, AskRoute::Text, false);
            assert_eq!(normal, crate::hotkeys::label("f9"));
            assert!(hint.contains(if ru { "Настройки" } else { "Settings" }));
            let (cloud, _) = missing_cloud_auth_copy(ru, AskRoute::Cloud, false);
            assert_eq!(cloud, crate::hotkeys::label("sf9"));
            let (typed, _) = missing_cloud_auth_copy(ru, AskRoute::Text, true);
            assert!(!typed.contains("F9"));
        }
    }
}
