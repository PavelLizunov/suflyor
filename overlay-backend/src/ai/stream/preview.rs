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
    decision: watch::Receiver<Option<u64>>,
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
            || (self.decision.has_changed().is_err() && self.segment().is_none())
    }

    pub fn segment(&self) -> Option<u64> {
        *self.decision.borrow()
    }

    fn matches(&self, endpoint: &AiEndpoint, messages: &[ChatMessage], limit: u32) -> bool {
        self.segment().is_some()
            && self.endpoint == *endpoint
            && request(endpoint, messages, limit).is_some_and(|body| self.body == body)
    }

    /// Compare the complete serialized input, including sampler policy, context,
    /// language and token limit. Changes always fall back to normal admission.
    pub fn confirm(
        self,
        endpoint: &AiEndpoint,
        messages: &[ChatMessage],
        limit: u32,
    ) -> Option<mpsc::Receiver<AiEvent>> {
        if !eligible(endpoint) || !self.matches(endpoint, messages, limit) {
            return None;
        }
        let (tx, rx) = mpsc::channel(64);
        self.activate.send(tx).ok()?;
        Some(rx)
    }
}

// Verify the actual listener *after* connect but before reqwest sends any
// request bytes. Never use configured proxies, remote addresses or redirects.
fn client(
    owns_listener: impl Fn() -> bool + Send + Sync + Clone + 'static,
) -> Option<reqwest::Client> {
    let check = tower::ServiceBuilder::new().and_then(move |socket| {
        let owns_listener = owns_listener.clone();
        async move {
            if tokio::task::spawn_blocking(owns_listener)
                .await
                .unwrap_or(false)
            {
                Ok(socket)
            } else {
                Err(tower::BoxError::from("local model unavailable"))
            }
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
    let http = client(move || server.current())?
        .post(format!("{LLAMA_BASE_URL}/chat/completions"))
        .timeout(Duration::from_secs(120))
        .json(&body);
    let (activate, mut approved) = oneshot::channel::<mpsc::Sender<AiEvent>>();
    let offer = PreparedLiveRequest {
        endpoint: endpoint.clone(),
        body,
        decision: decision.clone(),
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::ai::MessageContent;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn endpoint() -> AiEndpoint {
        AiEndpoint {
            protocol: AiProtocol::OpenAiCompatible,
            base_url: LLAMA_BASE_URL.into(),
            bearer: String::new(),
            model: "test".into(),
            is_local: true,
            reasoning_effort: None,
            local_policy: None,
        }
    }

    fn input(context: &str, text: &str) -> Vec<ChatMessage> {
        [("system", context), ("user", text)]
            .into_iter()
            .map(|(role, text)| ChatMessage {
                role: role.into(),
                content: MessageContent::Text(text.into()),
            })
            .collect()
    }

    #[test]
    fn local_or_unmetered_does_not_establish_ownership() {
        let mut ep = endpoint();
        for url in [
            "http://127.0.0.1:9999/v1",
            "https://example.invalid/v1",
            "http://localhost:8080/v1",
        ] {
            ep.base_url = url.into();
            assert!(!eligible(&ep));
        }
        ep = endpoint();
        ep.protocol = AiProtocol::SubscriptionAnswers;
        assert!(ep.is_cost_free());
        assert!(!eligible(&ep));
        ep = endpoint();
        ep.bearer = "unused".into();
        assert!(!eligible(&ep));
        ep = endpoint();
        ep.is_local = false;
        assert!(!eligible(&ep));
    }

    #[test]
    fn exact_input_alone_cannot_activate_and_changes_invalidate_confirmation() {
        let (claim, decision) = watch::channel(None);
        let (activate, mut rx) = oneshot::channel();
        let original = input("English", "Can I leave it open?");
        let prepared = PreparedLiveRequest {
            endpoint: endpoint(),
            body: request(&endpoint(), &original, 256).unwrap(),
            decision,
            activate,
        };
        assert!(!prepared.matches(&endpoint(), &original, 256));
        assert!(rx.try_recv().is_err());
        claim.send_replace(Some(8));
        drop(claim);
        assert!(!prepared.expired());
        assert_eq!(prepared.segment(), Some(8));
        assert!(prepared.matches(&endpoint(), &original, 256));
        assert!(!prepared.matches(&endpoint(), &original, 128));
        for other in [
            input("English", "I cannot leave it open"),
            input("Russian", "Can I leave it open?"),
        ] {
            assert!(!prepared.matches(&endpoint(), &other, 256));
        }
        let mut model = endpoint();
        model.model = "new".into();
        assert!(!prepared.matches(&model, &original, 256));
        drop(prepared);
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    #[tokio::test]
    async fn closed_or_confirmed_watch_is_not_ambiguous() {
        let (claim, decision) = watch::channel(None);
        drop(claim);
        tokio::time::timeout(Duration::from_secs(1), revoked(decision))
            .await
            .unwrap();
        let (claim, decision) = watch::channel(None);
        claim.send_replace(Some(42));
        drop(claim);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), revoked(decision))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn failed_ownership_check_writes_no_request_bytes() {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let listener = std::thread::spawn(move || {
            let (mut stream, _) = socket.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            stream.read(&mut [0u8; 512]).unwrap()
        });
        let result = client(|| false)
            .unwrap()
            .post(format!("http://{addr}/"))
            .timeout(Duration::from_secs(3))
            .body("test")
            .send()
            .await;
        assert!(result.is_err());
        assert_eq!(listener.join().unwrap(), 0);
    }

    #[tokio::test]
    async fn local_redirect_cannot_forward_unconfirmed_speech() {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = other.local_addr().unwrap();
        let listener = std::thread::spawn(move || {
            let (mut stream, _) = socket.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).unwrap();
            write!(stream,"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let result = client(|| true)
            .unwrap()
            .post(format!("http://{addr}/"))
            .timeout(Duration::from_secs(3))
            .body("test")
            .send()
            .await
            .unwrap();
        listener.join().unwrap();
        assert_eq!(result.status(), 307);
        other.set_nonblocking(true).unwrap();
        assert_eq!(
            other.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
