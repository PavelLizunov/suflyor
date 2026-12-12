#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{json, Value};
use url::Url;

use super::super as setup;
use super::*;

const TOKEN: &str = "synthetic_subscription_token";
const LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_subscription_token";
const DEVICE_LINK: &str = "https://ninitux.com/api/v1/app/config/0123456789abcdef0123456789abcdef";
const FIXTURE_LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_loopback_setup_qa";
const BUNDLE_LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_loopback_bundle_qa";

#[derive(Default)]
struct Store {
    saved: Option<&'static str>,
    discovered: Option<&'static str>,
}

impl LinkStore for Store {
    fn saved(&self) -> Option<String> {
        self.saved.map(str::to_owned)
    }

    fn discovered(&self) -> Option<String> {
        self.discovered.map(str::to_owned)
    }

    fn save(&self, _: &str) {
        panic!("catalogue lookup must not persist an identity");
    }
}

fn fixture() -> Value {
    json!({
        "version": 1,
        "answers": [{"id": "answers/standard:fast", "name": "Standard (Fast)"}],
        "stt": [{"id": "speech-input", "name": "Распознавание", "processor": "Hosted Speech"}],
        "tts": []
    })
}

fn parse(value: Value) -> Result<Capabilities, Error> {
    let identity = setup::parse_link(LINK).unwrap();
    parse_catalogue(&serde_json::to_vec(&value).unwrap(), &identity)
}

#[test]
fn selects_only_saved_discovered_or_supplied_canonical_identity() {
    let endpoint = Url::parse(ENDPOINT).unwrap();
    assert_eq!(
        endpoint.origin(),
        Url::parse(setup::ENDPOINT).unwrap().origin()
    );
    assert_eq!(endpoint.path(), "/api/v1/suflyor/subscription/capabilities");
    assert!(endpoint.query().is_none());
    assert!(!setup::fixture_endpoint_allowed(ENDPOINT));

    let store = Store {
        saved: Some(LINK),
        discovered: Some(DEVICE_LINK),
    };
    assert_eq!(catalogue_identity(&store, "").unwrap().link, LINK);
    let supplied = format!("{DEVICE_LINK}?format=fixture");
    let identity = catalogue_identity(&store, &supplied).unwrap();
    assert_eq!(identity.link, DEVICE_LINK);
    assert_eq!(identity.kind.header(), "device");

    let fallback = Store {
        saved: Some("https://untrusted.invalid/sub/synthetic_subscription_token"),
        discovered: Some(DEVICE_LINK),
    };
    assert_eq!(catalogue_identity(&fallback, "").unwrap().link, DEVICE_LINK);
    for link in [
        "https://untrusted.invalid/sub/synthetic_subscription_token",
        "https://ninitux.com:444/sub/synthetic_subscription_token",
        FIXTURE_LINK,
    ] {
        assert_eq!(
            catalogue_identity(&store, link).err(),
            Some(SetupError::Gateway(Error::InvalidLink))
        );
    }
    assert_eq!(
        catalogue_identity(&Store::default(), "").err(),
        Some(SetupError::Gateway(Error::MissingLink))
    );
}

#[test]
fn only_the_bundle_marker_can_use_the_fixed_catalogue_fixture() {
    let ordinary = setup::parse_link(LINK).unwrap();
    let legacy = setup::parse_link(FIXTURE_LINK).unwrap();
    let bundle = setup::parse_link(BUNDLE_LINK).unwrap();
    assert_eq!(catalogue_endpoint(&ordinary), ENDPOINT);
    assert_eq!(catalogue_endpoint(&legacy), ENDPOINT);
    let saved = Store {
        saved: Some(BUNDLE_LINK),
        discovered: None,
    };
    let discovered = Store {
        saved: None,
        discovered: Some(BUNDLE_LINK),
    };
    assert_eq!(
        catalogue_identity(&discovered, "").err(),
        Some(SetupError::Gateway(Error::MissingLink))
    );
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    {
        assert!(setup::fixture_endpoint_allowed(LOOPBACK_CATALOGUE));
        assert_eq!(catalogue_endpoint(&bundle), LOOPBACK_CATALOGUE);
        assert_eq!(catalogue_identity(&saved, "").unwrap().link, BUNDLE_LINK);
        assert_eq!(
            catalogue_identity(&saved, BUNDLE_LINK).unwrap().link,
            BUNDLE_LINK
        );
    }
    #[cfg(not(all(debug_assertions, feature = "setup-ui-test")))]
    {
        assert_eq!(catalogue_endpoint(&bundle), ENDPOINT);
        assert_eq!(
            catalogue_identity(&saved, BUNDLE_LINK).err(),
            Some(SetupError::Gateway(Error::InvalidLink))
        );
        assert_eq!(
            catalogue_identity(&saved, "").err(),
            Some(SetupError::Gateway(Error::MissingLink))
        );
    }
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
#[tokio::test]
async fn fixture_catalogue_refuses_ordinary_and_legacy_identities_before_transport() {
    for link in [LINK, FIXTURE_LINK] {
        let identity = setup::parse_link(link).unwrap();
        assert!(matches!(
            setup::post_with(LOOPBACK_CATALOGUE, &identity, "{}", catalogue_post_error).await,
            Err(SetupError::Gateway(Error::InvalidLink))
        ));
    }
}

#[test]
fn reads_only_explicit_grants_and_keeps_the_speech_processor() {
    let grants = parse(fixture()).unwrap();
    assert_eq!(grants.answers[0].id, "answers/standard:fast");
    assert_eq!(grants.answers[0].name, "Standard (Fast)");
    assert_eq!(grants.stt[0].processor, "Hosted Speech");
    assert!(grants.tts.is_empty());

    let mut value = fixture();
    value["tts"] = json!([{ "id": "speech-output", "name": "Voice", "processor": "Hosted Voice" }]);
    let grants = parse(value).unwrap();
    assert_eq!(grants.tts[0].id, "speech-output");
    assert_eq!(grants.tts[0].processor, "Hosted Voice");

    let empty = parse(json!({"version": 1, "answers": [], "stt": [], "tts": []})).unwrap();
    assert!(empty.answers.is_empty() && empty.stt.is_empty() && empty.tts.is_empty());
}

#[test]
fn rejects_unversioned_incomplete_or_secret_bearing_payloads() {
    for value in [
        json!({"answers": [], "stt": [], "tts": []}),
        json!({"version": 2, "answers": [], "stt": [], "tts": []}),
        json!({"version": 1, "answers": [], "stt": []}),
        json!({"version": 1, "answers": [], "stt": [], "tts": null}),
        json!({"version": 1, "answers": [], "stt": [], "tts": [], "access_token": TOKEN}),
        json!({"version": 1, "answers": [], "stt": [{"id": "asr", "name": "Hosted"}], "tts": []}),
        json!({"version": 1, "answers": [{"id": "chat", "name": "Fast", "url": LINK}], "stt": [], "tts": []}),
    ] {
        assert_eq!(parse(value).err(), Some(Error::MalformedResponse));
    }

    let identity = setup::parse_link(LINK).unwrap();
    let bytes = br#"{"version":1,"answers":[],"stt":[],"tts":[],"answers":[]}"#;
    assert_eq!(
        parse_catalogue(bytes, &identity).err(),
        Some(Error::MalformedResponse)
    );
    let mut bytes = serde_json::to_vec(&fixture()).unwrap();
    bytes.resize(setup::MAX_RESPONSE_BYTES + 1, b' ');
    assert_eq!(
        parse_catalogue(&bytes, &identity).err(),
        Some(Error::MalformedResponse)
    );
}

#[test]
fn bounds_each_operation_and_rejects_duplicate_ids() {
    let mut value = fixture();
    value["answers"] = json!([
        {"id": "chat", "name": "Standard"},
        {"id": "chat", "name": "Detailed"}
    ]);
    assert_eq!(parse(value).err(), Some(Error::MalformedResponse));

    for field in ["answers", "stt", "tts"] {
        let mut value = fixture();
        let entries = (0..=MAX_MODELS_PER_OPERATION)
            .map(|index| {
                let mut model = json!({"id": format!("model-{index}"), "name": "Standard"});
                if field != "answers" {
                    model["processor"] = json!("Hosted");
                }
                model
            })
            .collect();
        value[field] = Value::Array(entries);
        assert_eq!(parse(value).err(), Some(Error::MalformedResponse));
    }
}

#[test]
fn rejects_ids_and_display_metadata_that_cannot_safely_be_used() {
    for id in [
        "",
        "model id",
        "model?option=fast",
        "provider/../model",
        "https://untrusted.invalid/model",
        TOKEN,
        "provider/sk-fakekey0123456789",
        "0123456789abcdef0123456789abcdef",
        &"a".repeat(MAX_MODEL_ID_BYTES + 1),
    ] {
        let mut value = fixture();
        value["answers"][0]["id"] = json!(id);
        assert_eq!(parse(value).err(), Some(Error::MalformedResponse));
    }

    for name in [
        "",
        " Padded",
        "Line\nbreak",
        "Hidden\u{202e}name",
        "Invisible\u{200b}name",
        "🌐",
        LINK,
        TOKEN,
        "Hosted Speech p100_v1_fake010",
        "Bearer opaque-secret",
        &"Р".repeat(setup::MAX_NAME_BYTES / 2 + 1),
    ] {
        let mut value = fixture();
        value["stt"][0]["processor"] = json!(name);
        assert_eq!(parse(value).err(), Some(Error::MalformedResponse));

        let mut value = fixture();
        value["answers"][0]["name"] = json!(name);
        assert_eq!(parse(value).err(), Some(Error::MalformedResponse));
    }
}

#[test]
fn distinguishes_missing_route_access_and_transient_failures_without_changing_legacy() {
    for (status, code, expected, legacy) in [
        (404, None, SetupError::Unsupported, Error::Rejected),
        (401, None, SetupError::Unauthorized, Error::AccessExpired),
        (
            403,
            Some("subscription_not_allowed"),
            SetupError::NotAllowed,
            Error::AccessDisabled,
        ),
        (
            403,
            Some(TOKEN),
            SetupError::NotAllowed,
            Error::AccessDisabled,
        ),
        (
            403,
            Some("subscription_disabled"),
            SetupError::Gateway(Error::AccessDisabled),
            Error::AccessDisabled,
        ),
        (
            403,
            Some("subscription_expired"),
            SetupError::Gateway(Error::AccessExpired),
            Error::AccessExpired,
        ),
        (
            403,
            Some("subscription_lapsed"),
            SetupError::Gateway(Error::AccessExpired),
            Error::AccessExpired,
        ),
        (
            302,
            None,
            SetupError::Gateway(Error::BadGateway),
            Error::BadGateway,
        ),
        (
            503,
            None,
            SetupError::Gateway(Error::Unavailable),
            Error::Unavailable,
        ),
        (
            504,
            Some("upstream_timeout"),
            SetupError::Gateway(Error::Timeout),
            Error::Timeout,
        ),
    ] {
        let error = catalogue_post_error(status, code);
        assert_eq!(error, expected);
        assert_eq!(setup::legacy_post_error(status, code), legacy);
        assert!(!format!("{error:?} {error}").contains(TOKEN));
    }
    assert_eq!(
        SetupError::from(Error::Offline),
        SetupError::Gateway(Error::Offline)
    );
    assert_eq!(
        SetupError::from(Error::MalformedResponse),
        SetupError::Gateway(Error::MalformedResponse)
    );
}
