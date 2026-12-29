//! Speculative work has no event sender. HTTP may start on an idle, managed
//! llama.cpp server. Only the confirmed caller supplies an output channel.
use super::*;
use crate::ai::local_server::{self, ServerKind};
use crate::local_ai::{LiveLlama, LLAMA_BASE_URL};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

pub struct PreparedLiveRequest {
    endpoint: AiEndpoint,
    body: Value,
    activate: oneshot::Sender<mpsc::Sender<AiEvent>>,
}

fn eligible(endpoint: &AiEndpoint) -> bool {
    endpoint.is_local
        && endpoint.protocol == AiProtocol::OpenAiCompatible
        && endpoint.base_url == LLAMA_BASE_URL
        && endpoint.bearer.is_empty()
        && endpoint.is_cost_free()
        && !crate::deep_lock::deep_lock_active()
        && !crate::ai::tools::web_enabled()
        && local_server::known_kind(&endpoint.base_url) == Some(ServerKind::LlamaCpp)
}

fn request(endpoint: &AiEndpoint, messages: &[ChatMessage], limit: u32) -> Option<Value> {
    let mut body = plain_body(endpoint, messages, limit, RequestMode::FastLive).ok()?;
    // Never probe an unknown server for an unconfirmed request.
    local_server::apply_kind_hints(&mut body, ServerKind::LlamaCpp);
    Some(body)
}

impl PreparedLiveRequest {
    pub fn expired(&self) -> bool {
        self.activate.is_closed()
    }

    /// Compare the complete serialized input, including sampler policy, context,
    /// language and token limit. Changes always fall back to normal admission.
    pub fn confirm(
        self,
        endpoint: &AiEndpoint,
        messages: &[ChatMessage],
        limit: u32,
    ) -> Option<mpsc::Receiver<AiEvent>> {
        if self.endpoint != *endpoint
            || !eligible(endpoint)
            || self.body != request(endpoint, messages, limit)?
        {
            return None;
        }
        let (tx, rx) = mpsc::channel(64);
        self.activate.send(tx).ok()?;
        Some(rx)
    }
}

// Verify the actual listener *after* connect but before reqwest sends any
// request bytes. Never use configured proxies, remote addresses or redirects.
fn client(server: LiveLlama) -> Option<reqwest::Client> {
    let check = tower::ServiceBuilder::new().and_then(move |socket| async move {
        if tokio::task::spawn_blocking(move || server.current())
            .await
            .unwrap_or(false)
        {
            Ok(socket)
        } else {
            Err(tower::BoxError::from("local model unavailable"))
        }
    });
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connector_layer(check)
        .build()
        .ok()
}

async fn revoked(mut decision: watch::Receiver<Option<u64>>) {
    let _ = decision.changed().await;
    if decision.borrow().is_some() {
        std::future::pending::<()>().await;
    }
}

/// Called from the local recognition worker. This never waits for a slot,
/// calls tools, writes a journal, sends credentials or retries an HTTP request.
pub fn try_preview(
    endpoint: AiEndpoint,
    messages: Vec<ChatMessage>,
    limit: u32,
    decision: watch::Receiver<Option<u64>>,
    mut session: watch::Receiver<()>,
) -> Option<PreparedLiveRequest> {
    if !eligible(&endpoint)
        || !matches!(decision.has_changed(), Ok(false))
        || !matches!(session.has_changed(), Ok(false))
    {
        return None;
    }
    let server = LiveLlama::recorded()?;
    let (permit, preempted) = crate::ai::queue::try_preview()?;
    let body = request(&endpoint, &messages, limit)?;
    let http = client(server)?
        .post(format!("{LLAMA_BASE_URL}/chat/completions"))
        .timeout(Duration::from_secs(120))
        .json(&body);
    let (activate, mut approved) = oneshot::channel::<mpsc::Sender<AiEvent>>();
    let offer = PreparedLiveRequest {
        endpoint: endpoint.clone(),
        body,
        activate,
    };
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let sending = http.send();
        tokio::pin!(sending);
        // Hold at most the response headers until approved. A slow server often
        // hasn't sent them yet, so promotion must work in either order.
        let wait = async {
            tokio::select! {
                biased;
                approval = &mut approved => Some((approval.ok()?, None)),
                response = &mut sending => {
                    let response = response.ok()?;
                    if !response.status().is_success() { return None; }
                    Some((approved.await.ok()?, Some(response)))
                }
            }
        };
        let Some((tx, early)) = (tokio::select! {
            biased;
            _ = session.changed() => return,
            _ = revoked(decision) => return,
            _ = preempted => return,
            _ = tokio::time::sleep(Duration::from_secs(2)) => return,
            result = wait => result,
        }) else {
            return;
        };
        if !permit.confirm_preview() || tx.is_closed() {
            return;
        }
        let deliver = async {
            if !eligible(&endpoint)
                || !tokio::task::spawn_blocking(move || server.current())
                    .await
                    .unwrap_or(false)
            {
                return;
            }
            let response = match early {
                Some(response) => response,
                None => match sending.await {
                    Ok(resp) if resp.status().is_success() => resp,
                    _ => return,
                },
            };
            let _done = local_server::request_started(&endpoint.base_url, &messages);
            let generation = crate::guided_setup::p100::current_live_generation();
            log::debug!("AI confirmed local preview");
            if parse_response(
                response,
                endpoint,
                tx.clone(),
                begin_request(),
                started,
                generation,
            )
            .await
            .is_err()
            {
                let _ = tx
                    .send(AiEvent::Error {
                        message: "AI connection error".into(),
                        rate_limit: None,
                    })
                    .await;
            }
        };
        tokio::select! {
            biased;
            _ = session.changed() => {},
            _ = tx.closed() => {},
            _ = deliver => {},
        }
    });
    Some(offer)
}
