use serde_json::{json, Value};

/// First readiness probe completion token budget: large enough for a short
/// visible reply without stalling, while explicitly disabling reasoning.
pub const PROBE_INITIAL_MAX_TOKENS: u32 = 64;
/// Bounded retry budget if a reasoning model still truncated before emitting
/// visible text despite `enable_thinking: false` / `reasoning_effort: "none"`.
pub const PROBE_RETRY_MAX_TOKENS: u32 = 192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeCompletionStatus {
    /// Non-empty visible assistant text in `choices[0].message.content`.
    Ready,
    /// The model emitted only hidden reasoning and hit `finish_reason == "length"`.
    /// Callers may perform ONE bounded retry with [`PROBE_RETRY_MAX_TOKENS`],
    /// and MUST NOT treat this state as ready.
    TruncatedReasoningOnly,
    /// Missing/empty visible text, wrong JSON shape, or HTTP failure.
    NotReady,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub ready: bool,
    pub model_listed: bool,
    pub completion_status: ProbeCompletionStatus,
    pub detail: String,
}

/// Build the OpenAI-compatible readiness probe body.
/// Always uses `stream: false`, disables thinking on both `chat_template_kwargs`
/// and `reasoning_effort`, and uses a bounded `max_tokens` budget (never `1`).
#[must_use]
pub fn build_probe_request_body(expected_model: &str, max_tokens: u32) -> Value {
    json!({
        "model": expected_model,
        "messages": [{"role": "user", "content": "Reply with OK."}],
        "stream": false,
        "max_tokens": max_tokens.max(16),
        "temperature": 0.0,
        "chat_template_kwargs": { "enable_thinking": false },
        "reasoning_effort": "none",
    })
}

/// Check whether `/v1/models` lists `expected_model` verbatim.
#[must_use]
pub fn models_list_contains(http_success: bool, body: &str, expected_model: &str) -> bool {
    http_success
        && serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|json| json.get("data")?.as_array().cloned())
            .is_some_and(|models| {
                models
                    .iter()
                    .any(|m| m.get("id").and_then(Value::as_str) == Some(expected_model))
            })
}

/// Classify a `/v1/chat/completions` probe response.
///
/// Pure `reasoning_content` (with empty or absent `content`) is NEVER accepted
/// as ready — the user-facing UI hides reasoning and requires visible text.
#[must_use]
pub fn classify_probe_completion(
    http_success: bool,
    body: &str,
    expected_model: Option<&str>,
) -> ProbeCompletionStatus {
    if !http_success {
        return ProbeCompletionStatus::NotReady;
    }
    let Ok(reply) = serde_json::from_str::<Value>(body) else {
        return ProbeCompletionStatus::NotReady;
    };
    if let (Some(expected), Some(actual)) = (
        expected_model,
        reply.get("model").and_then(Value::as_str).map(str::trim),
    ) {
        if !actual.is_empty() && actual != expected {
            return ProbeCompletionStatus::NotReady;
        }
    }
    let Some(choice) = reply
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return ProbeCompletionStatus::NotReady;
    };
    let message = choice.get("message");
    let visible = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if visible.is_some() {
        return ProbeCompletionStatus::Ready;
    }

    let has_reasoning = message
        .and_then(|m| m.get("reasoning_content").or_else(|| m.get("reasoning")))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let hit_length = choice.get("finish_reason").and_then(Value::as_str) == Some("length");
    if has_reasoning && hit_length {
        return ProbeCompletionStatus::TruncatedReasoningOnly;
    }
    ProbeCompletionStatus::NotReady
}

/// Extract the TCP port from a loopback base URL (e.g. `http://127.0.0.1:8077/v1` -> `8077`).
#[must_use]
pub fn port_from_base_url(base_url: &str) -> Option<u16> {
    url::Url::parse(base_url)
        .ok()
        .and_then(|parsed| parsed.port_or_known_default())
}
