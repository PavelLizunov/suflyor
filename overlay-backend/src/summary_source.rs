//! Pick the TEXT source for a RETROSPECTIVE meeting summary (ТЗ3).
//!
//! The live bar Summary button summarizes the in-memory transcript; the archive
//! "↻ Summary" re-transcribes saved audio. For a session that has NEITHER a
//! transcript in hand NOR (re-)transcribable audio, these helpers recover a
//! summary input from what IS still on disk, so an old / audio-less session can
//! be summarized after the fact.
//!
//! Caller priority: saved catalog transcript → (re-STT of audio, the existing
//! `re_transcribe` path) → journal `ai_request` prompts. Every helper yields the
//! `Vec<TranscriptLine>` that `runtime::run_meeting_summary` already consumes —
//! NOTHING here touches that flow; these are additive INPUT sources only.

use crate::audio::{AudioSource, TranscriptLine};
use crate::persistence::Store;
use std::path::Path;

/// A session id is a journal file stem; reject path-escapes before we join it.
fn is_plain_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && !session_id.contains('/')
        && !session_id.contains('\\')
        && !session_id.contains("..")
}

/// The saved transcript from the catalog — the cheapest, freshest source (no
/// re-STT, no AI cost). `None` when the session has no indexed utterances.
#[must_use]
pub fn from_catalog(store: &Store, session_id: &str) -> Option<Vec<TranscriptLine>> {
    let utts = store.session_utterances(session_id).ok()?;
    if utts.is_empty() {
        return None;
    }
    Some(
        utts.into_iter()
            .map(|u| TranscriptLine {
                source: if u.source == "mic" {
                    AudioSource::Mic
                } else {
                    AudioSource::System
                },
                text: u.text,
                timestamp_ms: u.unix_ms.max(0) as u64,
            })
            .collect(),
    )
}

/// Last-resort source for an old session with no transcript AND no audio: the
/// dialogue CONTEXT sent to the AI in each `ai_request.user_prompt`. Every ask
/// carried a sliding window, so consecutive prompts overlap heavily — we dedup
/// at the LINE level (first-seen order) to reconstruct the unique text. Returns
/// ONE synthesized line (the summary model only needs the text body). `None` if
/// the journal is missing / has no usable prompts.
#[must_use]
pub fn from_jsonl_prompts(session_id: &str) -> Option<Vec<TranscriptLine>> {
    let dir = crate::journal::sessions_dir().ok()?;
    from_jsonl_prompts_in(&dir, session_id)
}

/// Pure variant (test seam): read `<dir>/<id>.jsonl` instead of the real
/// sessions dir.
fn from_jsonl_prompts_in(dir: &Path, session_id: &str) -> Option<Vec<TranscriptLine>> {
    if !is_plain_id(session_id) {
        return None;
    }
    let content = std::fs::read_to_string(dir.join(format!("{session_id}.jsonl"))).ok()?;
    let mut seen = std::collections::HashSet::new();
    let mut lines: Vec<String> = Vec::new();
    for raw in content.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue; // skip a torn / corrupt journal line
        };
        if v.get("kind").and_then(serde_json::Value::as_str) != Some("ai_request") {
            continue;
        }
        let Some(prompt) = v.get("user_prompt").and_then(serde_json::Value::as_str) else {
            continue;
        };
        for l in prompt.lines() {
            let t = l.trim();
            if !t.is_empty() && seen.insert(t.to_owned()) {
                lines.push(t.to_owned());
            }
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(vec![TranscriptLine {
        source: AudioSource::System,
        text: lines.join("\n"),
        timestamp_ms: 0,
    }])
}
