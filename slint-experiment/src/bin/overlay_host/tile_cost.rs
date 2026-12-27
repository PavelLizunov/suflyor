//! Session cost accounting and transcript selection for manual questions.
use super::{Arc, RuntimeEvents, SharedSlintRuntime};

/// Re-exported so the existing binary ask paths keep their crate-root import.
pub(crate) use slint_replay::runtime_state::cost_cap_reason;

/// Label the bounded conversation context, retaining the interviewer's
/// question even after a long run of microphone utterances.
pub(crate) fn select_recent_labeled(
    transcript: &std::collections::VecDeque<overlay_backend::audio::TranscriptLine>,
    max: usize,
) -> Vec<String> {
    overlay_backend::runtime::select_conversation_lines(transcript, max)
        .into_iter()
        .map(|l| {
            let src = match l.source {
                overlay_backend::audio::AudioSource::System => "[СОБЕСЕДНИК]",
                overlay_backend::audio::AudioSource::Mic => "[ПОЛЬЗОВАТЕЛЬ]",
            };
            format!("{src} {}", l.text)
        })
        .collect()
}

/// Cancellation can race a response already posted to the UI queue.
pub(crate) fn record_manual_cost(rt: &SharedSlintRuntime, generation: u64, micro: u64) -> bool {
    let mut state = slint_replay::runtime_state::lock(rt);
    if state.session_gen != generation || state.capture_stopping {
        return false;
    }
    state.session_cost_microcents = state.session_cost_microcents.saturating_add(micro);
    true
}

/// Manual requests warn at the spending cap and remain available.
pub(crate) fn warn_if_over_cost_cap(
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    cost_free: bool,
    source: &str,
) {
    if cost_free {
        return;
    }
    let cap_usd = cfg.read().max_session_cost_usd;
    let current_micro = slint_replay::runtime_state::lock(slint_rt).session_cost_microcents;
    if let Some(reason) = cost_cap_reason(cap_usd, current_micro) {
        events.emit(
            "cost:cap-hit",
            serde_json::json!({
                "reason": reason,
                "source": source,
                "blocking": false,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint_replay::runtime_state::{lock, shared_runtime};

    #[test]
    fn queued_replies_cannot_bill_another_meeting() {
        let rt = shared_runtime();
        assert!(record_manual_cost(&rt, 0, 15));
        lock(&rt).capture_stopping = true;
        assert!(!record_manual_cost(&rt, 0, 50));
        assert_eq!(lock(&rt).session_cost_microcents, 15);
        {
            let mut state = lock(&rt);
            state.capture_stopping = false;
            state.session_gen = 2;
            state.session_cost_microcents = 0;
        }
        assert!(!record_manual_cost(&rt, 0, 50));
        assert!(record_manual_cost(&rt, 2, 7));
        assert_eq!(lock(&rt).session_cost_microcents, 7);
    }
}
