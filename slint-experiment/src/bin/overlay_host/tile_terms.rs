//! Terms under a live answer and the definitions behind them.
//!
//! A fast answer ends with a line of terms (`overlay_backend::runtime::
//! split_terms_line`). The tile shows them as buttons; a click asks the model
//! for a short definition, which ends with terms of its own, so the listener
//! walks a chain of definitions: Answer › StatefulSet › PVC. The chain is the
//! tile's `term-path`; a definition already fetched in this session is shown
//! without asking again.

use crate::ui::{TermRow, TileWindow};
use overlay_backend::ai;
use overlay_backend::config::SharedConfig;
use overlay_backend::runtime::{
    build_term_prompts, hide_terms_line_while_streaming, new_terms, split_terms_line, term_rows,
    StreamFrames, StreamUpdate, TERM_DEFINITION_MAX_TOKENS,
};
use overlay_backend::{
    events::RuntimeEvents,
    journal::{self, JournalEvent},
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use slint_replay::runtime_state::{lock, until_session_changes, SharedSlintRuntime};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Width the term buttons are laid out in: a default tile less its padding.
const TERM_ROW_BUDGET_PX: f32 = 400.0;
/// How often a definition being written is redrawn.
const TERM_STREAM_PUSH: Duration = Duration::from_millis(100);
/// Definitions kept for the session; the oldest half goes when it is full.
const TERM_CACHE_MAX: usize = 200;

/// A definition and the terms it names, by `cache_key`.
static DEFINITIONS: Mutex<Vec<(String, String, Vec<String>)>> = Mutex::new(Vec::new());

/// A definition depends on the answer language and on the question it was
/// asked for ("Service" in Kubernetes is not a Windows service), so both are
/// part of the key with the term in any case.
fn cache_key(term: &str, language: &str, question: &str) -> String {
    format!(
        "{language}\u{1}{}\u{1}{}",
        overlay_backend::text::collapse_ws(question).to_lowercase(),
        term.to_lowercase()
    )
}

fn cached(key: &str) -> Option<(String, Vec<String>)> {
    let cache = DEFINITIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, text, terms)| (text.clone(), terms.clone()))
}

fn remember(key: String, text: &str, terms: &[String]) {
    let mut cache = DEFINITIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= TERM_CACHE_MAX {
        cache.drain(..TERM_CACHE_MAX / 2);
    }
    cache.retain(|(k, _, _)| *k != key);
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
    if terms.is_empty() {
        return;
    }
    // Bumped by every open, back and close: a definition still being written
    // for an earlier term does not land on the one shown now.
    let generation = Arc::new(AtomicU64::new(0));
    let question = Arc::new(question);

    let open = {
        let weak = tile.as_weak();
        let cfg = cfg.clone();
        let runtime = runtime.clone();
        let events = events.clone();
        let rt_handle = rt_handle.clone();
        let generation = generation.clone();
        move |path: Vec<String>| {
            let Some(tile) = weak.upgrade() else { return };
            let tile_id = tile.get_tile_id();
            if !crate::tile_request_open(tile_id) {
                return;
            }
            let Some((term, earlier)) = path.split_last() else {
                return;
            };
            crate::abort_tile_term_stream(tile_id);
            let term = term.clone();
            let gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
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
            let key = cache_key(&term, &language, &question);
            if let Some((text, terms)) = cached(&key) {
                tile.set_term_busy(false);
                tile.set_term_definition(SharedString::from(text));
                tile.set_term_subterms(rows_model(&new_terms(terms, &path)));
                return;
            }
            tile.set_term_busy(true);
            tile.set_term_definition(SharedString::new());
            tile.set_term_subterms(rows_model(&[]));
            let (system, user) = build_term_prompts(&term, earlier, &question, &language);
            let free = endpoint.is_cost_free();
            let model = endpoint.model.clone();
            let (session, scope, journal) = {
                let mut state = lock(&runtime);
                (
                    state.session_gen,
                    state.session_request_scope(),
                    state.journal.clone().map(journal::Journal::for_ai_request),
                )
            };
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
            let generation = generation.clone();
            let runtime = runtime.clone();
            let task = rt_handle.spawn(async move {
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
                                if generation.load(Ordering::SeqCst) != gen {
                                    return None;
                                }
                            }
                            Some(StreamUpdate::Repaint) => {
                                let shown = hide_terms_line_while_streaming(&text);
                                let weak = weak.clone();
                                let generation = generation.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if generation.load(Ordering::SeqCst) != gen {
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
                    let (body, terms) = split_terms_line(&text);
                    (!body.trim().is_empty()).then_some((body, terms))
                })
                .await
                .flatten();
                let _ = slint::invoke_from_event_loop(move || {
                    if generation.load(Ordering::SeqCst) != gen
                        || !crate::tile_request_open(tile_id)
                    {
                        return;
                    }
                    let Some(t) = weak.upgrade() else { return };
                    t.set_term_busy(false);
                    if let Some((body, terms)) =
                        result.filter(|_| lock(&runtime).session_gen == session)
                    {
                        remember(key, &body, &terms);
                        let path = path_of(&t);
                        t.set_term_definition(SharedString::from(body));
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
            generation.fetch_add(1, Ordering::SeqCst);
            let Some(tile) = weak.upgrade() else { return };
            crate::abort_tile_term_stream(tile.get_tile_id());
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
        let k8s = cache_key("Service-test", "ru", "Что такое  Service в Kubernetes?");
        remember(k8s.clone(), "Объект Kubernetes.", &["Pod".to_string()]);
        let same = cache_key("service-TEST", "ru", "что такое service в kubernetes?");
        let (text, terms) = cached(&same).unwrap();
        assert_eq!(text, "Объект Kubernetes.");
        assert_eq!(terms, ["Pod"]);
        assert!(cached(&cache_key(
            "Service-test",
            "en",
            "Что такое Service в Kubernetes?"
        ))
        .is_none());
        assert!(cached(&cache_key(
            "Service-test",
            "ru",
            "Как остановить службу Windows?"
        ))
        .is_none());
        remember(same.clone(), "Новый текст.", &[]);
        assert_eq!(cached(&k8s).unwrap().0, "Новый текст.");
    }
}
