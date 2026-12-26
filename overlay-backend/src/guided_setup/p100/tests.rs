#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::{self as setup, LinkStore};
use super::*;
use serde_json::{json, Value};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_subscription_token";
const DEVICE_LINK: &str = "https://ninitux.com/api/v1/app/config/0123456789abcdef0123456789abcdef";
const FIXTURE_LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_loopback_setup_qa";
const FIXTURE_BASE: &str = "http://127.0.0.1:19404/api/v1/suflyor/p100/v1";
const MODEL_TOKEN: &str = "p100_v1_0123456789012345678901234567890123456789_-A";
const TELEGRAM_URL: &str = "https://t.me/suflyor_test_bot?start=synthetic-start-token-0001";

#[derive(Default)]
struct Store {
    saved: Option<String>,
    discovered: Option<String>,
}

impl LinkStore for Store {
    fn saved(&self) -> Option<String> {
        self.saved.clone()
    }

    fn discovered(&self) -> Option<String> {
        self.discovered.clone()
    }

    fn save(&self, _: &str) {
        panic!("a status check must not save the identity");
    }
}

struct Captured {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

#[test]
fn subscriber_entry_reuses_a_personal_identity_but_never_the_storefront() {
    let storefront = "https://boosty.to/ninitux";
    let mut store = Store {
        saved: Some(format!("{LINK}?format=fixture")),
        discovered: Some(format!("{DEVICE_LINK}?format=fixture")),
    };
    assert_eq!(remembered_or_installed_in(&store).as_deref(), Some(LINK));
    store.saved = Some(storefront.into());
    assert_eq!(
        remembered_or_installed_in(&store).as_deref(),
        Some(DEVICE_LINK)
    );
    store.saved = None;
    store.discovered = Some(FIXTURE_LINK.into());
    assert!(remembered_or_installed_in(&store).is_none());
    store.discovered = Some(storefront.into());
    assert!(remembered_or_installed_in(&store).is_none());
    assert!(!valid_link(storefront));
}

#[test]
fn legacy_p100_is_not_a_fallback_for_an_ungranted_model_or_a_gateway_error() {
    use setup::subscription::{Answer, Capabilities, SetupError as CatalogueError};
    let grants = |id: &str| Capabilities {
        answers: vec![Answer {
            id: id.into(),
            name: "Model".into(),
        }],
        stt: vec![],
        tts: vec![],
    };
    assert!(catalogue_allows_p100(Some(&grants("p100"))));
    assert!(!catalogue_allows_p100(Some(&grants("other"))));
    let legacy = compatible_catalogue(Err(CatalogueError::Unsupported)).unwrap();
    assert!(legacy.is_none() && catalogue_allows_p100(legacy.as_ref()));
    let bundle = setup::parse_link("https://ninitux.com/sub/synthetic_loopback_bundle_qa").unwrap();
    assert!(matches!(
        compatible_catalogue_for(&bundle, Err(CatalogueError::Unsupported)),
        Err(SetupError::Unavailable)
    ));
    for error in [
        CatalogueError::Unauthorized,
        CatalogueError::NotAllowed,
        CatalogueError::Gateway(SetupError::Offline),
        CatalogueError::Gateway(SetupError::MalformedResponse),
    ] {
        assert!(compatible_catalogue(Err(error)).is_err());
    }
}

impl Captured {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn serve(
    status: u16,
    body: Value,
    retry_after: Option<&'static str>,
) -> (String, JoinHandle<Captured>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", server.server_addr());
    let worker = thread::spawn(move || {
        let mut request = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .expect("P100 request");
        let mut request_body = String::new();
        std::io::Read::read_to_string(request.as_reader(), &mut request_body).unwrap();
        let captured = Captured {
            method: request.method().as_str().to_owned(),
            path: request.url().to_owned(),
            headers: request
                .headers()
                .iter()
                .map(|header| (header.field.to_string(), header.value.as_str().to_string()))
                .collect(),
            body: request_body,
        };
        let mut response = tiny_http::Response::from_string(body.to_string())
            .with_status_code(tiny_http::StatusCode(status));
        if let Some(retry_after) = retry_after {
            response = response
                .with_header(tiny_http::Header::from_bytes("Retry-After", retry_after).unwrap());
        }
        request.respond(response).unwrap();
        captured
    });
    (origin, worker)
}

#[tokio::test]
async fn posts_empty_json_to_three_paths_with_the_vpnrouter_identity() {
    for (route, path, link, kind, token, body) in [
        (
            Route::Status,
            "/api/v1/suflyor/p100/status",
            LINK,
            "subscription",
            "synthetic_subscription_token",
            json!({"state":"available","model":"qwen-p100","request_state":"none"}),
        ),
        (
            Route::Connect,
            "/api/v1/suflyor/p100/connect",
            DEVICE_LINK,
            "device",
            "0123456789abcdef0123456789abcdef",
            json!({"model":"qwen-p100","access_token":MODEL_TOKEN}),
        ),
        (
            Route::Request,
            "/api/v1/suflyor/p100/request",
            LINK,
            "subscription",
            "synthetic_subscription_token",
            json!({"request_state":"pending","telegram_url":TELEGRAM_URL}),
        ),
    ] {
        let identity = setup::parse_link(link).unwrap();
        let (origin, server) = serve(200, body, None);
        let endpoint = route
            .endpoint(&format!("{origin}/api/v1/suflyor/p100/v1"))
            .unwrap();
        match route {
            Route::Status => {
                let reply = exchange(&endpoint, &identity).await.unwrap();
                let status = validate_status(reply, &identity).unwrap();
                assert_eq!(status.state, Capacity::Available);
                assert_eq!(status.request_state, RequestState::None);
            }
            Route::Connect => {
                let reply = exchange(&endpoint, &identity).await.unwrap();
                let connection = validate_connection(reply, &identity, BASE_URL).unwrap();
                assert_eq!(connection.base_url, BASE_URL);
                assert_eq!(connection.access_token, MODEL_TOKEN);
            }
            Route::Request => {
                let reply = exchange(&endpoint, &identity).await.unwrap();
                let request = validate_request(reply, &identity).unwrap();
                assert_eq!(request.request_state, RequestState::Pending);
                assert_eq!(request.telegram_url.as_deref(), Some(TELEGRAM_URL));
            }
        }

        let sent = server.join().unwrap();
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.path, path);
        assert_eq!(sent.body, "{}");
        assert_eq!(
            sent.header("authorization"),
            Some(format!("Bearer {token}").as_str())
        );
        assert_eq!(sent.header("x-vpnctl-identity"), Some(kind));
        assert_eq!(sent.header("accept"), Some("application/json"));
        assert_eq!(sent.header("content-type"), Some("application/json"));
    }
}

#[tokio::test]
async fn maps_gateway_codes_without_returning_error_bodies() {
    let identity = setup::parse_link(LINK).unwrap();
    for (status, code, retry, expected) in [
        (400, "invalid_request", None, SetupError::Rejected),
        (401, "unauthorized", None, SetupError::AccessExpired),
        (
            403,
            "subscription_disabled",
            None,
            SetupError::AccessDisabled,
        ),
        (403, "subscription_expired", None, SetupError::AccessExpired),
        (403, "subscription_lapsed", None, SetupError::AccessExpired),
        (409, "p100_busy", Some("5"), SetupError::Busy),
        (429, "quota_exceeded", None, SetupError::RateLimited),
        (
            429,
            "quota_exceeded",
            Some("12"),
            SetupError::RetryAfter(12),
        ),
        (503, "p100_offline", None, SetupError::Offline),
        (503, "p100_unknown", None, SetupError::Unavailable),
        (504, "upstream_timeout", None, SetupError::Timeout),
    ] {
        let (origin, server) = serve(status, json!({"error":code,"message":LINK}), retry);
        assert_eq!(exchange::<Value>(&origin, &identity).await, Err(expected));
        server.join().unwrap();
    }
}

#[test]
fn pins_the_model_base_and_restricts_the_fixture_credential() {
    let identity = setup::parse_link(LINK).unwrap();
    let base = model_base(&identity).unwrap();
    assert_eq!(base, "https://ninitux.com/api/v1/suflyor/p100/v1");
    assert_eq!(base, crate::config::P100_RELEASE_BASE_URL);
    assert_eq!(
        Route::Status.endpoint(base).unwrap(),
        "https://ninitux.com/api/v1/suflyor/p100/status"
    );
    let fixture = setup::parse_link(FIXTURE_LINK).unwrap();
    let fixture_endpoint = Route::Connect.endpoint(FIXTURE_BASE).unwrap();
    assert!(!setup::fixture_endpoint_allowed(base));
    assert!(!setup::fixture_endpoint_allowed(&format!(
        "{fixture_endpoint}?extra=1"
    )));
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    {
        let base = model_base(&fixture).unwrap();
        assert_eq!(base, crate::config::P100_LOOPBACK_BASE_URL);
        assert_eq!(base, FIXTURE_BASE);
        assert_eq!(Route::Connect.endpoint(base).unwrap(), fixture_endpoint);
        assert!(setup::fixture_endpoint_allowed(&fixture_endpoint));
    }
    #[cfg(not(all(debug_assertions, feature = "setup-ui-test")))]
    {
        assert_eq!(model_base(&fixture), Err(SetupError::InvalidLink));
        assert!(!setup::fixture_endpoint_allowed(&fixture_endpoint));
    }
}

#[tokio::test]
async fn common_post_refuses_the_marker_outside_the_fixture_routes() {
    let fixture = setup::parse_link(FIXTURE_LINK).unwrap();
    assert_eq!(
        setup::post("invalid-url", &fixture, "{}").await,
        Err(SetupError::InvalidLink)
    );
}

#[test]
fn remember_and_restore_the_marker_only_as_explicit_debug_wizard_input() {
    let mut store = Store::default();
    let link = "https://ninitux.com/sub/synthetic_loopback_setup_qa?format=mihomo";
    let result = remember_in(link, |canonical| {
        store.saved = Some(canonical.to_owned());
        Ok(())
    });
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    {
        assert_eq!(result, Ok(()));
        let saved = store.saved.as_deref().unwrap();
        assert_eq!(saved, "https://ninitux.com/sub/synthetic_loopback_setup_qa");
        assert!(valid_link(saved));
        let (identity, supplied) = setup::resolve_link(&store, saved).unwrap();
        assert!(supplied);
        assert_eq!(model_base(&identity), Ok(FIXTURE_BASE));
    }
    #[cfg(not(all(debug_assertions, feature = "setup-ui-test")))]
    {
        assert_eq!(result, Err(SetupError::InvalidLink));
        assert!(store.saved.is_none());
        assert!(!valid_link(link));
    }
    // Simulate the credential slot left by a debug build.
    store.saved = Some(FIXTURE_LINK.to_owned());
    assert!(!setup::has_identity_in(&store));
    assert!(matches!(
        setup::resolve_link(&store, ""),
        Err(SetupError::MissingLink)
    ));
    store.discovered = Some(LINK.to_owned());
    let (identity, supplied) = setup::resolve_link(&store, "").unwrap();
    assert!(!supplied);
    assert_eq!(identity.link, LINK);
    assert_eq!(model_base(&identity), Ok(BASE_URL));
}

#[test]
fn validates_status_and_model_bearer_fields() {
    let identity = setup::parse_link(LINK).unwrap();
    for state in [
        Capacity::Offline,
        Capacity::Unknown,
        Capacity::Busy,
        Capacity::Available,
    ] {
        let status = Status {
            state,
            model: String::new(),
            request_state: RequestState::None,
        };
        assert_eq!(
            validate_status(status, &identity).is_ok(),
            matches!(
                state,
                Capacity::Offline | Capacity::Unknown | Capacity::Busy
            )
        );
    }
    for model in [&identity.token, &identity.link, &MODEL_TOKEN.to_owned()] {
        let status = Status {
            state: Capacity::Available,
            model: model.to_string(),
            request_state: RequestState::None,
        };
        assert_eq!(
            validate_status(status, &identity),
            Err(SetupError::MalformedResponse)
        );
    }
    assert!(valid_token(MODEL_TOKEN));
    for token in [
        &identity.token,
        &MODEL_TOKEN[..50],
        &format!("{MODEL_TOKEN}A"),
        &format!("{}=", &MODEL_TOKEN[..50]),
        &format!("{}.A", &MODEL_TOKEN[..49]),
        &format!("{}é", &MODEL_TOKEN[..49]),
    ] {
        assert!(!valid_token(token));
    }
}

#[test]
fn accepts_only_a_single_telegram_start_pair_without_credential_echoes() {
    let identity = setup::parse_link(LINK).unwrap();
    assert!(valid_telegram_url(TELEGRAM_URL, &identity));
    for url in [
        TELEGRAM_URL.replace("https:", "http:"),
        TELEGRAM_URL.replace("t.me", "t.me.example.test"),
        TELEGRAM_URL.replace("t.me", "t.me:443"),
        TELEGRAM_URL.replace("t.me", "account@t.me"),
        TELEGRAM_URL.replace("/suflyor", "//suflyor"),
        TELEGRAM_URL.replace("suflyor_test_bot?", "suflyor_test_bot/other?"),
        TELEGRAM_URL.replace("start=", "%73tart="),
        TELEGRAM_URL.replace("-0001", "%2D0001"),
        format!("{TELEGRAM_URL}&"),
        format!("{TELEGRAM_URL}&start=other"),
        format!("{TELEGRAM_URL}&other=1"),
        format!("{TELEGRAM_URL}#fragment"),
        format!("https://t.me/suflyor_test_bot?start={}", identity.token),
        format!("https://t.me/suflyor_test_bot?start={MODEL_TOKEN}"),
    ] {
        assert!(!valid_telegram_url(&url, &identity), "{url}");
    }
}

#[test]
fn live_state_hides_deleted_saved_model_when_offline_and_prefers_live_model() {
    let stale_saved = "Deleted-Qwen4-Old";
    let live_available = live_state_from_status(&Status {
        state: Capacity::Available,
        model: "Muse-Glimmer-1.5-30B-INT4-Projection".into(),
        request_state: RequestState::None,
    });
    assert_eq!(
        live_available,
        LiveState::Available {
            model: "Muse-Glimmer-1.5-30B-INT4-Projection".into()
        }
    );
    assert_eq!(
        resolve_display_model(&live_available, stale_saved).as_deref(),
        Some("Muse-Glimmer-1.5-30B-INT4-Projection")
    );
    assert_eq!(
        resolve_request_model(&live_available, stale_saved),
        "Muse-Glimmer-1.5-30B-INT4-Projection"
    );

    let live_offline = live_state_from_status(&Status {
        state: Capacity::Offline,
        model: String::new(),
        request_state: RequestState::None,
    });
    assert_eq!(live_offline, LiveState::Unavailable);
    assert_eq!(
        resolve_display_model(&live_offline, stale_saved),
        None,
        "offline server must never display a stale deleted model name"
    );
    assert_eq!(
        resolve_request_model(&live_offline, stale_saved),
        stale_saved
    );

    let live_busy_nameless = live_state_from_status(&Status {
        state: Capacity::Busy,
        model: String::new(),
        request_state: RequestState::None,
    });
    assert_eq!(
        resolve_display_model(&live_busy_nameless, stale_saved),
        None
    );

    assert_eq!(
        resolve_display_model(&LiveState::Unchecked, stale_saved),
        None,
        "unchecked server must never display a stale saved model before live confirmation"
    );
    assert_eq!(
        resolve_request_model(&LiveState::Unchecked, stale_saved),
        stale_saved
    );
}

#[test]
fn validate_status_accepts_busy_with_empty_model() {
    let store = Store {
        saved: Some(LINK.into()),
        ..Default::default()
    };
    let identity = setup::resolve_answer_identity(&store, "").unwrap();
    let status = Status {
        state: Capacity::Busy,
        model: String::new(),
        request_state: RequestState::None,
    };
    assert_eq!(validate_status(status.clone(), &identity), Ok(status));
}

#[test]
fn stale_p100_generation_cannot_overwrite_newer_live_state() {
    let _guard = live_state_test_lock();
    let g1 = begin_live_update();
    let g2 = begin_live_update();
    let newer = Status {
        state: Capacity::Available,
        model: "model-b".into(),
        request_state: RequestState::None,
    };
    let older = Status {
        state: Capacity::Available,
        model: "model-a".into(),
        request_state: RequestState::None,
    };
    let (live, g3) = record_status_if_current(g2, &newer).expect("current gen accepted");
    assert_eq!(
        live,
        LiveState::Available {
            model: "model-b".into()
        }
    );
    assert!(g3 > g2);
    assert_eq!(record_status_if_current(g1, &older), None);
    assert_eq!(record_unavailable_if_current(g1), None);
    assert!(!record_connected_if_current(g1, "model-a"));
    assert_eq!(
        live_state(),
        LiveState::Available {
            model: "model-b".into()
        }
    );
    reset_live_state();
}

#[test]
fn concurrent_request_cannot_roll_back_model_refreshed_by_peer() {
    let _guard = live_state_test_lock();
    let shared_start_gen = begin_live_update();
    assert!(record_connected_if_current(shared_start_gen, "model-a"));
    // Both parallel requests observe the same starting generation.
    let req1_gen = current_live_generation();
    let req2_gen = current_live_generation();
    assert_eq!(req1_gen, req2_gen);

    // Request 2 hits 404 and discovers the newly swapped model-b.
    let status_b = Status {
        state: Capacity::Available,
        model: "model-b".into(),
        request_state: RequestState::None,
    };
    let (live, req2_next_gen) =
        record_status_if_current(req2_gen, &status_b).expect("refresh succeeds");
    assert_eq!(
        live,
        LiveState::Available {
            model: "model-b".into()
        }
    );
    assert!(req2_next_gen > req2_gen);

    // Late HTTP 200 from Request 1 on old model-a MUST NOT roll back model-b.
    assert!(!record_connected_if_current(req1_gen, "model-a"));
    assert_eq!(
        live_state(),
        LiveState::Available {
            model: "model-b".into()
        }
    );
    // Request 2's own retry with req2_next_gen succeeds cleanly.
    assert!(record_connected_if_current(req2_next_gen, "model-b"));
    reset_live_state();
}

#[test]
fn sync_config_from_status_rejects_route_mismatch_without_mutating_live_state() {
    let _guard = live_state_test_lock();
    let cfg: crate::config::SharedConfig =
        std::sync::Arc::new(parking_lot::RwLock::new(crate::config::Config {
            ai_provider: crate::config::P100_PROVIDER.into(),
            ai_p100_base_url: "https://p100-new.example/v1".into(),
            ai_p100_bearer: "new-key".into(),
            ai_p100_model: "model-new".into(),
            ..Default::default()
        }));
    let g = begin_live_update();
    let _ = record_connected_if_current(g, "model-new");
    let stale_status = Status {
        state: Capacity::Available,
        model: "model-old".into(),
        request_state: RequestState::None,
    };
    assert_eq!(
        sync_config_from_status_if_current(
            &cfg,
            g,
            "https://p100-old.example/v1",
            "new-key",
            &stale_status,
        ),
        None
    );
    assert_eq!(
        sync_config_from_status_if_current(
            &cfg,
            g,
            "https://p100-new.example/v1",
            "old-key",
            &stale_status,
        ),
        None
    );
    assert_eq!(
        record_unavailable_for_route_if_current(&cfg, g, "https://p100-old.example/v1", "new-key"),
        None
    );
    assert_eq!(
        live_state(),
        LiveState::Available {
            model: "model-new".into()
        }
    );
    reset_live_state();
}

#[test]
fn transport_retry_uses_returned_generation_to_restore_availability() {
    let _guard = live_state_test_lock();
    let g0 = begin_live_update();
    assert!(record_connected_if_current(g0, "model-a"));
    // Transport failure marks Unavailable and hands the caller the next generation.
    let g1 = record_unavailable_if_current(g0).expect("current gen advances");
    assert_eq!(live_state(), LiveState::Unavailable);
    assert!(!record_connected_if_current(g0, "model-a"));
    // Succeeding on retry with `g1` restores Available.
    assert!(record_connected_if_current(g1, "model-a"));
    assert_eq!(
        live_state(),
        LiveState::Available {
            model: "model-a".into()
        }
    );
    reset_live_state();
}
