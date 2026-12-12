#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{json, Value};
use url::Url;

use super::*;

const IDENTITY: &str = "synthetic_subscription_token";
const TOKEN: &str = "suflyor_v1_FaB8LqxM69L0zafNB3O9gDW2LKdT5AjpywYz_N-SIaI";
const ANSWER_ID: &str = "answers/standard:fast";
const STT_ID: &str = "speech-input";
const TTS_ID: &str = "speech-output";
const NOW: Duration = Duration::from_secs(2_000_000_000);
const MALFORMED: ServiceError = ServiceError::Gateway(setup::Error::MalformedResponse);

fn identity() -> Identity {
    setup::parse_link(&format!("https://ninitux.com/api/v1/sub/{IDENTITY}")).unwrap()
}

fn catalogue() -> ServiceCatalogue {
    let identity = identity();
    let value = json!({
        "version": 1,
        "answers": [{"id": ANSWER_ID, "name": "Standard"}],
        "stt": [{"id": STT_ID, "name": "Transcribe", "processor": "Hosted"}],
        "tts": [{"id": TTS_ID, "name": "Synthesize", "processor": "Hosted"}]
    });
    ServiceCatalogue {
        capabilities: super::super::parse_catalogue(
            &serde_json::to_vec(&value).unwrap(),
            &identity,
        )
        .unwrap(),
        identity,
        client: client(ServiceRoute::Production).unwrap(),
        route: ServiceRoute::Production,
    }
}

fn reply(operation: Operation, id: &str, expires_at: Duration) -> Value {
    let mut value = json!({
        "version": 1,
        "operation": operation,
        "id": id,
        "expires_at": expires_at.as_secs(),
        "access_token": TOKEN
    });
    if operation != Operation::Answers {
        value["processor"] = json!("Hosted");
    }
    value
}

fn parse(
    value: &Value,
    operation: Operation,
    id: &str,
    now: Duration,
) -> Result<Scope, ServiceError> {
    parse_scope(
        &serde_json::to_vec(value).unwrap(),
        operation,
        id,
        (operation != Operation::Answers).then_some("Hosted"),
        &identity(),
        now,
        Instant::now(),
    )
}

fn access(operation: Operation, id: &str) -> ServiceAccess {
    let now = unix_now().unwrap();
    ServiceAccess {
        client: client(ServiceRoute::Production).unwrap(),
        route: ServiceRoute::Production,
        scope: parse(
            &reply(operation, id, now + MAX_ACCESS_LIFETIME),
            operation,
            id,
            now,
        )
        .unwrap(),
    }
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
#[test]
fn debug_bundle_binds_answer_grant_and_data_to_the_same_loopback() {
    let mut fixture = catalogue();
    fixture.identity =
        setup::parse_link("https://ninitux.com/sub/synthetic_loopback_bundle_qa").unwrap();
    fixture.route = ServiceRoute::for_identity(&fixture.identity);
    fixture.client = client(fixture.route).unwrap();
    let (request, _) = fixture
        .connect_request(Operation::Answers, ANSWER_ID)
        .unwrap();
    assert_eq!(
        request.url().as_str(),
        "http://127.0.0.1:19404/api/v1/suflyor/subscription/connect"
    );
    assert!(matches!(
        fixture.connect_request(Operation::Stt, STT_ID),
        Err(ServiceError::NotGranted)
    ));
    let mut scoped = access(Operation::Answers, ANSWER_ID);
    scoped.route = fixture.route;
    scoped.client = fixture.client;
    let request = scoped.answer_request("Name a primary color.").unwrap();
    assert_eq!(
        request.url().as_str(),
        "http://127.0.0.1:19404/api/v1/suflyor/subscription/answers"
    );
    assert!(request.headers().get("x-vpnctl-identity").is_none());
    assert!(request.headers()[header::AUTHORIZATION].is_sensitive());
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
#[tokio::test]
#[ignore = "requires an isolated vpnctl at the fixed QA loopback address"]
async fn staged_bundle_answers_through_p100_and_both_scoped_aliases() {
    const LINK: &str = "https://ninitux.com/sub/synthetic_loopback_bundle_qa";
    let catalogue = ServiceCatalogue::load(LINK).await.unwrap();
    assert_eq!(
        catalogue
            .capabilities()
            .answers
            .iter()
            .map(|answer| answer.id.as_str())
            .collect::<Vec<_>>(),
        ["p100", "deepseek", "hy"]
    );
    let connection = tokio::task::spawn_blocking(|| setup::p100::connect(LINK))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(connection.model, "Qwen4-35B-A3B-Q8_0-BF16");
    assert_eq!(connection.base_url, crate::config::P100_LOOPBACK_BASE_URL);
    let mut config = crate::config::Config::defaults();
    config.set_p100_route(
        &connection.base_url,
        &connection.model,
        &connection.access_token,
    );
    assert_eq!(config.ai_provider, crate::config::P100_PROVIDER);
    assert!(
        crate::ai::probe_compatible_answer(&config.ai_endpoint(false))
            .await
            .is_ok_and(|text| !text.trim().is_empty())
    );
    for alias in ["deepseek", "hy"] {
        let access = catalogue.connect(Operation::Answers, alias).await.unwrap();
        assert!(
            access
                .answer("Name a primary color in one word.")
                .await
                .is_ok_and(|text| !text.trim().is_empty()),
            "{alias}"
        );
    }
}

fn body(request: &Request) -> &[u8] {
    request.body().and_then(reqwest::Body::as_bytes).unwrap()
}

fn request_route(request: &Request, path: &str, input: &str, output: &str, token: &str) {
    assert_eq!(request.method(), reqwest::Method::POST);
    assert_eq!(
        request.url().origin(),
        Url::parse(super::super::ENDPOINT).unwrap().origin()
    );
    assert_eq!(request.url().path(), path);
    assert!(request.url().query().is_none());
    assert!(request.url().fragment().is_none());
    assert_eq!(request.headers()[header::CONTENT_TYPE], input);
    assert_eq!(request.headers()[header::ACCEPT], output);
    assert_eq!(request.headers()[header::CACHE_CONTROL], "no-store");
    let auth = &request.headers()[header::AUTHORIZATION];
    assert!(auth.is_sensitive());
    assert_eq!(auth.to_str().unwrap(), format!("Bearer {token}"));
    assert!(!format!("{request:?}").contains(token));
}

#[test]
fn connect_requires_the_exact_operation_grant_and_only_sends_identity_to_control() {
    let catalogue = catalogue();
    for (operation, id, wire_operation) in [
        (Operation::Answers, ANSWER_ID, "answers"),
        (Operation::Stt, STT_ID, "stt"),
        (Operation::Tts, TTS_ID, "tts"),
    ] {
        let (request, processor) = catalogue.connect_request(operation, id).unwrap();
        assert_eq!(
            processor,
            (operation != Operation::Answers).then_some("Hosted")
        );
        request_route(
            &request,
            "/api/v1/suflyor/subscription/connect",
            JSON,
            JSON,
            IDENTITY,
        );
        assert_eq!(request.headers()["x-vpnctl-identity"], "subscription");
        assert_eq!(
            serde_json::from_slice::<Value>(body(&request)).unwrap(),
            json!({"version": 1, "operation": wire_operation, "id": id})
        );
    }
    for (operation, id) in [
        (Operation::Stt, ANSWER_ID),
        (Operation::Tts, STT_ID),
        (Operation::Answers, "undeclared"),
    ] {
        assert_eq!(
            catalogue.connect_request(operation, id).err(),
            Some(ServiceError::NotGranted)
        );
    }
    for id in [
        "",
        "https://untrusted.invalid/model",
        "answers/../different",
        "answers/model?mode=fast",
    ] {
        assert_eq!(
            catalogue.connect_request(Operation::Answers, id).err(),
            Some(ServiceError::InvalidInput)
        );
    }
}

#[test]
fn scoped_reply_must_match_version_operation_id_and_a_bounded_future_expiry() {
    let value = reply(Operation::Answers, ANSWER_ID, NOW + MAX_ACCESS_LIFETIME);
    let scope = parse(&value, Operation::Answers, ANSWER_ID, NOW).unwrap();
    assert_eq!(scope.check(Operation::Answers, NOW, Instant::now()), Ok(()));
    assert_eq!(
        scope.check(Operation::Stt, NOW, Instant::now()),
        Err(ServiceError::WrongOperation)
    );
    assert_eq!(
        scope.check(Operation::Answers, scope.expires_at, Instant::now()),
        Err(ServiceError::Expired)
    );
    assert_eq!(
        scope.check(Operation::Answers, NOW, scope.deadline),
        Err(ServiceError::Expired)
    );

    for (field, replacement) in [
        ("version", json!(2)),
        ("operation", json!("tts")),
        ("operation", json!("assistant")),
        ("id", json!("different")),
        ("expires_at", json!(NOW.as_secs() - 1)),
        ("expires_at", json!(NOW.as_secs())),
        (
            "expires_at",
            json!((NOW + MAX_ACCESS_LIFETIME).as_secs() + 1),
        ),
        ("expires_at", json!(u64::MAX)),
        ("expires_at", json!("2000000120")),
        ("endpoint", json!("https://untrusted.invalid/")),
    ] {
        let mut invalid = value.clone();
        invalid[field] = replacement;
        assert_eq!(
            parse(&invalid, Operation::Answers, ANSWER_ID, NOW).err(),
            Some(MALFORMED)
        );
    }
    for field in ["version", "operation", "id", "expires_at", "access_token"] {
        let mut invalid = value.clone();
        invalid.as_object_mut().unwrap().remove(field);
        assert_eq!(
            parse(&invalid, Operation::Answers, ANSWER_ID, NOW).err(),
            Some(MALFORMED)
        );
    }
    assert_eq!(
        parse_scope(
            &vec![b' '; MAX_CONNECT_REPLY_BYTES + 1],
            Operation::Answers,
            ANSWER_ID,
            None,
            &identity(),
            NOW,
            Instant::now()
        )
        .err(),
        Some(MALFORMED)
    );
}

#[test]
fn stale_or_absent_speech_processor_never_yields_data_access() {
    for (operation, id) in [(Operation::Stt, STT_ID), (Operation::Tts, TTS_ID)] {
        let mut value = reply(operation, id, NOW + MAX_ACCESS_LIFETIME);
        assert!(parse(&value, operation, id, NOW).is_ok());
        value["processor"] = json!("Different processor");
        assert_eq!(parse(&value, operation, id, NOW).err(), Some(MALFORMED));
        value.as_object_mut().unwrap().remove("processor");
        assert_eq!(parse(&value, operation, id, NOW).err(), Some(MALFORMED));
    }
}

#[test]
fn scoped_token_must_be_tagged_opaque_bounded_and_not_reflect_identity() {
    let mut value = reply(Operation::Tts, TTS_ID, NOW + MAX_ACCESS_LIFETIME);
    for token in [
        IDENTITY.to_owned(),
        TOKEN.trim_start_matches(ACCESS_TAG).to_owned(),
        format!("{ACCESS_TAG}{}", "a".repeat(MIN_SCOPE_TOKEN_BYTES - 1)),
        format!("{ACCESS_TAG}{}", "a".repeat(MAX_SCOPE_TOKEN_BYTES + 1)),
        format!("{ACCESS_TAG}{IDENTITY}extra-characters"),
        format!("{TOKEN}.jwt-part"),
        format!("{TOKEN}\r\nheader: value"),
    ] {
        value["access_token"] = json!(token);
        let error = parse(&value, Operation::Tts, TTS_ID, NOW).err().unwrap();
        assert_eq!(error, MALFORMED);
        assert!(!format!("{error:?} {error}").contains(&token));
    }
}

#[test]
fn bundle_flash_answers_explicitly_request_thinking_off() {
    for alias in ["deepseek", "hy"] {
        let request = access(Operation::Answers, alias)
            .answer_request("Synthetic question")
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(request.body().unwrap().as_bytes().unwrap()).unwrap(),
            json!({"version": 1, "prompt": "Synthetic question", "thinking": "disabled"})
        );
        let bounded = access(Operation::Answers, alias)
            .answer_request_with_limit("Synthetic question", Some(512))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(bounded.body().unwrap().as_bytes().unwrap()).unwrap(),
            json!({
                "version": 1,
                "prompt": "Synthetic question",
                "thinking": "disabled",
                "max_tokens": 512
            })
        );
    }
    let auth = HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap();
    let (text, reason) = read_answer(
        br#"{"version":1,"text":"Trimmed reply","finish_reason":"length"}"#,
        MAX_ANSWER_BYTES,
        &auth,
    )
    .unwrap();
    assert_eq!(text, "Trimmed reply");
    assert_eq!(reason.as_deref(), Some("length"));
    let (plain, omitted) = read_answer(
        br#"{"version":1,"text":"Plain reply"}"#,
        MAX_ANSWER_BYTES,
        &auth,
    )
    .unwrap();
    assert_eq!(plain, "Plain reply");
    assert_eq!(omitted, None);
}

#[test]
fn data_requests_use_only_scoped_auth_and_exact_explicit_payloads() {
    let prompts = access(Operation::Answers, ANSWER_ID);
    let prompt = "Synthetic test\nSecond line";
    let answer = prompts.answer_request(prompt).unwrap();
    let stt = access(Operation::Stt, STT_ID)
        .stt_request(&[-32768, 0, 32767])
        .unwrap();
    let tts = access(Operation::Tts, TTS_ID).tts_request("Hello").unwrap();
    for (request, path, input, output) in [
        (&answer, "/api/v1/suflyor/subscription/answers", JSON, JSON),
        (&stt, "/api/v1/suflyor/subscription/stt", WAV, JSON),
        (&tts, "/api/v1/suflyor/subscription/tts", JSON, WAV),
    ] {
        request_route(request, path, input, output, TOKEN);
        assert!(!request.headers().contains_key("x-vpnctl-identity"));
        assert!(!String::from_utf8_lossy(body(request)).contains(IDENTITY));
    }
    assert_eq!(
        serde_json::from_slice::<Value>(body(&answer)).unwrap(),
        json!({"version": 1, "prompt": prompt})
    );
    assert_eq!(
        serde_json::from_slice::<Value>(body(&tts)).unwrap(),
        json!({"version": 1, "text": "Hello"})
    );
    let mut decoded = hound::WavReader::new(body(&stt)).unwrap();
    assert_eq!(
        decoded.spec(),
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }
    );
    assert_eq!(
        decoded
            .samples::<i16>()
            .map(Result::unwrap)
            .collect::<Vec<_>>(),
        [-32768, 0, 32767]
    );
    assert_eq!(
        prompts.stt_request(&[]).err(),
        Some(ServiceError::WrongOperation)
    );
    assert_eq!(
        prompts.tts_request("Hello").err(),
        Some(ServiceError::WrongOperation)
    );
}

#[test]
fn malformed_or_empty_input_and_expired_access_fail_before_dispatch() {
    let mut answers = access(Operation::Answers, ANSWER_ID);
    for prompt in ["\n\t", "a\0b", &"x".repeat(MAX_ANSWER_PROMPT_BYTES + 1)] {
        assert_eq!(
            answers.answer_request(prompt).err(),
            Some(ServiceError::InvalidInput)
        );
    }
    answers.scope.deadline = Instant::now();
    assert_eq!(
        answers.answer_request("Sample").err(),
        Some(ServiceError::Expired)
    );

    let stt = access(Operation::Stt, STT_ID);
    assert_eq!(stt.stt_request(&[]).err(), Some(ServiceError::InvalidInput));
    assert_eq!(
        stt.stt_request(&vec![0; MAX_STT_SAMPLES + 1]).err(),
        Some(ServiceError::InvalidInput)
    );

    let tts = access(Operation::Tts, TTS_ID);
    assert_eq!(tts.tts_request("").err(), Some(ServiceError::InvalidInput));
    assert_eq!(
        tts.tts_request(&"ø".repeat(MAX_SYNTHESIS_TEXT_BYTES / 2 + 1))
            .err(),
        Some(ServiceError::InvalidInput)
    );
}

#[test]
fn text_output_is_not_success_when_empty_invalid_or_secret_bearing() {
    let answers = access(Operation::Answers, ANSWER_ID);
    let authorization = &answers.scope.authorization;
    assert_eq!(
        read_text(
            br#"{"version":1,"text":"Lines\nallowed"}"#,
            32,
            authorization
        )
        .unwrap(),
        "Lines\nallowed"
    );
    for value in [
        json!({"version": 2, "text": "ignored"}),
        json!({"version": 1, "text": ""}),
        json!({"version": 1, "text": " \r\n"}),
        json!({"version": 1, "text": "a\0b"}),
        json!({"version": 1, "text": "x".repeat(129)}),
        json!({"version": 1, "text": format!("reflected: {TOKEN}")}),
        json!({"version": 1, "text": "okay", "upstream": "hidden"}),
    ] {
        assert_eq!(
            read_text(&serde_json::to_vec(&value).unwrap(), 128, authorization),
            Err(MALFORMED)
        );
    }
    assert_eq!(read_text(b"", 128, authorization), Err(MALFORMED));
    assert_eq!(read_text(b"<html>", 128, authorization), Err(MALFORMED));
}

fn wav(rate: u32, data_bytes: u32) -> Vec<u8> {
    let mut bytes = wav_header(rate, data_bytes).to_vec();
    bytes.resize(WAV_HEADER_BYTES + data_bytes as usize, 0);
    bytes
}

#[test]
fn synthesis_requires_a_nonempty_complete_bounded_pcm_wav() {
    for rate in [MIN_TTS_RATE, 22_050, 24_000, MAX_TTS_RATE] {
        let bytes = wav(rate, 16);
        assert_eq!(validate_wav(&bytes), Ok(()));
        let decoded = hound::WavReader::new(bytes.as_slice()).unwrap();
        assert_eq!(decoded.duration(), 8);
        assert_eq!(decoded.spec().sample_rate, rate);
    }
    for (rate, size) in [
        (24_000, 0),
        (24_000, 1),
        (MIN_TTS_RATE - 1, 16),
        (MAX_TTS_RATE + 1, 16),
        (MIN_TTS_RATE, MIN_TTS_RATE * MAX_TTS_SECONDS * 2 + 2),
        (MAX_TTS_RATE, MAX_TTS_RATE * MAX_TTS_SECONDS * 2 + 2),
    ] {
        assert_eq!(validate_wav(&wav(rate, size)), Err(MALFORMED));
    }
    for offset in [0, 4, 8, 12, 16, 20, 22, 28, 32, 34, 36, 40] {
        let mut invalid = wav(24_000, 16);
        invalid[offset] ^= 1;
        assert_eq!(validate_wav(&invalid), Err(MALFORMED));
    }
    let valid = wav(24_000, 16);
    assert_eq!(validate_wav(&valid[..valid.len() - 2]), Err(MALFORMED));
    assert_eq!(validate_wav(&[]), Err(MALFORMED));
}

#[test]
fn protocol_checks_only_expected_success_and_media() {
    let mut headers = HeaderMap::new();
    assert!(!has_content_type(&headers, JSON));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    assert!(has_content_type(&headers, JSON));
    assert!(!has_content_type(&headers, WAV));
    headers.append(header::CONTENT_TYPE, HeaderValue::from_static(WAV));
    assert!(!has_content_type(&headers, JSON));
    assert_eq!(response_status(200, &headers), Ok(()));
    for (status, error) in [
        (204, ServiceError::Gateway(setup::Error::Rejected)),
        (307, ServiceError::Gateway(setup::Error::BadGateway)),
        (401, ServiceError::Unauthorized),
        (403, ServiceError::NotAllowed),
        (404, ServiceError::Unsupported),
        (429, ServiceError::Gateway(setup::Error::RateLimited)),
        (504, ServiceError::Gateway(setup::Error::Timeout)),
    ] {
        assert_eq!(response_status(status, &headers), Err(error));
    }
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    assert_eq!(
        response_status(429, &headers),
        Err(ServiceError::Gateway(setup::Error::RetryAfter(30)))
    );
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("99999"));
    assert_eq!(
        response_status(429, &headers),
        Err(ServiceError::Gateway(setup::Error::RateLimited))
    );
}
