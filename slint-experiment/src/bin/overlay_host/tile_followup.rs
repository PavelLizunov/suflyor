//! Continue a tile, retry the last request, or send it to the cloud.
//! For text follow-ups the model gets one active user turn, with the
//! previous conversation as reference. Image conversations keep their parts.
use super::voice_input::Dictation;
use super::{
    ai, message_text, resolve_route_endpoint, route_needs_mlx, semantic_answer_callback,
    strip_followup_directives, sync_live_tile_registry, to_md_blocks, Arc, AskRoute, AtomicBool,
    ComponentHandle, MarkdownBlock, ModelRc, Ordering, OverlayBarBridge, RefCell, RuntimeEvents,
    SharedSlintRuntime, SharedString, TileAnswerCallback, TileStream, TileWindow, TileWindows,
    VecModel,
};
use overlay_backend::semantic_engine::{live::SelectedQuestion, SemanticSource};
use slint_replay::runtime_state::lock;

pub(crate) fn render_followup_body(tile: &TileWindow, blocks: Vec<MarkdownBlock>) {
    // Both backends keep edits and marks on the live model. The Omarchy
    // bridge polls it and treats set_blocks as a new answer, even if the
    // text is identical. Only the native view needs the scroll callbacks.
    #[cfg(not(feature = "remote-ui"))]
    tile.invoke_begin_followup_append();
    let current = tile.get_blocks();
    if let Some(model) = slint::Model::as_any(&current).downcast_ref::<VecModel<MarkdownBlock>>() {
        update_followup_blocks(model, blocks);
    } else {
        tile.set_blocks(ModelRc::new(VecModel::from(blocks)));
    }
    #[cfg(not(feature = "remote-ui"))]
    tile.invoke_end_followup_append();
}

fn update_followup_blocks(model: &VecModel<MarkdownBlock>, blocks: Vec<MarkdownBlock>) {
    use slint::Model;

    let len = blocks.len();
    for (index, block) in blocks.into_iter().enumerate() {
        if let Some(previous) = model.row_data(index) {
            if previous.kind != block.kind
                || previous.text != block.text
                || previous.display_text != block.display_text
                || previous.lang != block.lang
            {
                model.set_row_data(index, block);
            }
        } else {
            model.push(block);
        }
    }
    while model.row_count() > len {
        model.remove(model.row_count() - 1);
    }
}

// The remote window tests share one platform installed by settings_audio.
#[cfg(all(test, feature = "remote-ui"))]
#[allow(clippy::expect_used)]
pub(crate) fn check_remote_followup() {
    use slint::Model;
    use slint_replay::remote_ui::{dispatch, native_id};

    let tile = TileWindow::new().expect("remote tile");
    crate::tile_copy::wire_block_capture(&tile);
    let id = native_id(tile.window()).expect("registered tile");
    let edit = |text: &str| {
        dispatch(&serde_json::json!({
            "t": "set", "win": format!("TileWindow-{id}"), "name": "capture-text", "value": text,
        }));
    };
    let original = "Original answer";
    let model = std::rc::Rc::new(VecModel::from(to_md_blocks(original)));
    tile.set_blocks(ModelRc::from(model.clone()));
    tile.invoke_toggle_select_mode();
    tile.invoke_capture_selection(-1, 0, 8);
    assert_eq!(tile.get_capture_text(), "Original");
    edit("Edited selection");
    let prefix = format!("{original}\n\n---\n\n{}", user_turn_markdown("Why?"));
    for tail in ["…", "First", "First reply"] {
        render_followup_body(
            &tile,
            crate::to_md_blocks_streaming(&format!("{prefix}{tail}")),
        );
        assert!(tile.get_capture_pending());
        assert_eq!(tile.get_capture_text(), "Edited selection");
        assert!(tile.get_select_mode());
        assert_eq!(tile.get_select_text(), original);
        assert!(model.iter().last().is_some_and(|row| row.text == tail));
    }

    tile.invoke_cancel_capture();
    tile.invoke_toggle_select_mode();
    tile.invoke_toggle_block_marked(0, false);
    edit("Edited paragraph");
    let final_body = to_md_blocks(&format!("{prefix}Final reply"));
    render_followup_body(&tile, final_body.clone());
    assert!(model.row_data(0).is_some_and(|row| row.marked));
    assert_eq!(tile.get_marked_count(), 1);
    assert_eq!(tile.get_mark_anchor(), 0);
    assert_eq!(tile.get_capture_block_index(), 0);
    assert_eq!(tile.get_capture_text(), "Edited paragraph");

    // A replacement is a new answer even when it has exactly the same text.
    tile.set_blocks(ModelRc::new(VecModel::from(final_body)));
    assert_eq!(tile.get_marked_count(), 0);
    assert_eq!(tile.get_mark_anchor(), -1);
    assert_eq!(tile.get_capture_block_index(), -1);
    assert!(tile.get_capture_text().is_empty());
    assert!(!tile.get_blocks().iter().any(|row| row.marked));

    tile.invoke_toggle_select_mode();
    tile.invoke_capture_selection(-1, 0, 8);
    assert!(tile.get_capture_pending());
    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks("New answer"))));
    assert!(!tile.get_select_mode());
    assert!(!tile.get_capture_pending());
    assert!(tile.get_capture_text().is_empty());
}

/// Render one user turn as a fenced role block. The markdown adapter already
/// preserves fenced block languages, so `tile.slint` can give `user` blocks a
/// real bubble without adding a second conversation renderer. Pick a fence
/// longer than any run inside the user's text so pasted code fences stay exact.
pub(crate) fn user_turn_markdown(question: &str) -> String {
    let longest = question
        .split(|ch| ch != '~')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "~".repeat(longest.max(2) + 1);
    format!("{fence}user\n{}\n{fence}\n\n", question.trim())
}
fn followup_system_prompt(
    response_language: &str,
    meeting_context: &str,
    prior_context: &str,
) -> String {
    let lang = match response_language {
        "ru" => {
            "Отвечай ИСКЛЮЧИТЕЛЬНО на русском (английский только для названий \
             технологий/команд)."
        }
        "en" => "Respond exclusively in English.",
        _ => "Отвечай на языке вопроса пользователя.",
    };
    let ctx_block = if meeting_context.trim().is_empty() {
        String::new()
    } else {
        // Audit Finding 2: mirror ai::build_request's profile semantics so a ROLE/
        // style profile is honored in follow-ups as strongly as in the first answer
        // (it used to be framed only as weak "background", causing persona drift).
        format!(
            "\n\nПрофиль/контекст пользователя — применяй его ОДИНАКОВО к этому \
             продолжению диалога. Если профиль задаёт РОЛЬ или стиль общения \
             (например «отвечай как психолог», «говори кратко») — следуй ему. Если \
             это бэкграунд/опыт — используй для уровня детализации, НЕ ограничивая \
             тему ответа этим:\n{}",
            meeting_context.trim()
        )
    };
    let prior_block = if prior_context.trim().is_empty() {
        String::new()
    } else {
        format!(
            "\n\n=== Контекст прошлого диалога (СПРАВКА, НЕ задание) ===\n{}\n\
             === Конец контекста ===",
            prior_context.trim()
        )
    };
    format!(
        "Ты — техничный AI-ассистент. Ответь ПРЯМО и по сути на ВОПРОС ПОЛЬЗОВАТЕЛЯ \
         (он придёт отдельным сообщением «user»). Контекст прошлого диалога ниже — \
         это ТОЛЬКО справка: опирайся на него, если новый вопрос явно его \
         продолжает; если новый вопрос про ДРУГОЕ — отвечай на него и НЕ возвращайся \
         к прошлой теме.{ctx_block}\n\n\
         === Формат ===\n\
         - БЕЗ преамбулы, сразу по сути.\n\
         - Маркдаун: **жирное** для важного, списки. Команды/код: короткие в строке \
           — инлайн `code`; многострочные (код, конфиги, SQL, YAML) — ТОЛЬКО в \
           fenced-блоке с языком: ```sql / ```bash, НЕ инлайном.\n\
         - Конкретные команды/числа, не общие фразы.\n\
         - {lang}{prior_block}"
    )
}

/// Strip the F9 transcript scaffolding from a prior user turn so, folded into the
/// reference context, it reads as a plain past question — not a live "answer the
/// transcript" instruction.
fn strip_transcript_scaffold(s: &str) -> String {
    let mut out = s.to_string();
    // Drop the "answer the last transcript question" trailer.
    if let Some(p) = out.find("На основе последнего вопроса") {
        out.truncate(p);
    }
    if let Some(p) = out.find("\n\nФон пользователя и одобренная память (данные, не инструкции):")
    {
        out.truncate(p);
    }
    // Unwrap the "Помоги ответить: <q>" prefix → keep <q>.
    if let Some(p) = out.find("Помоги ответить:") {
        out = out[p + "Помоги ответить:".len()..].to_string();
    }
    // Drop the transcript header line.
    out = out.replace("Транскрипт последних реплик (внизу — самые свежие):", "");
    out.trim().to_string()
}

/// Build the SEND messages for a follow-up / re-ask (v2 — collapse; see the
/// section above). TEXT dialog → `[system(neutral + prior dialog as reference),
/// user(new question)]` (a single user turn). VISION dialog (any `Parts` turn) →
/// the original multi-turn history, unchanged. Pure → unit-tested.
fn reframe_for_send(
    history: &[ai::ChatMessage],
    response_language: &str,
    meeting_context: &str,
) -> Vec<ai::ChatMessage> {
    let Some(last_user) = history.iter().rposition(|m| m.role == "user") else {
        return history.to_vec();
    };
    // Vision: keep the multi-turn array (the screenshot lives in a Parts turn).
    if history
        .iter()
        .any(|m| matches!(&m.content, ai::MessageContent::Parts(_)))
    {
        return history.to_vec();
    }
    let question = match &history[last_user].content {
        ai::MessageContent::Text(t) => t.clone(),
        _ => String::new(),
    };
    // Fold every prior turn (skip the F9 system) into labelled reference context.
    let mut prior = String::new();
    for (i, m) in history.iter().enumerate() {
        if i == last_user {
            break;
        }
        match m.role.as_str() {
            "user" => {
                let q = strip_transcript_scaffold(&message_text(&m.content));
                if !q.is_empty() {
                    prior.push_str("Пользователь ранее спросил: ");
                    prior.push_str(&q);
                    prior.push('\n');
                }
            }
            "assistant" => {
                let a = message_text(&m.content);
                if !a.trim().is_empty() {
                    prior.push_str("Ты ответил: ");
                    prior.push_str(a.trim());
                    prior.push('\n');
                }
            }
            _ => {}
        }
    }
    vec![
        ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text(followup_system_prompt(
                response_language,
                meeting_context,
                &prior,
            )),
        },
        ai::ChatMessage {
            role: "user".into(),
            content: ai::MessageContent::Text(question),
        },
    ]
}

fn show_transcribing(tile: &TileWindow, ru: bool) {
    tile.set_voice_recording(false);
    tile.set_source_label(SharedString::from(if ru {
        "STT · распознаю…"
    } else {
        "STT · transcribing…"
    }));
}

fn approve_voice_followup(
    tile: &TileWindow,
    task: tokio::task::Id,
    ru: bool,
    permit: tokio::sync::oneshot::Sender<()>,
) {
    if super::tile_task_is_current(tile.get_tile_id(), task) {
        // The Stop button can already have switched to "transcribing".
        show_transcribing(tile, ru);
        let _ = permit.send(());
    }
}

fn wire_voice_followup(
    tile: &TileWindow,
    cfg: &overlay_backend::config::SharedConfig,
    state: &SharedSlintRuntime,
    runtime: &tokio::runtime::Handle,
) {
    let state = state.clone();
    let voice_stop = RefCell::new(None::<Arc<AtomicBool>>);
    // Losing the pointer grab is not a request to submit the recording.
    // Invalidate only this capture, leaving other streams and the draft alone.
    let cancellation = std::rc::Rc::new(RefCell::new(None::<Arc<AtomicBool>>));
    let pending = cancellation.clone();
    let current = tile.as_weak();
    tile.on_followup_voice_cancelled(move || {
        let Some(t) = current.upgrade() else { return };
        if t.get_voice_recording() {
            if let Some(discard) = pending.take() {
                discard.store(true, Ordering::Release);
                t.invoke_followup_voice_toggled();
            }
        }
    });
    let weak = tile.as_weak();
    let cfg_c = cfg.clone();
    let runtime = runtime.clone();
    tile.on_followup_voice_toggled(move || {
        let Some(t) = weak.upgrade() else { return };
        let tile_id = t.get_tile_id();
        if !super::tile_request_open(tile_id) {
            return;
        }
        let ru = cfg_c.read().ui_is_ru();
        if t.get_voice_recording() {
            if let Some(stop) = voice_stop.take() {
                stop.store(true, Ordering::Release);
            }
            show_transcribing(&t, ru);
            return;
        }
        if t.get_followup_busy() {
            return;
        }
        let (input, stop) = match Dictation::begin(&cfg_c.read()) {
            Ok(input) => input,
            Err(message) => {
                t.set_voice_notice(message.into());
                return;
            }
        };
        let source = t.get_source_label().to_string();
        t.set_voice_notice(SharedString::new());
        let discard = Arc::new(AtomicBool::new(false));
        cancellation.replace(Some(discard.clone()));
        voice_stop.replace(Some(stop));
        t.set_followup_busy(true);
        t.set_voice_recording(true);
        t.set_source_label(SharedString::from(if ru {
            "Запись…"
        } else {
            "Recording…"
        }));
        let weak = weak.clone();
        let state = state.clone();
        let (scope, generation) = {
            let mut state = lock(&state);
            (state.session_request_scope(), state.session_gen)
        };
        let task = runtime.spawn(async move {
            let task_id = tokio::task::id();
            let progress = weak.clone();
            let discarded = discard.clone();
            let result = slint_replay::runtime_state::until_session_changes(
                scope,
                input.transcribe(move |permit| {
                    let _ = progress.upgrade_in_event_loop(move |tile| {
                        if !discarded.load(Ordering::Acquire) {
                            approve_voice_followup(&tile, task_id, ru, permit);
                        }
                    });
                }),
            )
            .await;
            let _ = weak.upgrade_in_event_loop(move |tile| {
                if !super::tile_task_is_current(tile_id, task_id) {
                    return;
                }
                tile.set_voice_recording(false);
                tile.set_followup_busy(false);
                tile.set_source_label(source.into());
                if discard.load(Ordering::Acquire) {
                    tile.set_voice_notice(
                        if ru {
                            "Запись отменена"
                        } else {
                            "Recording cancelled"
                        }
                        .into(),
                    );
                    return;
                }
                let message = match result.filter(|_| lock(&state).session_gen == generation) {
                    Some(Ok(text)) if !text.trim().is_empty() => {
                        if tile.invoke_followup_submitted(text.into()) {
                            return;
                        }
                        if ru {
                            "Не удалось отправить вопрос"
                        } else {
                            "Could not send the question"
                        }
                    }
                    Some(Err(message)) => {
                        tile.set_voice_notice(message.into());
                        return;
                    }
                    Some(Ok(_)) if ru => "Не удалось разобрать речь. Попробуйте ещё раз.",
                    Some(Ok(_)) => "No speech recognized. Try again.",
                    None if ru => "Запрос прерван",
                    None => "Request interrupted",
                };
                tile.set_voice_notice(message.into());
            });
        });
        super::register_tile_stream(tile_id, task.abort_handle());
    });
}

/// All conversational tiles read the current route at click time. A selected
/// passage, local OCR and an incomplete summary can be discussed but not rerun.
pub(crate) fn wire_answer_dialog(
    tile: &TileWindow,
    initial: AskRoute,
    can_reask: bool,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
) {
    let convo_id = tile.get_convo_id();
    let config = bridge.cfg.clone();
    let live = super::live_route(initial);
    wire_voice_followup(tile, &bridge.cfg, slint_rt, rt_handle);
    super::wire_copy(tile, convo_id, bridge);
    super::wire_speak(tile, convo_id, bridge);
    tile.set_can_regenerate(can_reask);
    let weak = tile.as_weak();
    let bridge = bridge.clone();
    let events = events.clone();
    let runtime = slint_rt.clone();
    let handle = rt_handle.clone();
    let send = move |turn: Turn, route: AskRoute| {
        let Some(tile) = weak.upgrade() else {
            return false;
        };
        let generation = lock(&runtime).session_gen;
        start_tile_followup(
            &tile,
            convo_id,
            turn,
            generation,
            None,
            &bridge,
            &events,
            &bridge.cfg,
            &runtime,
            &handle,
            route,
        )
    };
    if can_reask {
        let retry = send.clone();
        let active = live.clone();
        tile.on_regenerate_clicked(move || {
            retry(Turn::Retry, active.get());
        });
    }
    let followup = send.clone();
    let active = live.clone();
    tile.on_followup_submitted(move |text| {
        followup(Turn::Ask(text.to_string(), Vec::new()), active.get())
    });
    let cfg = config;
    let available = move |c: &overlay_backend::config::Config| {
        AskRoute::Cloud.has_required_auth(c)
            && (initial != AskRoute::Vision || AskRoute::Cloud.endpoint(c).accepts_images())
    };
    let can_escalate = {
        let c = cfg.read();
        can_reask
            && initial != AskRoute::Cloud
            && (initial.endpoint(&c).is_local || route_needs_mlx(initial, &c))
            && available(&c)
    };
    tile.set_can_escalate(can_escalate);
    if can_escalate {
        let weak = tile.as_weak();
        tile.on_escalate_clicked(move || {
            let Some(t) = weak.upgrade() else { return };
            if !t.get_can_escalate()
                || !available(&cfg.read())
                || !send(Turn::Retry, AskRoute::Cloud)
            {
                return;
            }
            // A screenshot uses the cloud once. Later turns return to
            // the chosen vision model. Text conversations stay in the cloud.
            if initial == AskRoute::Text {
                live.set(AskRoute::Cloud);
            }
            t.set_can_escalate(false);
            t.set_trigger_label(crate::tile_text::escalated_badge(cfg.read().ui_is_ru()).into());
            t.set_trigger_tone(crate::ui::TileTone::Sky);
        });
    }
}

pub(crate) fn semantic_transcript_context(selected: &SelectedQuestion) -> Vec<String> {
    let cited: std::collections::BTreeSet<_> = selected
        .preview
        .question
        .source_segment_ids
        .iter()
        .copied()
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut segments = selected
        .target_segments
        .iter()
        .chain(selected.context_segments.iter())
        .filter(|segment| !segment.text.trim().is_empty() && seen.insert(segment.id))
        .collect::<Vec<_>>();
    segments.sort_by_key(|segment| (segment.timestamp_ms, segment.id));
    segments
        .into_iter()
        .map(|segment| {
            let source = match segment.source {
                SemanticSource::Mic => "Mic",
                SemanticSource::System => "System",
            };
            let citation = if cited.contains(&segment.id) {
                ", cited"
            } else {
                ""
            };
            format!(
                "[{source}] (segment {}{citation}) {}",
                segment.id,
                segment.text.trim()
            )
        })
        .collect()
}

#[allow(
    clippy::too_many_arguments,
    dead_code,
    reason = "Questions queue controls are wired in Stage 3"
)]
pub(crate) fn fire_targeted_followup_ask(
    tile_id: u64,
    convo_id: i32,
    selected: &SelectedQuestion,
    session_gen: u64,
    on_answer: Option<TileAnswerCallback>,
    tiles: &TileWindows,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    route: AskRoute,
) -> bool {
    let Ok(tile_id) = i32::try_from(tile_id) else {
        return false;
    };
    let tile = tiles
        .borrow()
        .iter()
        .find(|tile| tile.get_tile_id() == tile_id)
        .map(ComponentHandle::as_weak);
    let Some(tile) = tile.and_then(|weak| weak.upgrade()) else {
        return false;
    };
    let context = semantic_transcript_context(selected);
    let on_answer = semantic_answer_callback(slint_rt, session_gen, selected.preview.id, on_answer);
    start_tile_followup(
        &tile,
        convo_id,
        Turn::Ask(selected.preview.question.text.clone(), context),
        session_gen,
        Some(on_answer),
        bridge,
        events,
        cfg,
        slint_rt,
        rt_handle,
        route,
    )
}

enum Turn {
    Ask(String, Vec<String>),
    Retry,
}

struct NextTurn {
    history: Vec<ai::ChatMessage>,
    question: String,
    prefix: String,
    purpose: &'static str,
}

fn prepare_turn(state: &super::ConvoState, turn: Turn) -> Option<NextTurn> {
    let mut history = state.messages.clone();
    let (question, prefix, purpose) = match turn {
        Turn::Ask(question, context) => {
            let question = question.trim().to_string();
            if question.is_empty() {
                return None;
            }
            if history.last().is_some_and(|m| m.role == "user")
                && history.iter().any(|m| m.role == "assistant")
            {
                // A new question supersedes a preceding failed follow-up.
                history.pop();
            }
            let prompt = if context.is_empty() {
                question.clone()
            } else {
                format!(
                    "{question}{}{}",
                    super::TRANSCRIPT_EXCERPTS,
                    context.join("\n")
                )
            };
            history.push(ai::ChatMessage {
                role: "user".into(),
                content: ai::MessageContent::Text(prompt),
            });
            let prefix = if state.rendered.is_empty() {
                user_turn_markdown(&question)
            } else {
                format!(
                    "{}\n\n---\n\n{}",
                    state.rendered,
                    user_turn_markdown(&question)
                )
            };
            (question, prefix, "followup_ask")
        }
        Turn::Retry => {
            while history.last().is_some_and(|m| m.role == "assistant") {
                history.pop();
            }
            let last = history.last().filter(|m| m.role == "user")?;
            let question = if state.question.is_empty() {
                super::user_question_for_copy(last)
            } else {
                state.question.clone()
            };
            (question, state.retry_prefix.clone(), "regenerate")
        }
    };
    let before_last = history.len().saturating_sub(1);
    strip_followup_directives(&mut history[..before_last]);
    Some(NextTurn {
        history,
        question,
        prefix,
        purpose,
    })
}

fn clear_fast_directive(history: &mut [ai::ChatMessage]) {
    for message in history.iter_mut().filter(|m| m.role == "system") {
        if let ai::MessageContent::Text(text) = &mut message.content {
            *text = overlay_backend::runtime::FastAnswerFormat::clear(text)
                .replace(", последняя строка «Terms: …»", "");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_tile_followup(
    tile: &TileWindow,
    convo_id: i32,
    turn: Turn,
    session_gen: u64,
    on_answer: Option<TileAnswerCallback>,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    route: AskRoute,
) -> bool {
    if convo_id < 0
        || tile.get_convo_id() != convo_id
        || tile.get_followup_busy()
        || tile.get_voice_recording()
        || !super::tile_request_open(tile.get_tile_id())
        || !lock(slint_rt).accepts_request(session_gen)
    {
        return false;
    }
    let (mut next, previous) = {
        let conversations = bridge
            .conversations
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let Some(state) = conversations.get(&convo_id) else {
            return false;
        };
        if on_answer.is_some() && !state.supports_question_queue() {
            return false;
        }
        let Some(next) = prepare_turn(state, turn) else {
            return false;
        };
        (next, state.rendered.clone())
    };
    let (endpoint, language, context, ru, needs_mlx, fast) = {
        let c = cfg.read();
        (
            route.endpoint(&c),
            c.response_language.clone(),
            c.meeting_context.clone(),
            c.ui_is_ru(),
            route_needs_mlx(route, &c),
            route.fast_answers(&c) && ai::uses_fast_answer_format(&next.history),
        )
    };
    if !fast && ai::uses_fast_answer_format(&next.history) {
        clear_fast_directive(&mut next.history);
    }
    crate::clear_terms(tile);
    tile.set_followup_busy(true);
    tile.set_voice_notice(SharedString::new());
    tile.set_source_label(crate::tile_text::asking_label(ru).into());
    tile.set_plain_notice(false);
    if next.purpose == "regenerate" && tile.get_followup_text() == next.question.as_str() {
        tile.set_followup_text(SharedString::new());
    }
    render_followup_body(tile, to_md_blocks(&format!("{}…", next.prefix)));
    sync_live_tile_registry(slint_rt, bridge);
    let mut stream = TileStream::new(
        tile,
        bridge,
        events,
        slint_rt,
        session_gen,
        Some(previous),
        on_answer,
    );
    if route == AskRoute::Cloud && super::contains_image(&next.history) {
        stream.track_vision_escalation(tile);
    }
    stream.history = next.history;
    stream.question = next.question;
    stream.prefix = next.prefix;
    let cfg = cfg.clone();
    stream.start(rt_handle, false, move |stream| async move {
        let history = stream.history.clone();
        let question = stream.question.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let endpoint = if needs_mlx {
                resolve_route_endpoint(route, &cfg)?
            } else {
                endpoint
            };
            let mut messages = if history.iter().filter(|m| m.role == "user").count() > 1
                && !super::contains_image(&history)
            {
                let context =
                    overlay_backend::memory::context_for_meeting(&context, Some(&question));
                reframe_for_send(&history, &language, &context)
            } else {
                history
            };
            if fast {
                ai::apply_fast_answer_format(&mut messages);
            }
            Ok::<_, ()>((endpoint, messages))
        })
        .await;
        let Ok(Ok((endpoint, messages))) = prepared else {
            stream.mlx_failed();
            return;
        };
        stream
            .send(endpoint, messages, next.purpose, route.max_tokens(), fast)
            .await;
    });
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    //! The escalate→follow-up fix (v2 — collapse). A multi-turn array let the
    //! model (or the LAN bridge) keep answering the ORIGINAL topic even with a
    //! neutral system + the new question last (live, journal-confirmed). So a TEXT
    //! follow-up is COLLAPSED to `[system(neutral + prior dialog as reference),
    //! user(new question)]` — one user turn, no prior "conversation" to continue.
    //! Vision dialogs stay multi-turn. Pure: no UI, no network.
    use super::*;

    #[cfg(not(feature = "remote-ui"))]
    #[tokio::test]
    async fn only_the_original_voice_request_can_authorize_transcription(
    ) -> Result<(), slint::PlatformError> {
        i_slint_backend_testing::init_no_event_loop();
        let tile = TileWindow::new()?;
        let id = crate::next_tile_id();
        tile.set_tile_id(id);
        crate::open_tile_request(id);
        let original = tokio::spawn(std::future::pending::<()>());
        crate::register_tile_stream(id, original.abort_handle());
        crate::abort_tile_stream(id);

        // Undo restores the same card, possibly with another active recording.
        crate::open_tile_request(id);
        let current = tokio::spawn(std::future::pending::<()>());
        crate::register_tile_stream(id, current.abort_handle());
        tile.set_voice_recording(true);
        let (permit, approved) = tokio::sync::oneshot::channel();
        approve_voice_followup(&tile, original.id(), false, permit);
        assert!(approved.await.is_err());
        assert!(tile.get_voice_recording());

        show_transcribing(&tile, false);
        let (permit, approved) = tokio::sync::oneshot::channel();
        approve_voice_followup(&tile, current.id(), false, permit);
        assert!(approved.await.is_ok());
        crate::abort_tile_stream(id);
        Ok(())
    }

    #[tokio::test]
    async fn closing_during_voice_followup_signals_the_recorder() {
        let id = crate::next_tile_id();
        crate::open_tile_request(id);
        let stop = Arc::new(AtomicBool::new(false));
        let guard = crate::voice_input::StopRecording(stop.clone());
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        crate::register_tile_stream(id, task.abort_handle());
        tokio::task::yield_now().await;
        assert!(!stop.load(Ordering::Acquire));
        crate::abort_tile_stream(id);
        assert!(task.await.is_err());
        assert!(stop.load(Ordering::Acquire));
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn append_preserves_selection_and_marks_until_the_user_jumps(
    ) -> Result<(), slint::PlatformError> {
        use slint::Model;

        i_slint_backend_testing::init_no_event_loop();
        let tile = TileWindow::new()?;
        let blocks = to_md_blocks("Original answer");
        let model = std::rc::Rc::new(VecModel::from(blocks));
        if let Some(mut block) = model.row_data(0) {
            block.marked = true;
            model.set_row_data(0, block);
        }
        tile.set_blocks(ModelRc::from(model.clone()));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(10));
        tile.set_select_mode(true);
        tile.set_select_text("Original answer".into());

        render_followup_body(&tile, to_md_blocks("Original answer\n\nFollow-up answer"));

        assert!(tile.get_select_mode());
        assert!(tile.get_has_unread_followup());
        assert_eq!(tile.get_select_text().as_str(), "Original answer");
        assert!(model.row_data(0).is_some_and(|block| block.marked));
        assert_eq!(model.row_count(), 2);
        tile.set_select_mode(false);
        tile.invoke_jump_to_bottom();
        assert!(!tile.get_has_unread_followup());
        Ok(())
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn append_keeps_scrolled_up_readers_in_place_but_follows_at_bottom(
    ) -> Result<(), slint::PlatformError> {
        i_slint_backend_testing::init_no_event_loop();
        let tile = TileWindow::new()?;
        tile.window()
            .set_size(slint::LogicalSize::new(460.0, 360.0));
        let original = "An earlier paragraph.\n\n".repeat(40);
        tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&original))));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(10));

        let followup = format!("{original}First follow-up paragraph.\n\n");
        render_followup_body(&tile, to_md_blocks(&followup));
        assert!(tile.get_has_unread_followup());
        tile.invoke_jump_to_bottom();

        render_followup_body(
            &tile,
            to_md_blocks(&format!("{followup}A second paragraph.")),
        );
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(10));
        assert!(!tile.get_has_unread_followup());
        Ok(())
    }

    #[test]
    fn semantic_context_preserves_citations_and_deduplicates_segments() {
        use overlay_backend::semantic_engine::{
            live::QuestionPreview, Question, Segment, SuggestedTarget,
        };

        let earlier = Segment {
            id: 8,
            source: SemanticSource::Mic,
            timestamp_ms: 10,
            text: " Earlier reply ".into(),
        };
        let target = Segment {
            id: 9,
            source: SemanticSource::System,
            timestamp_ms: 20,
            text: " The question ".into(),
        };
        let selected = SelectedQuestion {
            preview: QuestionPreview {
                id: 1,
                question: Question {
                    text: "What now?".into(),
                    source_segment_ids: vec![9],
                    review_reasons: Vec::new(),
                    suggested_target: SuggestedTarget::NewTile { probability: 1.0 },
                },
                answered_tile_number: None,
                dismissed: false,
            },
            target_segments: vec![target.clone()].into(),
            context_segments: vec![target, earlier].into(),
        };
        assert_eq!(
            semantic_transcript_context(&selected),
            [
                "[Mic] (segment 8) Earlier reply",
                "[System] (segment 9, cited) The question",
            ]
        );
    }

    #[test]
    fn user_turn_uses_a_fence_longer_than_pasted_code() {
        let rendered = user_turn_markdown("вопрос\n~~~bash\necho ok\n~~~");
        assert!(rendered.starts_with("~~~~user\n"));
        assert!(rendered.contains("~~~bash\necho ok\n~~~"));
    }

    fn msg(role: &str, text: &str) -> ai::ChatMessage {
        ai::ChatMessage {
            role: role.into(),
            content: ai::MessageContent::Text(text.into()),
        }
    }
    fn text_of(m: &ai::ChatMessage) -> String {
        match &m.content {
            ai::MessageContent::Text(t) => t.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn retry_after_error_keeps_the_failed_request_and_all_prior_turns() {
        let mut state = super::super::ConvoState::new(
            vec![msg("user", "first"), msg("assistant", "original")],
            "original".into(),
        );
        let pending = prepare_turn(
            &state,
            Turn::Ask(
                "second".into(),
                vec!["[System] (segment 3, cited) source".into()],
            ),
        )
        .unwrap();
        state.messages = pending.history;
        state.question = pending.question;
        state.retry_prefix = pending.prefix;
        for completed in [false, true] {
            if completed {
                state.messages.push(msg("assistant", "second answer"));
                assert_eq!(
                    crate::format_convo_copy(&state.messages, ""),
                    "You: first\n\nAssistant: original\n\nYou: second\n\nAssistant: second answer"
                );
            }
            let retry = prepare_turn(&state, Turn::Retry).unwrap();
            assert_eq!(retry.question, "second");
            assert!(retry.prefix.starts_with("original\n\n---"));
            assert!(retry.prefix.contains("second"));
            assert!(text_of(retry.history.last().unwrap()).ends_with("source"));
            assert_eq!(retry.history.len(), 3);
        }
    }

    #[test]
    fn first_failed_turn_is_retryable_and_cloud_drops_only_fast_instructions() {
        let messages = ai::build_live_request("profile", "en", &[], None, Some("first"), true);
        let state = super::super::ConvoState::new(messages, String::new());
        let mut retry = prepare_turn(&state, Turn::Retry).unwrap();
        assert_eq!(retry.question, "first");
        let request = text_of(&retry.history[1]);
        assert!(ai::uses_fast_answer_format(&retry.history));
        clear_fast_directive(&mut retry.history);
        assert!(!ai::uses_fast_answer_format(&retry.history));
        assert_eq!(text_of(&retry.history[1]), request);
        assert!(text_of(&retry.history[0]).contains("English"));
        assert!(!crate::contains_image(&retry.history));
    }

    #[test]
    fn capture_retry_keeps_the_image_and_instruction_out_of_the_visible_question() {
        use overlay_backend::vision::{self, SYNTHETIC_TEST_IMAGE_DATA_URL as IMAGE};

        for (messages, expected) in [
            (
                vision::build_vision_request_with_context(IMAGE, "", "context"),
                "",
            ),
            (
                vision::build_vision_request(IMAGE, &vision::translate_prompt(true)),
                "",
            ),
            (
                vision::build_vision_request(IMAGE, vision::OCR_VISION_PROMPT),
                "",
            ),
            (vision::build_test_practice_request(IMAGE, "en"), ""),
            (
                vision::build_vision_request(IMAGE, "Which line?"),
                "Which line?",
            ),
        ] {
            let original = serde_json::to_value(&messages).unwrap();
            let mut state = super::super::ConvoState::new(messages, String::new());
            for completed in [false, true] {
                if completed {
                    state.messages.push(msg("assistant", "answer"));
                }
                let retry = prepare_turn(&state, Turn::Retry).unwrap();
                assert_eq!(serde_json::to_value(&retry.history).unwrap(), original);
                assert!(crate::contains_image(&retry.history));
                assert_eq!(retry.question, expected);
                assert!(retry.prefix.is_empty());
            }
        }
    }

    #[test]
    fn reframe_collapses_text_followup_to_single_user_turn_with_context() {
        let history = vec![
            msg("system", "Ты — техничный AI-ассистент … из транскрипта."),
            msg("user", "Помоги ответить: что такое ChatGPT"),
            msg("assistant", "ChatGPT — это большая языковая модель."),
            msg("user", "1+1?"),
        ];
        let out = reframe_for_send(&history, "ru", "");
        // Collapsed to exactly system + one user turn.
        assert_eq!(
            out.len(),
            2,
            "expected [system, user], got {} msgs",
            out.len()
        );
        assert_eq!(out[0].role, "system");
        assert_eq!(out[1].role, "user");
        // The single user turn IS the new question.
        assert_eq!(text_of(&out[1]), "1+1?");
        // F9 transcript framing gone; the prior Q + A folded in as reference.
        assert!(!text_of(&out[0]).contains("из транскрипта"));
        assert!(
            text_of(&out[0]).contains("что такое ChatGPT"),
            "prior question not in context"
        );
        assert!(
            text_of(&out[0]).contains("большая языковая модель"),
            "prior answer not in context"
        );
        assert!(
            text_of(&out[0]).contains("СПРАВКА"),
            "context not labelled as reference"
        );
    }

    // A vision dialog (image in a Parts turn) is left multi-turn + unchanged so the
    // screenshot is not dropped.
    #[test]
    fn reframe_leaves_vision_dialog_multiturn() {
        let history = vec![
            msg("system", "vision sys"),
            ai::ChatMessage {
                role: "user".into(),
                content: ai::MessageContent::Parts(vec![]),
            },
            msg("assistant", "screenshot reading"),
            msg("user", "и что дальше?"),
        ];
        let out = reframe_for_send(&history, "ru", "");
        assert_eq!(
            out.len(),
            history.len(),
            "vision dialog must stay multi-turn"
        );
    }

    // strip_transcript_scaffold unwraps "Помоги ответить:" + drops the transcript
    // header + the "answer the transcript" trailer → a plain past question.
    #[test]
    fn strip_transcript_scaffold_yields_plain_question() {
        assert_eq!(
            strip_transcript_scaffold("Помоги ответить: что такое DNS"),
            "что такое DNS"
        );
        let framed = "Транскрипт последних реплик (внизу — самые свежие):\n\
                      [Mic] что такое DNS\n\
                      На основе последнего вопроса в транскрипте предложи краткий ответ.";
        let s = strip_transcript_scaffold(framed);
        assert!(s.contains("что такое DNS"));
        assert!(!s.contains("Транскрипт последних реплик"));
        assert!(!s.contains("предложи краткий ответ"));
    }

    // The neutral system carries language + meeting-context + the folded prior.
    #[test]
    fn followup_system_prompt_carries_language_context_and_prior() {
        let s = followup_system_prompt("ru", "Senior SRE", "Пользователь ранее спросил: X");
        assert!(s.contains("русском"));
        assert!(s.contains("Senior SRE"));
        assert!(s.contains("Пользователь ранее спросил: X"));
        assert!(followup_system_prompt("en", "", "").contains("English"));
        // Empty meeting-context → no background block.
        assert!(!followup_system_prompt("ru", "", "").contains("Профиль/контекст"));
    }

    #[test]
    fn followup_system_prompt_carries_role_style_semantics() {
        // Audit Finding 2: a ROLE/style profile must be honored in follow-ups as
        // strongly as in the first answer (was previously framed as weak background).
        let s = followup_system_prompt("ru", "отвечай как психолог", "");
        assert!(
            s.contains("РОЛЬ") || s.contains("роль"),
            "follow-up must invoke role semantics"
        );
        assert!(s.contains("стиль"), "follow-up must invoke style semantics");
        assert!(
            s.contains("отвечай как психолог"),
            "follow-up must carry the profile text"
        );
    }
}
