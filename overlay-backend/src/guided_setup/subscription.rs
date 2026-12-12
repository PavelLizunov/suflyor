//! Read-only catalogue of the answer and speech operations granted by the gateway.

use std::collections::HashSet;

use serde::Deserialize;

use super::{AppStore, Error, Identity, LinkStore};

mod service;

pub use service::{Operation, ServiceAccess, ServiceCatalogue, ServiceError};

const ENDPOINT: &str = "https://ninitux.com/api/v1/suflyor/subscription/capabilities";
#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
pub(super) const LOOPBACK_CATALOGUE: &str =
    "http://127.0.0.1:19404/api/v1/suflyor/subscription/capabilities";
const VERSION: u8 = 1;
const MAX_MODELS_PER_OPERATION: usize = 8;
const MAX_MODEL_ID_BYTES: usize = 96;

/// Only explicit grants are included. An empty list grants no models for that operation.
#[derive(Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub answers: Vec<Answer>,
    pub stt: Vec<Speech>,
    pub tts: Vec<Speech>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub id: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
    pub id: String,
    pub name: String,
    pub processor: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCapabilities {
    version: u8,
    answers: Vec<Answer>,
    stt: Vec<Speech>,
    tts: Vec<Speech>,
}

/// A safe failure from catalogue lookup; never contains remote error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupError {
    /// The gateway does not expose the catalogue route (HTTP 404).
    Unsupported,
    /// The gateway rejected authentication (HTTP 401).
    Unauthorized,
    /// The subscription does not permit catalogue access (HTTP 403).
    NotAllowed,
    Gateway(Error),
}

impl SetupError {
    #[must_use]
    pub fn message(self, ru: bool) -> String {
        match (self, ru) {
            (Self::Unsupported, true) => "Список возможностей подписки недоступен.",
            (Self::Unsupported, false) => "The subscription catalogue is unavailable.",
            (Self::Unauthorized, true) => "Не удалось подтвердить ссылку VPNRouter.",
            (Self::Unauthorized, false) => "The VPNRouter link could not authenticate.",
            (Self::NotAllowed, true) => "Этой подписке недоступен список возможностей.",
            (Self::NotAllowed, false) => "This subscription does not allow catalogue access.",
            (Self::Gateway(error), _) => return error.message(ru),
        }
        .into()
    }
}

impl From<Error> for SetupError {
    fn from(error: Error) -> Self {
        Self::Gateway(error)
    }
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message(false))
    }
}

impl std::error::Error for SetupError {}

/// Look up explicit grants at the fixed production gateway. Call from a regular worker thread.
/// An empty link reuses the saved or sole discoverable identity; lookup never modifies it.
pub fn capabilities(link: &str) -> Result<Capabilities, SetupError> {
    let identity = catalogue_identity(&AppStore, link)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Offline)?;
    runtime.block_on(exchange(&identity))
}

fn catalogue_identity(store: &dyn LinkStore, link: &str) -> Result<Identity, SetupError> {
    let identity = super::resolve_answer_identity(store, link)?;
    if identity.is_loopback_fixture() && !identity.is_bundle_fixture() {
        return Err(Error::InvalidLink.into());
    }
    Ok(identity)
}

async fn exchange(identity: &Identity) -> Result<Capabilities, SetupError> {
    let body = super::post_with(
        catalogue_endpoint(identity),
        identity,
        "{}",
        catalogue_post_error,
    )
    .await?;
    parse_catalogue(&body, identity).map_err(SetupError::from)
}

fn catalogue_endpoint(_identity: &Identity) -> &'static str {
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    if _identity.is_bundle_fixture() {
        return LOOPBACK_CATALOGUE;
    }
    ENDPOINT
}

fn catalogue_post_error(status: u16, code: Option<&str>) -> SetupError {
    match (status, code) {
        (404, _) => SetupError::Unsupported,
        (401, _) => SetupError::Unauthorized,
        (403, Some("subscription_expired" | "subscription_lapsed")) => Error::AccessExpired.into(),
        (403, Some("subscription_disabled")) => Error::AccessDisabled.into(),
        (403, _) => SetupError::NotAllowed,
        _ => super::legacy_post_error(status, code).into(),
    }
}

fn parse_catalogue(body: &[u8], identity: &Identity) -> Result<Capabilities, Error> {
    if body.len() > super::MAX_RESPONSE_BYTES {
        return Err(Error::MalformedResponse);
    }
    let reply: WireCapabilities =
        serde_json::from_slice(body).map_err(|_| Error::MalformedResponse)?;
    if reply.version != VERSION
        || !valid_operation(
            reply
                .answers
                .iter()
                .map(|entry| (entry.id.as_str(), entry.name.as_str(), None)),
            identity,
        )
        || !valid_operation(reply.stt.iter().map(speech_metadata), identity)
        || !valid_operation(reply.tts.iter().map(speech_metadata), identity)
    {
        return Err(Error::MalformedResponse);
    }
    Ok(Capabilities {
        answers: reply.answers,
        stt: reply.stt,
        tts: reply.tts,
    })
}

fn speech_metadata(entry: &Speech) -> (&str, &str, Option<&str>) {
    (&entry.id, &entry.name, Some(&entry.processor))
}

fn valid_operation<'a>(
    mut entries: impl ExactSizeIterator<Item = (&'a str, &'a str, Option<&'a str>)>,
    identity: &Identity,
) -> bool {
    if entries.len() > MAX_MODELS_PER_OPERATION {
        return false;
    }
    let mut ids = HashSet::with_capacity(entries.len());
    entries.all(|(id, name, processor)| {
        valid_model_id(id)
            && valid_metadata(id, identity)
            && valid_name(name, identity)
            && processor.is_none_or(|name| valid_name(name, identity))
            && ids.insert(id)
    })
}

fn valid_model_id(value: &str) -> bool {
    value.len() <= MAX_MODEL_ID_BYTES
        && value.split(['/', ':']).all(|part| {
            part.starts_with(|ch: char| ch.is_ascii_alphanumeric())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
}

fn valid_name(value: &str, identity: &Identity) -> bool {
    value.len() <= super::MAX_NAME_BYTES
        && value.trim() == value
        && value.chars().any(char::is_alphanumeric)
        && value.chars().all(|ch| {
            ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.' | '+' | '(' | ')' | '&')
        })
        && valid_metadata(value, identity)
}

fn valid_metadata(value: &str, identity: &Identity) -> bool {
    if value.contains(identity.token.as_str()) {
        return false;
    }
    let lowercase = value.to_ascii_lowercase();
    !lowercase.contains("bearer ")
        && !value
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
            .any(looks_like_key)
}

fn looks_like_key(part: &str) -> bool {
    let lowercase = part.to_ascii_lowercase();
    (part.len() >= 12
        && ["sk-", "sk_", "gsk_", "hf_", "xai-", "p100_v1_", "eyj"]
            .iter()
            .any(|prefix| lowercase.starts_with(*prefix)))
        || (part.len() >= 32
            && (part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                || (part.bytes().any(|byte| byte.is_ascii_uppercase())
                    && part.bytes().any(|byte| byte.is_ascii_lowercase())
                    && part.bytes().any(|byte| byte.is_ascii_digit()))))
}

#[cfg(test)]
mod tests;
