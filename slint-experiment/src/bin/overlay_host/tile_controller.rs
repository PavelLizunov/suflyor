//! Each manual request owns a tile, a task and a session until completion.
//! Automatic tiles use bridge labels because their answers can arrive
//! before the UI has created a window. Both paths share conversation state.
use super::{
    ai, classify_ai_error, to_md_blocks, to_md_blocks_streaming, tokio_mpsc, Arc, AtomicBool,
    AtomicU64, ComponentHandle, ModelRc, MonitorHint, Ordering, OverlayBarWindow, RuntimeEvents,
    SharedSlintRuntime, SharedString, SlintUiBridge, TileKind, TileSpec, TileWindow, TileWindows,
    VecModel,
};
use overlay_backend::events::TileScope;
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

pub(crate) type TileAnswerCallback = Box<dyn FnOnce(i32) + Send>;

/// A target is fixed before preparation starts. Even a callback already
/// queued on the UI thread must still belong to this task and conversation.
#[derive(Clone)]
struct TileTarget {
    tile: slint::Weak<TileWindow>,
    tile_id: i32,
    convo_id: i32,
    runtime: SharedSlintRuntime,
    session_gen: u64,
    task: Arc<std::sync::OnceLock<tokio::task::Id>>,
    previous: Option<Arc<str>>,
    vision_badge: Option<(String, crate::ui::TileTone)>,
    ru: bool,
}

impl TileTarget {
    fn current(&self) -> bool {
        lock(&self.runtime).accepts_request(self.session_gen)
    }

    fn update(&self, terminal: bool, update: impl FnOnce(&TileWindow) + Send + 'static) {
        let target = self.clone();
        let _ = slint::invoke_from_event_loop(move || target.apply(terminal, update));
    }

    fn apply(&self, terminal: bool, update: impl FnOnce(&TileWindow)) {
        let Some(tile) = self.tile.upgrade() else {
            return;
        };
        if tile.get_tile_id() != self.tile_id
            || tile.get_convo_id() != self.convo_id
            || !self
                .task
                .get()
                .is_some_and(|&id| super::tile_task_is_current(self.tile_id, id))
        {
            return;
        }
        if terminal {
            tile.set_followup_busy(false);
        }
        if self.current() {
            update(&tile);
        } else if terminal {
            self.interrupted(&tile);
        }
    }

    /// The cloud button on F8 is one-shot. Retrying in the cloud requires
    /// another explicit press. The ordinary action still uses Vision.
    fn restore_vision(&self, tile: &TileWindow) {
        if let Some((label, tone)) = &self.vision_badge {
            tile.set_trigger_label(label.as_str().into());
            tile.set_trigger_tone(*tone);
            tile.set_can_escalate(true);
        }
    }

    fn interrupted(&self, tile: &TileWindow) {
        self.restore_vision(tile);
        let note = if self.current() {
            crate::tile_text::superseded_label(self.ru)
        } else if self.ru {
            "Запрос прерван"
        } else {
            "Request interrupted"
        };
        tile.set_source_label(note.into());
        if let Some(previous) = &self.previous {
            super::tile_followup::render_followup_body(tile, to_md_blocks(previous));
        } else {
            tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(note))));
            disable_dialog(tile);
        }
    }
}

pub(super) fn disable_dialog(tile: &TileWindow) {
    super::tile_copy::disable_speak(tile);
    tile.set_can_copy(false);
    tile.set_can_regenerate(false);
    tile.set_can_escalate(false);
    tile.set_convo_id(-1);
    tile.set_followup_busy(false);
    tile.set_plain_notice(true);
}

pub(crate) struct TileStream {
    bridge: Arc<OverlayBarBridge>,
    inner: Arc<dyn RuntimeEvents>,
    target: TileTarget,
    on_answer: std::sync::Mutex<Option<TileAnswerCallback>>,
    accumulated: std::sync::Mutex<String>,
    in_flight: AtomicBool,
    terminal: AtomicBool,
    pub(crate) question: String,
    pub(crate) prefix: String,
    pub(crate) history: Vec<ai::ChatMessage>,
    pub(crate) remember: bool,
}

impl TileStream {
    pub(crate) fn new(
        tile: &TileWindow,
        bridge: &Arc<OverlayBarBridge>,
        events: &Arc<dyn RuntimeEvents>,
        runtime: &SharedSlintRuntime,
        session_gen: u64,
        previous: Option<String>,
        on_answer: Option<TileAnswerCallback>,
    ) -> Self {
        Self {
            bridge: bridge.clone(),
            inner: events.clone(),
            target: TileTarget {
                tile: tile.as_weak(),
                tile_id: tile.get_tile_id(),
                convo_id: tile.get_convo_id(),
                runtime: runtime.clone(),
                session_gen,
                task: Default::default(),
                previous: previous.map(Into::into),
                vision_badge: None,
                ru: bridge.cfg.read().ui_is_ru(),
            },
            on_answer: std::sync::Mutex::new(on_answer),
            accumulated: Default::default(),
            in_flight: AtomicBool::new(false),
            terminal: AtomicBool::new(false),
            question: String::new(),
            prefix: String::new(),
            history: Vec::new(),
            remember: false,
        }
    }

    pub(super) fn track_vision_escalation(&mut self, tile: &TileWindow) {
        self.target.vision_badge = Some((
            tile.get_trigger_label().to_string(),
            tile.get_trigger_tone(),
        ));
    }

    /// The regular F9 key supersedes its last ask. PTT and follow-ups
    /// have separate lifetimes, including while the model is starting.
    pub(crate) fn start<F: std::future::Future<Output = ()> + Send + 'static>(
        self,
        handle: &tokio::runtime::Handle,
        replace_f9: bool,
        work: impl FnOnce(Self) -> F,
    ) {
        let target = self.target.clone();
        let mut state = lock(&target.runtime);
        let valid = state.accepts_request(target.session_gen);
        let scope = state.session_request_scope();
        let request = work(self);
        let task = handle.spawn(async move {
            if valid {
                slint_replay::runtime_state::until_session_changes(scope, request).await;
            }
        });
        let _ = target.task.set(task.id());
        super::register_tile_stream(target.tile_id, task.abort_handle());
        if valid && replace_f9 {
            if let Some(old) = state.ai_task.replace(task) {
                old.abort();
            }
        }
    }

    pub(crate) fn update(&self, f: impl FnOnce(&TileWindow) + Send + 'static) {
        self.target.update(false, f);
    }

    pub(crate) fn preparation_failed(&self, label: &str, detail: &str) {
        self.finish(label.to_owned(), detail.to_owned(), Vec::new(), false);
    }

    pub(crate) fn mlx_failed(&self) {
        let ru = self.target.ru;
        self.preparation_failed(
            crate::tile_text::error_label(ru),
            super::mlx_runtime_error(ru),
        );
    }

    pub(crate) async fn send(
        mut self,
        endpoint: ai::AiEndpoint,
        messages: Vec<ai::ChatMessage>,
        purpose: &'static str,
        max_tokens: u32,
        fast: bool,
    ) {
        let runtime = self.target.runtime.clone();
        let generation = self.target.session_gen;
        let (journal, health) = {
            let state = lock(&runtime);
            if !state.accepts_request(generation) {
                return;
            }
            (
                state
                    .journal
                    .clone()
                    .map(overlay_backend::journal::Journal::for_ai_request),
                state.health.clone(),
            )
        };
        let model = endpoint.model.clone();
        let cost_free = endpoint.is_cost_free();
        super::warn_if_over_cost_cap(&self.inner, &self.bridge.cfg, &runtime, cost_free, purpose);
        let system = messages
            .iter()
            .find(|m| m.role == "system")
            .map(|m| super::message_text(&m.content))
            .unwrap_or_default();
        let user = messages
            .iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| super::message_text(&m.content))
            .unwrap_or_default();
        let image = contains_image(&messages);
        if self.history.is_empty() {
            self.history = messages.clone();
        }
        if image && !endpoint.accepts_images() {
            let ru = self.target.ru;
            self.preparation_failed(
                crate::tile_text::error_label(ru),
                if ru {
                    "Выбранный поставщик ИИ не принимает снимки экрана."
                } else {
                    "The selected AI provider does not accept screenshots."
                },
            );
            return;
        }
        if let Some(j) = &journal {
            j.write(&overlay_backend::journal::JournalEvent::AiRequest {
                unix_ms: overlay_backend::journal::now_unix_ms(),
                purpose,
                model: &model,
                system_prompt: &system,
                user_prompt: &user,
                attached_screenshot: image,
                input_tokens_est: ((system.chars().count() + user.chars().count()) as u64) / 4,
            });
        }
        let started = std::time::Instant::now();
        let receiver = ai::stream_live_chat_endpoint(endpoint, messages, max_tokens, fast);
        overlay_backend::runtime::ask_stream_loop(
            Arc::new(self),
            receiver,
            model,
            purpose,
            cost_free,
            system,
            user,
            journal,
            health,
            started,
            Box::new(move |micro| {
                super::record_manual_cost(&runtime, generation, micro);
                ai::microcents_to_usd(lock(&runtime).session_cost_microcents)
            }),
        )
        .await;
    }

    fn finish_in_flight(&self) {
        if self.in_flight.swap(false, Ordering::SeqCst) {
            self.bridge.dec_ai_in_flight();
        }
    }

    fn finish(&self, label: String, text: String, terms: Vec<String>, success: bool) {
        if self.terminal.swap(true, Ordering::SeqCst) {
            return;
        }
        self.finish_in_flight();
        let bridge = self.bridge.clone();
        let target = self.target.clone();
        let question = self.question.clone();
        let mut history = self.history.clone();
        let prefix = self.prefix.clone();
        let remember = self.remember;
        let callback = self
            .on_answer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let events = self.inner.clone();
        let handle = tokio::runtime::Handle::try_current().ok();
        self.target.update(true, move |tile| {
            let append = target.previous.is_some();
            let body = format!("{prefix}{text}");
            if success {
                if remember {
                    remember_answer(&target.runtime, target.session_gen, &question, &text);
                }
                history.push(ai::ChatMessage {
                    role: "assistant".into(),
                    content: ai::MessageContent::Text(text),
                });
            }
            if !history.is_empty() {
                // Keep the attempted user turn on failure for Regenerate.
                // Error messages and partial replies are never sent as answers.
                let rendered = if success {
                    body.clone()
                } else {
                    target.previous.as_deref().unwrap_or_default().to_owned()
                };
                let mut state = ConvoState::new(history, rendered);
                state.retry_prefix = prefix;
                state.question = question.clone();
                bridge.store_conversation(target.convo_id, state);
            } else if !append {
                disable_dialog(tile);
            }
            if !success {
                target.restore_vision(tile);
            }
            if !success && append && tile.get_followup_text().is_empty() {
                tile.set_followup_text(question.as_str().into());
            }
            render_tile_stream(tile, to_md_blocks(&body), append);
            if let Some(handle) = handle {
                super::tile_terms::wire_terms(
                    tile,
                    &terms,
                    question,
                    &bridge.cfg,
                    &target.runtime,
                    &events,
                    &handle,
                );
            }
            tile.set_source_label(label.into());
            sync_live_tile_registry(&target.runtime, &bridge);
            if let Some(callback) = callback.filter(|_| success) {
                callback(tile.get_sequence());
            }
        });
    }
}

fn remember_answer(runtime: &SharedSlintRuntime, generation: u64, question: &str, text: &str) {
    let mut state = lock(runtime);
    if state.accepts_request(generation) && !text.trim().is_empty() {
        state.last_question = Some(question.to_string());
        state.last_answer = Some(text.trim().to_owned());
    }
}

pub(crate) fn contains_image(messages: &[ai::ChatMessage]) -> bool {
    messages.iter().any(|message| {
        matches!(&message.content, ai::MessageContent::Parts(parts)
            if parts.iter().any(|part| matches!(part, ai::ContentPart::ImageUrl { .. })))
    })
}

impl Drop for TileStream {
    fn drop(&mut self) {
        self.finish_in_flight();
        if !self.terminal.load(Ordering::SeqCst) {
            let target = self.target.clone();
            self.target
                .update(true, move |tile| target.interrupted(tile));
        }
    }
}

fn finished_answer(messages: &[ai::ChatMessage], text: &str) -> (String, Vec<String>) {
    if ai::uses_fast_answer_format(messages) {
        overlay_backend::runtime::split_fast_answer(text)
    } else {
        (text.to_owned(), Vec::new())
    }
}

impl RuntimeEvents for TileStream {
    fn repaint_stream(&self) {
        let text = self.accumulated.lock().unwrap_or_else(|p| p.into_inner());
        let body = streaming_tile_body(&self.prefix, &text, &self.history);
        let append = self.target.previous.is_some();
        self.update(move |tile| {
            render_tile_stream(tile, to_md_blocks_streaming(&body), append);
        });
    }

    fn tile_request_open(&self, label: &str) -> bool {
        self.inner.tile_request_open(label)
    }

    fn emit(&self, channel: &str, payload: serde_json::Value) {
        if channel != "ai:event" {
            if self.target.current() {
                self.inner.emit(channel, payload);
            }
            return;
        }
        let Ok(evt) = serde_json::from_value::<ai::AiEvent>(payload) else {
            return;
        };
        let ru = self.target.ru;
        match evt {
            ai::AiEvent::Start { .. } => {
                if !self.in_flight.swap(true, Ordering::SeqCst) {
                    self.bridge.inc_ai_in_flight();
                }
            }
            ai::AiEvent::Tool { name, detail } => {
                let text = self.accumulated.lock().unwrap_or_else(|p| p.into_inner());
                let body = tool_status_body(&self.prefix, &text, &name, &detail, ru);
                let append = self.target.previous.is_some();
                self.update(move |tile| {
                    tile.set_source_label(crate::tile_text::tool_label(ru).into());
                    render_tile_stream(tile, to_md_blocks_streaming(&body), append);
                });
            }
            ai::AiEvent::Delta { text } => {
                self.accumulated
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push_str(&text);
            }
            ai::AiEvent::Done { reason } => {
                let text = self.accumulated.lock().unwrap_or_else(|p| p.into_inner());
                let (shown, terms) = finished_answer(&self.history, &text);
                if shown.trim().is_empty() {
                    self.preparation_failed(
                        crate::tile_text::error_label(ru),
                        crate::tile_text::empty_answer_note(ru),
                    );
                } else {
                    self.finish(
                        crate::tile_text::done_label(&reason, ru),
                        shown,
                        terms,
                        true,
                    );
                }
            }
            ai::AiEvent::Error {
                message,
                rate_limit,
            } => {
                let body = if let Some(limit) = rate_limit {
                    slint_replay::app_state::ai_rate_limit_text(limit, ru)
                } else if overlay_backend::deep_lock::is_blocked_error(&message) {
                    overlay_backend::deep_lock::blocked_notice(ru).to_string()
                } else {
                    let safe =
                        slint_replay::app_state::ai_error_text(classify_ai_error(&message), ru);
                    crate::tile_text::error_body(safe, ru)
                };
                self.preparation_failed(crate::tile_text::error_label(ru), &body);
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

/// The UI timer drains spawn requests so native windows stay on the UI thread.
pub(crate) struct OverlayBarBridge {
    pub(crate) overlay_weak: slint::Weak<OverlayBarWindow>,
    /// Live config — lets the streaming error render localize the deep-lock
    /// notice without plumbing a language flag through every ask path.
    pub(crate) cfg: overlay_backend::config::SharedConfig,
    pub(crate) spawn_tx: tokio_mpsc::UnboundedSender<SpawnTileRequest>,
    pub(crate) tile_seq: AtomicU64,
    pub(crate) spawn_generation: AtomicU64,
    pub(crate) auto_requests: Arc<std::sync::Mutex<std::collections::HashMap<String, AutoRequest>>>,
    pub(crate) transcript_preview: Arc<TranscriptPreview>,
    /// Phase E6 v11 — count of in-flight AI streams (auto-tiles run
    /// in parallel even though F9 is exclusive). Bar's ai-streaming
    /// flag mirrors `counter > 0`. Incremented on AiEvent::Start,
    /// decremented on AiEvent::Done/Error.
    pub(crate) ai_in_flight: Arc<std::sync::atomic::AtomicI32>,
    /// Phase E6 v45 — per-tile conversations for the in-tile "continue
    /// dialog" feature, keyed by the tile's `convo-id`. Seeded when an
    /// F9/PTT answer completes; read+extended on each follow-up.
    pub(crate) conversations: std::sync::Mutex<std::collections::HashMap<i32, ConvoState>>,
    pub(crate) semantic_tiles: std::sync::Mutex<Option<(u64, Vec<PublishedTile>)>>,
    /// Last time a cap event spawned a visible notice tile.
    pub(crate) last_cap_notice: std::sync::Mutex<std::time::Instant>,
}

pub(crate) fn completed_tile_body(
    kind: TileKind,
    original: &str,
    fast: bool,
) -> (std::borrow::Cow<'_, str>, Vec<String>) {
    if kind == TileKind::Auto && fast {
        let (shown, terms) = overlay_backend::runtime::split_fast_answer(original);
        (std::borrow::Cow::Owned(shown), terms)
    } else {
        (std::borrow::Cow::Borrowed(original), Vec::new())
    }
}

fn streaming_tile_body(
    prefix: &str,
    accumulated: &str,
    request_messages: &[ai::ChatMessage],
) -> String {
    let shown = if ai::uses_fast_answer_format(request_messages) {
        overlay_backend::runtime::streaming_answer_text(accumulated)
    } else {
        accumulated
    };
    let mut body = String::with_capacity(prefix.len() + shown.len());
    body.push_str(prefix);
    body.push_str(shown);
    body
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

/// The last request and the exact markdown preceding its answer are
/// kept together, including when a failed turn has no assistant message.
pub(crate) struct ConvoState {
    pub(crate) messages: Vec<ai::ChatMessage>,
    pub(crate) rendered: String,
    pub(crate) retry_prefix: String,
    pub(crate) question: String,
    pub last_updated_ms: u64,
    revision: u64,
}

impl ConvoState {
    // Queue follow-ups use the text provider, which can differ from Vision.
    pub(super) fn supports_question_queue(&self) -> bool {
        self.messages
            .iter()
            .all(|message| matches!(message.content, ai::MessageContent::Text(_)))
    }

    pub(crate) fn new(messages: Vec<ai::ChatMessage>, rendered: String) -> Self {
        // A retry can replace a conversation within the same clock millisecond.
        // Stored messages are immutable, and every replacement gets a fresh id.
        static NEXT_REVISION: AtomicU64 = AtomicU64::new(0);
        Self {
            messages,
            rendered,
            retry_prefix: String::new(),
            question: String::new(),
            last_updated_ms: 0,
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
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

pub(crate) type PublishedTile = (u64, OpenTileSummary);

#[derive(Clone)]
struct TileInput<'a> {
    tile_id: u64,
    convo_id: i32,
    tile_number: i32,
    title: SharedString,
    busy: bool,
    convo: &'a ConvoState,
}

impl TileInput<'_> {
    fn unchanged(&self, (revision, old): &PublishedTile) -> bool {
        self.convo.revision == *revision
            && self.convo.last_updated_ms == old.last_updated_ms
            && self.tile_id == old.tile_id
            && self.convo_id == old.convo_id
            && self.tile_number == old.tile_number
            && self.busy == old.busy
            && self.title.as_str() == old.title
    }

    fn summary(self) -> PublishedTile {
        let question = compact_excerpt(
            last_turn(self.convo, "user")
                .and_then(question_from_prompt)
                .unwrap_or(&self.title),
            100,
        );
        let reply = compact_excerpt(
            last_turn(self.convo, "assistant").unwrap_or_default(),
            239 - question.chars().count(),
        );
        let excerpt = if reply.is_empty() {
            question
        } else {
            format!("{question}\n{reply}")
        };
        (
            self.convo.revision,
            OpenTileSummary {
                tile_id: self.tile_id,
                convo_id: self.convo_id,
                tile_number: self.tile_number,
                title: self.title.to_string(),
                excerpt,
                last_updated_ms: self.convo.last_updated_ms,
                busy: self.busy,
            },
        )
    }
}

// Most 50 ms polls see exactly the same windows. Compare their cheap live
// properties before walking prompts or allocating titles and excerpts.
fn changed_summaries<'a>(
    inputs: impl Iterator<Item = TileInput<'a>> + Clone,
    previous: Option<&[PublishedTile]>,
) -> Option<Vec<PublishedTile>> {
    if let Some(previous) = previous {
        let mut old = previous.iter();
        if inputs
            .clone()
            .all(|input| old.next().is_some_and(|tile| input.unchanged(tile)))
            && old.next().is_none()
        {
            return None;
        }
    }
    Some(inputs.map(TileInput::summary).collect())
}

fn collect_open_tile_summaries(
    tiles: &[TileWindow],
    bridge: &OverlayBarBridge,
    previous: Option<&[PublishedTile]>,
) -> Option<Vec<PublishedTile>> {
    let conversations = bridge
        .conversations
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let inputs = tiles.iter().filter_map(|tile| {
        let id = tile.get_tile_id();
        let tile_id = u64::try_from(id).ok()?;
        let convo_id = tile.get_convo_id();
        if convo_id < 0 || !super::tile_request_open(id) {
            return None;
        }
        let convo = conversations
            .get(&convo_id)
            .filter(|state| state.supports_question_queue())?;
        Some(TileInput {
            tile_id,
            convo_id,
            tile_number: tile.get_sequence(),
            title: tile.get_tile_title(),
            busy: tile.get_followup_busy() || tile.get_voice_recording(),
            convo,
        })
    });
    changed_summaries(inputs, previous)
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
        state.active_semantic().map(|_| state.session_gen)
    };
    let Some(generation) = generation else {
        bridge
            .semantic_tiles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        return;
    };
    let mut previous = bridge
        .semantic_tiles
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let old = previous
        .as_ref()
        .filter(|(gen, _)| *gen == generation)
        .map(|(_, tiles)| tiles.as_slice());
    let Some(snapshots) = collect_open_tile_summaries(tiles, bridge, old) else {
        return;
    };
    let state = lock(runtime);
    if state.session_gen == generation {
        if let Some(semantic) = state.active_semantic() {
            semantic.set_open_tiles(snapshots.iter().map(|(_, tile)| tile.clone()).collect());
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

pub(crate) struct AutoRequest {
    tile_id: i32,
    scope: Option<TileScope>,
}

impl AutoRequest {
    fn is_current(&self) -> bool {
        self.scope.as_ref().is_none_or(TileScope::is_current)
    }
}

/// Tile-spawn request sent from the bridge (any thread) to the UI
/// poll-Timer running on the Slint main thread. Carries everything
/// needed to construct a TileWindow + render the markdown body.
pub(crate) struct SpawnTileRequest {
    pub(crate) label: String,
    pub(crate) tile_id: i32,
    generation: u64,
    pub(super) scope: Option<TileScope>,
    /// New tile, or the end of a streaming auto tile with this label.
    pub(crate) action: SpawnAction,
    pub(crate) spec: TileSpec,
    pub(crate) stealth: bool,
    pub(crate) kind: TileKind,
}

impl SpawnTileRequest {
    pub(super) fn is_current(&self, generation: u64) -> bool {
        self.generation == generation && self.scope.as_ref().is_none_or(TileScope::is_current)
    }

    pub(super) fn fast_auto(&self) -> bool {
        self.kind == TileKind::Auto && self.scope.as_ref().is_some_and(|scope| scope.fast)
    }
}

/// F3 and F6 first wait for the entire reply. Keep the original queue and
/// meeting alive only as receivers, so Stop or Close all can discard a queued tile.
struct ManualEvents {
    bridge: Arc<OverlayBarBridge>,
    scope: TileScope,
    generation: u64,
}

impl RuntimeEvents for ManualEvents {
    fn emit(&self, channel: &str, payload: serde_json::Value) {
        if self.scope.is_current() {
            self.bridge.forward_event(channel.to_string(), payload);
        }
    }

    fn spawn_tile_full(
        &self,
        spec: TileSpec,
        _monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String> {
        self.bridge.enqueue_tile(
            spec,
            stealth,
            kind,
            Some(self.generation),
            Some(self.scope.clone()),
        )
    }
}

impl OverlayBarBridge {
    pub(super) fn manual_events(
        self: &Arc<Self>,
        session: tokio::sync::watch::Receiver<()>,
    ) -> Arc<dyn RuntimeEvents> {
        Arc::new(ManualEvents {
            bridge: self.clone(),
            scope: TileScope {
                session,
                fast: false,
            },
            generation: self.spawn_generation.load(Ordering::SeqCst),
        })
    }

    /// UI close, bulk close and cap eviction all retire the same request owner.
    pub(crate) fn cancel_tile_request(&self, tile: &TileWindow) {
        let id = tile.get_tile_id();
        super::abort_tile_stream(id);
        if tile.get_term_busy() {
            tile.invoke_term_closed();
        }
        super::stop_if_speaking(tile);
        tile.set_voice_recording(false);
        self.auto_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, owner| owner.tile_id != id);
        AUTO_STREAM_TILES.with(|m| {
            m.borrow_mut()
                .retain(|_, weak| weak.upgrade().is_some_and(|t| t.get_tile_id() != id))
        });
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
            let fast = {
                let requests = requests.lock().unwrap_or_else(|p| p.into_inner());
                let Some(request) = requests.get(&label).filter(|request| request.is_current())
                else {
                    return;
                };
                request.scope.as_ref().is_some_and(|scope| scope.fast)
            };
            let text = if fast {
                overlay_backend::runtime::streaming_answer_text(&text).to_owned()
            } else {
                text
            };
            let tile = AUTO_STREAM_TILES.with(|m| m.borrow().get(&label).map(slint::Weak::upgrade));
            match tile {
                Some(Some(t)) => {
                    t.set_blocks(ModelRc::new(VecModel::from(to_md_blocks_streaming(&text))));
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
        let (owner, generation) = {
            let mut requests = self.auto_requests.lock().unwrap_or_else(|p| p.into_inner());
            let Some(owner) = requests.remove(&label) else {
                return;
            };
            (owner, self.spawn_generation.load(Ordering::SeqCst))
        };
        let req = SpawnTileRequest {
            label,
            tile_id: owner.tile_id,
            generation,
            scope: owner.scope,
            action,
            spec: TileSpec {
                question: text("question"),
                answer: text("answer"),
                source: "auto_tile".into(),
                is_translation: false,
                highlights,
                summary_session: None,
            },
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

#[derive(Default)]
pub(crate) struct TranscriptPreview(std::sync::Mutex<Option<(String, &'static str)>>);

impl TranscriptPreview {
    fn push(&self, line: (String, &'static str)) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .replace(line)
            .is_none()
    }

    fn take(&self) -> Option<(String, &'static str)> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

fn transcript_preview(payload: &serde_json::Value) -> (String, &'static str) {
    let source = match payload["source"].as_str() {
        Some("mic" | "Mic") => "mic",
        Some("system" | "System") => "sys",
        _ => "",
    };
    let text = payload["text"]
        .as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .take(120)
        .collect();
    (text, source)
}

thread_local! {
    static MIC_ERROR_TILE: std::cell::RefCell<Option<slint::Weak<TileWindow>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn register_mic_error_tile(tile: &TileWindow) {
    MIC_ERROR_TILE.with(|slot| {
        *slot.borrow_mut() = Some(tile.as_weak());
    });
}

fn update_mic_error_tile_recovered(is_ru: bool) {
    let weak = MIC_ERROR_TILE.with(|slot| slot.borrow_mut().take());
    let Some(tile) = weak.and_then(|w| w.upgrade()) else {
        return;
    };
    if !tile.window().is_visible() {
        return;
    }
    let (title, body) = if is_ru {
        (
            "Микрофон снова работает",
            "Микрофон снова передаёт звук. Ваша речь расшифровывается.",
        )
    } else {
        (
            "Microphone restored",
            "The microphone is providing audio again. Your speech is being transcribed.",
        )
    };
    tile.set_tile_title(SharedString::from(title));
    tile.set_question_text(SharedString::default());
    tile.set_blocks(ModelRc::new(VecModel::from(super::to_md_blocks(body))));
}

fn close_mic_error_tile() {
    let weak = MIC_ERROR_TILE.with(|slot| slot.borrow_mut().take());
    if let Some(tile) = weak.and_then(|w| w.upgrade()) {
        if tile.window().is_visible() {
            tile.invoke_close_clicked();
        }
    }
}

fn health_tone(down: bool, degraded: bool, paused: bool, mic: bool) -> crate::ui::StatusTone {
    use crate::ui::StatusTone;
    if down {
        StatusTone::Danger
    } else if degraded || paused || !mic {
        StatusTone::Warning
    } else {
        StatusTone::Ok
    }
}

impl SlintUiBridge for OverlayBarBridge {
    fn tile_request_open(&self, label: &str) -> bool {
        self.auto_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(label)
            .is_some_and(AutoRequest::is_current)
    }

    fn forward_event(&self, channel: String, payload: serde_json::Value) {
        // Only one callback needs to wait on the UI. A burst replaces the
        // pending text, including the last line before a pause in speech.
        if channel == "transcript:line" || channel == "session:started" {
            let line = if channel == "session:started" {
                (String::new(), "")
            } else {
                transcript_preview(&payload)
            };
            if self.transcript_preview.push(line) {
                let preview = self.transcript_preview.clone();
                let weak = self.overlay_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let (Some((text, source)), Some(o)) = (preview.take(), weak.upgrade()) {
                        o.set_last_transcript_line(text.into());
                        o.set_last_transcript_source(source.into());
                    }
                });
            }
            if channel == "transcript:line" {
                return;
            }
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
        let weak = self.overlay_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(o) = weak.upgrade() else {
                return;
            };
            match channel.as_str() {
                "session:started" => {
                    o.set_mic_health(SharedString::from("idle"));
                    close_mic_error_tile();
                    if o.get_timer_active() {
                        super::refresh_status(&o, o.get_mic_active(), o.get_sys_active());
                    }
                }
                "session:stopped" => {
                    o.set_timer_active(false);
                    o.set_mic_health(SharedString::from("idle"));
                    o.set_status_text(SharedString::from("idle"));
                    o.set_status_tone(crate::ui::StatusTone::Neutral);
                    close_mic_error_tile();
                }
                "mic:recovered" => {
                    let is_ru = payload.get("ru").and_then(serde_json::Value::as_bool).unwrap_or(false);
                    update_mic_error_tile_recovered(is_ru);
                }
                "health:update" => {
                    // Crude: collapse 3-subsystem state to single
                    // status color until the bar gets dedicated dots.
                    let st = |k: &str| -> Option<&str> {
                        payload.get(k).and_then(serde_json::Value::as_str)
                    };
                    let mic_state = st("mic").unwrap_or("idle");
                    o.set_mic_health(SharedString::from(mic_state));
                    let ai_down = matches!(st("ai"), Some("down"));
                    let mic_down = matches!(mic_state, "down");
                    let any_down = matches!(st("audio"), Some("down"))
                        || matches!(st("stt"), Some("down"))
                        || ai_down;
                    let any_degraded = matches!(st("audio"), Some("degraded"))
                        || matches!(st("stt"), Some("degraded"))
                        || matches!(st("ai"), Some("degraded"));
                    if !o.get_timer_active() {
                        return;
                    }
                    const AI_DOWN_MARK: &str = "AI unavailable";
                    const MIC_DOWN_MARK: &str = "mic unavailable";
                    if ai_down {
                        o.set_status_text(AI_DOWN_MARK.into());
                    } else if mic_down && !o.get_session_paused() && o.get_mic_active() {
                        o.set_status_text(MIC_DOWN_MARK.into());
                    } else if o.get_status_text() == AI_DOWN_MARK
                        || o.get_status_text() == MIC_DOWN_MARK
                    {
                        super::refresh_status(&o, o.get_mic_active(), o.get_sys_active());
                    }
                    // Recovering AI must not clear a continuing audio fault.
                    o.set_status_tone(health_tone(
                        any_down,
                        any_degraded,
                        o.get_session_paused(),
                        o.get_mic_active(),
                    ));
                }
                "meeting:ending" => {
                    // UI-audit 2026-06-13: dropped the 🏁 flag emoji — the rest
                    // of the chrome is SVG/ASCII. The bar translates this state
                    // word at display (`localized-status` in overlay_bar.slint).
                    o.set_status_text(SharedString::from("wrapping up"));
                }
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
        _monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String> {
        self.enqueue_tile(spec, stealth, kind, None, None)
    }

    fn schedule_session_tile(
        &self,
        spec: TileSpec,
        _monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
        scope: TileScope,
    ) -> Result<String, String> {
        self.enqueue_tile(spec, stealth, kind, None, Some(scope))
    }
}

impl OverlayBarBridge {
    fn enqueue_tile(
        &self,
        spec: TileSpec,
        stealth: bool,
        kind: TileKind,
        generation: Option<u64>,
        scope: Option<TileScope>,
    ) -> Result<String, String> {
        if scope.as_ref().is_some_and(|s| !s.is_current()) {
            return Err("meeting has ended".into());
        }
        let n = self.tile_seq.fetch_add(1, Ordering::Relaxed);
        let label = format!("slint-tile-{n}");
        let tile_id = super::next_tile_id();
        let generation = if let Some(generation) = generation {
            generation
        } else {
            let mut requests = self.auto_requests.lock().unwrap_or_else(|p| p.into_inner());
            let generation = self.spawn_generation.load(Ordering::SeqCst);
            if spec.source == slint_replay::slint_session::AUTO_TILE_STREAM_SOURCE {
                requests.insert(
                    label.clone(),
                    AutoRequest {
                        tile_id,
                        scope: scope.clone(),
                    },
                );
            }
            generation
        };
        let req = SpawnTileRequest {
            label: label.clone(),
            tile_id,
            generation,
            scope,
            action: SpawnAction::New,
            spec,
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

    #[cfg(not(feature = "remote-ui"))]
    #[tokio::test]
    async fn delayed_updates_cannot_land_on_a_restored_tile_or_a_new_meeting() {
        i_slint_backend_testing::init_no_event_loop();
        let tile = TileWindow::new().unwrap();
        let id = crate::next_tile_id();
        let runtime = slint_replay::runtime_state::shared_runtime();
        tile.set_tile_id(id);
        tile.set_convo_id(8);
        tile.set_can_copy(true);
        tile.set_can_regenerate(true);
        tile.set_followup_busy(true);
        crate::open_tile_request(id);
        let task = tokio::spawn(std::future::pending::<()>());
        let mut target = TileTarget {
            tile: tile.as_weak(),
            tile_id: id,
            convo_id: 8,
            runtime: runtime.clone(),
            session_gen: lock(&runtime).session_gen,
            task: Arc::new(task.id().into()),
            previous: None,
            vision_badge: Some(("vision".into(), crate::ui::TileTone::Cyan)),
            ru: false,
        };
        crate::register_tile_stream(id, task.abort_handle());
        target.apply(false, |t| t.set_source_label("first".into()));
        assert_eq!(tile.get_source_label(), "first");
        target.restore_vision(&tile);
        assert_eq!(tile.get_trigger_label(), "vision");
        assert!(tile.get_can_escalate());
        target.vision_badge = None;
        crate::abort_tile_stream(id);
        crate::open_tile_request(id);
        let next = tokio::spawn(std::future::pending::<()>());
        crate::register_tile_stream(id, next.abort_handle());
        target.apply(true, |_| panic!("old completion reached restored window"));
        assert!(tile.get_followup_busy());
        target.task = Arc::new(next.id().into());
        lock(&runtime).session_gen += 1;
        target.apply(false, |_| panic!("old delta reached new session"));
        target.apply(true, |_| panic!("old result reached new session"));
        assert!(!tile.get_followup_busy());
        assert_eq!(tile.get_source_label(), "Request interrupted");
        assert_eq!(tile.get_convo_id(), -1);
        assert!(!tile.get_can_copy());
        assert!(!tile.get_can_regenerate());
        crate::abort_tile_stream(id);
    }

    #[test]
    fn manual_reply_waiting_in_the_ui_queue_expires_on_stop_or_close_all() {
        let mut state = slint_replay::runtime_state::SlintRuntime::default();
        let request = SpawnTileRequest {
            label: "f6".into(),
            tile_id: 5,
            generation: 7,
            scope: Some(TileScope {
                session: state.session_request_scope(),
                fast: false,
            }),
            action: SpawnAction::New,
            spec: TileSpec::default(),
            stealth: true,
            kind: TileKind::Manual,
        };
        assert!(request.is_current(7));
        assert!(!request.is_current(8));
        state.begin_stop();
        assert!(!request.is_current(7));
    }

    #[test]
    fn queued_auto_fill_keeps_its_format_and_expires_with_its_stream() {
        let mut state = slint_replay::runtime_state::SlintRuntime::default();
        let original = TileScope {
            session: state.session_request_scope(),
            fast: true,
        };
        let stream = AutoRequest {
            tile_id: 41,
            scope: Some(original.clone()),
        };
        let fill = SpawnTileRequest {
            label: "auto".into(),
            tile_id: stream.tile_id,
            generation: 1,
            scope: Some(original),
            action: SpawnAction::Fill,
            spec: TileSpec {
                answer: "Short.\nTerms: DDL".into(),
                ..TileSpec::default()
            },
            stealth: true,
            kind: TileKind::Auto,
        };
        assert!(stream.is_current());
        assert!(fill.is_current(1));
        assert!(fill.fast_auto());
        assert_eq!(
            completed_tile_body(fill.kind, &fill.spec.answer, fill.fast_auto()).0,
            "Short."
        );
        state.begin_stop();
        assert!(!stream.is_current());
        assert!(!fill.is_current(1));
        let next = TileScope {
            session: state.session_request_scope(),
            fast: false,
        };
        assert!(next.is_current());
        assert!(!fill.is_current(1));
    }

    #[test]
    fn transcript_burst_keeps_the_last_serialized_line_and_the_correct_source() {
        use overlay_backend::audio::{AudioSource, TranscriptLine};
        let line = |source, text: &str| {
            transcript_preview(&serde_json::json!(TranscriptLine {
                source,
                text: text.to_owned(),
                timestamp_ms: 10,
            }))
        };
        let pending = TranscriptPreview::default();
        assert_eq!(line(AudioSource::Mic, " один "), ("один".into(), "mic"));
        assert!(pending.push(line(AudioSource::Mic, "first")));
        assert!(!pending.push(line(AudioSource::System, "last")));
        assert_eq!(pending.take(), Some(("last".into(), "sys")));
        assert!(pending.push(line(AudioSource::System, "previous")));
        assert!(!pending.push((String::new(), "")));
        assert_eq!(pending.take(), Some((String::new(), "")));
    }

    #[test]
    fn recovery_tone_respects_other_devices_and_session_state() {
        use crate::ui::StatusTone;
        assert_eq!(health_tone(true, false, false, true), StatusTone::Danger);
        assert_eq!(health_tone(false, true, false, true), StatusTone::Warning);
        assert_eq!(health_tone(false, false, true, true), StatusTone::Warning);
        assert_eq!(health_tone(false, false, false, false), StatusTone::Warning);
        assert_eq!(health_tone(false, false, false, true), StatusTone::Ok);
    }

    #[test]
    fn cpu_cycle_semantic_tiles_rebuild_on_every_relevant_change_only() {
        fn conversation(answer: &str) -> ConvoState {
            ConvoState::new(
                vec![
                    ai::ChatMessage {
                        role: "user".into(),
                        content: ai::MessageContent::Text(
                            "Помоги ответить: Что такое   TCP?".into(),
                        ),
                    },
                    ai::ChatMessage {
                        role: "assistant".into(),
                        content: ai::MessageContent::Text(answer.into()),
                    },
                ],
                String::new(),
            )
        }
        let first = conversation("Reliable    stream.");
        let next = conversation("Reply after retry.");
        assert_eq!(first.last_updated_ms, next.last_updated_ms);
        let input = TileInput {
            tile_id: 11,
            convo_id: 3,
            tile_number: 1,
            title: "Network".into(),
            busy: false,
            convo: &first,
        };
        let published = changed_summaries(std::iter::once(input.clone()), None).unwrap();
        assert_eq!(published[0].1.excerpt, "Что такое TCP?\nReliable stream.");
        let update = |tile| changed_summaries(std::iter::once(tile), Some(&published));
        assert!(update(input.clone()).is_none());
        assert_eq!(
            update(TileInput {
                convo: &next,
                ..input.clone()
            })
            .unwrap()[0]
                .1
                .excerpt,
            "Что такое TCP?\nReply after retry."
        );
        for changed in [
            TileInput {
                busy: true,
                ..input.clone()
            },
            TileInput {
                tile_id: 12,
                ..input.clone()
            },
            TileInput {
                convo_id: 4,
                ..input.clone()
            },
            TileInput {
                tile_number: 2,
                ..input.clone()
            },
            TileInput {
                title: "Renamed".into(),
                ..input.clone()
            },
        ] {
            assert!(update(changed).is_some());
        }
        assert!(changed_summaries(std::iter::empty(), Some(&published))
            .unwrap()
            .is_empty());
        let tiles: Vec<_> = (1..=16)
            .map(|tile_id| TileInput {
                tile_id,
                ..input.clone()
            })
            .collect();
        assert!(changed_summaries(tiles.iter().cloned(), Some(&published)).is_some());
        let published = changed_summaries(tiles.iter().cloned(), None).unwrap();
        assert!(changed_summaries(tiles.iter().rev().cloned(), Some(&published)).is_some());
        assert!(changed_summaries(tiles.iter().cloned(), Some(&published)).is_none());

        if std::env::var_os("SUFLYOR_PERF").is_some() {
            use std::hint::black_box;
            for reuse in [false, true] {
                let previous = reuse.then_some(published.as_slice());
                let start = std::time::Instant::now();
                for _ in 0..2000 {
                    let snapshots = changed_summaries(black_box(&tiles).iter().cloned(), previous);
                    black_box(snapshots);
                }
                eprintln!(
                    "cpu_cycle_tiles reuse={reuse} tiles=16 polls=2000 elapsed_us={}",
                    start.elapsed().as_micros()
                );
            }
        }
    }

    #[test]
    fn question_queue_rejects_images_even_before_later_text_turns() {
        let mut state = ConvoState::new(
            vec![ai::ChatMessage {
                role: "user".into(),
                content: ai::MessageContent::Text("Follow up".into()),
            }],
            String::new(),
        );
        assert!(state.supports_question_queue());
        state.messages.insert(
            0,
            ai::ChatMessage {
                role: "user".into(),
                content: ai::MessageContent::Parts(vec![ai::ContentPart::ImageUrl {
                    image_url: ai::ImageUrl {
                        url: "data:image/png;base64,AA==".into(),
                    },
                }]),
            },
        );
        assert!(!state.supports_question_queue());
    }

    #[test]
    fn completed_auto_tile_separates_terms_from_the_visible_answer() {
        let original = "Answer.\r\n**Terms:** etcd, Raft\r\n";
        let (shown, terms) = completed_tile_body(TileKind::Auto, original, true);
        assert_eq!(shown, "Answer.");
        assert_eq!(terms, ["etcd", "Raft"]);
        for (kind, fast) in [
            (TileKind::Auto, false),
            (TileKind::Manual, true),
            (TileKind::Summary, true),
            (TileKind::Snippet, true),
        ] {
            let (shown, terms) = completed_tile_body(kind, original, fast);
            assert_eq!(shown, original);
            assert!(terms.is_empty());
        }
    }

    #[test]
    fn streaming_body_keeps_the_prefix_and_hides_terms_only_in_fast_answers() {
        let prefix = "Previous turn\n\n";
        let answer = "Current answer\n\n**Terms:** etcd";
        let mut messages = vec![ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text("System instructions".into()),
        }];
        assert_eq!(
            streaming_tile_body(prefix, answer, &messages),
            "Previous turn\n\nCurrent answer\n\n**Terms:** etcd"
        );

        ai::apply_fast_answer_format(&mut messages);
        assert_eq!(
            streaming_tile_body(prefix, answer, &messages),
            "Previous turn\n\nCurrent answer"
        );
        assert_eq!(streaming_tile_body(prefix, "**ТЕР", &messages), prefix);
    }

    #[test]
    fn only_the_visible_answer_is_available_for_reask_in_its_own_session() {
        let rt = slint_replay::runtime_state::shared_runtime();
        let mut messages = vec![ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text(String::new()),
        }];
        ai::apply_fast_answer_format(&mut messages);
        assert_eq!(finished_answer(&messages, "Text.\nTerms:").0, "Text.");
        let (empty, _) = finished_answer(&messages, "**Terms:** WAL, Raft");
        assert!(empty.trim().is_empty());
        remember_answer(&rt, 0, "empty", &empty);
        assert!(lock(&rt).last_question.is_none());
        let (shown, terms) = finished_answer(&messages, "An index helps.\n**Terms:** B-tree, SQL");
        assert_eq!(terms, ["B-tree", "SQL"]);
        remember_answer(&rt, 0, "Why?", &shown);
        assert_eq!(lock(&rt).last_answer.as_deref(), Some("An index helps."));
        lock(&rt).session_gen = 1;
        remember_answer(&rt, 0, "late", "wrong");
        assert_eq!(lock(&rt).last_question.as_deref(), Some("Why?"));
    }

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
