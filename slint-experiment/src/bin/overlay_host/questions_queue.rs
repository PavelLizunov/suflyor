use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use overlay_backend::audio::AudioSource;
use overlay_backend::config::SharedConfig;
use overlay_backend::events::RuntimeEvents;
use overlay_backend::semantic_engine::live::{LiveSnapshot, LiveStatus, QuestionPreview};
use overlay_backend::semantic_engine::{ReviewReason, Segment, SuggestedTarget};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use slint_replay::runtime_state::{lock, SharedSlintRuntime};
use tokio::sync::watch;

use super::tile_controller::{sync_open_tiles_to_semantic, TileAnswerCallback};
use super::ui::{LiveTranscriptRow, QuestionsQueueWindow, QueueQuestionItem, Theme};
use super::{
    drag_begin, drag_update, fire_semantic_new_tile_ask, fire_targeted_followup_ask, focus_window,
    global_scheme, grab_hwnd, present_window_stealth_aware, tile_request_open, AskRoute,
    OverlayBarBridge, OverlayBarWindow, TileWindows,
};

type AnswerKey = (u64, u64);
pub(super) type QueueWindowSlot = Rc<RefCell<Option<QuestionsQueueWindow>>>;

#[derive(Default)]
struct RefreshState {
    generation: u64,
    updates: Option<watch::Receiver<()>>,
    snapshot: Option<LiveSnapshot>,
    transcript: Option<(u64, u64)>,
    pending: HashMap<AnswerKey, Weak<()>>,
}

pub(super) struct QueueController {
    pub(super) window: QueueWindowSlot,
    cfg: SharedConfig,
    runtime: SharedSlintRuntime,
    events: Arc<dyn RuntimeEvents>,
    tokio: tokio::runtime::Handle,
    tiles: TileWindows,
    bridge: Arc<OverlayBarBridge>,
    bar: slint::Weak<OverlayBarWindow>,
    state: RefCell<RefreshState>,
}

impl QueueController {
    pub(super) fn attach(
        cfg: SharedConfig,
        runtime: SharedSlintRuntime,
        events: Arc<dyn RuntimeEvents>,
        tokio: tokio::runtime::Handle,
        tiles: TileWindows,
        bridge: Arc<OverlayBarBridge>,
        bar: slint::Weak<OverlayBarWindow>,
    ) -> Rc<Self> {
        let controller = Rc::new(Self {
            window: Rc::default(),
            cfg,
            runtime,
            events,
            tokio,
            tiles,
            bridge,
            bar,
            state: RefCell::default(),
        });
        if let Some(bar) = controller.bar.upgrade() {
            let controller = Rc::downgrade(&controller);
            bar.on_questions_queue_clicked(move || {
                if let Some(controller) = controller.upgrade() {
                    controller.open();
                }
            });
        }
        controller.refresh(false);
        controller
    }

    pub(super) fn refresh(&self, force: bool) {
        let Some(bar) = self.bar.upgrade() else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let pending_count = state.pending.len();
        state.pending.retain(|_, token| token.strong_count() > 0);
        let pending_changed = state.pending.len() != pending_count;
        let configured = self.cfg.read().semantic_uses_question_queue();
        let window = self.window.borrow();
        let (changed, restarted, detector_state, transcript) = {
            let runtime = lock(&self.runtime);
            let generation = runtime.session_gen;
            let restarted = state.generation != generation;
            let replaced =
                restarted || state.updates.is_some() != runtime.semantic_session.is_some();
            if replaced {
                state.generation = generation;
                state.updates = runtime
                    .semantic_session
                    .as_ref()
                    .map(|session| session.updates());
                state.snapshot = runtime
                    .semantic_session
                    .as_ref()
                    .map(|session| session.snapshot());
            }
            let active = runtime.semantic_session.is_some();
            let visible = configured || active;
            if bar.get_questions_queue_visible() != visible {
                bar.set_questions_queue_visible(visible);
            }
            let dirty = state.updates.as_mut().is_some_and(|updates| {
                let dirty = updates.has_changed().unwrap_or(false);
                if dirty {
                    updates.borrow_and_update();
                }
                dirty
            });
            if dirty {
                state.snapshot = runtime
                    .semantic_session
                    .as_ref()
                    .map(|session| session.snapshot());
            }
            let status = if runtime.paused {
                6
            } else if let Some(snapshot) = &state.snapshot {
                if snapshot.waiting_for_continuation {
                    5
                } else {
                    match snapshot.status {
                        LiveStatus::RulesOnly => 1,
                        LiveStatus::Loading => 2,
                        LiveStatus::Ready => 3,
                        LiveStatus::Fallback => 4,
                    }
                }
            } else if runtime.capture.is_some() {
                7
            } else {
                0
            };
            let transcript_version = (generation, runtime.transcript_revision);
            let want_transcript = window.as_ref().is_some_and(|win| win.get_active_tab() == 2)
                && state.transcript != Some(transcript_version);
            let transcript = want_transcript.then(|| {
                state.transcript = Some(transcript_version);
                runtime
                    .transcript
                    .iter()
                    .map(|line| {
                        let seconds = line.timestamp_ms / 1000;
                        LiveTranscriptRow {
                            offset_label: format!("{:02}:{:02}", seconds / 60, seconds % 60).into(),
                            mic: line.source == AudioSource::Mic,
                            text: line.text.as_str().into(),
                        }
                    })
                    .collect::<Vec<_>>()
            });
            (dirty || replaced, restarted, status, transcript)
        };

        let ready = state
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| count(&snapshot.questions));
        if bar.get_questions_ready_count() != ready {
            bar.set_questions_ready_count(ready);
        }
        let Some(win) = window.as_ref() else { return };
        if win.get_detector_state() != detector_state {
            win.set_detector_state(detector_state);
        }
        if let Some(transcript) = transcript {
            win.set_transcript_rows(ModelRc::new(VecModel::from(transcript)));
        }
        if restarted {
            win.set_dispatch_failed(false);
            clear_inspection(win);
        }
        if !changed && !force && !pending_changed {
            return;
        }
        win.set_ready_count(ready);
        if let Some(snapshot) = &state.snapshot {
            win.set_overflowed(snapshot.metrics.dropped > 0);
            win.set_review_count(count(&snapshot.review_only_questions));
            self.update_rows(win.get_ready_items(), &snapshot.questions, &state);
            self.update_rows(
                win.get_review_items(),
                &snapshot.review_only_questions,
                &state,
            );
        } else {
            win.set_overflowed(false);
            win.set_review_count(0);
            self.update_rows(win.get_ready_items(), &[], &state);
            self.update_rows(win.get_review_items(), &[], &state);
        }
        update_inspection_actions(win);
    }

    fn update_rows(
        &self,
        model: ModelRc<QueueQuestionItem>,
        items: &[QuestionPreview],
        state: &RefreshState,
    ) {
        let Some(model) = model.as_any().downcast_ref::<VecModel<QueueQuestionItem>>() else {
            return;
        };
        let tiles = self.tiles.borrow();
        let mut index = 0;
        for preview in items.iter().filter(|preview| !preview.dismissed) {
            let key: SharedString = format!("{}:{}", state.generation, preview.id).into();
            let mut row = QueueQuestionItem {
                key,
                question: preview.question.text.as_str().into(),
                reasons: ModelRc::new(VecModel::from(
                    preview
                        .question
                        .review_reasons
                        .iter()
                        .map(|reason| match reason {
                            ReviewReason::UnclearMeaning => 0,
                            ReviewReason::AmbiguousTranscript => 1,
                            ReviewReason::MissingReferent => 2,
                            ReviewReason::IncompleteTimeout => 3,
                            ReviewReason::AmbiguousTileTarget => 4,
                            ReviewReason::RuleFallback => 5,
                        })
                        .collect::<Vec<_>>(),
                )),
                answered_number: preview.answered_tile_number.unwrap_or(0),
                sending: state.pending.contains_key(&(state.generation, preview.id)),
                ..QueueQuestionItem::default()
            };
            if let SuggestedTarget::Tile {
                tile_id,
                convo_id,
                tile_number,
                title,
                ..
            } = &preview.question.suggested_target
            {
                if let Some(tile) = tiles.iter().find(|tile| {
                    u64::try_from(tile.get_tile_id()).ok() == Some(*tile_id)
                        && tile.get_convo_id() == *convo_id
                        && tile_request_open(tile.get_tile_id())
                }) {
                    row.target_number = *tile_number;
                    row.target_title = title.as_str().into();
                    row.target_busy = tile.get_followup_busy() || tile.get_voice_recording();
                }
            }
            while let Some(old) = model.row_data(index) {
                if old.key == row.key || parse_key(&old.key) > parse_key(&row.key) {
                    break;
                }
                model.remove(index);
            }
            match model.row_data(index) {
                Some(old) if old.key == row.key => {
                    if old.question != row.question
                        || old.target_number != row.target_number
                        || old.target_title != row.target_title
                        || old.target_busy != row.target_busy
                        || old.answered_number != row.answered_number
                        || old.sending != row.sending
                        || !old.reasons.iter().eq(row.reasons.iter())
                    {
                        model.set_row_data(index, row);
                    }
                }
                _ => model.insert(index, row),
            }
            index += 1;
        }
        while model.row_count() > index {
            model.remove(index);
        }
    }

    fn open(self: &Rc<Self>) {
        if let Some(existing) = self.window.borrow().as_ref() {
            if let Ok(handle) = grab_hwnd(existing.window()) {
                slint_replay::win32::reveal_window(handle);
            } else {
                let _ = existing.show();
            }
            return;
        }
        let Ok(win) = QuestionsQueueWindow::new() else {
            return;
        };
        win.global::<Theme>().set_scheme(global_scheme());
        win.set_ready_items(ModelRc::new(VecModel::default()));
        win.set_review_items(ModelRc::new(VecModel::default()));
        let weak = win.as_weak();
        win.on_drag_start_requested(move || {
            if let Some(win) = weak.upgrade() {
                #[cfg(target_os = "macos")]
                let _ = slint_replay::native::window::begin_drag(win.window());
                if let Ok(handle) = grab_hwnd(win.window()) {
                    drag_begin(handle);
                }
            }
        });
        let weak = win.as_weak();
        win.on_drag_moved(move || {
            if let Some(win) = weak.upgrade() {
                if let Ok(handle) = grab_hwnd(win.window()) {
                    drag_update(handle);
                }
            }
        });
        let weak = Rc::downgrade(self);
        win.on_close_requested(move || {
            if let Some(controller) = weak.upgrade() {
                controller.close();
            }
        });
        let weak = Rc::downgrade(self);
        win.window().on_close_requested(move || {
            if let Some(controller) = weak.upgrade() {
                controller.close();
            }
            slint::CloseRequestResponse::HideWindow
        });
        let weak = Rc::downgrade(self);
        win.on_tab_changed(move || {
            if let Some(controller) = weak.upgrade() {
                if let Some(win) = controller.window.borrow().as_ref() {
                    clear_inspection(win);
                    win.set_dispatch_failed(false);
                }
                controller.refresh(true);
            }
        });
        let weak = Rc::downgrade(self);
        win.on_dismiss_requested(move |key| {
            if let Some(controller) = weak.upgrade() {
                controller.dismiss(&key);
            }
        });
        let weak = Rc::downgrade(self);
        win.on_inspection_requested(move |key| {
            if let Some(controller) = weak.upgrade() {
                controller.inspect(&key);
            }
        });
        let weak = Rc::downgrade(self);
        win.on_answer_requested(move |key, target| {
            if let Some(controller) = weak.upgrade() {
                controller.answer(&key, target);
            }
        });
        present_window_stealth_aware(&win, |handle| {
            let _ = slint_replay::win32::set_skip_taskbar(handle, true);
            slint_replay::win32::set_round_corners(handle);
            focus_window(handle);
        });
        *self.window.borrow_mut() = Some(win);
        self.refresh(true);
    }

    fn close(&self) {
        if let Some(win) = self.window.borrow_mut().take() {
            let _ = win.hide();
        }
        self.state.borrow_mut().transcript = None;
    }

    fn inspect(&self, key: &str) {
        let window = self.window.borrow();
        let Some(win) = window.as_ref() else { return };
        win.set_dispatch_failed(false);
        if win.get_selected_key() == key {
            clear_inspection(win);
            return;
        }
        let Some((generation, id)) = parse_key(key) else {
            return;
        };
        let selected = {
            let runtime = lock(&self.runtime);
            if runtime.session_gen != generation {
                return;
            }
            runtime
                .semantic_session
                .as_ref()
                .and_then(|session| session.select(id))
        };
        if let Some(selected) = selected {
            win.set_selected_key(key.into());
            win.set_original_text(segment_text(selected.target_segments.iter().filter(
                |segment| {
                    selected
                        .preview
                        .question
                        .source_segment_ids
                        .contains(&segment.id)
                },
            )));
            win.set_context_text(segment_text(selected.context_segments.iter()));
            update_inspection_actions(win);
        }
    }

    fn dismiss(&self, key: &str) {
        let Some((generation, id)) = parse_key(key) else {
            return;
        };
        {
            let runtime = lock(&self.runtime);
            if runtime.session_gen != generation {
                return;
            }
            if let Some(session) = &runtime.semantic_session {
                session.dismiss(id);
            }
        }
        self.refresh(false);
    }

    fn answer(&self, key: &str, targeted: bool) {
        let Some((generation, id)) = parse_key(key) else {
            return;
        };
        if self
            .state
            .borrow()
            .pending
            .get(&(generation, id))
            .is_some_and(|token| token.strong_count() > 0)
        {
            return;
        }
        sync_open_tiles_to_semantic(&self.runtime, &self.tiles.borrow(), &self.bridge);
        let selected = {
            let runtime = lock(&self.runtime);
            if runtime.session_gen != generation {
                return;
            }
            runtime
                .semantic_session
                .as_ref()
                .and_then(|session| session.select(id))
        };
        let Some(selected) =
            selected.filter(|selected| selected.preview.answered_tile_number.is_none())
        else {
            return;
        };
        if !selected.preview.question.review_reasons.is_empty()
            && !self
                .window
                .borrow()
                .as_ref()
                .is_some_and(|win| win.get_active_tab() == 1 && win.get_selected_key() == key)
        {
            return;
        }
        let token = Arc::new(());
        self.state
            .borrow_mut()
            .pending
            .insert((generation, id), Arc::downgrade(&token));
        let on_answer: TileAnswerCallback = Box::new(move |_| drop(token));
        let sent = if targeted {
            match selected.preview.question.suggested_target {
                SuggestedTarget::Tile {
                    tile_id, convo_id, ..
                } => fire_targeted_followup_ask(
                    tile_id,
                    convo_id,
                    &selected,
                    generation,
                    Some(on_answer),
                    &self.tiles,
                    &self.bridge,
                    &self.events,
                    &self.cfg,
                    &self.runtime,
                    &self.tokio,
                    AskRoute::Text,
                ),
                _ => false,
            }
        } else {
            fire_semantic_new_tile_ask(
                &selected,
                generation,
                Some(on_answer),
                &self.bridge,
                &self.events,
                &self.cfg,
                &self.runtime,
                &self.tokio,
                &self.tiles,
                &self.bar,
            )
            .is_some()
        };
        if let Some(win) = self.window.borrow().as_ref() {
            win.set_dispatch_failed(!sent);
        }
        self.refresh(true);
    }
}

fn count(rows: &[QuestionPreview]) -> i32 {
    rows.iter()
        .filter(|row| !row.dismissed && row.answered_tile_number.is_none())
        .count() as i32
}

fn parse_key(key: &str) -> Option<AnswerKey> {
    let (generation, id) = key.split_once(':')?;
    Some((generation.parse().ok()?, id.parse().ok()?))
}

fn segment_text<'a>(segments: impl Iterator<Item = &'a Segment>) -> SharedString {
    segments
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .into()
}

fn clear_inspection(win: &QuestionsQueueWindow) {
    win.set_selected_key(SharedString::default());
    win.set_original_text(SharedString::default());
    win.set_context_text(SharedString::default());
    win.set_selected_target_number(0);
    win.set_selected_answerable(false);
    win.set_selected_target_busy(false);
}

fn update_inspection_actions(win: &QuestionsQueueWindow) {
    let key = win.get_selected_key();
    if key.is_empty() {
        return;
    }
    let rows = if win.get_active_tab() == 0 {
        win.get_ready_items()
    } else {
        win.get_review_items()
    };
    if let Some(row) = rows.iter().find(|row| row.key == key) {
        win.set_selected_target_number(row.target_number);
        win.set_selected_answerable(row.answered_number == 0 && !row.sending);
        win.set_selected_target_busy(row.target_busy);
    } else {
        clear_inspection(win);
    }
}
