use serde_json::{json, Value};

use super::types::{
    Effort, LocalRequestPolicy, RequestMode, ThinkingOverride, ThinkingPolicy, ThinkingWireSupport,
};

/// Concrete reasoning directive produced for one outgoing local request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedThinking {
    /// Explicitly turn reasoning off for this request.
    Disable,
    /// Allow short/bounded reasoning (e.g. `Swift-Qwen4-35B-A3B` in `FastLive`).
    AllowShort {
        effort: Effort,
        budget_tokens: Option<u32>,
    },
    /// Explicitly allow reasoning when the user forced `ThinkingOverride::On`.
    Enable,
    /// Do not inject an override; let the model/engine default apply.
    LeaveDefault,
}

/// Resolve the reasoning behavior for one local request.
///
/// Rules:
/// - `Structured` and `Probe` ALWAYS disable thinking regardless of user settings.
/// - Explicit `ThinkingOverride::Off` ALWAYS disables thinking.
/// - `ThinkingOverride::Auto` applies the recipe's `fast`/`deep` policy (allowing
///   `Swift-Qwen4-35B-A3B` to keep short reasoning on in `FastLive` even when
///   legacy `ai_local_thinking` is `false`).
/// - Missing `override_mode` (`None`) preserves exact legacy `ai_local_thinking`
///   semantics: `FastLive` disables thinking, `Deep` follows `legacy_local_thinking`.
#[must_use]
pub fn resolve_thinking(policy: &LocalRequestPolicy, mode: RequestMode) -> ResolvedThinking {
    match mode {
        RequestMode::Structured | RequestMode::Probe => return ResolvedThinking::Disable,
        RequestMode::FastLive | RequestMode::Deep => {}
    }

    match policy.override_mode {
        Some(ThinkingOverride::Off) => ResolvedThinking::Disable,
        Some(ThinkingOverride::On) => match mode {
            RequestMode::FastLive => ResolvedThinking::AllowShort {
                effort: Effort::Low,
                budget_tokens: policy.short_reasoning_budget_tokens,
            },
            RequestMode::Deep => ResolvedThinking::Enable,
            RequestMode::Structured | RequestMode::Probe => ResolvedThinking::Disable,
        },
        Some(ThinkingOverride::Auto) => {
            let selected = match mode {
                RequestMode::FastLive => policy.fast,
                RequestMode::Deep => policy.deep,
                RequestMode::Structured | RequestMode::Probe => ThinkingPolicy::ForceOff,
            };
            match selected {
                ThinkingPolicy::ForceOff => ResolvedThinking::Disable,
                ThinkingPolicy::AllowShort { effort } => ResolvedThinking::AllowShort {
                    effort,
                    budget_tokens: policy.short_reasoning_budget_tokens,
                },
                ThinkingPolicy::EngineDefault => ResolvedThinking::LeaveDefault,
                ThinkingPolicy::FollowUser => {
                    if policy.legacy_local_thinking {
                        ResolvedThinking::LeaveDefault
                    } else {
                        ResolvedThinking::Disable
                    }
                }
            }
        }
        None => match mode {
            RequestMode::FastLive => ResolvedThinking::Disable,
            RequestMode::Deep => {
                if policy.legacy_local_thinking {
                    ResolvedThinking::LeaveDefault
                } else {
                    ResolvedThinking::Disable
                }
            }
            RequestMode::Structured | RequestMode::Probe => ResolvedThinking::Disable,
        },
    }
}

/// Apply a resolved local reasoning decision to an OpenAI-compatible request body
/// using only the wire fields declared supported by the engine.
pub fn apply_resolved_thinking(
    body: &mut Value,
    resolved: ResolvedThinking,
    wire: &ThinkingWireSupport,
    is_guided_inkling: bool,
) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    match resolved {
        ResolvedThinking::Disable => {
            if wire.chat_template_enable_thinking {
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    json!({ "enable_thinking": false }),
                );
            }
            if wire.reasoning_effort {
                obj.insert("reasoning_effort".to_string(), json!("none"));
            }
            if is_guided_inkling && wire.inkling_budget_one_close {
                // Inkling can still open a hidden thinking block at effort "none".
                // A positive budget of 1 closes that block; 0 removes Strata's limit.
                obj.insert("reasoning_budget_tokens".to_string(), json!(1));
            }
        }
        ResolvedThinking::AllowShort {
            effort,
            budget_tokens,
        } => {
            if wire.chat_template_enable_thinking {
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    json!({ "enable_thinking": true }),
                );
            }
            if wire.reasoning_effort {
                obj.insert("reasoning_effort".to_string(), json!(effort.as_wire_str()));
            }
            if wire.reasoning_budget_tokens {
                if let Some(tokens) = budget_tokens.filter(|&t| t > 0) {
                    obj.insert("reasoning_budget_tokens".to_string(), json!(tokens));
                }
            }
        }
        ResolvedThinking::Enable => {
            if wire.chat_template_enable_thinking {
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    json!({ "enable_thinking": true }),
                );
            }
        }
        ResolvedThinking::LeaveDefault => {}
    }
}

/// Convenience helper combining [`resolve_thinking`] and [`apply_resolved_thinking`].
pub fn apply_local_thinking_policy(
    body: &mut Value,
    policy: &LocalRequestPolicy,
    mode: RequestMode,
) -> ResolvedThinking {
    let resolved = resolve_thinking(policy, mode);
    apply_resolved_thinking(body, resolved, &policy.wire, policy.is_guided_inkling);
    resolved
}
