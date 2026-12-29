//! Speculative work has no event sender. HTTP may start on an idle, managed
//! local server. Only the confirmed caller supplies an output channel.
use super::*;
use crate::ai::local_server;
use crate::local_ai::{port_auth::LiveServer, private_answer_port};
use std::future::Future;
use std::pin::Pin;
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
        && private_answer_port(&endpoint.base_url).is_some()
        && !endpoint.model.trim().is_empty()
        && endpoint.bearer.is_empty()
        && endpoint.is_cost_free()
        && !crate::deep_lock::deep_lock_active()
        && !crate::ai::tools::web_enabled()
        && local_server::known_kind(&endpoint.base_url).is_some()
}

fn request(endpoint: &AiEndpoint, messages: &[ChatMessage], limit: u32) -> Option<Value> {
    let mut body = plain_body(endpoint, messages, limit, RequestMode::FastLive).ok()?;
    // Reuse ordinary live request policy and the hints collected at warmup.
    // Never trigger a discovery request on behalf of tentative speech.
    if let Some(kind) = local_server::known_kind(&endpoint.base_url) {
        local_server::apply_kind_hints(&mut body, kind);
    }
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

// Headers can arrive before the VAD boundary. Hold the unparsed response
// privately, with cancellation active even while waiting for the caller.
// When approval is first, the caller continues polling the same HTTP request.
async fn wait_for_commit<T>(
    mut sending: Pin<&mut impl Future<Output = Option<T>>>,
    mut approved: oneshot::Receiver<mpsc::Sender<AiEvent>>,
    decision: watch::Receiver<Option<u64>>,
    session: &mut watch::Receiver<()>,
    preempted: oneshot::Receiver<()>,
) -> Option<(mpsc::Sender<AiEvent>, Option<T>)> {
    let wait = async {
        tokio::select! {
            biased;
            approval = &mut approved => Some((approval.ok()?, None)),
            response = &mut sending => {
                let response = response?;
                Some((approved.await.ok()?, Some(response)))
            }
        }
    };
    let result = tokio::select! {
        biased;
        _ = session.changed() => return None,
        _ = revoked(decision.clone()) => return None,
        _ = preempted => return None,
        _ = tokio::time::sleep(Duration::from_secs(2)) => return None,
        result = wait => result?,
    };
    // Both the audio pipeline and the real request must have agreed.
    decision.borrow().is_some().then_some(result)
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
    let server = LiveServer::for_url(&endpoint.base_url)?;
    let (permit, preempted) = crate::ai::queue::try_preview()?;
    let body = request(&endpoint, &messages, limit)?;
    let http = client(move || server.current())?
        .post(format!(
            "{}/{}",
            endpoint.base_url,
            provider::endpoint_path(endpoint.protocol).ok()?
        ))
        .timeout(Duration::from_secs(120))
        .json(&body);
    let (activate, approved) = oneshot::channel::<mpsc::Sender<AiEvent>>();
    let offer = PreparedLiveRequest {
        endpoint: endpoint.clone(),
        body,
        decision: decision.clone(),
        activate,
    };
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let sending = async {
            let response = http.send().await.ok()?;
            response.status().is_success().then_some(response)
        };
        tokio::pin!(sending);
        let Some((tx, early)) = wait_for_commit(
            sending.as_mut(),
            approved,
            decision,
            &mut session,
            preempted,
        )
        .await
        else {
            return;
        };
        if !permit.confirm_preview() || tx.is_closed() {
            return;
        }
        // An interactive request arriving while we wait for headers must
        // retain its own performance counters, just as in stream_plain.
        let request_id = begin_request();
        let deliver = async {
            if !eligible(&endpoint)
                || !tokio::task::spawn_blocking(move || server.current())
                    .await
                    .unwrap_or(false)
            {
                return;
            }
            let _done = local_server::request_started(&endpoint.base_url, &messages);
            let generation = crate::guided_setup::p100::current_live_generation();
            let response = match early {
                Some(response) => response,
                None => match sending.await {
                    Some(resp) => resp,
                    None => return,
                },
            };
            #[cfg(feature = "setup-ui-test")]
            log::info!("AI confirmed local preview");
            if parse_response(
                response,
                endpoint,
                tx.clone(),
                request_id,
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
    use crate::local_ai::LLAMA_BASE_URL;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn endpoint() -> AiEndpoint {
        AiEndpoint {
            protocol: AiProtocol::OpenAiCompatible,
            base_url: LLAMA_BASE_URL.into(),
            bearer: String::new(),
            model: "local-a".into(),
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
    fn profiles_keep_user_selected_weights_and_reject_nonlocal_routes() {
        use crate::config::{Config, LocalServerOwnership};
        use crate::local_ai::{supports_live_preview, STRATA_BASE_URL};
        let mut cfg = Config {
            ai_provider: "local".into(),
            ai_local_base_url: LLAMA_BASE_URL.into(),
            ai_local_model: "local-a".into(),
            ai_local_ownership: LocalServerOwnership::Managed,
            ai_local_recipe: None,
            ..Config::default()
        };
        assert!(supports_live_preview(&cfg));
        cfg.ai_local_custom_gguf = "custom.gguf".into();
        assert!(supports_live_preview(&cfg));
        for (base, model) in [
            (LLAMA_BASE_URL, "another.gguf"),
            (STRATA_BASE_URL, "local-b"),
            ("http://127.0.0.1:41812/v1", "local-c"),
        ] {
            cfg.ai_local_base_url = base.into();
            cfg.ai_local_model = model.into();
            assert!(supports_live_preview(&cfg));
            let endpoint = cfg.ai_endpoint(false);
            let body = request(&endpoint, &input("S", "Q"), 256).unwrap();
            assert_eq!(body["model"], model);
            assert_eq!(body["stream"], true);
            assert_eq!(endpoint.base_url, base);
        }
        cfg.ai_local_model.clear();
        assert!(!supports_live_preview(&cfg));
        cfg.ai_local_model = "user-selected".into();
        cfg.ai_local_bearer = "not-a-credential".into();
        assert!(!supports_live_preview(&cfg));
        cfg.ai_local_bearer.clear();
        cfg.ai_local_ownership = LocalServerOwnership::External;
        assert!(!supports_live_preview(&cfg));
        cfg.ai_local_ownership = LocalServerOwnership::Managed;
        for base in [
            "http://127.0.0.1:8081/v1",
            "http://127.0.0.1:8080/v1/proxy",
            "http://127.0.0.1:8080@other.invalid/v1",
            "http://localhost:8080/v1",
            "https://example.invalid/v1",
        ] {
            cfg.ai_local_base_url = base.into();
            assert!(!supports_live_preview(&cfg));
        }
        cfg.ai_local_base_url = LLAMA_BASE_URL.into();
        for provider in ["cloud", "p100", "subscription", "codex", "mlx"] {
            cfg.ai_provider = provider.into();
            assert!(!supports_live_preview(&cfg));
        }
    }

    #[tokio::test]
    async fn request_matches_warmed_server_hints_but_discovery_cannot_grant_access() {
        use crate::ai::local_server::ServerKind;
        for kind in [ServerKind::LlamaCpp, ServerKind::Strata, ServerKind::Other] {
            let srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let mut ep = endpoint();
            ep.base_url = format!("http://{}/v1", srv.server_addr().to_ip().unwrap());
            let handler = std::thread::spawn(move || {
                for _ in 0..3 {
                    let req = srv.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
                    assert_eq!(req.method(), &tiny_http::Method::Get);
                    let reply = match (kind, req.url()) {
                        (ServerKind::LlamaCpp, "/props") => r#"{"default_generation_settings":{}}"#,
                        (ServerKind::Strata, "/health") => r#"{"service":"strata"}"#,
                        _ => "{}",
                    };
                    req.respond(tiny_http::Response::from_string(reply))
                        .unwrap();
                }
                srv
            });
            assert_eq!(local_server::detect_kind(&ep.base_url).await, kind);
            let server = handler.join().unwrap();
            let messages = input("Instructions", "One question");
            let mut ordinary = plain_body(&ep, &messages, 256, RequestMode::FastLive).unwrap();
            local_server::apply_server_hints(&mut ordinary, &ep).await;
            assert_eq!(request(&ep, &messages, 256), Some(ordinary));
            assert!(LiveServer::for_url(&ep.base_url).is_none());
            let (_claim, commit) = watch::channel(None);
            let (_stop, session) = watch::channel(());
            assert!(try_preview(ep, messages, 256, commit, session).is_none());
            assert!(server.try_recv().unwrap().is_none());
        }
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
    async fn late_approval_and_early_headers_cannot_resurrect_revoked_work() {
        // The first poll must not publish, even with a complete response.
        // Race the next poll against an already queued approval.
        for headers_first in [false, true] {
            for cause in ["continued", "stop", "preempt", "unconfirmed", "valid"] {
                let (claim, decision) = watch::channel(None);
                let (stop, mut session) = watch::channel(());
                let (preempt, preempted) = oneshot::channel();
                let (activate, approved) = oneshot::channel();
                let (output, mut events) = mpsc::channel(1);
                let response = async {
                    if !headers_first {
                        std::future::pending::<()>().await;
                    }
                    Some("private reply")
                };
                tokio::pin!(response);
                let wait = wait_for_commit(
                    response.as_mut(),
                    approved,
                    decision,
                    &mut session,
                    preempted,
                );
                tokio::pin!(wait);
                tokio::select! {
                    biased;
                    _ = &mut wait => panic!("response escaped before approval"),
                    _ = std::future::ready(()) => {}
                }
                if cause == "continued" {
                    drop(claim);
                } else if cause != "unconfirmed" {
                    claim.send_replace(Some(7));
                }
                if cause == "stop" {
                    drop(stop);
                }
                if cause == "preempt" {
                    preempt.send(()).unwrap();
                }
                activate.send(output).unwrap();
                let result = tokio::time::timeout(Duration::from_secs(1), wait)
                    .await
                    .unwrap();
                if cause == "valid" {
                    let (_, held) = result.unwrap();
                    assert_eq!(held, headers_first.then_some("private reply"));
                } else {
                    assert!(result.is_none(), "{cause}");
                }
                assert!(events.try_recv().is_err());
            }
        }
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
