use super::types::{AiEndpoint, AiProtocol};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub async fn acquire_exclusive_ai() -> Result<super::queue::AiPermit> {
    super::queue::acquire_exclusive()
        .await
        .map_err(|_| anyhow!("AI request queue closed"))
}

pub(crate) fn http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

/// Shared HTTP client with redirects disabled (`Policy::none()`) for loopback /
/// local AI endpoints so a local or externally attached server can never redirect
/// requests or bearer tokens off-loopback.
pub(crate) fn local_no_redirect_http_client() -> reqwest::Client {
    static LOCAL_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    LOCAL_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

pub(crate) fn http_client_for_endpoint(endpoint: &AiEndpoint) -> reqwest::Client {
    if endpoint.is_local
        || endpoint.local_policy.is_some()
        || crate::local_ai::catalog::validate_loopback_base_url(&endpoint.base_url).is_ok()
    {
        local_no_redirect_http_client()
    } else {
        http_client()
    }
}

pub(crate) fn http_client_for_url(url: &str) -> reqwest::Client {
    if crate::local_ai::catalog::validate_loopback_base_url(url).is_ok() {
        local_no_redirect_http_client()
    } else {
        http_client()
    }
}

pub(crate) fn transport_failure_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_request() {
        "request"
    } else {
        "transport"
    }
}

pub(crate) static PROMPT_CACHE: AtomicBool = AtomicBool::new(false);

pub fn set_prompt_cache(on: bool) {
    PROMPT_CACHE.store(on, Ordering::Relaxed);
}

pub(crate) fn apply_prompt_cache(body: &mut Value) {
    if !PROMPT_CACHE.load(Ordering::Relaxed) {
        return;
    }
    if let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) {
        if let Some(sys) = msgs
            .iter_mut()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        {
            if let Some(text) = sys
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_owned)
            {
                sys["content"] = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": { "type": "ephemeral" },
                }]);
            }
        }
    }
}

/// Reasoning level per (protocol, base URL) of the remote profiles, set from
/// the config at start and on every change in Settings.
static REASONING_EFFORTS: std::sync::RwLock<Vec<(AiProtocol, String, String)>> =
    std::sync::RwLock::new(Vec::new());

pub fn set_reasoning_efforts(efforts: Vec<(AiProtocol, String, String)>) {
    *REASONING_EFFORTS.write().unwrap_or_else(|p| p.into_inner()) = efforts;
}

/// Add the configured reasoning level for this endpoint to a request body:
/// `reasoning_effort` for Chat Completions, `reasoning.effort` for Responses.
/// Verified P100 models use request-level no-thinking controls instead.
pub(crate) fn apply_reasoning_effort(body: &mut Value, protocol: AiProtocol, base_url: &str) {
    if protocol == AiProtocol::OpenAiCompatible
        && crate::config::p100_origin_allowed(base_url)
        && matches!(
            body["model"].as_str(),
            Some(
                "Qwen4-35B-A3B-Q8_0-BF16"
                    | "Qwen3.8-Flash-Next-UD-IQ2_XS"
                    | "qwen3.8-flash-next-iq2_xs"
            )
        )
    {
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
        body["reasoning_budget_tokens"] = json!(0);
        return;
    }
    let url = base_url.trim().trim_end_matches('/');
    let efforts = REASONING_EFFORTS.read().unwrap_or_else(|p| p.into_inner());
    let Some((_, _, effort)) = efforts
        .iter()
        .find(|(p, u, _)| *p == protocol && u.trim_end_matches('/') == url)
    else {
        return;
    };
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    match protocol {
        AiProtocol::OpenAiCompatible => {
            obj.insert("reasoning_effort".to_string(), json!(effort));
        }
        AiProtocol::OpenAiResponses => {
            obj.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        AiProtocol::AnthropicMessages
        | AiProtocol::CodexSubscription
        | AiProtocol::SubscriptionAnswers => {}
    }
}

pub(crate) static LOCAL_NO_THINK: AtomicBool = AtomicBool::new(false);

pub fn set_local_no_think(on: bool) {
    LOCAL_NO_THINK.store(on, Ordering::Relaxed);
}

pub(crate) fn apply_local_no_think(body: &mut Value, force: bool) {
    if !force && !LOCAL_NO_THINK.load(Ordering::Relaxed) {
        return;
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "chat_template_kwargs".to_string(),
            json!({ "enable_thinking": false }),
        );
    }
}

/// Apply the endpoint's local reasoning policy for `mode`.
///
/// Cloud, P100, and non-OpenAI-compatible routes are untouched. When an
/// explicit `endpoint.local_policy` snapshot is attached, it is authoritative
/// and global `LOCAL_NO_THINK` is never consulted (so a Swift recipe with
/// `ThinkingOverride::Auto` keeps short reasoning even if the legacy toggle is
/// off). Unattached local endpoints fall back to legacy `LOCAL_NO_THINK`.
pub(crate) fn apply_local_policy(
    body: &mut Value,
    endpoint: &AiEndpoint,
    mode: crate::local_ai::catalog::RequestMode,
) {
    if !endpoint.is_local || endpoint.protocol != AiProtocol::OpenAiCompatible {
        return;
    }
    if let Some(policy) = endpoint.local_policy.as_ref() {
        crate::local_ai::catalog::apply_local_thinking_policy(body, policy, mode);
        return;
    }
    let legacy_thinking = !LOCAL_NO_THINK.load(Ordering::Relaxed);
    let fallback = crate::local_ai::catalog::LocalRequestPolicy::legacy(legacy_thinking);
    crate::local_ai::catalog::apply_local_thinking_policy(body, &fallback, mode);
}

pub(crate) fn apply_managed_gemma_sampler(body: &mut Value, base_url: &str, model: &str) {
    if !crate::local_ai::is_managed_llama_endpoint(base_url)
        || !model.to_ascii_lowercase().contains("gemma")
    {
        return;
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert("temperature".to_string(), json!(1.0));
        obj.insert("top_p".to_string(), json!(0.95));
        obj.insert("top_k".to_string(), json!(64));
    }
}

pub(crate) fn is_managed_mlx_endpoint(endpoint: &AiEndpoint) -> bool {
    endpoint.protocol == AiProtocol::OpenAiCompatible
        && endpoint.is_local
        && crate::mlx_install::catalog_model(&endpoint.model).is_some()
        && (endpoint.base_url.trim().is_empty()
            || crate::mlx_runtime::is_owned_endpoint(&endpoint.base_url))
}

pub(crate) async fn resolve_managed_mlx_endpoint(
    mut endpoint: AiEndpoint,
) -> Result<(AiEndpoint, Option<crate::mlx_runtime::MlxRequestLease>)> {
    if !is_managed_mlx_endpoint(&endpoint) {
        return Ok((endpoint, None));
    }
    let model = endpoint.model.clone();
    let acquired = tokio::task::spawn_blocking(move || crate::mlx_runtime::acquire_request(&model))
        .await
        .map_err(|_| anyhow!("MLX model unavailable"))?;
    let (owned, lease) = match acquired {
        Ok(acquired) => acquired,
        Err(_) => {
            log::warn!("MLX model activation failed");
            return Err(anyhow!("MLX model unavailable"));
        }
    };
    endpoint.base_url = owned.base_url;
    endpoint.bearer = owned.bearer;
    endpoint.model = owned.model;
    Ok((endpoint, Some(lease)))
}

pub(crate) fn is_p100_endpoint(endpoint: &AiEndpoint) -> bool {
    endpoint.protocol == AiProtocol::OpenAiCompatible
        && !endpoint.is_local
        && crate::config::p100_origin_allowed(&endpoint.base_url)
}

pub(crate) fn record_p100_success_if_current(
    generation: u64,
    endpoint: &AiEndpoint,
    response_model: Option<&str>,
) {
    if !is_p100_endpoint(endpoint) {
        return;
    }
    let model = response_model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| endpoint.model.trim());
    if !model.is_empty() {
        let _ = crate::guided_setup::p100::record_connected_if_current(generation, model);
    }
}

/// Record a transient transport failure on a P100 endpoint and return the
/// updated generation so a subsequent retry in the same request can still
/// restore `LiveState::Available` when it succeeds.
pub(crate) fn record_p100_transport_unavailable(
    endpoint: &AiEndpoint,
    generation: u64,
) -> Option<u64> {
    if !is_p100_endpoint(endpoint) {
        return None;
    }
    crate::guided_setup::p100::record_unavailable_if_current(generation)
}

/// When a Ninitux AI (P100) request fails because the model was swapped or the
/// worker went offline (`400`/`404`/`422`/`503`) or transport failed, refresh
/// the live gateway status once (guarded by `generation` so a stale reply never
/// overwrites a newer check). Returns `Some((new_model, next_generation))` if
/// the server is available with a different active model so the caller can
/// retry once.
pub(crate) async fn refresh_p100_model_on_error(
    endpoint: &AiEndpoint,
    status_code: Option<u16>,
    generation: u64,
) -> Option<(String, u64)> {
    if !is_p100_endpoint(endpoint) {
        return None;
    }
    let Some(code) = status_code else {
        let _ = crate::guided_setup::p100::record_unavailable_if_current(generation);
        return None;
    };
    if !matches!(code, 400 | 404 | 422 | 503) {
        return None;
    }
    let probed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::task::spawn_blocking(|| crate::guided_setup::p100::status("")),
    )
    .await;
    match probed {
        Ok(Ok(Ok(status))) => {
            let (live, next_gen) =
                crate::guided_setup::p100::record_status_if_current(generation, &status)?;
            match live {
                crate::guided_setup::p100::LiveState::Available { model }
                    if !model.is_empty() && model != endpoint.model =>
                {
                    log::info!("Ninitux AI active model refreshed from gateway");
                    // Return the exact generation atomically produced by
                    // `record_status_if_current`: older peer requests holding
                    // `generation` cannot roll this model back, and a newer
                    // concurrent check cannot have its generation stolen.
                    Some((model, next_gen))
                }
                _ => None,
            }
        }
        _ => {
            let _ = crate::guided_setup::p100::record_unavailable_if_current(generation);
            None
        }
    }
}
