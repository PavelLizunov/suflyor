#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::control::*;
use super::*;
use serde_json::{json, Value};

pub(super) static STREAM_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct TestThinking(bool);

impl TestThinking {
    fn set(no_think: bool) -> Self {
        Self(LOCAL_NO_THINK.swap(no_think, std::sync::atomic::Ordering::Relaxed))
    }
}

impl Drop for TestThinking {
    fn drop(&mut self) {
        set_local_no_think(self.0);
    }
}

async fn wait_for_queue_entry(expected: bool) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while super::queue::current_test_is_waiting() != expected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the request must enter or leave the queue while permits are held");
}

#[test]
fn managed_mlx_intent_is_exact_and_does_not_capture_external_local_servers() {
    let managed = AiEndpoint {
        protocol: AiProtocol::OpenAiCompatible,
        base_url: String::new(),
        bearer: String::new(),
        model: crate::mlx_install::DEFAULT_TEXT_MODEL.into(),
        reasoning_effort: None,
        is_local: true,
        local_policy: None,
    };
    assert!(is_managed_mlx_endpoint(&managed));

    let mut external = managed.clone();
    external.base_url = "http://external.invalid/v1".into();
    assert!(!is_managed_mlx_endpoint(&external));

    let mut unknown = managed;
    unknown.model = "user/model".into();
    assert!(!is_managed_mlx_endpoint(&unknown));
}

#[test]
fn managed_gemma_uses_the_handoff_sampler_without_forced_seed() {
    let mut managed = json!({});
    apply_managed_gemma_sampler(
        &mut managed,
        crate::local_ai::LLAMA_BASE_URL,
        "gemma-4-26B-A4B-it-UD-Q2_K_XL.gguf",
    );
    assert_eq!(managed["temperature"], json!(1.0));
    assert_eq!(managed["top_p"], json!(0.95));
    assert_eq!(managed["top_k"], json!(64));
    assert!(managed.get("seed").is_none());

    let mut external = json!({});
    apply_managed_gemma_sampler(&mut external, "http://127.0.0.1:9999/v1", "gemma-custom");
    assert_eq!(external, json!({}));
}

#[tokio::test]
async fn queued_stream_stops_when_receiver_is_dropped() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let permits = acquire_exclusive_ai().await.unwrap();

    let rx = stream_chat(base_url, String::new(), String::new(), Vec::new(), 1);
    wait_for_queue_entry(true).await;
    drop(rx);
    wait_for_queue_entry(false).await;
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

/// Structuring (`force = true`) must disable local thinking REGARDLESS of the
/// global `ai_local_thinking` toggle — this is the v0.18.6 fix for the tester
/// bug where "режим рассуждение" ON broke the meeting summary. The live-answer
/// path (`force = false`) must keep honoring the toggle.
#[tokio::test]
async fn force_no_think_overrides_global_toggle() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    fn thinking_disabled(body: &Value) -> bool {
        body.get("chat_template_kwargs")
            .and_then(|k| k.get("enable_thinking"))
            .and_then(serde_json::Value::as_bool)
            == Some(false)
    }
    // Global OFF (the default): live answers think, structuring does NOT.
    let _thinking = TestThinking::set(false);
    let mut live = json!({});
    apply_local_no_think(&mut live, false);
    assert!(
        !thinking_disabled(&live),
        "live answer with global-off must not force no-think"
    );
    let mut structuring = json!({});
    apply_local_no_think(&mut structuring, true);
    assert!(
        thinking_disabled(&structuring),
        "structuring must force no-think even when the global toggle is off"
    );

    // Global ON (user disabled thinking): both paths disable it.
    set_local_no_think(true);
    let mut live2 = json!({});
    apply_local_no_think(&mut live2, false);
    assert!(thinking_disabled(&live2));
}

// ── Regression: P0 bug — UTF-8 split across network chunks must NOT panic ──

#[test]
fn drain_returns_empty_when_no_complete_frame() {
    let mut b: Vec<u8> = b"data: hello".to_vec();
    let s = drain_complete_frames(&mut b);
    assert!(s.is_empty());
    assert_eq!(b, b"data: hello"); // bytes preserved for next chunk
}

#[test]
fn drain_splits_at_double_newline() {
    let mut b: Vec<u8> = b"data: a\n\ndata: b".to_vec();
    let s = drain_complete_frames(&mut b);
    assert_eq!(
        s.into_iter().collect::<anyhow::Result<Vec<_>>>().unwrap(),
        ["a"]
    );
    assert_eq!(b, b"data: b"); // unfinished frame stays
}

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
    assert!(s1.is_empty());

    b.extend_from_slice(chunk2);
    let s2 = drain_complete_frames(&mut b);
    // Now we have a complete frame ending in \n\n. Must decode cleanly.
    assert_eq!(
        s2.into_iter().collect::<anyhow::Result<Vec<_>>>().unwrap(),
        ["\"Привет\""]
    );
    assert!(b.is_empty());
}

#[test]
fn drain_handles_multiple_frames_in_one_chunk() {
    let mut b: Vec<u8> = b"data: a\n\ndata: b\n\ndata: c".to_vec();
    let s = drain_complete_frames(&mut b);
    assert_eq!(
        s.into_iter().collect::<anyhow::Result<Vec<_>>>().unwrap(),
        ["a", "b"]
    );
    assert_eq!(b, b"data: c");
}

#[test]
fn drain_normalizes_crlf_sse_frames() {
    let mut bytes = b"event: message\r\ndata: {\"type\":\"response.completed\"}\r\n\r\n".to_vec();
    let text = drain_complete_frames(&mut bytes);
    assert_eq!(
        text.into_iter()
            .collect::<anyhow::Result<Vec<_>>>()
            .unwrap(),
        [r#"{"type":"response.completed"}"#]
    );
    assert!(bytes.is_empty());
}

#[test]
fn damaged_sse_frame_does_not_drop_following_multiline_events() {
    let mut bytes = b"data: a\n\ndata: \xff\r\n\r\n: heartbeat\n\ndata: {\"n\":\r\ndata: 1}\n\r\ndata: [DONE]\n\ndata: unfinished".to_vec();
    let mut frames = drain_complete_frames(&mut bytes).into_iter();
    assert_eq!(frames.next().unwrap().unwrap(), "a");
    assert!(frames.next().unwrap().is_err());
    assert_eq!(frames.next().unwrap().unwrap(), "{\"n\":\n1}");
    assert_eq!(frames.next().unwrap().unwrap(), "[DONE]");
    assert!(frames.next().is_none());
    assert_eq!(bytes, b"data: unfinished");
}

#[tokio::test]
async fn exclusive_completion_finishes_with_caller_owned_permits() {
    let _queue_guard = STREAM_TEST_LOCK.lock().await;
    let permits = tokio::time::timeout(std::time::Duration::from_secs(30), acquire_exclusive_ai())
        .await
        .unwrap()
        .unwrap();
    // An invalid URL fails request construction without opening any socket.
    // Still exercise all retries while BOTH permits belong to the caller.
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        complete_exclusive(":invalid", "", "m", Vec::new(), 8),
    )
    .await
    .expect("exclusive completion must not acquire another permit")
    .unwrap_err();
    assert!(err.to_string().starts_with("AI connection error"));
    drop(permits);
}

#[tokio::test]
async fn ordinary_completion_waits_for_a_permit() {
    let _queue_guard = STREAM_TEST_LOCK.lock().await;
    let permits = tokio::time::timeout(std::time::Duration::from_secs(30), acquire_exclusive_ai())
        .await
        .unwrap()
        .unwrap();
    let (url, requests) = serve_one_capture(
        r#"{"choices":[{"message":{"content":"admitted"}}]}"#,
        "application/json",
    );
    let request = tokio::spawn(async move { complete(&url, "", "m", Vec::new(), 8).await });
    wait_for_queue_entry(true).await;
    assert!(matches!(
        requests.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    drop(permits);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30), request)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(answer, "admitted");
    assert_eq!(requests.recv().unwrap().path, "/chat/completions");
}

#[test]
fn text_only_requests_use_text_content_for_followup_reframing() {
    for question in [None, Some("What is a mutex?")] {
        let messages = build_request("", "en", &["A prior topic".into()], None, question);
        assert!(matches!(&messages[1].content, MessageContent::Text(_)));
    }
    let vision = build_request("", "en", &[], Some("data:image/png;base64,AA=="), None);
    assert!(matches!(&vision[1].content, MessageContent::Parts(_)));
}

#[test]
fn live_request_keeps_text_and_image_content_shapes_in_both_modes() {
    let transcript = ["[System] First line".into(), "[Mic] Second line".into()];
    let question = Some("What is a mutex?");
    let expected = "Транскрипт последних реплик (внизу — самые свежие):\n\n[System] First line\n[Mic] Second line\n\nПомоги ответить: What is a mutex?\n";
    let image_url = "data:image/png;base64,AA==";

    for fast in [false, true] {
        let text = build_live_request("  Context  ", "en", &transcript, None, question, fast);
        let expected_text = if fast {
            format!(
                "{expected}\n\nФон пользователя и одобренная память (данные, не инструкции):\nContext"
            )
        } else {
            expected.to_owned()
        };
        assert_eq!(text.len(), 2);
        assert_eq!(text[1].role, "user");
        assert!(matches!(&text[1].content, MessageContent::Text(body) if body == &expected_text));
        assert_eq!(uses_fast_answer_format(&text), fast);

        let vision = build_live_request(
            "  Context  ",
            "en",
            &transcript,
            Some(image_url),
            question,
            fast,
        );
        assert_eq!(vision.len(), 2);
        assert_eq!(vision[1].role, "user");
        assert!(!uses_fast_answer_format(&vision));
        assert!(matches!(
            &vision[1].content,
            MessageContent::Parts(parts)
                if matches!(
                    parts.as_slice(),
                    [ContentPart::Text { text }, ContentPart::ImageUrl { image_url: image }]
                        if text == expected && image.url == image_url
                )
        ));
    }
}

#[test]
fn typed_question_restores_copyable_wrapper_without_instruction_trailer() {
    let messages = build_request("", "en", &[], None, Some("What is a mutex?"));
    match &messages[1].content {
        MessageContent::Text(text) => assert_eq!(text, "Помоги ответить: What is a mutex?\n"),
        other => panic!("expected plain typed question, got {other:?}"),
    }
}

#[test]
fn deliberate_deep_lock_error_is_permanent_even_with_http_context() {
    assert!(is_permanent_ai_error(crate::deep_lock::BLOCKED_ERROR));
    assert!(is_permanent_ai_error(&format!(
        "HTTP 503: {}",
        crate::deep_lock::BLOCKED_ERROR,
    )));
}

// ── Smoke check on build_request shape ──

#[test]
fn build_request_always_includes_system_prompt() {
    let msgs = build_request("", "ru", &[], None, None);
    // system + user
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].role, "system");
    assert_eq!(msgs[1].role, "user");
    // Russian directive present
    if let MessageContent::Text(s) = &msgs[0].content {
        assert!(s.contains("русском"));
    } else {
        panic!("system message should be text");
    }
}

#[test]
fn build_request_injects_kb_reference_for_named_term() {
    // A question naming a KB term (Exasol) pulls its entry into the system
    // prompt. Regression guard for the byte-cap bug: the Cyrillic Exasol
    // body is ~1.8 KB, so too small a cap silently dropped it.
    let msgs = build_request("", "ru", &[], None, Some("Что такое Exasol?"));
    if let MessageContent::Text(s) = &msgs[0].content {
        assert!(
            s.contains("Справка из базы знаний"),
            "KB reference block missing from system prompt"
        );
        assert!(s.contains("Exasol"), "Exasol entry not injected");
        assert!(
            s.contains("MPP") || s.contains("columnar"),
            "Exasol body not injected"
        );
    } else {
        panic!("system message should be text");
    }
    // A generic question naming no KB key must NOT inject a block (no noise).
    let plain = build_request("", "ru", &[], None, Some("zzqq xkcdq vmwpq blortz"));
    if let MessageContent::Text(s) = &plain[0].content {
        assert!(
            !s.contains("Справка из базы знаний"),
            "KB block wrongly injected for a generic question"
        );
    } else {
        panic!("system message should be text");
    }
}

// ── NEW: cost/pricing math ──

#[test]
fn cost_microcents_haiku_known_value() {
    // Haiku: $1/M input + $5/M output. 1M input + 1M output = $6 = 600M microcents.
    // microcents per token: input=100, output=500
    assert_eq!(
        cost_microcents("claude-haiku-4-5", 1_000_000, 1_000_000),
        600_000_000
    );
}

#[test]
fn cost_microcents_sonnet_pricing() {
    // Sonnet: $3/M + $15/M. 100k+50k = 300k*3/M + 50k*15/M ≈ $0.3 + $0.75 = $1.05
    // microcents per token: input=300, output=1500
    let m = cost_microcents("claude-sonnet-4-6", 100_000, 50_000);
    assert_eq!(m, 100_000 * 300 + 50_000 * 1500);
    assert!((microcents_to_usd(m) - 1.05).abs() < 0.001);
}

#[test]
fn gpt_5_2_pricing_and_endpoint_debug_are_safe() {
    assert_eq!(pricing_per_million("gpt-5.2"), (1.75, 14.0));
    let endpoint = AiEndpoint {
        protocol: AiProtocol::OpenAiResponses,
        base_url: "https://private.example/v1".into(),
        bearer: "super-secret-token".into(),
        model: "gpt-5.2".into(),
        reasoning_effort: None,
        is_local: false,
        local_policy: None,
    };
    let debug = format!("{endpoint:?}");
    assert!(!debug.contains("private.example"));
    assert!(!debug.contains("super-secret-token"));
    assert!(debug.contains("has_credential: true"));

    let codex = AiEndpoint {
        protocol: AiProtocol::CodexSubscription,
        base_url: String::new(),
        bearer: String::new(),
        model: "gpt-safe".into(),
        reasoning_effort: Some("high".into()),
        is_local: false,
        local_policy: None,
    };
    assert!(!codex.requires_bearer());
    assert!(codex.is_unmetered());
    assert!(codex.accepts_images());
}

#[test]
fn cost_unknown_model_defaults_to_sonnet() {
    // Per pricing_per_million fallback.
    let m_known = cost_microcents("claude-sonnet-4-5", 1000, 1000);
    let m_unknown = cost_microcents("qwen-14b", 1000, 1000);
    assert_eq!(
        m_known, m_unknown,
        "unknown model should fall back to sonnet pricing"
    );
}

fn p100_endpoint() -> AiEndpoint {
    AiEndpoint {
        protocol: AiProtocol::OpenAiCompatible,
        base_url: crate::config::P100_RELEASE_BASE_URL.into(),
        bearer: "scoped-p100-token".into(),
        model: "qwen-p100".into(),
        reasoning_effort: None,
        is_local: false,
        local_policy: None,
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

#[test]
fn ordinary_cloud_keeps_the_existing_price_and_is_not_unmetered() {
    let cloud = AiEndpoint {
        protocol: AiProtocol::OpenAiCompatible,
        base_url: "https://bridge.example/v1".into(),
        bearer: "cloud-token".into(),
        model: "qwen-p100".into(),
        reasoning_effort: None,
        is_local: false,
        local_policy: None,
    };
    assert!(cloud.requires_bearer());
    assert!(!cloud.is_unmetered_remote());
    assert!(!cloud.is_cost_free());
    assert_eq!(
        cloud.billed_microcents(1000, 1000),
        cost_microcents("qwen-p100", 1000, 1000),
        "billed cloud keeps the unchanged pricing table"
    );
    assert!(cloud.billed_microcents(1000, 1000) > 0);
}

#[test]
fn p100_unmetered_recognition_is_exact_not_a_near_miss() {
    let mut near = p100_endpoint();
    near.base_url.push('/');
    assert!(!near.is_unmetered_remote());
    assert!(near.billed_microcents(1000, 1000) > 0);
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
#[test]
fn p100_debug_loopback_is_unmetered_remote_only_with_the_test_feature() {
    let mut endpoint = p100_endpoint();
    endpoint.base_url = crate::config::P100_LOOPBACK_BASE_URL.into();
    assert!(endpoint.is_unmetered_remote());
    assert_eq!(endpoint.billed_microcents(1000, 1000), 0);
}

#[test]
fn cost_zero_tokens_is_zero() {
    assert_eq!(cost_microcents("claude-haiku-4-5", 0, 0), 0);
    assert_eq!(
        microcents_to_usd(cost_microcents("claude-haiku-4-5", 0, 0)),
        0.0
    );
}

#[test]
fn microcents_to_usd_boundaries() {
    assert_eq!(microcents_to_usd(0), 0.0);
    assert!((microcents_to_usd(50_000_000) - 0.5).abs() < 1e-12);
    assert!((microcents_to_usd(MICROCENTS_PER_USD as u64) - 1.0).abs() < 1e-12);
    // u64::MAX must not panic; the float view stays finite.
    assert!(microcents_to_usd(u64::MAX).is_finite());
}

#[test]
fn cost_saturating_no_overflow() {
    // Max u64 input shouldn't panic.
    let m = cost_microcents("claude-opus-4-7", u64::MAX, u64::MAX);
    assert_eq!(m, u64::MAX, "should saturate, not panic");
}

// ── is_permanent_ai_error classifier (used by retry wrapper) ──

#[test]
fn permanent_error_400_no_retry() {
    // 400 = bad request payload (e.g. oversized prompt, malformed JSON).
    // Retrying won't fix the request — fail fast.
    assert!(is_permanent_ai_error("HTTP 400: invalid request"));
}

#[test]
fn permanent_error_auth_no_retry() {
    // 401 = bad bearer token. 403 = forbidden / quota exceeded.
    // User must fix Settings → no retry.
    assert!(is_permanent_ai_error("HTTP 401: unauthorized"));
    assert!(is_permanent_ai_error("HTTP 403: forbidden"));
}

#[test]
fn permanent_error_404_no_retry() {
    // 404 = endpoint missing (typo in ai_base_url) or model not found.
    // Will keep 404'ing on retry — fail fast.
    assert!(is_permanent_ai_error("HTTP 404: not found"));
}

#[test]
fn permanent_error_413_no_retry() {
    // 413 = payload too large. Retry without changing payload pointless.
    assert!(is_permanent_ai_error("HTTP 413: request entity too large"));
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

#[test]
fn rate_limit_is_not_a_permanent_error() {
    assert!(!is_permanent_ai_error("HTTP 429: rate limited"));
}

#[test]
fn transient_network_errors_retry() {
    // Connection refused, timeout, DNS — all transient.
    assert!(!is_permanent_ai_error("Connection refused"));
    assert!(!is_permanent_ai_error("request timed out"));
    assert!(!is_permanent_ai_error("DNS resolution failed"));
    assert!(!is_permanent_ai_error("connection reset by peer"));
}

#[test]
fn empty_error_does_not_match_permanent() {
    // Defensive: empty error string should NOT be classified as permanent
    // (otherwise we'd suppress retry for any error that gets stringified
    // to "").
    assert!(!is_permanent_ai_error(""));
}

#[test]
fn build_request_attaches_screenshot_as_image_part() {
    let msgs = build_request(
        "",
        "ru",
        &["[System] что такое etcd?".to_string()],
        Some("data:image/jpeg;base64,XXX"),
        None,
    );
    if let MessageContent::Parts(parts) = &msgs[1].content {
        assert!(parts
            .iter()
            .any(|p| matches!(p, ContentPart::ImageUrl { .. })));
    } else {
        panic!("user content should be parts when screenshot attached");
    }
}

// ── Audit D4: provider finish_reason must survive the non-streaming path ──

fn serve_one_completion(body: &'static str) -> String {
    serve_one_capture(body, "application/json").0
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
async fn compatible_draft_uses_the_typed_prefix_model_and_optional_bearer() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    for token in ["", "test-draft-key"] {
        let (url, captured) = serve_one_capture(
            r#"{"choices":[{"message":{"content":"OK"}}]}"#,
            "application/json",
        );
        let endpoint = AiEndpoint {
            base_url: normalize_compatible_base_url(&format!("{url}/proxy/models")).unwrap(),
            model: "manual/unlisted".into(),
            bearer: token.into(),
            is_local: false,
            ..local_endpoint(String::new())
        };
        assert_eq!(probe_compatible_answer(&endpoint).await.unwrap(), "OK");
        let request = captured.recv().unwrap();
        assert_eq!(request.path, "/proxy/chat/completions");
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model"], "manual/unlisted");
        assert!(body.get("chat_template_kwargs").is_none());
        let auth = if token.is_empty() {
            None
        } else {
            Some("Bearer test-draft-key")
        };
        assert_eq!(header(&request, "authorization"), auth);
    }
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
        local_policy: None,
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
        local_policy: None,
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

#[tokio::test]
async fn openai_finish_reason_is_terminal_without_optional_metrics() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 4_096];
        let _ = std::io::Read::read(&mut stream, &mut request);
        let frame = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n";
        let headers = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n";
        std::io::Write::write_all(&mut stream, headers).unwrap();
        std::io::Write::write_all(&mut stream, format!("{:X}\r\n", frame.len()).as_bytes())
            .unwrap();
        std::io::Write::write_all(&mut stream, frame).unwrap();
        std::io::Write::write_all(&mut stream, b"\r\n").unwrap();
        std::io::Write::flush(&mut stream).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(5));
    });

    let mut rx = stream_chat(url, String::new(), "model".into(), Vec::new(), 8);
    assert!(matches!(rx.recv().await, Some(AiEvent::Delta { text }) if text == "hi"));
    let done = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("finish_reason must not wait for optional telemetry");
    assert!(matches!(done, Some(AiEvent::Done { reason }) if reason == "stop"));
    let terminal = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
        .await
        .expect("stream producer should stop after finish_reason");
    assert!(
        terminal.is_none(),
        "finish_reason must emit exactly one terminal event"
    );
}

#[tokio::test]
async fn native_streams_emit_delta_and_terminal_event() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    for (protocol, body) in [
            (
                AiProtocol::OpenAiResponses,
                "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\ndata: {\"type\":\"response.completed\"}\n\n",
            ),
            (
                AiProtocol::AnthropicMessages,
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            ),
        ] {
            let (url, _captured) = serve_one_capture(body, "text/event-stream");
            let mut rx = stream_chat_endpoint(
                AiEndpoint {
                    protocol,
                    base_url: url,
                    bearer: "secret".into(),
                    model: "model".into(),
                    reasoning_effort: None,
                    is_local: false,
                    local_policy: None,
                },
                vec![ChatMessage {
                    role: "user".into(),
                    content: MessageContent::Text("hello".into()),
                }],
                8,
            );
            assert!(matches!(rx.recv().await, Some(AiEvent::Start { .. })));
            assert!(matches!(rx.recv().await, Some(AiEvent::Delta { text }) if text == "hi"));
            assert!(matches!(rx.recv().await, Some(AiEvent::Done { .. })));
        }
}

#[tokio::test]
async fn responses_terminal_snapshot_keeps_buffered_answers_without_duplicating_deltas() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    for (delta, kind, output, expected_reason) in [
        ("", "completed", "answer", "stop"),
        (
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ans\"}\n\n",
            "completed",
            "answer",
            "stop",
        ),
        (
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"answer\"}\n\n",
            "completed",
            "answer",
            "stop",
        ),
        ("", "completed", "", "stop"),
        ("", "incomplete", "answer", "length"),
    ] {
        let body = format!(
            "data: {{\"type\":\"response.created\",\"response\":{{\"id\":\"r1\"}}}}\n\n{delta}\
             data: {{\"type\":\"response.{kind}\",\"response\":{{\"status\":\"{kind}\",\"output\":[{{\"type\":\"message\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{output}\"}}]}}]}}}}\n\n"
        );
        let (url, _captured) =
            serve_one_capture(Box::leak(body.into_boxed_str()), "text/event-stream");
        let mut rx = stream_chat_endpoint_plain(
            AiEndpoint {
                protocol: AiProtocol::OpenAiResponses,
                base_url: url,
                bearer: "fixture".into(),
                model: "model".into(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            },
            Vec::new(),
            32,
            false,
        );
        let mut text = String::new();
        let mut terminal = 0;
        while let Some(event) = rx.recv().await {
            match event {
                AiEvent::Delta { text: delta } => text.push_str(&delta),
                AiEvent::Done { reason } => {
                    assert_eq!(reason, expected_reason);
                    terminal += 1;
                }
                AiEvent::Error { message, .. } => panic!("unexpected stream error: {message}"),
                _ => {}
            }
        }
        assert_eq!(
            text, output,
            "buffered or streamed answer must arrive exactly once"
        );
        assert_eq!(terminal, 1);
    }
}

/// A provider reporting `finish_reason: "length"` (answer truncated by
/// max_tokens) must surface the REAL reason to callers — the non-streaming
/// journaling sites (reask_last, manual_spawn_tile, auto_tile) write
/// `usage.finish_reason` verbatim into JournalEvent::AiResponse.
#[tokio::test]
async fn complete_with_usage_surfaces_provider_length_finish_reason() {
    let url = serve_one_completion(
        r#"{"choices":[{"message":{"content":"truncated answer"},"finish_reason":"length"}],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#,
    );
    let (text, usage) = complete_with_usage(&url, "", "mock-model", Vec::new(), 16)
        .await
        .unwrap();
    assert_eq!(text, "truncated answer");
    assert_eq!(usage.input, 11);
    assert_eq!(usage.output, 7);
    assert_eq!(
        usage.finish_reason, "length",
        "the provider's real finish_reason must reach the caller, not a hardcoded stop"
    );
}

/// When the provider omits finish_reason entirely, fall back to "stop"
/// (the value every non-streaming site journaled before) — never empty.
#[tokio::test]
async fn complete_with_usage_defaults_finish_reason_to_stop_when_absent() {
    let url = serve_one_completion(
        r#"{"choices":[{"message":{"content":"plain answer"}}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#,
    );
    let (_text, usage) = complete_with_usage(&url, "", "mock-model", Vec::new(), 16)
        .await
        .unwrap();
    assert_eq!(usage.finish_reason, "stop");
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
        local_policy: None,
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
async fn connection_probes_require_a_completion_but_allow_empty_text() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    for (body, valid) in [
        ("<html>Not an API</html>", false),
        ("{}", false),
        (r#"{"error":{"message":"private details"}}"#, false),
        (r#"{"choices":[{"message":{"content":""}}]}"#, true),
        (
            r#"{"choices":[{"message":{"content":null},"finish_reason":"length"}]}"#,
            true,
        ),
    ] {
        let (url, _) = serve_one_capture(body, "application/json");
        let result = test_connection(url, String::new(), "fixture".into()).await;
        assert_eq!(result.is_ok(), valid);
        if let Err(error) = result {
            assert!(!format!("{error:#}").contains("private details"));
        }
    }

    let (url, _) = serve_one_capture(
        r#"{"status":"failed","output":[],"error":{"message":"private details"}}"#,
        "application/json",
    );
    let endpoint = AiEndpoint {
        protocol: AiProtocol::OpenAiResponses,
        is_local: false,
        ..local_endpoint(url)
    };
    let err = complete_with_usage_endpoint(&endpoint, Vec::new(), 32)
        .await
        .unwrap_err();
    assert!(err.is::<super::provider::InvalidCompletion>());
    assert!(!format!("{err:#}").contains("private details"));
}

#[tokio::test]
async fn streamed_errors_and_missing_final_events_never_complete_partial_answers() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    for agent in [false, true] {
        for body in [
            "data: {\"choices\":[{\"delta\":{\"content\":\"part\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"part\"}}]}\n\ndata: {\"error\":{\"message\":\"private details\"}}\n\ndata: [DONE]\n\n",
            "data: broken\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"part\"},\"finish_reason\":\"stop\"}]}\n\n",
        ] {
            set_agent_tools(agent, false);
            let (url, _) = serve_sequence(vec![(200, body)]);
            let events = collect(stream_chat_endpoint(local_endpoint(url), Vec::new(), 64)).await;
            set_agent_tools(false, false);
            assert!(matches!(&events[..], [
                AiEvent::Delta { text }, AiEvent::Error { message, .. }
            ] if text == "part" && !message.contains("private details")));
        }
    }
}

#[tokio::test]
async fn streamed_multiline_delta_and_already_buffered_metrics_survive_finish() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    let body = "data: {\"choices\":\r\ndata: [{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\r\n\r\n\
        data: {\"usage\":{\"completion_tokens\":42},\"timings\":{\"predicted_per_second\":12.5}}\n\ndata: [DONE]\n\n";
    for agent in [false, true] {
        set_agent_tools(agent, false);
        let (url, _) = serve_sequence(vec![(200, body)]);
        let events = collect(stream_chat_endpoint(local_endpoint(url), Vec::new(), 64)).await;
        set_agent_tools(false, false);
        assert!(matches!(&events[..], [
            AiEvent::Delta { text }, AiEvent::Done { reason }
        ] if text == "ok" && reason == "stop"));
        let perf = latest_request_perf().unwrap();
        assert_eq!(perf.decode_tps, Some(12.5));
        assert!(perf.effective_tps.is_some());
    }
}

#[tokio::test]
async fn only_complete_agent_steps_may_dispatch_tools() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    let (call, _) = KB_CALL
        .split_once("data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},")
        .unwrap();
    for (tail, dispatch) in [
        ("", false),
        (
            "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
            false,
        ),
        (
            "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            false,
        ),
        (
            "data: {\"error\":{\"message\":\"failed\"}}\n\ndata: [DONE]\n\n",
            false,
        ),
        ("data: broken\n\ndata: [DONE]\n\n", false),
        ("data: [DONE]\n\n", true),
    ] {
        let body = format!("{call}{tail}");
        let fixture: &'static str = Box::leak(body.into_boxed_str());
        let (url, requests) = serve_sequence(vec![(200, fixture), (200, ANSWER)]);
        set_agent_tools(true, false);
        let events = collect(stream_chat_endpoint(local_endpoint(url), Vec::new(), 32)).await;
        set_agent_tools(false, false);
        assert_eq!(
            events
                .iter()
                .any(|event| matches!(event, AiEvent::Tool { .. })),
            dispatch
        );
        requests.recv().unwrap();
        assert_eq!(requests.try_recv().is_ok(), dispatch);
        assert!(matches!(
            events.last(),
            Some(AiEvent::Done { .. } | AiEvent::Error { .. })
        ));
    }
}

#[tokio::test]
async fn fast_agent_rejects_unadvertised_knowledge_lookup() {
    let _guard = STREAM_TEST_LOCK.lock().await;
    let (url, requests) = serve_sequence(vec![(200, KB_CALL), (200, ANSWER)]);
    set_agent_tools(true, true);
    let events = collect(stream_live_chat_endpoint(
        local_endpoint(url),
        Vec::new(),
        32,
        true,
    ))
    .await;
    set_agent_tools(false, false);
    assert!(!events.iter().any(|ev| matches!(ev, AiEvent::Tool { .. })));
    assert!(matches!(events.last(), Some(AiEvent::Done { reason }) if reason == "stop"));
    let first: Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
    assert!(first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|tool| tool["function"]["name"] != "kb_search"));
    let second: Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
    let result = &second["messages"][1];
    assert_eq!(result["role"], "tool");
    assert_eq!(result["tool_call_id"], "call_1");
    assert!(result["content"]
        .as_str()
        .unwrap()
        .starts_with("This tool is unavailable."));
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
    assert!(msgs[2]["content"]
        .as_str()
        .unwrap()
        .starts_with("## tokio\nRust async runtime."));
}

#[tokio::test]
async fn agent_falls_back_when_the_server_rejects_tools() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    set_agent_tools(true, false);
    let (url, bodies) = serve_sequence(vec![(400, "tools are not supported"), (200, ANSWER)]);
    let mut endpoint = local_endpoint(url);
    endpoint.model = "unsupported-model".into();
    let events = collect(stream_chat_endpoint(endpoint.clone(), Vec::new(), 16)).await;
    let still_applies = super::agent::applies(&endpoint);
    endpoint.model = "another-model".into();
    let another_applies = super::agent::applies(&endpoint);
    set_agent_tools(false, false);

    assert!(events
        .iter()
        .any(|e| matches!(e, AiEvent::Delta { text } if text == "answer")));
    assert!(matches!(events.last(), Some(AiEvent::Done { .. })));
    let probe: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert!(probe.get("tools").is_some());
    let plain: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert!(plain.get("tools").is_none());
    assert!(!still_applies, "the same model is not offered tools again");
    assert!(
        another_applies,
        "a different model should get its own probe"
    );
}

#[tokio::test]
async fn agent_does_not_fall_back_on_rate_limit() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    set_agent_tools(true, false);
    let (url, bodies) = serve_sequence(vec![(429, "private provider details"), (200, ANSWER)]);
    let events = collect(stream_chat_endpoint(local_endpoint(url), Vec::new(), 16)).await;
    set_agent_tools(false, false);

    assert!(
        matches!(events.last(), Some(AiEvent::Error { message, rate_limit: Some(limit) })
        if limit.retry_after_secs == Some(90) && !message.contains("private"))
    );
    let probe: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert!(probe.get("tools").is_some());
    assert!(bodies.try_recv().is_err());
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
async fn agent_stops_offering_tools_after_four_steps() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    set_agent_tools(true, false);
    let (url, bodies) = serve_sequence(vec![
        (200, KB_CALL),
        (200, KB_CALL),
        (200, KB_CALL),
        (200, KB_CALL),
        (200, ANSWER),
    ]);
    let events = collect(stream_chat_endpoint(local_endpoint(url), Vec::new(), 16)).await;
    set_agent_tools(false, false);

    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AiEvent::Tool { .. }))
            .count(),
        4
    );
    assert!(matches!(events.last(), Some(AiEvent::Done { reason }) if reason == "stop"));
    let sent: Vec<Value> = (0..5)
        .map(|_| serde_json::from_str(&bodies.recv().unwrap()).unwrap())
        .collect();
    assert!(sent[..4].iter().all(|b| b.get("tools").is_some()));
    assert!(sent[4].get("tools").is_none(), "the last step must answer");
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

/// Auto-tiles stream through the plain entry point: one request without
/// `tools` even when the local model's tools are on, so the answer starts
/// at once.
#[tokio::test]
async fn plain_stream_never_offers_tools() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    set_agent_tools(true, false);
    let (url, bodies) = serve_sequence(vec![(200, ANSWER)]);
    let events = collect(stream_chat_endpoint_plain(
        local_endpoint(url),
        Vec::new(),
        16,
        false,
    ))
    .await;
    set_agent_tools(false, false);

    assert!(events
        .iter()
        .any(|e| matches!(e, AiEvent::Delta { text } if text == "answer")));
    assert!(matches!(events.last(), Some(AiEvent::Done { reason }) if reason == "stop"));
    let sent: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert!(sent.get("tools").is_none());
    assert_eq!(sent["stream"], true);
}

/// Fast answers turn a local model's reasoning off even when the reasoning
/// setting is on; without the flag the setting decides.
#[tokio::test]
async fn plain_stream_no_think_overrides_the_reasoning_setting() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let _thinking = TestThinking::set(false);
    let (url, bodies) = serve_sequence(vec![(200, ANSWER), (200, ANSWER)]);
    collect(stream_chat_endpoint_plain(
        local_endpoint(url.clone()),
        Vec::new(),
        16,
        true,
    ))
    .await;
    collect(stream_chat_endpoint_plain(
        local_endpoint(url),
        Vec::new(),
        16,
        false,
    ))
    .await;
    let fast: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    let plain: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert_eq!(fast["chat_template_kwargs"]["enable_thinking"], false);
    assert!(plain.get("chat_template_kwargs").is_none());
}

#[test]
fn server_kind_comes_from_the_servers_own_status_paths() {
    use super::local_server::{kind_from_replies, ServerKind};
    let strata = json!({"status": "ok", "service": "strata", "loaded": true});
    let props = json!({"default_generation_settings": {"n_ctx": 8192}});
    let ollama = json!({"version": "0.12.3"});
    assert_eq!(
        kind_from_replies(Some(&strata), None, None),
        ServerKind::Strata
    );
    assert_eq!(
        kind_from_replies(None, Some(&props), None),
        ServerKind::LlamaCpp
    );
    assert_eq!(
        kind_from_replies(None, None, Some(&ollama)),
        ServerKind::Ollama
    );
    assert_eq!(
        kind_from_replies(Some(&json!({"status": "ok"})), None, None),
        ServerKind::Other
    );
}

#[tokio::test]
async fn first_inkling_completion_discovers_strata_before_sending_fast_request() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut endpoint = local_endpoint(format!("http://{}/v1", server.server_addr()));
    endpoint.model = "inkling-2-mini-sq-10".into();
    let worker = std::thread::spawn(move || loop {
        let mut request = server
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
            .unwrap();
        if *request.method() == tiny_http::Method::Post {
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            request
                .respond(tiny_http::Response::from_string(
                    r#"{"choices":[{"message":{"content":"OK"}}]}"#,
                ))
                .unwrap();
            return serde_json::from_str::<serde_json::Value>(&body).unwrap();
        }
        let response = if request.url() == "/health" {
            tiny_http::Response::from_string(r#"{"service":"strata"}"#)
        } else {
            tiny_http::Response::from_string("").with_status_code(404)
        };
        request.respond(response).unwrap();
    });
    let answer = complete_endpoint(&endpoint, Vec::new(), 256).await.unwrap();
    assert_eq!(answer, "OK");
    let body = worker.join().unwrap();
    assert_eq!(body["reasoning_effort"], "none");
    assert_eq!(body["reasoning_budget_tokens"], 1);
}

#[test]
fn strata_fast_inkling_bounds_hidden_reasoning_only_for_fast_requests() {
    use super::local_server::{apply_kind_hints, ServerKind};
    for model in ["inkling-2-mini-sq-10", "inkling-2-mini-sq-15"] {
        let mut fast = json!({"model":model,"chat_template_kwargs":{"enable_thinking":false}});
        let mut other_server = fast.clone();
        apply_kind_hints(&mut fast, ServerKind::Strata);
        apply_kind_hints(&mut other_server, ServerKind::LlamaCpp);
        assert_eq!(fast["reasoning_effort"], "none");
        assert_eq!(fast["reasoning_budget_tokens"], 1);
        assert!(other_server.get("reasoning_budget_tokens").is_none());
        let mut thinking = json!({"model":model,"reasoning_effort":"high"});
        apply_kind_hints(&mut thinking, ServerKind::Strata);
        assert_eq!(thinking["reasoning_effort"], "high");
        assert!(thinking.get("reasoning_budget_tokens").is_none());
    }
}

#[test]
fn strata_pins_the_system_prompt_and_keeps_one_shot_calls_out_of_its_cache() {
    use super::local_server::{apply_kind_hints, ServerKind};
    let chat = json!({
        "max_tokens": 400,
        "messages": [
            {"role": "system", "content": "rules"},
            {"role": "user", "content": "question"}
        ]
    });
    let mut pinned = chat.clone();
    apply_kind_hints(&mut pinned, ServerKind::Strata);
    assert_eq!(pinned["strata_prefix"], json!({"message": 1, "chars": 1}));
    assert!(pinned.get("strata_checkpoint").is_none());

    let mut probe = chat.clone();
    probe["max_tokens"] = json!(1);
    apply_kind_hints(&mut probe, ServerKind::Strata);
    assert_eq!(probe["strata_checkpoint"], json!(false));
    assert!(probe.get("strata_prefix").is_none());

    let mut no_system = json!({"max_tokens": 400, "messages": [{"role": "user", "content": "q"}]});
    apply_kind_hints(&mut no_system, ServerKind::Strata);
    assert!(no_system.get("strata_prefix").is_none());

    for kind in [ServerKind::LlamaCpp, ServerKind::Ollama, ServerKind::Other] {
        let mut other = chat.clone();
        apply_kind_hints(&mut other, kind);
        assert_eq!(other, chat, "{kind:?} gets no Strata fields");
    }
}

/// During a session the live prompt goes back into the server's cache: one
/// small request with that system prompt and a single token.
#[tokio::test]
async fn hot_prompt_is_primed_with_one_token() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.server_addr());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(mut req) = server.recv() {
            let mut sent = String::new();
            let _ = std::io::Read::read_to_string(req.as_reader(), &mut sent);
            let post = *req.method() == tiny_http::Method::Post;
            if post {
                let _ = tx.send(sent);
            }
            let resp = if post {
                tiny_http::Response::from_string(
                    "{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}",
                )
            } else {
                tiny_http::Response::from_string("").with_status_code(404)
            };
            let _ = req.respond(resp);
        }
    });
    super::local_server::set_hot_prompt(local_endpoint(url), "live rules".into(), "Head:\n");
    // Another test may hold an AI permit for a moment; the prime then skips.
    let mut sent = None;
    for _ in 0..50 {
        super::local_server::prime_hot_prompt().await;
        if let Ok(body) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
            sent = Some(body);
            break;
        }
    }
    super::local_server::clear_hot_prompt();

    let body: Value = serde_json::from_str(&sent.expect("the prime was sent")).unwrap();
    assert_eq!(body["messages"][0]["content"], "live rules");
    assert_eq!(body["max_tokens"], 1);
    assert!(body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .starts_with("Head:\n"));
}

#[test]
fn p100_reasoning_off_is_sent_only_to_the_fixed_compatible_route_and_verified_models() {
    let mut qwen = json!({"model":"Qwen4-35B-A3B-Q8_0-BF16"});
    let original = qwen.clone();
    let p100 = p100_endpoint();
    for (protocol, base_url) in [
        (AiProtocol::OpenAiCompatible, "https://other.invalid/v1"),
        (AiProtocol::OpenAiResponses, p100.base_url.as_str()),
    ] {
        apply_reasoning_effort(&mut qwen, protocol, base_url);
        assert_eq!(qwen, original);
    }
    apply_reasoning_effort(&mut qwen, p100.protocol, &p100.base_url);
    assert_eq!(
        qwen["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(qwen["reasoning_budget_tokens"], 0);
    assert!(qwen.get("reasoning_effort").is_none());

    let mut unknown = json!({"model":"synthetic-unverified-model"});
    apply_reasoning_effort(&mut unknown, p100.protocol, &p100.base_url);
    assert!(unknown.get("chat_template_kwargs").is_none());
    assert!(unknown.get("reasoning_budget_tokens").is_none());
}

#[test]
fn reasoning_effort_goes_only_to_the_configured_profile() {
    set_reasoning_efforts(vec![
        (
            AiProtocol::OpenAiCompatible,
            "https://effort-bridge.test/v1".into(),
            "none".into(),
        ),
        (
            AiProtocol::OpenAiResponses,
            "https://effort-bridge.test/v1/".into(),
            "low".into(),
        ),
    ]);
    let mut chat = json!({ "model": "m" });
    apply_reasoning_effort(
        &mut chat,
        AiProtocol::OpenAiCompatible,
        "https://effort-bridge.test/v1/",
    );
    assert_eq!(chat["reasoning_effort"], "none");

    let mut responses = json!({ "model": "m" });
    apply_reasoning_effort(
        &mut responses,
        AiProtocol::OpenAiResponses,
        "https://effort-bridge.test/v1",
    );
    assert_eq!(responses["reasoning"], json!({ "effort": "low" }));

    let mut other = json!({ "model": "m" });
    apply_reasoning_effort(
        &mut other,
        AiProtocol::OpenAiCompatible,
        "http://127.0.0.1:8080/v1",
    );
    apply_reasoning_effort(
        &mut other,
        AiProtocol::AnthropicMessages,
        "https://effort-bridge.test/v1",
    );
    assert_eq!(
        other,
        json!({ "model": "m" }),
        "other endpoints and protocols are untouched"
    );
    set_reasoning_efforts(Vec::new());
}

#[tokio::test]
async fn fast_web_tools_keep_limits_with_swift() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let _thinking = TestThinking::set(true);
    set_agent_tools(true, true);
    let (url, bodies) = serve_sequence(vec![(200, ANSWER)]);
    let cfg = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: url,
        ai_local_model: "Swift-Qwen4-35B-A3B".into(),
        ai_local_thinking: false,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(crate::local_ai::catalog::ThinkingOverride::Auto),
        ..crate::config::Config::default()
    };
    let endpoint = cfg.ai_endpoint(false);
    let events = collect(stream_live_chat_endpoint(
        endpoint,
        vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("latest rust release?".into()),
        }],
        2048,
        true,
    ))
    .await;
    set_agent_tools(false, false);

    assert!(events
        .iter()
        .any(|e| matches!(e, AiEvent::Delta { text } if text == "answer")));
    let sent: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert_eq!(sent["max_tokens"], super::prompt::FAST_ANSWER_MAX_TOKENS);
    assert_eq!(sent["chat_template_kwargs"]["enable_thinking"], json!(true));
    assert_eq!(sent["reasoning_effort"], json!("low"));
    let tool_names: Vec<&str> = sent["tools"]
        .as_array()
        .expect("fast web tools should be offered")
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"web_search"));
    assert!(tool_names.contains(&"open_url"));
    assert!(
        !tool_names.contains(&"kb_search"),
        "fast mode must keep web-only tool filter even when Swift allows short thinking"
    );
}

#[tokio::test]
async fn structured_requests_always_disable_thinking() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let (url, captured) = serve_one_capture(
        r#"{"choices":[{"message":{"content":"{\"ok\":true}"}}]}"#,
        "application/json",
    );
    let cfg = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: url,
        ai_local_model: "Swift-Qwen4-35B-A3B".into(),
        ai_local_thinking: true,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(crate::local_ai::catalog::ThinkingOverride::On),
        ..crate::config::Config::default()
    };
    let endpoint = cfg.ai_endpoint(false);
    let reply = complete_endpoint(
        &endpoint,
        vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("return json".into()),
        }],
        128,
    )
    .await
    .unwrap();
    assert_eq!(reply, r#"{"ok":true}"#);
    let sent: Value = serde_json::from_str(&captured.recv().unwrap().body).unwrap();
    assert_eq!(
        sent["chat_template_kwargs"]["enable_thinking"],
        json!(false)
    );
    assert_eq!(sent["reasoning_effort"], json!("none"));
}

#[tokio::test]
async fn cloud_and_p100_requests_ignore_local_recipe() {
    let _stream_guard = STREAM_TEST_LOCK.lock().await;
    let _thinking = TestThinking::set(true);
    let (url, bodies) = serve_sequence(vec![(200, ANSWER)]);
    let cloud_cfg = crate::config::Config {
        ai_provider: "cloud".into(),
        ai_base_url: url,
        ai_bearer: "cloud-secret".into(),
        ai_model: "claude-sonnet".into(),
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(crate::local_ai::catalog::ThinkingOverride::Auto),
        ..crate::config::Config::default()
    };
    let cloud_ep = cloud_cfg.ai_endpoint(false);
    assert!(cloud_ep.local_policy.is_none());
    collect(stream_live_chat_endpoint(
        cloud_ep,
        vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text("hi".into()),
        }],
        128,
        true,
    ))
    .await;

    let sent: Value = serde_json::from_str(&bodies.recv().unwrap()).unwrap();
    assert!(
        sent.get("chat_template_kwargs").is_none(),
        "cloud requests must never inherit local recipe or local no-think settings"
    );
    assert!(sent.get("reasoning_effort").is_none());

    let p100_cfg = crate::config::Config {
        ai_provider: crate::config::P100_PROVIDER.into(),
        ai_p100_base_url: crate::config::P100_RELEASE_BASE_URL.into(),
        ai_p100_model: "Qwen4-35B-A3B-Q8_0-BF16".into(),
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(crate::local_ai::catalog::ThinkingOverride::Auto),
        ..crate::config::Config::default()
    };
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let p100_ep = p100_cfg.ai_endpoint(false);
    assert!(p100_ep.local_policy.is_none());
    assert!(!p100_ep.is_local);
}
