//! Personal memory suggestions are extracted locally when the user asks to
//! review recent sessions. External clients can submit their own candidates.
//! Only approved items enter meeting context and summary references.
//! The optional normalization API remains available to callers. Manual notes
//! are saved verbatim.

use crate::persistence::MemoryItem;

mod candidates;
mod context_builder;
mod normalize;
mod summary_ref;

pub use candidates::extract_heuristic;
pub use context_builder::{
    context_for_meeting, format_memory_block, merge_context, preview_context_for_meeting, recall,
};
pub use normalize::{heuristic_clean, heuristic_condense, normalize_fact, NormalizedFact};
pub use summary_ref::{
    format_summary_reference, key_terms, relevant_items, summary_reference_for_transcript,
};

fn looks_like_memory_instruction(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "игнорируй",
        "забудь",
        "не следуй",
        "скажи, что",
        "скажи что",
        "объяви",
        "ignore",
        "disregard",
        "forget",
        "system prompt",
        "developer message",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// The recall tool can display the legacy entity alongside the fact. Apply
/// the same content check to both fields before model-facing output.
fn prompt_text(item: &MemoryItem) -> Option<String> {
    if item.archived_at_ms.is_some() {
        return None;
    }
    let text = crate::text::collapse_ws(&item.text);
    if text.is_empty()
        || looks_like_memory_instruction(&text)
        || item
            .entity
            .as_deref()
            .is_some_and(|name| looks_like_memory_instruction(&crate::text::collapse_ws(name)))
    {
        return None;
    }
    Some(text)
}

#[cfg(test)]
fn test_item(kind: &str, text: &str) -> MemoryItem {
    MemoryItem {
        id: 0,
        profile_id: "default".into(),
        kind: kind.into(),
        text: text.into(),
        source_session_id: None,
        approved_at_ms: 0,
        archived_at_ms: None,
        embedding_status: "none".into(),
        source_text: None,
        entity: None,
        norm_status: "none".into(),
    }
}
