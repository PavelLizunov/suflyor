use super::control::{
    apply_local_policy, apply_managed_gemma_sampler, apply_prompt_cache, apply_reasoning_effort,
    http_client_for_endpoint, record_p100_success_if_current, record_p100_transport_unavailable,
    refresh_p100_model_on_error, resolve_managed_mlx_endpoint, transport_failure_kind,
    PROMPT_CACHE,
};
use super::provider;
use super::tps::{begin_request, record_stream_tps};
use super::types::{AiEndpoint, AiEvent, AiProtocol, ChatMessage};
use crate::local_ai::catalog::RequestMode;
use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use tokio::sync::mpsc;

pub fn stream_chat(
    base_url: String,
    bearer: String,
    model: String,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> mpsc::Receiver<AiEvent> {
    stream_chat_endpoint(
        AiEndpoint {
            protocol: AiProtocol::OpenAiCompatible,
            base_url,
            bearer,
            model,
            reasoning_effort: None,
            is_local: false,
            local_policy: None,
        },
        messages,
        max_tokens,
    )
}

pub fn stream_chat_endpoint(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
) -> mpsc::Receiver<AiEvent> {
    stream_chat_endpoint_with(
        endpoint,
        messages,
        max_tokens,
        true,
        false,
        RequestMode::Deep,
    )
}

/// Fast live answers skip tools unless the user enabled web lookup.
/// Web-enabled fast answers keep the short format and use the bounded agent path.
/// Reasoning behavior is resolved separately from `fast` via `RequestMode`:
/// `Swift-Qwen4-35B-A3B` with `Auto` keeps short reasoning while preserving the
/// 512-token fast answer cap and bounded web-tool limits.
pub fn stream_live_chat_endpoint(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    fast: bool,
) -> mpsc::Receiver<AiEvent> {
    let mode = if fast {
        RequestMode::FastLive
    } else {
        RequestMode::Deep
    };
    stream_chat_endpoint_with(
        endpoint,
        messages,
        if fast {
            max_tokens.min(super::prompt::FAST_ANSWER_MAX_TOKENS)
        } else {
            max_tokens
        },
        !fast || super::tools::web_enabled(),
        fast,
        mode,
    )
}

/// Live auto-tile stream without tools: honors the recipe's `FastLive`/`Deep`
/// thinking policy instead of forcing reasoning off unconditionally.
pub fn stream_live_chat_endpoint_plain(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    fast: bool,
) -> mpsc::Receiver<AiEvent> {
    let mode = if fast {
        RequestMode::FastLive
    } else {
        RequestMode::Deep
    };
    stream_chat_endpoint_with(endpoint, messages, max_tokens, false, fast, mode)
}

/// Same stream without the local model's tools: one request, answer only.
/// Used by short term definitions (`no_think = true` -> `RequestMode::Structured`,
/// always disabling reasoning regardless of recipe or toggle).
pub fn stream_chat_endpoint_plain(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    no_think: bool,
) -> mpsc::Receiver<AiEvent> {
    let mode = if no_think {
        RequestMode::Structured
    } else {
        RequestMode::Deep
    };
    stream_chat_endpoint_with(endpoint, messages, max_tokens, false, no_think, mode)
}

fn stream_chat_endpoint_with(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    allow_tools: bool,
    fast: bool,
    mode: RequestMode,
) -> mpsc::Receiver<AiEvent> {
    let request_started_at = std::time::Instant::now();
    let request_id = begin_request();
    let (tx, rx) = mpsc::channel::<AiEvent>(64);
    let priority = super::queue::current_priority();

    tokio::spawn(super::queue::with_priority(priority, async move {
        let (endpoint, _mlx_lease) = match resolve_managed_mlx_endpoint(endpoint).await {
            Ok(resolved) => resolved,
            Err(error) => {
                let _ = tx
                    .send(AiEvent::Error {
                        message: error.to_string(),
                        rate_limit: None,
                    })
                    .await;
                return;
            }
        };
        if endpoint.protocol == AiProtocol::CodexSubscription {
            let model = endpoint.model.clone();
            let worker_tx = tx.clone();
            let result = tokio::task::spawn_blocking(move || {
                crate::codex_subscription::run_turn(
                    &model,
                    endpoint.reasoning_effort.as_deref(),
                    &messages,
                    |event| {
                        let mapped = match event {
                            crate::codex_subscription::TurnEvent::Start { id } => {
                                AiEvent::Start { id }
                            }
                            crate::codex_subscription::TurnEvent::Delta { text } => {
                                AiEvent::Delta { text }
                            }
                            crate::codex_subscription::TurnEvent::Done => AiEvent::Done {
                                reason: "stop".into(),
                            },
                        };
                        worker_tx.blocking_send(mapped).is_ok()
                    },
                )
            })
            .await;
            match result {
                Ok(Ok(_)) | Ok(Err(crate::codex_subscription::TurnFailure::Cancelled)) => {}
                Ok(Err(failure)) => {
                    let _ = tx
                        .send(AiEvent::Error {
                            message: codex_failure_message(failure).to_string(),
                            rate_limit: None,
                        })
                        .await;
                }
                Err(_) => {
                    let _ = tx
                        .send(AiEvent::Error {
                            message: "Codex answer unavailable".into(),
                            rate_limit: None,
                        })
                        .await;
                }
            }
            return;
        }
        if crate::deep_lock::endpoint_blocked_for_policy(
            crate::deep_lock::deep_lock_active(),
            &endpoint.base_url,
            endpoint.local_policy.as_ref(),
        ) {
            let _ = tx
                .send(AiEvent::Error {
                    message: crate::deep_lock::BLOCKED_ERROR.to_string(),
                    rate_limit: None,
                })
                .await;
            return;
        }
        let _permit = tokio::select! {
            biased;
            () = tx.closed() => return,
            permit = super::queue::acquire() => match permit {
                Ok(permit) => permit,
                Err(_) => {
                    let _ = tx
                        .send(AiEvent::Done {
                            reason: super::queue::SUPERSEDED_REASON.into(),
                        })
                        .await;
                    return;
                }
            },
        };
        if tx.is_closed() {
            return;
        }
        let result = tokio::select! {
            biased;
            () = tx.closed() => return,
            result = stream_inner(
                endpoint,
                messages,
                max_tokens,
                allow_tools,
                fast,
                mode,
                tx.clone(),
                request_id,
                request_started_at,
            ) => result,
        };
        if let Err(e) = result {
            let _ = tx
                .send(AiEvent::Error {
                    message: format!("{e:#}"),
                    rate_limit: e.downcast_ref::<crate::RateLimit>().copied(),
                })
                .await;
        }
    }));

    rx
}

pub(crate) fn codex_failure_message(
    failure: crate::codex_subscription::TurnFailure,
) -> &'static str {
    use crate::codex_subscription::TurnFailure;
    match failure {
        TurnFailure::NotInstalled => "Official Codex app-server is unavailable",
        TurnFailure::SignedOut => "ChatGPT sign-in is required",
        TurnFailure::InvalidModel => "Select an available Codex model",
        TurnFailure::UnsupportedSecurityProfile => {
            "This Codex version cannot provide the required safe mode"
        }
        TurnFailure::SecurityViolation => "Codex security policy stopped this answer",
        TurnFailure::ModelMismatch => "Codex did not honor the selected model",
        TurnFailure::Cancelled => "Codex answer cancelled",
        TurnFailure::Unavailable => "Codex answer unavailable",
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_inner(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    allow_tools: bool,
    fast: bool,
    mode: RequestMode,
    tx: mpsc::Sender<AiEvent>,
    request_id: u64,
    request_started_at: std::time::Instant,
) -> Result<()> {
    if endpoint.protocol == AiProtocol::SubscriptionAnswers {
        let (text, reason) =
            super::subscription_answers::answer_with_limit(&endpoint.model, &messages, max_tokens)
                .await?;
        if tx.send(AiEvent::Delta { text }).await.is_ok() {
            let _ = tx.send(AiEvent::Done { reason }).await;
        }
        return Ok(());
    }
    if crate::deep_lock::endpoint_blocked_for_policy(
        crate::deep_lock::deep_lock_active(),
        &endpoint.base_url,
        endpoint.local_policy.as_ref(),
    ) {
        return Err(anyhow!(crate::deep_lock::BLOCKED_ERROR));
    }
    if allow_tools && super::agent::applies(&endpoint) {
        return super::agent::stream_agent(
            endpoint,
            messages,
            max_tokens,
            fast,
            mode,
            tx,
            request_id,
            request_started_at,
        )
        .await;
    }
    stream_plain(
        endpoint,
        messages,
        max_tokens,
        mode,
        tx,
        request_id,
        request_started_at,
    )
    .await
}

/// One streamed request without tools.
pub(crate) async fn stream_plain(
    mut endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    mode: RequestMode,
    tx: mpsc::Sender<AiEvent>,
    request_id: u64,
    request_started_at: std::time::Instant,
) -> Result<()> {
    let client = http_client_for_endpoint(&endpoint);

    let url = format!(
        "{}/{}",
        endpoint.base_url.trim_end_matches('/'),
        provider::endpoint_path(endpoint.protocol)?
    );
    let prompt_cache = PROMPT_CACHE.load(std::sync::atomic::Ordering::Relaxed)
        && endpoint.protocol.supports_prompt_cache_control();

    // Keep the local-server in-flight guard alive across the entire HTTP +
    // SSE stream lifetime, not just until response headers arrive.
    let _done = super::local_server::request_started(&endpoint.base_url, &messages);
    let mut p100_gen = crate::guided_setup::p100::current_live_generation();

    let mut resp = None;
    for attempt in 0..2 {
        let mut body = provider::request_body(
            endpoint.protocol,
            &endpoint.model,
            &messages,
            max_tokens,
            true,
            prompt_cache,
        )?;
        apply_reasoning_effort(&mut body, endpoint.protocol, &endpoint.base_url);
        if endpoint.protocol == AiProtocol::OpenAiCompatible {
            apply_prompt_cache(&mut body);
            apply_local_policy(&mut body, &endpoint, mode);
            apply_managed_gemma_sampler(&mut body, &endpoint.base_url, &endpoint.model);
            super::local_server::apply_server_hints(&mut body, &endpoint).await;
        }

        log::info!(
            "AI stream → provider (protocol={}, msgs={})",
            endpoint.protocol.label(),
            messages.len()
        );

        let request = client
            .post(&url)
            .timeout(std::time::Duration::from_secs(120));
        let candidate = match provider::send(request.json(&body), &endpoint).await {
            Ok(r) => r,
            Err(error) => {
                // The kind (timeout, connect, ...) carries no address, so the tile
                // can tell "did not answer in time" from "could not connect".
                let kind = transport_failure_kind(&error);
                log::warn!("AI stream transport error ({kind})");
                let _ = record_p100_transport_unavailable(&endpoint, p100_gen);
                return Err(anyhow!("AI connection error ({kind})"));
            }
        };

        if candidate.status().is_success() {
            resp = Some(candidate);
            break;
        }

        if let Some(rate_limit) = crate::RateLimit::from_response(&candidate) {
            return Err(rate_limit.into());
        }
        let status = candidate.status();
        let err_body = candidate.text().await.unwrap_or_default();
        log::warn!(
            "{}",
            crate::http_log::http_error_line("AI stream", status.as_u16(), err_body.len())
        );
        if attempt == 0 {
            if let Some(new_model) =
                refresh_p100_model_on_error(&endpoint, Some(status.as_u16()), &mut p100_gen).await
            {
                endpoint.model = new_model;
                continue;
            }
        }
        return Err(anyhow!("HTTP {status}"));
    }

    let Some(resp) = resp else {
        return Err(anyhow!("AI stream failed without response"));
    };
    parse_response(
        resp,
        endpoint,
        tx,
        Some((request_id, request_started_at)),
        p100_gen,
    )
    .await
}

async fn parse_response(
    mut resp: reqwest::Response,
    endpoint: AiEndpoint,
    tx: mpsc::Sender<AiEvent>,
    measurement: Option<(u64, std::time::Instant)>,
    p100_gen: u64,
) -> Result<()> {
    let mut byte_buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut streamed_response = String::new();
    let mut damaged = false;
    let mut id_sent = false;
    let mut delta_count: u32 = 0;
    let mut server_tps: Option<f64> = None;
    let mut completion_tokens: Option<u64> = None;
    let mut first_delta_at: Option<std::time::Instant> = None;
    let mut response_model: Option<String> = None;
    let mut p100_confirmed = false;

    while let Some(chunk) = resp.chunk().await.context("read sse chunk")? {
        byte_buf.extend_from_slice(&chunk);
        let mut finish = None;
        for frame in drain_complete_frames(&mut byte_buf) {
            let Ok(payload) = frame else {
                damaged = true;
                continue;
            };
            if payload == "[DONE]"
                && (endpoint.protocol == AiProtocol::OpenAiCompatible || finish.is_some())
            {
                finish.get_or_insert_with(|| "stop".to_string());
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(&payload) else {
                damaged = true;
                continue;
            };
            if response_model.is_none() {
                if let Some(m) = v
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                {
                    response_model = Some(m.to_string());
                }
            }

            let mut parsed = provider::parse_stream(endpoint.protocol, &v);
            if parsed.failed {
                return Err(anyhow!("AI provider stream error"));
            }
            if parsed.server_tps.is_some() {
                server_tps = parsed.server_tps;
            }
            if parsed.completion_tokens.is_some() {
                completion_tokens = parsed.completion_tokens;
            }
            // Consume optional metrics already buffered after a finish
            // reason without waiting for another network read or more text.
            if finish.is_some() {
                continue;
            }
            if endpoint.protocol == AiProtocol::OpenAiResponses && parsed.done.is_some() {
                parsed.delta =
                    provider::snapshot_suffix(v.get("response").unwrap_or(&v), &streamed_response);
            }
            if !id_sent {
                if let Some(id) = parsed.id {
                    let _ = tx.send(AiEvent::Start { id: id.to_string() }).await;
                    id_sent = true;
                }
            }

            if let Some(content) = parsed.delta {
                if endpoint.protocol == AiProtocol::OpenAiResponses {
                    streamed_response.push_str(&content);
                }
                if measurement.is_some() && !content.is_empty() && !p100_confirmed {
                    record_p100_success_if_current(p100_gen, &endpoint, response_model.as_deref());
                    p100_confirmed = true;
                }
                if first_delta_at.is_none() {
                    first_delta_at = Some(std::time::Instant::now());
                }
                delta_count += 1;
                if tx.send(AiEvent::Delta { text: content }).await.is_err() {
                    return Ok(());
                }
            }
            finish = parsed.done;
        }
        if let Some(reason) = finish {
            if damaged {
                return Err(anyhow!("Invalid AI stream"));
            }
            log::info!(
                "AI stream finished: reason={} deltas={}",
                reason,
                delta_count
            );
            if let Some((request_id, request_started_at)) = measurement {
                record_stream_tps(
                    request_id,
                    request_started_at,
                    delta_count,
                    first_delta_at,
                    server_tps,
                    completion_tokens,
                );
            }
            let _ = tx.send(AiEvent::Done { reason }).await;
            return Ok(());
        }
    }

    // Never make a partial answer available as a successful follow-up.
    log::info!("AI stream ended without a terminal event: deltas={delta_count}");
    Err(anyhow!("AI connection error"))
}

/// The experiment never sends unfinished speech to a configured remote API,
/// a generic loopback gateway, or a server with an unverified process.
#[cfg(all(feature = "setup-ui-test", target_os = "linux"))]
pub fn try_preview(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    mut decision: tokio::sync::watch::Receiver<Option<u64>>,
    mut session: tokio::sync::watch::Receiver<()>,
) -> Option<mpsc::Receiver<AiEvent>> {
    use super::local_server::{known_kind, ServerKind};
    if endpoint.protocol != AiProtocol::OpenAiCompatible
        || !endpoint.is_local
        || !endpoint.is_cost_free()
        || endpoint.base_url != "http://127.0.0.1:19211/v1"
        || !endpoint.bearer.is_empty()
        || crate::deep_lock::deep_lock_active()
        || super::tools::web_enabled()
        || known_kind(&endpoint.base_url) != Some(ServerKind::LlamaCpp)
        || decision.has_changed().is_err()
        || session.has_changed().is_err()
    {
        return None;
    }
    let pid = std::env::var("SUFLYOR_QA_DRAFT_SERVER_PID")
        .ok()?
        .parse::<u32>()
        .ok()?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    if exe.file_name()? != "llama-server" || !crate::local_ai::pid_solely_owns_port(pid, 19211) {
        log::info!("live-bench draft unavailable: unowned listener");
        return None;
    }
    let permit = super::queue::try_acquire_idle()?;
    // No public events, history, metrics, tools, proxies, retries, or redirects.
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let (tx, rx) = mpsc::channel(128);
    tokio::spawn(async move {
        let _permit = permit;
        let mut body = match provider::request_body(
            endpoint.protocol,
            &endpoint.model,
            &messages,
            super::FAST_ANSWER_MAX_TOKENS,
            true,
            false,
        ) {
            Ok(b) => b,
            Err(_) => return,
        };
        apply_reasoning_effort(&mut body, endpoint.protocol, &endpoint.base_url);
        apply_prompt_cache(&mut body);
        apply_local_policy(&mut body, &endpoint, RequestMode::FastLive);
        apply_managed_gemma_sampler(&mut body, &endpoint.base_url, &endpoint.model);
        super::local_server::apply_server_hints(&mut body, &endpoint).await;
        let clock = std::time::Instant::now();
        let request = async {
            let response = client
                .post(format!("{}/chat/completions", endpoint.base_url))
                .timeout(std::time::Duration::from_secs(45))
                .json(&body)
                .send()
                .await?
                .error_for_status()?;
            parse_response(response, endpoint, tx.clone(), None, 0).await
        };
        let revoked = async {
            let _ = decision.changed().await;
            if decision.borrow().is_some() {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            _=session.changed()=>log::info!("live-bench abort session"),
            _=tx.closed()=>log::info!("live-bench abort dropped"),
            _=revoked=>log::info!("live-bench abort revoked"),
            r=request=>log::info!("live-bench draft transport ok={} time={}",r.is_ok(),clock.elapsed().as_millis()),
        }
    });
    Some(rx)
}

/// Split before decoding UTF-8: an incomplete character stays in byte_buf,
/// and one damaged event cannot consume the complete events that follow.
/// SSE joins data fields in the same event with a single LF.
pub(crate) fn drain_complete_frames(byte_buf: &mut Vec<u8>) -> Vec<Result<String>> {
    let mut frames = Vec::new();
    let mut start = 0;
    let mut line = 0;
    for (end, &byte) in byte_buf.iter().enumerate() {
        if byte != b'\n' {
            continue;
        }
        let empty = line == end || (line + 1 == end && byte_buf[line] == b'\r');
        if empty {
            match std::str::from_utf8(&byte_buf[start..line]) {
                Ok(frame) => {
                    let mut data = String::new();
                    for field in frame
                        .lines()
                        .filter_map(|line| line.trim_start().strip_prefix("data:"))
                    {
                        if !data.is_empty() {
                            data.push('\n');
                        }
                        data.push_str(field.strip_prefix(' ').unwrap_or(field));
                    }
                    if !data.trim().is_empty() {
                        frames.push(Ok(data.trim().to_owned()));
                    }
                }
                Err(_) => frames.push(Err(anyhow!("Invalid SSE encoding"))),
            }
            start = end + 1;
        }
        line = end + 1;
    }
    byte_buf.drain(..start);
    frames
}
