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
