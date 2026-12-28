//! Terms under a live answer and the definitions behind them.
//!
//! A fast answer ends with a line of terms (`overlay_backend::runtime::
//! split_fast_answer`). The tile shows them as buttons; a click asks the model
//! for a short definition, which ends with terms of its own, so the listener
//! walks a chain of definitions: Answer › StatefulSet › PVC. The chain is the
//! tile's `term-path`; a definition already fetched in this session is shown
//! without asking again.

use crate::ui::{TermRow, TileWindow};
use overlay_backend::ai;
use overlay_backend::config::SharedConfig;
use overlay_backend::runtime::{
    build_term_prompts, hide_terms_line_while_streaming, new_terms, split_fast_answer, term_rows,
    StreamFrames, StreamUpdate, TERM_DEFINITION_MAX_TOKENS,
};
use overlay_backend::{
    events::RuntimeEvents,
    journal::{self, JournalEvent},
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use slint_replay::runtime_state::{lock, until_session_changes, SharedSlintRuntime};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Width the term buttons are laid out in: a default tile less its padding.
const TERM_ROW_BUDGET_PX: f32 = 400.0;
/// How often a definition being written is redrawn.
const TERM_STREAM_PUSH: Duration = Duration::from_millis(100);
/// Definitions kept for the session; the oldest half goes when it is full.
const TERM_CACHE_MAX: usize = 200;

#[derive(Clone, PartialEq, Eq)]
struct DefinitionKey {
    session: u64,
    language: String,
    question: String,
    path: Vec<String>,
}

static DEFINITIONS: Mutex<Vec<(DefinitionKey, String, Vec<String>)>> = Mutex::new(Vec::new());

fn cache_key(session: u64, language: &str, question: &str, path: &[String]) -> DefinitionKey {
    DefinitionKey {
        session,
        language: language.to_owned(),
        question: overlay_backend::text::collapse_ws(question).to_lowercase(),
        path: path.iter().map(|term| term.to_lowercase()).collect(),
    }
}

fn cached(key: &DefinitionKey) -> Option<(String, Vec<String>)> {
    let cache = DEFINITIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .iter()
        .find(|(k, _, _)| k == key)
        .map(|(_, text, terms)| (text.clone(), terms.clone()))
}

fn remember(key: DefinitionKey, text: &str, terms: &[String]) {
    let mut cache = DEFINITIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= TERM_CACHE_MAX {
        cache.drain(..TERM_CACHE_MAX / 2);
    }
    cache.retain(|(k, _, _)| k.session == key.session && *k != key);
    cache.push((key, text.to_string(), terms.to_vec()));
}

/// Remove the terms and any open definition: the answer they belong to is
/// being replaced (regenerate, smart model, follow-up). A definition still
/// being written stops landing in the tile.
pub(crate) fn clear_terms(tile: &TileWindow) {
    tile.invoke_term_closed();
    tile.set_answer_terms(rows_model(&[]));
}

pub(crate) fn rows_model(terms: &[String]) -> ModelRc<TermRow> {
    let rows: Vec<TermRow> = term_rows(terms, TERM_ROW_BUDGET_PX)
        .into_iter()
        .map(|row| TermRow {
            items: ModelRc::new(VecModel::from(
                row.into_iter().map(SharedString::from).collect::<Vec<_>>(),
            )),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

fn path_of(tile: &TileWindow) -> Vec<String> {
    tile.get_term_path().iter().map(|s| s.to_string()).collect()
}

fn next_path(mut path: Vec<String>, term: String) -> Vec<String> {
    if path.last() != Some(&term) {
        path.push(term);
    }
    path
}

fn error_text(is_ru: bool) -> &'static str {
    if is_ru {
        "Не удалось получить определение. Нажмите на термин ещё раз."
    } else {
        "Could not get the definition. Click the term again."
    }
}

/// Show the terms of `answer` under the tile's answer and wire the clicks.
/// `question` is what the answer replies to; definitions are asked in its
/// context.
pub(crate) fn wire_terms(
    tile: &TileWindow,
    terms: &[String],
    question: String,
    cfg: &SharedConfig,
    runtime: &SharedSlintRuntime,
    events: &Arc<dyn RuntimeEvents>,
    rt_handle: &tokio::runtime::Handle,
) {
    tile.invoke_term_closed();
    tile.set_answer_terms(rows_model(terms));
    tile.set_term_path(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
    tile.set_term_definition(SharedString::new());
    tile.set_term_subterms(rows_model(&[]));
    tile.set_term_busy(false);
    tile.set_term_ready(false);
    if terms.is_empty() {
        return;
    }
    let open = {
        let weak = tile.as_weak();
        let cfg = cfg.clone();
        let runtime = runtime.clone();
        let events = events.clone();
        let rt_handle = rt_handle.clone();
        move |path: Vec<String>| {
            let Some(tile) = weak.upgrade() else { return };
            let tile_id = tile.get_tile_id();
            if !crate::tile_request_open(tile_id) {
                return;
            }
            let Some((term, earlier)) = path.split_last() else {
                return;
            };
            let (session, scope, journal) = {
                let mut state = lock(&runtime);
                if state.capture_stopping {
                    return;
                }
                (
                    state.session_gen,
                    state.session_request_scope(),
                    state.journal.clone(),
                )
            };
            crate::abort_tile_term_stream(tile_id);
            let term = term.clone();
            tile.set_term_ready(false);
            tile.set_term_path(ModelRc::new(VecModel::from(
                path.iter().map(SharedString::from).collect::<Vec<_>>(),
            )));
            let (endpoint, language, is_ru) = {
                let c = cfg.read();
                (
                    c.ai_endpoint(false),
                    c.response_language.clone(),
                    c.ui_is_ru(),
                )
            };
            let key = cache_key(session, &language, &question, &path);
            if let Some((text, terms)) = cached(&key) {
                tile.set_term_busy(false);
                tile.set_term_definition(SharedString::from(text));
                tile.set_term_ready(true);
                tile.set_term_subterms(rows_model(&new_terms(terms, &path)));
                return;
            }
            tile.set_term_busy(true);
            tile.set_term_definition(SharedString::new());
            tile.set_term_subterms(rows_model(&[]));
            let (system, user) = build_term_prompts(&term, earlier, &question, &language);
            let free = endpoint.is_cost_free();
            let model = endpoint.model.clone();
            let journal = journal.map(journal::Journal::for_ai_request);
            super::warn_if_over_cost_cap(&events, &cfg, &runtime, free, "term_definition");
            let input_tokens = ((system.chars().count() + user.chars().count()) as u64) / 4;
            if let Some(journal) = &journal {
                journal.write(&JournalEvent::AiRequest {
                    unix_ms: journal::now_unix_ms(),
                    purpose: "term_definition",
                    model: &model,
                    system_prompt: &system,
                    user_prompt: &user,
                    attached_screenshot: false,
                    input_tokens_est: input_tokens,
                });
            }
            let messages = vec![
                ai::ChatMessage {
                    role: "system".into(),
                    content: ai::MessageContent::Text(system),
                },
                ai::ChatMessage {
                    role: "user".into(),
                    content: ai::MessageContent::Text(user),
                },
            ];
            let weak = tile.as_weak();
            let runtime = runtime.clone();
            let task = rt_handle.spawn(async move {
                let task_id = tokio::task::id();
                let started = std::time::Instant::now();
                let result = until_session_changes(scope, async {
                    let rx = ai::stream_chat_endpoint_plain(
                        endpoint,
                        messages,
                        TERM_DEFINITION_MAX_TOKENS,
                        true,
                    );
                    let mut text = String::new();
                    let mut frames = StreamFrames::new(rx, TERM_STREAM_PUSH);
                    let reason = loop {
                        match frames.recv().await {
                            Some(StreamUpdate::Event(ai::AiEvent::Delta { text: delta })) => {
                                text.push_str(&delta);
                            }
                            Some(StreamUpdate::Repaint) => {
                                let shown = hide_terms_line_while_streaming(&text);
                                let weak = weak.clone();
                                let runtime = runtime.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if !crate::tile_term_task_is_current(tile_id, task_id) {
                                        return;
                                    }
                                    if !lock(&runtime).accepts_request(session) {
                                        return;
                                    }
                                    if let Some(t) = weak.upgrade() {
                                        t.set_term_definition(SharedString::from(shown));
                                    }
                                });
                            }
                            Some(StreamUpdate::Event(ai::AiEvent::Done { reason })) => {
                                break Some(reason)
                            }
                            Some(StreamUpdate::Event(ai::AiEvent::Error { .. })) | None => {
                                break None
                            }
                            Some(_) => {}
                        }
                    };
                    let reason = reason?;
                    let output_tokens = (text.chars().count() as u64) / 4;
                    let cost = if free {
                        0
                    } else {
                        ai::cost_microcents(&model, input_tokens, output_tokens)
                    };
                    if !super::record_manual_cost(&runtime, session, cost) {
                        return None;
                    }
                    if let Some(journal) = &journal {
                        journal.write(&JournalEvent::AiResponse {
                            unix_ms: journal::now_unix_ms(),
                            purpose: "term_definition",
                            model: &model,
                            latency_ms: started.elapsed().as_millis() as u64,
                            finish_reason: &reason,
                            text: &text,
                            output_tokens_est: output_tokens,
                            cost_microcents: cost,
                        });
                    }
                    let (body, terms) = split_fast_answer(&text);
                    (!body.trim().is_empty()).then_some((body, terms))
                })
                .await
                .flatten();
                let _ = slint::invoke_from_event_loop(move || {
                    if !crate::tile_term_task_is_current(tile_id, task_id) {
                        return;
                    }
                    let Some(t) = weak.upgrade() else { return };
                    if !lock(&runtime).accepts_request(session) {
                        t.invoke_term_closed();
                        return;
                    }
                    t.set_term_busy(false);
                    if let Some((body, terms)) = result {
                        remember(key, &body, &terms);
                        let path = path_of(&t);
                        t.set_term_definition(SharedString::from(body));
                        t.set_term_ready(true);
                        t.set_term_subterms(rows_model(&new_terms(terms, &path)));
                    } else {
                        t.set_term_definition(SharedString::from(error_text(is_ru)));
                        // The parent list is gone. Keep the failed term clickable here.
                        t.set_term_subterms(rows_model(&[term]));
                    }
                });
            });
            crate::register_tile_term_stream(tile_id, task.abort_handle());
        }
    };
    let open = std::rc::Rc::new(open);

    {
        let weak = tile.as_weak();
        let open = open.clone();
        tile.on_term_opened(move |term, deeper| {
            let Some(tile) = weak.upgrade() else { return };
            let term = term.to_string();
            let path = next_path(if deeper { path_of(&tile) } else { Vec::new() }, term);
            open(path);
        });
    }
    {
        let weak = tile.as_weak();
        tile.on_term_crumb(move |index| {
            let Some(tile) = weak.upgrade() else { return };
            let mut path = path_of(&tile);
            let keep = usize::try_from(index).unwrap_or(0) + 1;
            if keep >= path.len() {
                return;
            }
            path.truncate(keep);
            open(path);
        });
    }
    {
        let weak = tile.as_weak();
        tile.on_term_closed(move || {
            let Some(tile) = weak.upgrade() else { return };
            crate::abort_tile_term_stream(tile.get_tile_id());
            tile.set_term_ready(false);
            tile.set_term_path(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
            tile.set_term_definition(SharedString::new());
            tile.set_term_subterms(rows_model(&[]));
            tile.set_term_busy(false);
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn retrying_a_nested_definition_uses_the_same_path() {
        let first = next_path(vec!["StatefulSet".into()], "PVC".into());
        assert_eq!(first, ["StatefulSet", "PVC"]);
        assert_eq!(next_path(first.clone(), "PVC".into()), first);
    }

    #[test]
    fn a_definition_is_remembered_per_language_and_question() {
        let path = ["Service-test".to_owned()];
        let k8s = cache_key(42, "ru", "Что такое  Service в Kubernetes?", &path);
        remember(k8s.clone(), "Объект Kubernetes.", &["Pod".to_string()]);
        let question = "что такое service в kubernetes?";
        let same = cache_key(42, "ru", question, &["service-TEST".to_owned()]);
        let (text, terms) = cached(&same).unwrap();
        assert_eq!(text, "Объект Kubernetes.");
        assert_eq!(terms, ["Pod"]);
        for miss in [
            cache_key(43, "ru", question, &path),
            cache_key(42, "en", question, &path),
            cache_key(42, "ru", "Как остановить службу Windows?", &path),
            cache_key(42, "ru", question, &["Cluster".into(), path[0].clone()]),
        ] {
            assert!(cached(&miss).is_none());
        }
        remember(same.clone(), "Новый текст.", &[]);
        assert_eq!(cached(&k8s).unwrap().0, "Новый текст.");
    }
}
