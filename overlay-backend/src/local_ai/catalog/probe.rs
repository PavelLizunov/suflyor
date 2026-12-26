use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use super::adapter::ProbeContext;

/// First readiness probe completion token budget: large enough for a short
/// visible reply without stalling, while explicitly disabling reasoning.
pub const PROBE_INITIAL_MAX_TOKENS: u32 = 64;
/// Bounded retry budget if a reasoning model still truncated before emitting
/// visible text despite `enable_thinking: false` / `reasoning_effort: "none"`.
pub const PROBE_RETRY_MAX_TOKENS: u32 = 192;
/// Inkling 2 Mini completion probe budget (matches Strata's verified readiness probe).
pub const INKLING_PROBE_MAX_TOKENS: u32 = 256;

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
    pub resolved_model: Option<String>,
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

/// Build the Strata Inkling 2 Mini readiness probe body: preserves Inkling's
/// required `reasoning_budget_tokens: 1` and 256-token budget so a real visible
/// reply is emitted instead of truncated reasoning.
#[must_use]
pub fn build_inkling_probe_request_body(expected_model: &str) -> Value {
    json!({
        "model": expected_model,
        "messages": [{"role": "user", "content": "Reply with OK."}],
        "stream": false,
        "max_tokens": INKLING_PROBE_MAX_TOKENS,
        "temperature": 0.0,
        "reasoning_effort": "none",
        "reasoning_budget_tokens": 1,
        "chat_template_kwargs": { "enable_thinking": false },
    })
}

/// Validate that a local attach/managed base URL is strictly loopback HTTP
/// (`127.0.0.1`, `localhost`, or `[::1]`) with no credentials, query, or fragment.
pub fn validate_loopback_base_url(base_url: &str) -> Result<String> {
    let trimmed = base_url.trim();
    let parsed = url::Url::parse(trimmed).context("parse local engine URL")?;
    if parsed.scheme() != "http" {
        bail!("local engine URL must use http:// on loopback");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("local engine URL must not embed credentials");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("local engine URL must not include query or fragment");
    }
    let Some(host) = parsed.host_str() else {
        bail!("local engine URL is missing a host");
    };
    let is_loopback = matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "::1"
    );
    if !is_loopback {
        bail!("local engine URL must point to loopback (127.0.0.1, localhost, or [::1])");
    }
    if parsed.port().is_none() {
        bail!("local engine URL must specify an explicit loopback port");
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// Check whether `/v1/models` lists `expected_model` verbatim.
#[must_use]
pub fn models_list_contains(http_success: bool, body: &str, expected_model: &str) -> bool {
    http_success
        && parse_models_list(body)
            .iter()
            .any(|id| id == expected_model)
}

/// Extract non-empty advertised model IDs from a `/v1/models` JSON response.
#[must_use]
pub fn parse_models_list(body: &str) -> Vec<String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|json| json.get("data")?.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("id")?.as_str().map(str::trim).map(str::to_owned))
        .filter(|id| !id.is_empty())
        .collect()
}

/// Pick a concrete served model ID from `/v1/models` for gateways that declare
/// `"auto"` (such as Plinth). Never returns `"auto"` or an embedding-only model
/// when a chat model is available.
#[must_use]
pub fn pick_concrete_gateway_model(models: &[String]) -> Option<String> {
    models
        .iter()
        .find(|id| !id.eq_ignore_ascii_case("auto") && !id.to_ascii_lowercase().contains("embed"))
        .or_else(|| models.iter().find(|id| !id.eq_ignore_ascii_case("auto")))
        .cloned()
}

/// Classify a `/v1/chat/completions` probe response.
///
/// Pure `reasoning_content` (with empty or absent `content`) and synthetic
/// empty replies rejected by [`crate::local_ai::meaningful_reply_text`] are
/// NEVER accepted as ready — the user-facing UI hides reasoning and requires
/// meaningful visible text.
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
        .and_then(crate::local_ai::meaningful_reply_text);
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

fn loopback_no_redirect_client(timeout_secs: u64) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(timeout_secs.clamp(2, 10)))
        .timeout(Duration::from_secs(timeout_secs.max(2)))
        .build()
        .context("build loopback readiness HTTP client")
}

/// Run an async probe future safely whether or not the caller is already on a
/// Tokio runtime thread.
pub(crate) fn block_on_probe<F, T>(fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        let handle = std::thread::Builder::new()
            .name("catalog-probe".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .context("create probe runtime")?;
                rt.block_on(fut)
            })
            .context("spawn probe thread")?;
        handle
            .join()
            .map_err(|_| anyhow!("probe thread panicked"))?
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("create probe runtime")?;
        rt.block_on(fut)
    }
}

/// Resolve `"auto"` on a loopback gateway (e.g. Plinth) to a concrete served
/// model ID via `GET {base_url}/models` with redirects disabled.
pub fn resolve_gateway_auto_model(
    base_url: &str,
    bearer: Option<&str>,
    timeout_secs: u64,
) -> Result<String> {
    let base = validate_loopback_base_url(base_url)?;
    let bearer_owned = bearer.map(str::to_string);
    block_on_probe(async move {
        let client = loopback_no_redirect_client(timeout_secs)?;
        let mut req = client.get(format!("{base}/models"));
        let credential = crate::local_ai::port_auth::credential(
            &base,
            bearer_owned.as_deref().unwrap_or_default(),
        );
        if !credential.value.is_empty() {
            req = req.bearer_auth(credential.value);
        }
        let resp = req.send().await.context("query gateway /models")?;
        if resp.status().is_redirection() {
            bail!("gateway /models attempted redirect (rejected)");
        }
        if !resp.status().is_success() {
            bail!("gateway /models returned HTTP {}", resp.status());
        }
        let body = bounded_text(resp)
            .await
            .context("read gateway /models body")?;
        let models = parse_models_list(&body);
        pick_concrete_gateway_model(&models)
            .ok_or_else(|| anyhow!("gateway /models advertised no concrete model ID"))
    })
}

/// Perform strict readiness verification against a loopback OpenAI-compatible
/// local engine endpoint:
/// - Loopback-only URL, zero HTTP redirects
/// - For managed servers with `expected_pid`, confirms sole port ownership
/// - For Strata Inkling servers, checks `/health` (`loaded == true`) and sends
///   the Inkling completion probe (`reasoning_budget_tokens=1`, 256-token budget)
/// - Confirms exact model listing on `/v1/models` and non-empty meaningful
///   visible reply on `/v1/chat/completions` (at most one bounded retry on
///   reasoning-only truncation)
pub fn probe_openai_compatible_server(ctx: &ProbeContext) -> Result<ProbeResult> {
    let base = validate_loopback_base_url(&ctx.base_url)?;
    let deadline = Instant::now() + Duration::from_secs(ctx.timeout_secs.clamp(1, 600));
    let cancel = ctx.cancel.clone();
    let cancelled = move || {
        cancel
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
    };
    if cancelled() {
        bail!("readiness cancelled")
    }

    // For newly spawned managed servers, wait until our child binds its loopback
    // port (failing fast if the child exits or a foreign process occupies the port).
    if ctx.is_managed {
        if let Some(pid) = ctx.expected_pid {
            loop {
                if cancelled() {
                    bail!("readiness cancelled")
                }
                if !crate::local_ai::pid_is_alive(pid) {
                    return Ok(ProbeResult {
                        ready: false,
                        model_listed: false,
                        completion_status: ProbeCompletionStatus::NotReady,
                        resolved_model: None,
                        detail: format!(
                            "managed process {pid} exited before binding loopback port {}",
                            ctx.port
                        ),
                    });
                }
                if crate::local_ai::pid_solely_owns_port(pid, ctx.port) {
                    break;
                }
                if crate::local_ai::port_has_any_listener(ctx.port) {
                    return Ok(ProbeResult {
                        ready: false,
                        model_listed: false,
                        completion_status: ProbeCompletionStatus::NotReady,
                        resolved_model: None,
                        detail: format!(
                            "managed process {pid} does not solely own loopback port {}",
                            ctx.port
                        ),
                    });
                }
                if Instant::now() >= deadline {
                    return Ok(ProbeResult {
                        ready: false,
                        model_listed: false,
                        completion_status: ProbeCompletionStatus::NotReady,
                        resolved_model: None,
                        detail: format!(
                            "timed out waiting for managed process {pid} to bind loopback port {}",
                            ctx.port
                        ),
                    });
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }

    let bearer = ctx.bearer.clone();
    let timeout_secs = ctx.timeout_secs;
    let is_inkling = ctx.is_inkling;
    let is_managed = ctx.is_managed;
    let expected_pid = ctx.expected_pid;
    let port = ctx.port;
    let expected_model = ctx.expected_model.clone();

    block_on_probe(async move {
        let client = loopback_no_redirect_client(timeout_secs)?;
        let poll_interval = Duration::from_millis(200);
        let stop = async {
            while !cancelled() && Instant::now() < deadline {
                tokio::time::sleep(poll_interval).await;
            }
        };
        let probe = async {
            loop {
                if is_managed {
                    if let Some(pid) = expected_pid {
                        if !crate::local_ai::pid_is_alive(pid) {
                            return Ok(ProbeResult {
                                ready: false,
                                model_listed: false,
                                completion_status: ProbeCompletionStatus::NotReady,
                                resolved_model: None,
                                detail: format!("managed process {pid} exited during startup"),
                            });
                        }
                        if !crate::local_ai::pid_solely_owns_port(pid, port) {
                            return Ok(ProbeResult {
                                ready: false,
                                model_listed: false,
                                completion_status: ProbeCompletionStatus::NotReady,
                                resolved_model: None,
                                detail: format!(
                                "managed process {pid} lost sole ownership of loopback port {port}"
                            ),
                            });
                        }
                    }
                }

                let can_retry = || is_managed && Instant::now() < deadline;

                // 0. Inkling 2 Mini on Strata exposes /health with {"loaded": true}.
                if is_inkling {
                    let health_url = format!("http://127.0.0.1:{port}/health");
                    let resp = match client.get(&health_url).send().await {
                        Ok(r) => r,
                        Err(err) => {
                            if can_retry() {
                                tokio::time::sleep(poll_interval).await;
                                continue;
                            }
                            return Ok(ProbeResult {
                                ready: false,
                                model_listed: false,
                                completion_status: ProbeCompletionStatus::NotReady,
                                resolved_model: None,
                                detail: format!("Inkling /health unreachable: {err}"),
                            });
                        }
                    };
                    if resp.status().is_redirection() {
                        return Ok(ProbeResult {
                            ready: false,
                            model_listed: false,
                            completion_status: ProbeCompletionStatus::NotReady,
                            resolved_model: None,
                            detail: "Inkling /health redirect rejected".into(),
                        });
                    }
                    if !resp.status().is_success() {
                        if resp.status().as_u16() == 503 && can_retry() {
                            tokio::time::sleep(poll_interval).await;
                            continue;
                        }
                        return Ok(ProbeResult {
                            ready: false,
                            model_listed: false,
                            completion_status: ProbeCompletionStatus::NotReady,
                            resolved_model: None,
                            detail: format!("Inkling /health returned HTTP {}", resp.status()),
                        });
                    }
                    let body = bounded_text(resp).await.unwrap_or_default();
                    let loaded = serde_json::from_str::<Value>(&body)
                        .ok()
                        .and_then(|v| v.get("loaded")?.as_bool())
                        == Some(true);
                    if !loaded {
                        if can_retry() {
                            tokio::time::sleep(poll_interval).await;
                            continue;
                        }
                        return Ok(ProbeResult {
                            ready: false,
                            model_listed: false,
                            completion_status: ProbeCompletionStatus::NotReady,
                            resolved_model: None,
                            detail: "Inkling /health reports model not loaded yet".into(),
                        });
                    }
                }

                // 1. Check /models exact match.
                let mut models_req = client.get(format!("{base}/models"));
                let credential = crate::local_ai::port_auth::credential(
                    &base,
                    bearer.as_deref().unwrap_or_default(),
                );
                if !credential.value.is_empty() {
                    models_req = models_req.bearer_auth(credential.value);
                }
                let models_resp = match models_req.send().await {
                    Ok(r) => r,
                    Err(err) => {
                        if can_retry() {
                            tokio::time::sleep(poll_interval).await;
                            continue;
                        }
                        return Ok(ProbeResult {
                            ready: false,
                            model_listed: false,
                            completion_status: ProbeCompletionStatus::NotReady,
                            resolved_model: None,
                            detail: format!("/models unreachable: {err}"),
                        });
                    }
                };
                if models_resp.status().is_redirection() {
                    return Ok(ProbeResult {
                        ready: false,
                        model_listed: false,
                        completion_status: ProbeCompletionStatus::NotReady,
                        resolved_model: None,
                        detail: "/models redirect rejected".into(),
                    });
                }
                if models_resp.status().as_u16() == 503 && can_retry() {
                    tokio::time::sleep(poll_interval).await;
                    continue;
                }
                let models_ok = models_resp.status().is_success();
                let models_body = bounded_text(models_resp).await.unwrap_or_default();
                let listed_ids = if models_ok {
                    parse_models_list(&models_body)
                } else {
                    Vec::new()
                };
                if models_ok && listed_ids.is_empty() && can_retry() {
                    tokio::time::sleep(poll_interval).await;
                    continue;
                }
                // Resolve a gateway alias from this very response. The normal
                // timeout and cancellation also cover the initial model list.
                let resolved = if expected_model.eq_ignore_ascii_case("auto") {
                    pick_concrete_gateway_model(&listed_ids)
                } else {
                    listed_ids.into_iter().find(|id| id == &expected_model)
                };
                let Some(model_for_task) = resolved else {
                    return Ok(ProbeResult {
                        ready: false,
                        model_listed: false,
                        completion_status: ProbeCompletionStatus::NotReady,
                        resolved_model: None,
                        detail: format!("expected model '{expected_model}' not listed on /models"),
                    });
                };

                // 2. Completion probe (Inkling special body OR bounded visible-answer body).
                let first_body = if is_inkling {
                    build_inkling_probe_request_body(&model_for_task)
                } else {
                    build_probe_request_body(&model_for_task, PROBE_INITIAL_MAX_TOKENS)
                };
                let first_outcome = send_completion_probe(
                    &client,
                    &base,
                    bearer.as_deref(),
                    &first_body,
                    &model_for_task,
                )
                .await;
                let mut status = match first_outcome {
                    CompletionProbeOutcome::RetryableLoading if can_retry() => {
                        tokio::time::sleep(poll_interval).await;
                        continue;
                    }
                    CompletionProbeOutcome::RetryableLoading => ProbeCompletionStatus::NotReady,
                    CompletionProbeOutcome::Classified(s) => s,
                };

                if !is_inkling && status == ProbeCompletionStatus::TruncatedReasoningOnly {
                    let retry_body =
                        build_probe_request_body(&model_for_task, PROBE_RETRY_MAX_TOKENS);
                    status = match send_completion_probe(
                        &client,
                        &base,
                        bearer.as_deref(),
                        &retry_body,
                        &model_for_task,
                    )
                    .await
                    {
                        CompletionProbeOutcome::Classified(s) => s,
                        CompletionProbeOutcome::RetryableLoading => ProbeCompletionStatus::NotReady,
                    };
                }

                let ready = status == ProbeCompletionStatus::Ready;
                return Ok(ProbeResult {
                    ready,
                    model_listed: true,
                    completion_status: status.clone(),
                    resolved_model: ready.then_some(model_for_task),
                    detail: if ready {
                        "ready".into()
                    } else {
                        format!("completion probe not ready ({status:?})")
                    },
                });
            }
        };
        tokio::select! {
            result=probe=>result,
            _=stop=>Err(anyhow!("readiness cancelled or timed out")),
        }
    })
}

async fn bounded_text(mut response: reqwest::Response) -> Result<String> {
    const LIMIT: usize = 2 * 1024 * 1024;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > LIMIT - body.len() {
            bail!("local engine response too large")
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8(body)?)
}

enum CompletionProbeOutcome {
    RetryableLoading,
    Classified(ProbeCompletionStatus),
}

async fn send_completion_probe(
    client: &reqwest::Client,
    base: &str,
    bearer: Option<&str>,
    body: &Value,
    expected_model: &str,
) -> CompletionProbeOutcome {
    let mut req = client.post(format!("{base}/chat/completions")).json(body);
    let credential = crate::local_ai::port_auth::credential(base, bearer.unwrap_or_default());
    if !credential.value.is_empty() {
        req = req.bearer_auth(credential.value);
    }
    let Ok(resp) = req.send().await else {
        return CompletionProbeOutcome::RetryableLoading;
    };
    if resp.status().is_redirection() {
        return CompletionProbeOutcome::Classified(ProbeCompletionStatus::NotReady);
    }
    if resp.status().as_u16() == 503 {
        return CompletionProbeOutcome::RetryableLoading;
    }
    let ok = resp.status().is_success();
    let text = bounded_text(resp).await.unwrap_or_default();
    CompletionProbeOutcome::Classified(classify_probe_completion(ok, &text, Some(expected_model)))
}
