use super::control::{
    apply_local_no_think, apply_managed_gemma_sampler, apply_prompt_cache, apply_reasoning_effort,
    http_client, resolve_managed_mlx_endpoint, transport_failure_kind, PROMPT_CACHE,
};
use super::pricing::TokenUsage;
use super::provider;
use super::stream::codex_failure_message;
use super::tps::record_tps;
use super::types::{AiEndpoint, AiProtocol, ChatMessage};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

pub async fn complete_with_usage(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<(String, TokenUsage)> {
    complete_with_usage_inner(
        AiProtocol::OpenAiCompatible,
        base_url,
        bearer,
        model,
        messages,
        max_tokens,
        false,
    )
    .await
}

pub async fn complete_with_usage_endpoint(
    endpoint: &AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<(String, TokenUsage)> {
    if endpoint.protocol == AiProtocol::SubscriptionAnswers {
        check_deep_lock(&endpoint.base_url)?;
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
    check_deep_lock(&endpoint.base_url)?;
    super::local_server::local_request_kind(&endpoint).await;
    complete_with_usage_inner(
        endpoint.protocol,
        &endpoint.base_url,
        &endpoint.bearer,
        &endpoint.model,
        messages,
        max_tokens,
        false,
    )
    .await
}

pub async fn complete(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> Result<String> {
    complete_with_usage_inner(
        AiProtocol::OpenAiCompatible,
        base_url,
        bearer,
        model,
        messages,
        max_tokens,
        true,
    )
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
    check_deep_lock(&endpoint.base_url)?;
    super::local_server::local_request_kind(&endpoint).await;
    complete_with_usage_inner(
        endpoint.protocol,
        &endpoint.base_url,
        &endpoint.bearer,
        &endpoint.model,
        messages,
        max_tokens,
        true,
    )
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
    complete_with_usage_unlocked(
        AiProtocol::OpenAiCompatible,
        base_url,
        bearer,
        model,
        messages,
        max_tokens,
        true,
    )
    .await
    .map(|(text, _)| text)
}

pub(crate) async fn complete_with_usage_inner(
    protocol: AiProtocol,
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    force_no_think: bool,
) -> Result<(String, TokenUsage)> {
    check_deep_lock(base_url)?;
    // Keep the permit through retries, as in v0.38.0.
    let _permit = super::queue::acquire()
        .await
        .map_err(|_| anyhow!("AI request replaced by a newer one"))?;
    complete_with_usage_unlocked(
        protocol,
        base_url,
        bearer,
        model,
        messages,
        max_tokens,
        force_no_think,
    )
    .await
}

fn check_deep_lock(base_url: &str) -> Result<()> {
    if crate::deep_lock::endpoint_blocked(crate::deep_lock::deep_lock_active(), base_url) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
    Ok(())
}

async fn complete_with_usage_unlocked(
    protocol: AiProtocol,
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    force_no_think: bool,
) -> Result<(String, TokenUsage)> {
    const MAX_ATTEMPTS: usize = 3;
    let mut last_err = None;

    for attempt in 1..=MAX_ATTEMPTS {
        check_deep_lock(base_url)?;
        let (endpoint, _mlx_lease) = resolve_managed_mlx_endpoint(AiEndpoint {
            protocol,
            base_url: base_url.to_string(),
            bearer: bearer.to_string(),
            model: model.to_string(),
            reasoning_effort: None,
            is_local: false,
        })
        .await?;

        check_deep_lock(&endpoint.base_url)?;
        match complete_once(
            endpoint.protocol,
            &endpoint.base_url,
            &endpoint.bearer,
            &endpoint.model,
            messages.clone(),
            max_tokens,
            force_no_think,
        )
        .await
        {
            Ok(result) => return Ok(result),
            Err(e) => {
                let msg = format!("{e:#}");
                if e.is::<crate::RateLimit>() || is_permanent_ai_error(&msg) {
                    log::warn!("AI complete permanent failure (no retry): {msg}");
                    return Err(e);
                }
                if attempt == MAX_ATTEMPTS {
                    log::warn!("AI complete final attempt {} failed: {msg}", attempt);
                    last_err = Some(e);
                    break;
                }
                let delay_ms = 1000u64 * (1u64 << (attempt - 1)); // 1s, 2s, 4s
                log::warn!(
                    "AI complete attempt {}/{} failed: {msg} — retrying in {}ms",
                    attempt,
                    MAX_ATTEMPTS,
                    delay_ms
                );
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("AI complete failed without specific error")))
}

pub fn is_permanent_ai_error(msg: &str) -> bool {
    if crate::deep_lock::is_blocked_error(msg) {
        return true;
    }
    if let Some(rest) = msg.split("HTTP ").nth(1) {
        let code: u16 = rest
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        return (400..500).contains(&code) && code != 429;
    }
    false
}

pub(crate) async fn complete_once(
    protocol: AiProtocol,
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    force_no_think: bool,
) -> Result<(String, TokenUsage)> {
    let t0 = std::time::Instant::now();
    if crate::deep_lock::endpoint_blocked(crate::deep_lock::deep_lock_active(), base_url) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
    let client = http_client();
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
        apply_local_no_think(&mut body, force_no_think);
        apply_managed_gemma_sampler(&mut body, base_url, model);
        if let Some(kind) = super::local_server::known_kind(base_url) {
            super::local_server::apply_kind_hints(&mut body, kind);
        }
    }
    let _done = super::local_server::request_started(base_url, &messages);

    log::info!(
        "AI complete → provider (protocol={}, model={}, msgs={})",
        protocol.label(),
        model,
        messages.len()
    );

    let request = client
        .post(&url)
        .timeout(std::time::Duration::from_secs(180));
    let resp = match provider::authorize(request, protocol, bearer)
        .json(&body)
        .send()
        .await
    {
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
    let (text, usage) = provider::parse_completion(protocol, &v, t0.elapsed().as_secs_f64());
    record_tps(usage.tok_per_sec);
    Ok((text, usage))
}

pub async fn count_chat_tokens(
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: &[ChatMessage],
) -> Result<u64> {
    if crate::deep_lock::endpoint_blocked(crate::deep_lock::deep_lock_active(), base_url) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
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
    let response = http_client()
        .post(url)
        .timeout(std::time::Duration::from_secs(30))
        .bearer_auth(bearer)
        .json(&body)
        .send()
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
