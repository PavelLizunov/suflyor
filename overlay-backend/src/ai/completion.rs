use super::control::{
    apply_local_no_think, apply_local_policy, apply_managed_gemma_sampler, apply_prompt_cache,
    apply_reasoning_effort, http_client_for_endpoint, http_client_for_url, is_p100_endpoint,
    record_p100_success_if_current, record_p100_transport_unavailable, refresh_p100_model_on_error,
    resolve_managed_mlx_endpoint, transport_failure_kind, PROMPT_CACHE,
};
use super::pricing::TokenUsage;
use super::provider;
use super::stream::codex_failure_message;
use super::tps::record_tps;
use super::types::{AiEndpoint, AiProtocol, ChatMessage};
use crate::local_ai::catalog::RequestMode;
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

fn raw_endpoint(base_url: &str, bearer: &str, model: &str, is_local: bool) -> AiEndpoint {
    AiEndpoint {
        protocol: AiProtocol::OpenAiCompatible,
        base_url: base_url.to_string(),
        bearer: bearer.to_string(),
        model: model.to_string(),
        reasoning_effort: None,
        is_local,
        local_policy: None,
    }
}

pub async fn complete_with_usage(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<(String, TokenUsage)> {
    let endpoint = raw_endpoint(base_url, bearer, model, false);
    complete_with_usage_inner(&endpoint, messages, max_tokens, RequestMode::Deep).await
}

pub async fn complete_with_usage_endpoint(
    endpoint: &AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<(String, TokenUsage)> {
    if endpoint.protocol == AiProtocol::SubscriptionAnswers {
        check_deep_lock_endpoint(endpoint)?;
        let _permit = super::queue::acquire()
            .await
            .map_err(|_| anyhow!("AI request replaced by a newer one"))?;
        let (text, finish_reason) =
            super::subscription_answers::answer_with_limit(&endpoint.model, &messages, max_tokens)
                .await?;
        return Ok((
            text,
            TokenUsage {
                finish_reason,
                ..TokenUsage::default()
            },
        ));
    }
    if endpoint.protocol == AiProtocol::CodexSubscription {
        let model = endpoint.model.clone();
        let reasoning_effort = endpoint.reasoning_effort.clone();
        return tokio::task::spawn_blocking(move || {
            let mut text = String::new();
            let usage = crate::codex_subscription::run_turn(
                &model,
                reasoning_effort.as_deref(),
                &messages,
                |event| {
                    if let crate::codex_subscription::TurnEvent::Delta { text: delta } = event {
                        text.push_str(&delta);
                    }
                    true
                },
            )
            .map_err(|failure| anyhow!(codex_failure_message(failure)))?;
            Ok((text, usage))
        })
        .await
        .map_err(|_| anyhow!("Codex answer unavailable"))?;
    }
    let (endpoint, _mlx_lease) = resolve_managed_mlx_endpoint(endpoint.clone()).await?;
    check_deep_lock_endpoint(&endpoint)?;
    super::local_server::local_request_kind(&endpoint).await;
    complete_with_usage_inner(&endpoint, messages, max_tokens, RequestMode::Deep).await
}

pub async fn complete(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<String> {
    let is_local = crate::local_ai::is_managed_llama_endpoint(base_url)
        || crate::local_ai::is_managed_strata_endpoint(base_url);
    let endpoint = raw_endpoint(base_url, bearer, model, is_local);
    complete_with_usage_inner(&endpoint, messages, max_tokens, RequestMode::Structured)
        .await
        .map(|(text, _)| text)
}

pub async fn complete_endpoint(
    endpoint: &AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<String> {
    if matches!(
        endpoint.protocol,
        AiProtocol::CodexSubscription | AiProtocol::SubscriptionAnswers
    ) {
        return complete_with_usage_endpoint(endpoint, messages, max_tokens)
            .await
            .map(|(text, _)| text);
    }
    let (endpoint, _mlx_lease) = resolve_managed_mlx_endpoint(endpoint.clone()).await?;
    check_deep_lock_endpoint(&endpoint)?;
    super::local_server::local_request_kind(&endpoint).await;
    complete_with_usage_inner(&endpoint, messages, max_tokens, RequestMode::Structured)
        .await
        .map(|(text, _)| text)
}

/// Complete under the two permits already held by `ManagedPrepSession`.
pub(crate) async fn complete_exclusive(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<String> {
    let endpoint = raw_endpoint(base_url, bearer, model, true);
    complete_with_usage_unlocked(&endpoint, messages, max_tokens, RequestMode::Structured)
        .await
        .map(|(text, _)| text)
}

pub(crate) async fn complete_with_usage_inner(
    endpoint: &AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    mode: RequestMode,
) -> Result<(String, TokenUsage)> {
    check_deep_lock_endpoint(endpoint)?;
    // Keep the permit through retries, as in v0.38.0.
    let _permit = super::queue::acquire()
        .await
        .map_err(|_| anyhow!("AI request replaced by a newer one"))?;
    complete_with_usage_unlocked(endpoint, messages, max_tokens, mode).await
}

fn check_deep_lock_endpoint(endpoint: &AiEndpoint) -> Result<()> {
    if crate::deep_lock::endpoint_blocked_for_policy(
        crate::deep_lock::deep_lock_active(),
        &endpoint.base_url,
        endpoint.local_policy.as_ref(),
    ) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum P100RetryDecision {
    TryModelRefresh,
    MarkUnavailableKeepBudget,
    FailAfterRefresh,
    NormalLoop,
}

fn decide_p100_error(
    is_p100: bool,
    status_code: Option<u16>,
    already_refreshed: bool,
) -> P100RetryDecision {
    if !is_p100 {
        return P100RetryDecision::NormalLoop;
    }
    match status_code {
        Some(400 | 404 | 422 | 503) if !already_refreshed => P100RetryDecision::TryModelRefresh,
        Some(400 | 404 | 422 | 503) => P100RetryDecision::FailAfterRefresh,
        None => P100RetryDecision::MarkUnavailableKeepBudget,
        Some(_) => P100RetryDecision::NormalLoop,
    }
}

async fn complete_with_usage_unlocked(
    endpoint: &AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    mode: RequestMode,
) -> Result<(String, TokenUsage)> {
    const MAX_ATTEMPTS: usize = 3;
    let mut current_endpoint = endpoint.clone();
    let mut p100_refreshed = false;
    let mut p100_gen = crate::guided_setup::p100::current_live_generation();
    let mut attempt: usize = 1;

    loop {
        check_deep_lock_endpoint(&current_endpoint)?;
        let (resolved, _mlx_lease) = resolve_managed_mlx_endpoint(current_endpoint.clone()).await?;

        check_deep_lock_endpoint(&resolved)?;
        match complete_once(&resolved, messages.clone(), max_tokens, mode).await {
            Ok(result) => {
                if !result.0.trim().is_empty() {
                    record_p100_success_if_current(p100_gen, &resolved, None);
                }
                return Ok(result);
            }
            Err(e) => {
                // A provider-declared failure is not a transport failure.
                // Retrying can bill for another answer to the same question.
                if e.is::<provider::InvalidCompletion>() {
                    return Err(e);
                }
                // Always handle explicit RateLimit (HTTP 429) before P100 error
                // classification so 429 never falls into the transport/None branch
                // and wrongly marks P100 unavailable.
                if e.is::<crate::RateLimit>() {
                    log::warn!("AI complete rate-limited (no retry)");
                    return Err(e);
                }
                let msg = format!("{e:#}");
                let status_code = parse_http_status_code(&msg);
                match decide_p100_error(is_p100_endpoint(&resolved), status_code, p100_refreshed) {
                    P100RetryDecision::TryModelRefresh => {
                        p100_refreshed = true;
                        if let Some(new_model) =
                            refresh_p100_model_on_error(&resolved, status_code, &mut p100_gen).await
                        {
                            current_endpoint.model = new_model;
                            // Perform exactly one immediate retry with the
                            // refreshed model (even if this was attempt 3).
                            continue;
                        }
                    }
                    P100RetryDecision::FailAfterRefresh => {
                        log::warn!(
                            "AI complete P100 failure after model refresh (no further retry): {msg}"
                        );
                        return Err(e);
                    }
                    P100RetryDecision::MarkUnavailableKeepBudget => {
                        if let Some(next_gen) =
                            record_p100_transport_unavailable(&resolved, p100_gen)
                        {
                            p100_gen = next_gen;
                        }
                    }
                    P100RetryDecision::NormalLoop => {}
                }

                if is_permanent_ai_error(&msg) {
                    log::warn!("AI complete permanent failure (no retry): {msg}");
                    return Err(e);
                }
                if attempt >= MAX_ATTEMPTS {
                    log::warn!("AI complete final attempt {} failed: {msg}", attempt);
                    return Err(e);
                }
                let delay_ms = 1000u64 * (1u64 << (attempt - 1)); // 1s, then 2s
                log::warn!(
                    "AI complete attempt {}/{} failed: {msg} — retrying in {}ms",
                    attempt,
                    MAX_ATTEMPTS,
                    delay_ms
                );
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
        }
    }
}

fn parse_http_status_code(msg: &str) -> Option<u16> {
    let rest = msg.split("HTTP ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

pub fn is_permanent_ai_error(msg: &str) -> bool {
    if crate::deep_lock::is_blocked_error(msg) {
        return true;
    }
    if let Some(code) = parse_http_status_code(msg) {
        return (400..500).contains(&code) && code != 429;
    }
    false
}

pub(crate) async fn complete_once(
    endpoint: &AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    mode: RequestMode,
) -> Result<(String, TokenUsage)> {
    let protocol = endpoint.protocol;
    let base_url = &endpoint.base_url;
    let model = &endpoint.model;
    let t0 = std::time::Instant::now();
    if crate::deep_lock::endpoint_blocked_for_policy(
        crate::deep_lock::deep_lock_active(),
        base_url,
        endpoint.local_policy.as_ref(),
    ) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
    let client = http_client_for_endpoint(endpoint);
    let url = format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        provider::endpoint_path(protocol)?
    );
    let prompt_cache = PROMPT_CACHE.load(std::sync::atomic::Ordering::Relaxed)
        && protocol.supports_prompt_cache_control();
    let mut body =
        provider::request_body(protocol, model, &messages, max_tokens, false, prompt_cache)?;
    apply_reasoning_effort(&mut body, protocol, base_url);
    if protocol == AiProtocol::OpenAiCompatible {
        apply_prompt_cache(&mut body);
        apply_local_policy(&mut body, endpoint, mode);
        apply_managed_gemma_sampler(&mut body, base_url, model);
        if let Some(kind) = super::local_server::known_kind(base_url) {
            super::local_server::apply_kind_hints(&mut body, kind);
        }
    }
    let _done = super::local_server::request_started(base_url, &messages);

    log::info!(
        "AI complete → provider (protocol={}, msgs={})",
        protocol.label(),
        messages.len()
    );

    let request = client
        .post(&url)
        .timeout(std::time::Duration::from_secs(180));
    let resp = match provider::send(request.json(&body), endpoint).await {
        Ok(r) => r,
        Err(error) => {
            // The kind (timeout, connect, ...) carries no address, so the tile
            // can tell "did not answer in time" from "could not connect".
            let kind = transport_failure_kind(&error);
            log::warn!("AI complete transport error ({kind})");
            return Err(anyhow!("AI connection error ({kind})"));
        }
    };
    if !resp.status().is_success() {
        if let Some(rate_limit) = crate::RateLimit::from_response(&resp) {
            return Err(rate_limit.into());
        }
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        log::warn!(
            "{}",
            crate::http_log::http_error_line("AI complete", status.as_u16(), body.len())
        );
        anyhow::bail!("HTTP {status}");
    }
    let v: Value = resp.json().await.context("parse json")?;
    let (text, usage) = provider::parse_completion(protocol, &v, t0.elapsed().as_secs_f64())?;
    record_tps(usage.tok_per_sec);
    Ok((text, usage))
}

pub async fn count_chat_tokens(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: &[ChatMessage],
) -> Result<u64> {
    count_chat_tokens_endpoint(
        &AiEndpoint {
            protocol: AiProtocol::OpenAiCompatible,
            base_url: base_url.to_string(),
            bearer: bearer.to_string(),
            model: model.to_string(),
            reasoning_effort: None,
            is_local: true,
            local_policy: None,
        },
        messages,
    )
    .await
}

pub async fn count_chat_tokens_endpoint(
    endpoint: &AiEndpoint,
    messages: &[ChatMessage],
) -> Result<u64> {
    if crate::deep_lock::endpoint_blocked_for_policy(
        crate::deep_lock::deep_lock_active(),
        &endpoint.base_url,
        endpoint.local_policy.as_ref(),
    ) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
    let base_url = endpoint.base_url.as_str();
    let model = endpoint.model.as_str();
    let url = format!(
        "{}/chat/completions/input_tokens",
        base_url.trim_end_matches('/')
    );
    let mut body = json!({
        "model": model,
        "messages": messages,
    });
    apply_prompt_cache(&mut body);
    apply_local_no_think(&mut body, true);
    apply_managed_gemma_sampler(&mut body, base_url, model);
    let request = http_client_for_url(base_url)
        .post(url)
        .timeout(std::time::Duration::from_secs(30))
        .json(&body);
    let response = provider::send(request, endpoint)
        .await
        .context("count local prompt tokens")?;
    if !response.status().is_success() {
        anyhow::bail!("local prompt token count failed");
    }
    response
        .json::<Value>()
        .await
        .context("parse local prompt token count")?
        .get("input_tokens")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("local prompt token count missing"))
}

#[cfg(test)]
mod p100_retry_tests {
    use super::*;
    use crate::ai::control::apply_p100_probe;
    use crate::guided_setup::p100::{self, Capacity, LiveState, RequestState, Status};

    fn probe(state: Capacity, model: &str) -> Status {
        Status {
            state,
            model: model.into(),
            request_state: RequestState::None,
        }
    }

    #[test]
    fn successful_503_retry_restores_availability_without_an_immediate_replay() {
        let _guard = p100::live_state_test_lock();
        let ep = raw_endpoint(crate::config::P100_RELEASE_BASE_URL, "", "a", false);
        for status in [
            None,
            Some(probe(Capacity::Offline, "")),
            Some(probe(Capacity::Busy, "a")),
            Some(probe(Capacity::Available, "a")),
        ] {
            let mut generation = p100::begin_live_update();
            let start = generation;
            assert_eq!(
                decide_p100_error(is_p100_endpoint(&ep), Some(503), false),
                P100RetryDecision::TryModelRefresh
            );
            assert_eq!(
                apply_p100_probe(&ep.model, &mut generation, status.as_ref()),
                None
            );
            assert_ne!(generation, start);
            assert!(!is_permanent_ai_error("HTTP 503 Service Unavailable"));
            record_p100_success_if_current(generation, &ep, None);
            assert_eq!(
                p100::live_state(),
                LiveState::Available { model: "a".into() }
            );
        }
        p100::reset_live_state();
    }

    #[test]
    fn late_503_probe_and_retry_cannot_claim_a_newer_generation() {
        let _guard = p100::live_state_test_lock();
        let ep = raw_endpoint(crate::config::P100_RELEASE_BASE_URL, "", "a", false);
        let mut old = p100::begin_live_update();
        let mut winner = old;
        let replacement = probe(Capacity::Available, "b");
        assert_eq!(
            apply_p100_probe("a", &mut winner, Some(&replacement)).as_deref(),
            Some("b")
        );
        for late in [None, Some(probe(Capacity::Available, "c"))] {
            assert_eq!(apply_p100_probe("a", &mut old, late.as_ref()), None);
            assert_ne!(old, winner);
            record_p100_success_if_current(old, &ep, None);
            assert_eq!(
                p100::live_state(),
                LiveState::Available { model: "b".into() }
            );
        }
        p100::reset_live_state();
    }

    #[test]
    fn p100_retry_policy_handles_404_503_transport_and_second_failure() {
        // First 404/503 triggers a single model refresh.
        assert_eq!(
            decide_p100_error(true, Some(404), false),
            P100RetryDecision::TryModelRefresh
        );
        // After model refresh, a subsequent 503 fails immediately (no 3rd send).
        assert_eq!(
            decide_p100_error(true, Some(503), true),
            P100RetryDecision::FailAfterRefresh
        );
        // Transport failure does not consume the HTTP-status refresh budget.
        assert_eq!(
            decide_p100_error(true, None, false),
            P100RetryDecision::MarkUnavailableKeepBudget
        );
        // 500 stays in the normal transient retry loop; non-P100 always NormalLoop.
        assert_eq!(
            decide_p100_error(true, Some(500), false),
            P100RetryDecision::NormalLoop
        );
        assert_eq!(
            decide_p100_error(false, Some(404), false),
            P100RetryDecision::NormalLoop
        );
    }
}
