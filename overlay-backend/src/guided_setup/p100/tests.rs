#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::self as setup;
use super::*;
use serde_json::{json, Value};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_subscription_token";

struct Captured {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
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
