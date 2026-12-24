#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::control::*;
use super::*;
use serde_json::{json, Value};

static STREAM_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn queued_stream_stops_when_receiver_is_dropped() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let permits = acquire_exclusive_ai().await.unwrap();

    let rx = stream_chat(base_url, String::new(), String::new(), Vec::new(), 1);
    tokio::task::yield_now().await;
    drop(rx);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    drop(permits);

    // The queue is process-wide: other tests in this binary queue behind the
    // two permits held above and may then hold one for several seconds (a
    // refused local connection costs about two seconds per attempt on Windows).
    // The deadline covers that; a permit leaked by the dropped stream is never
    // returned, so the assertion still fails for the defect it guards.
    let start = std::time::Instant::now();
    let mut reacquired = false;
    while start.elapsed() < std::time::Duration::from_secs(30) {
        if let Ok(Ok(p)) = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            acquire_exclusive_ai(),
        )
        .await
        {
            drop(p);
            reacquired = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        reacquired,
        "a queued stream kept a permit after its receiver was dropped"
    );
}

#[tokio::test]
async fn active_silent_stream_stops_when_receiver_is_dropped() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    for send_headers in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (accepted, ready) = tokio::sync::oneshot::channel();
        let (closed, retired) = tokio::sync::oneshot::channel();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            if send_headers {
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
                let frame = b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"private reasoning\"}}]}\n\n";
                write!(stream, "{:X}\r\n", frame.len()).unwrap();
                stream.write_all(frame).unwrap();
                stream.write_all(b"\r\n").unwrap();
                stream.flush().unwrap();
            }
            let _ = accepted.send(());
            loop {
                match stream.read(&mut request) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                        ) =>
                    {
                        break
                    }
                    Err(error) => panic!("closed receiver kept silent provider alive: {error}"),
                }
            }
            let _ = closed.send(());
        });
        let rx = stream_chat(url, String::new(), "model".into(), Vec::new(), 8);
        tokio::time::timeout(std::time::Duration::from_secs(2), ready)
            .await
            .unwrap()
            .unwrap();
        drop(rx);
        tokio::time::timeout(std::time::Duration::from_secs(2), retired)
            .await
            .expect("receiver loss must retire the silent HTTP request")
            .unwrap();
        server.join().unwrap();
        let permits =
            tokio::time::timeout(std::time::Duration::from_secs(2), acquire_exclusive_ai())
                .await
                .expect("cancelled stream must release its permit")
                .unwrap();
        drop(permits);
    }
}

// ── Regression: P0 bug — UTF-8 split across network chunks must NOT panic ──

/// THE bug we're guarding against: a Russian 2-byte char's bytes are
/// split across two network reads. The first read ends mid-char; the
/// second completes it. Old code did `from_utf8(&chunk).unwrap()` and
/// would panic. New code must keep the leftover for the next call.
#[test]
fn drain_does_not_panic_when_utf8_split_across_chunks() {
    // "Привет" — П = 0xD0 0x9F. Find the byte offset that lands mid-char.
    let full = "data: \"Привет\"\n\n";
    let bytes = full.as_bytes();
    // First non-ASCII byte should be П's leading 0xD0. Split right after it.
    let p_start = bytes.iter().position(|&b| b == 0xD0).unwrap();
    let split = p_start + 1; // includes 0xD0 (leading byte) but not 0x9F (trailing)
    let chunk1 = &bytes[..split];
    let chunk2 = &bytes[split..];
    assert!(
        std::str::from_utf8(chunk1).is_err(),
        "test setup: chunk1 must be invalid UTF-8 (split mid Cyrillic char)"
    );

    let mut b: Vec<u8> = chunk1.to_vec();
    let s1 = drain_complete_frames(&mut b);
    // No \n\n yet, so nothing decoded, and no panic.
    assert_eq!(s1, "");

    b.extend_from_slice(chunk2);
    let s2 = drain_complete_frames(&mut b);
    // Now we have a complete frame ending in \n\n. Must decode cleanly.
    assert_eq!(s2, full);
    assert!(b.is_empty());
}

// ── Smoke check on build_request shape ──

// ── NEW: cost/pricing math ──

#[test]
fn cost_microcents_sonnet_pricing() {
    // Sonnet: $3/M + $15/M. 100k+50k = 300k*3/M + 50k*15/M ≈ $0.3 + $0.75 = $1.05
    // microcents per token: input=300, output=1500
    let m = cost_microcents("claude-sonnet-4-6", 100_000, 50_000);
    assert_eq!(m, 100_000 * 300 + 50_000 * 1500);
    assert!((microcents_to_usd(m) - 1.05).abs() < 0.001);
}

fn p100_endpoint() -> AiEndpoint {
    AiEndpoint {
        protocol: AiProtocol::OpenAiCompatible,
        base_url: crate::config::P100_RELEASE_BASE_URL.into(),
        bearer: "scoped-p100-token".into(),
        model: "qwen-p100".into(),
        reasoning_effort: None,
        is_local: false,
    }
}

#[test]
fn p100_remote_is_unmetered_but_still_requires_a_bearer() {
    let p100 = p100_endpoint();
    assert!(!p100.is_local, "P100 is an ordinary remote endpoint");
    assert!(
        p100.requires_bearer(),
        "the remote P100 route keeps its scoped bearer requirement"
    );
    assert!(p100.is_unmetered_remote());
    assert!(p100.is_cost_free());
    let phantom = cost_microcents("qwen-p100", 1000, 1000);
    assert!(
        phantom > 0,
        "precondition: unknown model ids fall back to a non-zero price"
    );
    assert_eq!(
        p100.billed_microcents(1000, 1000),
        0,
        "the owner's subscription gateway must not add a per-token charge"
    );
}

// ── is_permanent_ai_error classifier (used by retry wrapper) ──

#[test]
fn permanent_error_auth_no_retry() {
    // 401 = bad bearer token. 403 = forbidden / quota exceeded.
    // User must fix Settings → no retry.
    assert!(is_permanent_ai_error("HTTP 401: unauthorized"));
    assert!(is_permanent_ai_error("HTTP 403: forbidden"));
}

#[test]
fn transient_error_5xx_retries() {
    // Server-side problems — bridge restart, upstream Claude blip, etc.
    // Retry MAY succeed.
    assert!(!is_permanent_ai_error("HTTP 500: internal server error"));
    assert!(!is_permanent_ai_error("HTTP 502: bad gateway"));
    assert!(!is_permanent_ai_error("HTTP 503: service unavailable"));
    assert!(!is_permanent_ai_error("HTTP 504: gateway timeout"));
}

// ── Audit D4: provider finish_reason must survive the non-streaming path ──

/// One-shot mock OpenAI-compatible server: answers the FIRST
/// /chat/completions POST with `body`, then exits. Mirrors the bridge.rs
/// tiny_http pattern (same dependency, no new test infra).
fn serve_one_completion(body: &'static str) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    std::thread::spawn(move || {
        if let Ok(req) = server.recv() {
            let mut resp = tiny_http::Response::from_string(body);
            if let Ok(h) =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
            {
                resp = resp.with_header(h);
            }
            let _ = req.respond(resp);
        }
    });
    url
}

#[derive(Debug)]
struct CapturedRequest {
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

fn serve_one_capture(
    response_body: &'static str,
    content_type: &'static str,
) -> (String, std::sync::mpsc::Receiver<CapturedRequest>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(mut req) = server.recv() {
            let path = req.url().to_string();
            let headers = req
                .headers()
                .iter()
                .map(|header| (header.field.to_string(), header.value.as_str().to_string()))
                .collect();
            let mut body = String::new();
            let _ = std::io::Read::read_to_string(req.as_reader(), &mut body);
            let _ = tx.send(CapturedRequest {
                path,
                headers,
                body,
            });
            let mut response = tiny_http::Response::from_string(response_body);
            if let Ok(header) =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes())
            {
                response = response.with_header(header);
            }
            let _ = req.respond(response);
        }
    });
    (url, rx)
}

fn header<'a>(captured: &'a CapturedRequest, name: &str) -> Option<&'a str> {
    captured
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn compatible_drafts_reject_http_errors_and_synthetic_answers_without_disclosing_the_body() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    for status in [401, 404, 429] {
        let (url, _) = serve_sequence(vec![(status, "a server may echo credentials here"); 2]);
        let endpoint = local_endpoint(url);
        let errors = [
            list_models_endpoint(&endpoint).await.unwrap_err(),
            probe_compatible_answer(&endpoint).await.unwrap_err(),
        ];
        for error in errors {
            assert_eq!(
                error.downcast_ref::<CompatibleHttpStatus>().unwrap().0,
                status
            );
            assert_eq!(error.to_string(), format!("HTTP {status}"));
        }
    }
    for response in [
        r#"{"choices":[]}"#,
        r#"{"choices":[{"message":{"content":"[no answer: exhausted token budget]"}}]}"#,
        r#"{"choices":[{"message":{"content":"  "}}]}"#,
    ] {
        let endpoint = local_endpoint(serve_one_completion(response));
        assert!(probe_compatible_answer(&endpoint).await.is_err());
    }
}

#[tokio::test]
async fn direct_openai_uses_responses_contract() {
    let (url, captured) = serve_one_capture(
        r#"{"status":"completed","output":[{"content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":4,"output_tokens":1}}"#,
        "application/json",
    );
    let endpoint = AiEndpoint {
        protocol: AiProtocol::OpenAiResponses,
        base_url: url,
        bearer: "openai-secret".into(),
        model: "gpt-test".into(),
        reasoning_effort: None,
        is_local: false,
    };
    let (text, usage) = complete_with_usage_endpoint(
        &endpoint,
        vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("hello".into()),
        }],
        42,
    )
    .await
    .unwrap();
    assert_eq!(text, "ok");
    assert_eq!(usage.output, 1);
    let request = captured.recv().unwrap();
    assert_eq!(request.path, "/responses");
    assert_eq!(
        header(&request, "authorization"),
        Some("Bearer openai-secret")
    );
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["max_output_tokens"], 42);
    assert!(body.get("messages").is_none());
}

#[tokio::test]
async fn direct_anthropic_uses_messages_contract_and_headers() {
    let (url, captured) = serve_one_capture(
        r#"{"content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":1}}"#,
        "application/json",
    );
    let endpoint = AiEndpoint {
        protocol: AiProtocol::AnthropicMessages,
        base_url: url,
        bearer: "anthropic-secret".into(),
        model: "claude-test".into(),
        reasoning_effort: None,
        is_local: false,
    };
    let (text, usage) = complete_with_usage_endpoint(
        &endpoint,
        vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("hello".into()),
        }],
        43,
    )
    .await
    .unwrap();
    assert_eq!(text, "ok");
    assert_eq!(usage.finish_reason, "end_turn");
    let request = captured.recv().unwrap();
    assert_eq!(request.path, "/messages");
    assert_eq!(header(&request, "x-api-key"), Some("anthropic-secret"));
    assert_eq!(header(&request, "anthropic-version"), Some("2023-06-01"));
    assert!(header(&request, "authorization").is_none());
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["max_tokens"], 43);
}

/// Deep lock (v0.37): while active, EVERY managed-local sender refuses
/// instantly with the marker error — no network, no retry, no hang. The
/// guard fires BEFORE any transport, so these never touch the wire. A
/// NON-managed URL must bypass the guard entirely. One test on purpose:
/// the process-wide flag would race across parallel #[tokio::test]s.
#[tokio::test]
async fn deep_lock_guard_refuses_every_managed_sender() {
    let _queue_guard = STREAM_TEST_LOCK.lock().await;
    let permits = tokio::time::timeout(std::time::Duration::from_secs(30), acquire_exclusive_ai())
        .await
        .unwrap()
        .unwrap();
    struct ResetDeepLock;
    impl Drop for ResetDeepLock {
        fn drop(&mut self) {
            crate::deep_lock::set_deep_lock_active(false);
        }
    }
    let _reset = ResetDeepLock;
    crate::deep_lock::set_deep_lock_active(true);
    let managed = crate::local_ai::LLAMA_BASE_URL.to_string();

    let err = test_connection(managed.clone(), String::new(), "m".to_string())
        .await
        .unwrap_err();
    assert!(crate::deep_lock::is_blocked_error(&err.to_string()));

    let err = list_models(&managed, "").await.unwrap_err();
    assert!(crate::deep_lock::is_blocked_error(&err.to_string()));

    let err = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        complete(&managed, "", "m", Vec::new(), 8),
    )
    .await
    .expect("deep lock must be checked before queueing")
    .unwrap_err();
    assert!(crate::deep_lock::is_blocked_error(&err.to_string()));

    let err = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        complete_with_usage(&managed, "", "m", Vec::new(), 8),
    )
    .await
    .expect("deep-locked usage calls must not queue or retry")
    .unwrap_err();
    assert!(crate::deep_lock::is_blocked_error(&err.to_string()));

    let err = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        complete_exclusive(&managed, "", "m", Vec::new(), 8),
    )
    .await
    .expect("deep-locked exclusive calls must not queue or retry")
    .unwrap_err();
    assert!(crate::deep_lock::is_blocked_error(&err.to_string()));

    let err = count_chat_tokens(&managed, "", "m", &[]).await.unwrap_err();
    assert!(crate::deep_lock::is_blocked_error(&err.to_string()));

    // Streaming surfaces the guard as an Error event (never a hang).
    let mut rx = stream_chat(
        managed.clone(),
        String::new(),
        "m".to_string(),
        Vec::new(),
        8,
    );
    match rx.recv().await {
        Some(AiEvent::Error { message, .. }) => {
            assert!(crate::deep_lock::is_blocked_error(&message));
        }
        other => panic!("expected a blocked Error event, got {other:?}"),
    }

    // Scoped guard: a non-managed URL bypasses it even while locked. It
    // fails on TRANSPORT here (bound-then-dropped loopback listener),
    // which is the proof the guard let the request through.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let foreign = format!("http://{}/v1", listener.local_addr().unwrap());
    drop(listener);
    let err = list_models(&foreign, "").await.unwrap_err();
    assert!(
        !crate::deep_lock::is_blocked_error(&err.to_string()),
        "non-managed endpoints must bypass the deep-lock guard"
    );

    drop(permits);
}

/// Serves `responses` in order, one per request, and hands back each request
/// body.
fn serve_sequence(
    responses: Vec<(u16, &'static str)>,
) -> (String, std::sync::mpsc::Receiver<String>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for (status, body) in responses {
            let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_secs(5)) else {
                return;
            };
            let mut sent = String::new();
            let _ = std::io::Read::read_to_string(req.as_reader(), &mut sent);
            let _ = tx.send(sent);
            let mut resp = tiny_http::Response::from_string(body).with_status_code(status);
            if status == 429 {
                resp =
                    resp.with_header(tiny_http::Header::from_bytes("Retry-After", "90").unwrap());
            }
            if let Ok(h) =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
            {
                resp = resp.with_header(h);
            }
            let _ = req.respond(resp);
        }
    });
    (url, rx)
}

fn local_endpoint(base_url: String) -> AiEndpoint {
    AiEndpoint {
        protocol: AiProtocol::OpenAiCompatible,
        base_url,
        bearer: String::new(),
        model: "local-model".into(),
        reasoning_effort: None,
        is_local: true,
    }
}

const KB_CALL: &str = "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"kb_search\",\"arguments\":\"\"}}]}}]}\n\n\
data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"query\\\":\\\"tokio\\\"}\"}}]}}]}\n\n\
data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n\
data: [DONE]\n\n";
const ANSWER: &str = "data: {\"id\":\"c2\",\"choices\":[{\"delta\":{\"content\":\"answer\"}}]}\n\n\
data: {\"id\":\"c2\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";

async fn collect(mut rx: tokio::sync::mpsc::Receiver<AiEvent>) -> Vec<AiEvent> {
    let mut events = Vec::new();
    while let Ok(Some(ev)) =
        tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await
    {
        let last = matches!(ev, AiEvent::Done { .. } | AiEvent::Error { .. });
        events.push(ev);
        if last {
            break;
        }
    }
    events
}

#[tokio::test]
async fn agent_runs_a_tool_call_then_streams_the_answer() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    set_agent_tools(true, false);
    let (url, bodies) = serve_sequence(vec![(200, KB_CALL), (200, ANSWER)]);
    let rx = stream_chat_endpoint(
        local_endpoint(url),
        vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("what is tokio?".into()),
        }],
        64,
    );
    let events = collect(rx).await;
    set_agent_tools(false, false);

    assert!(matches!(&events[0], AiEvent::Start { id } if id == "c1"));
    assert!(
        matches!(&events[1], AiEvent::Tool { name, detail } if name == "kb_search" && detail == "tokio")
    );
    assert!(matches!(&events[2], AiEvent::Delta { text } if text == "answer"));
    assert!(matches!(&events[3], AiEvent::Done { reason } if reason == "stop"));

    let first: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert_eq!(first["tool_choice"], "auto");
    let names: Vec<_> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["kb_search", "memory_recall"],
        "web tools stay off until allowed"
    );
    let second: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    let msgs = second["messages"].as_array().unwrap();
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["tool_calls"][0]["function"]["name"], "kb_search");
    assert_eq!(msgs[2]["role"], "tool");
    assert_eq!(msgs[2]["tool_call_id"], "call_1");
}

#[tokio::test]
async fn completion_does_not_retry_on_rate_limit() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let (url, bodies) = serve_sequence(vec![(429, "private provider details"), (200, "{}")]);
    let error = complete_with_usage_endpoint(&local_endpoint(url), Vec::new(), 16)
        .await
        .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<crate::RateLimit>()
            .unwrap()
            .retry_after_secs,
        Some(90)
    );
    assert!(!format!("{error:#}").contains("private"));
    assert!(bodies.recv().is_ok());
    assert!(bodies.try_recv().is_err());
}

#[tokio::test]
async fn cloud_endpoints_never_get_tools() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    set_agent_tools(true, true);
    let mut cloud = local_endpoint("http://127.0.0.1:9/v1".into());
    cloud.is_local = false;
    let applies = super::agent::applies(&cloud);
    set_agent_tools(false, false);
    assert!(!applies);
}
