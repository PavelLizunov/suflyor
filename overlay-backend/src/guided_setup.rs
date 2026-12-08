//! Client for the vpnctl-hosted guided-setup assistant.
//!
//! The assistant is a fixed HTTPS route on the owner's vpnctl gateway
//! (`POST /api/v1/assistant/suflyor`). It authenticates with the existing
//! vpnctl subscription/device headers, not with an AI-provider key: the model
//! credential never leaves the gateway.
//!
//! A user enters either a canonical subscription URL (`/sub/<token>` or
//! `/api/v1/sub/<token>`) or a VPNRouter device URL
//! (`/api/v1/app/config/<device_id>`). The link is a credential. It is stored
//! only after the gateway accepts it, and this module never logs it. If the
//! user has no link at hand, a sole enabled or legacy subscription in an
//! installed VPNRouter `config.yaml` is used without copying it into Suflyor's
//! store.
//!
//! Discovery is best-effort: an ambiguous or unreadable VPNRouter config
//! yields no identity and the UI keeps asking for a link. Offline handling,
//! retries and applying a returned choice stay with the caller.

pub mod p100;
pub mod subscription;

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::credentials::{self, SecretSlot};

/// Stable, opaque identity for a local setup checkpoint.
pub fn setup_fingerprint(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    crate::download::hex(&Sha256::digest(bytes))
}

/// A pasted subscription link supplies credentials only.
const ENDPOINT: &str = "https://ninitux.com/api/v1/assistant/suflyor";

/// Reserved fixture credential, including in builds that cannot use it.
const SYNTHETIC_LOOPBACK_TOKEN: &str = "synthetic_loopback_setup_qa";
const SYNTHETIC_BUNDLE_TOKEN: &str = "synthetic_loopback_bundle_qa";
#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
const ASSISTANT_LOOPBACK_ENDPOINT: &str = "http://127.0.0.1:19404/api/v1/assistant/suflyor";

const SCHEMA: u8 = 1;
const MAX_LINK_BYTES: usize = 2_048;
const MAX_SUBSCRIPTION_TOKEN_BYTES: usize = 256;
const DEVICE_ID_BYTES: usize = 32;
const MAX_GIB: u64 = 4_096;
const MAX_CHOICES: usize = 4;
const MAX_DESCRIPTION_BYTES: usize = 768;
const MAX_NAME_BYTES: usize = 96;
const MAX_CONTEXT_BYTES: usize = 1_536;
const MIN_SECRET_ECHO_BYTES: usize = 8;
const MAX_RESPONSE_BYTES: usize = 8 * 1_024;
const MAX_CONFIG_BYTES: u64 = 4 * 1_024 * 1_024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// One available next step for guided local setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    UseInstalled,
    StrataSq10,
    StrataSq15,
    ConnectServer,
}

impl Choice {
    /// The wire identifier used by the assistant endpoint.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::UseInstalled => "use_installed",
            Self::StrataSq10 => "strata_sq10",
            Self::StrataSq15 => "strata_sq15",
            Self::ConnectServer => "connect_server",
        }
    }
}

/// Public model metadata offered to the planner. Local file and device names stay on the PC.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupSource {
    Current,
    Installed,
    Strata,
    Gguf,
    Server,
}

#[derive(Clone, Serialize)]
pub struct SetupCandidate {
    pub source: SetupSource,
    pub label: String,
    pub download_mib: u32,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerStyle {
    Keep,
    Short,
    Detailed,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupPlan {
    pub order: Vec<usize>,
    pub disable_screenshots: bool,
    pub answer_style: AnswerStyle,
}

/// Obtain a bounded plan in a single request. Only indexes can authorize a candidate.
pub async fn plan(
    link: &str,
    goal: &str,
    candidates: &[SetupCandidate],
    ru: bool,
) -> Result<SetupPlan, Error> {
    // Debug UI acceptance can reach an isolated vpnctld over an SSH loopback
    // tunnel. Only this public fixture identity takes that path; saved credentials
    // are never read, written or forwarded by the fixture.
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    if let Some(identity) = parse_link(link).filter(Identity::is_loopback_fixture) {
        return request_plan(ASSISTANT_LOOPBACK_ENDPOINT, &identity, goal, candidates, ru).await;
    }
    plan_in(&AppStore, ENDPOINT, link, goal, candidates, ru).await
}

async fn plan_in(
    store: &dyn LinkStore,
    endpoint: &str,
    link: &str,
    goal: &str,
    candidates: &[SetupCandidate],
    ru: bool,
) -> Result<SetupPlan, Error> {
    let (identity, supplied) = resolve_link(store, link)?;
    let result = request_plan(endpoint, &identity, goal, candidates, ru).await?;
    if supplied {
        store.save(&identity.link);
    }
    Ok(result)
}

async fn request_plan(
    endpoint: &str,
    identity: &Identity,
    goal: &str,
    candidates: &[SetupCandidate],
    ru: bool,
) -> Result<SetupPlan, Error> {
    let goal = goal.trim();
    if !(1..=32).contains(&candidates.len())
        || (!goal.is_empty() && !valid_text(goal, MAX_DESCRIPTION_BYTES, true))
        || candidates.iter().any(|v| !valid_text(&v.label, 128, false))
    {
        return Err(Error::InvalidInput);
    }

    let mut offered = candidates;
    let payload = loop {
        let body = serde_json::to_string(&serde_json::json!({
            "schema": 2, "task": "plan", "locale": locale(ru), "goal": goal, "candidates": offered
        }))
        .map_err(|_| Error::InvalidInput)?;
        if body.len() <= 2048 {
            break body;
        }
        if offered.len() == 1 {
            return Err(Error::InvalidInput);
        }
        offered = &offered[..offered.len() - 1];
    };
    if echoes_secret(&payload, &identity.token) {
        return Err(Error::InvalidInput);
    }
    let body = post(endpoint, identity, &payload).await?;
    let reply: Reply<SetupPlan> =
        serde_json::from_slice(&body).map_err(|_| Error::MalformedResponse)?;
    let plan = reply.result;
    if reply.schema != 2
        || !(1..=4).contains(&plan.order.len())
        || plan
            .order
            .iter()
            .enumerate()
            .any(|(i, n)| *n >= offered.len() || plan.order[..i].contains(n))
        || (goal.is_empty()
            && (plan.disable_screenshots || !matches!(plan.answer_style, AnswerStyle::Keep)))
    {
        return Err(Error::MalformedResponse);
    }

    Ok(plan)
}

/// An editable call-profile draft produced by the assistant.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    pub name: String,
    pub context: String,
}

/// A localized, non-secret failure from the setup assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// No link was supplied and none is saved or discoverable.
    MissingLink,
    /// The supplied link is not a vpnctl subscription or device URL.
    InvalidLink,
    /// The choices, memory values or description violate the wire contract.
    InvalidInput,
    /// The gateway could not be reached.
    Offline,
    /// The gateway did not answer before the deadline.
    Timeout,
    /// The subscription/device identity is unknown or expired.
    AccessExpired,
    /// The account behind the identity is disabled.
    AccessDisabled,
    AuthenticationFailed,
    NotGranted,
    /// The per-account quota rejected this request.
    RateLimited,
    RetryAfter(u32),
    /// All capacity behind the identity is currently taken (409).
    Busy,
    /// The gateway rejected the request body.
    Rejected,
    /// The request or response exceeded its size bound.
    TooLarge,
    /// The gateway is temporarily unavailable.
    Unavailable,
    /// The gateway or an upstream model failed.
    BadGateway,
    /// The response did not match schema 1, the offered choices or the text
    /// and privacy rules.
    MalformedResponse,
}

impl Error {
    /// A short user-facing label in English or Russian.
    #[must_use]
    pub fn label(&self, ru: bool) -> &'static str {
        match self {
            Self::MissingLink => {
                if ru {
                    "Добавьте ссылку подписки VPNRouter, чтобы продолжить."
                } else {
                    "Add your VPNRouter subscription link to continue."
                }
            }
            Self::InvalidLink => {
                if ru {
                    "Это не ссылка подписки или устройства VPNRouter."
                } else {
                    "That is not a VPNRouter subscription or device link."
                }
            }
            Self::InvalidInput => {
                if ru {
                    "Проверьте введённые данные и повторите."
                } else {
                    "Check the entered values and try again."
                }
            }
            Self::Offline => {
                if ru {
                    "Помощник по настройке недоступен."
                } else {
                    "The setup assistant is unreachable."
                }
            }
            Self::Timeout => {
                if ru {
                    "Помощник по настройке не ответил вовремя."
                } else {
                    "The setup assistant did not answer in time."
                }
            }
            Self::AccessExpired => {
                if ru {
                    "Подписка больше не активна. Добавьте актуальную ссылку VPNRouter."
                } else {
                    "This subscription is no longer active. Add a current VPNRouter link."
                }
            }
            Self::AccessDisabled => {
                if ru {
                    "Учётная запись VPNRouter отключена."
                } else {
                    "This VPNRouter account is disabled."
                }
            }
            Self::AuthenticationFailed => {
                if ru {
                    "Не удалось подтвердить личную ссылку VPNRouter."
                } else {
                    "The personal VPNRouter link could not be authenticated."
                }
            }
            Self::NotGranted => {
                if ru {
                    "Эта услуга не предоставлена подписке."
                } else {
                    "This service is not included in the subscription."
                }
            }
            Self::RateLimited | Self::RetryAfter(_) => {
                if ru {
                    "Лимит запросов исчерпан. Повторите позже."
                } else {
                    "Request limit reached. Try again later."
                }
            }
            Self::Busy => {
                if ru {
                    "Все слоты заняты. Повторите позже."
                } else {
                    "All slots are currently taken. Try again later."
                }
            }
            Self::Rejected => {
                if ru {
                    "Помощник по настройке не смог обработать запрос."
                } else {
                    "The setup assistant could not use this request."
                }
            }
            Self::TooLarge => {
                if ru {
                    "Запрос слишком большой."
                } else {
                    "The request is too large."
                }
            }
            Self::Unavailable => {
                if ru {
                    "Помощник по настройке временно недоступен."
                } else {
                    "The setup assistant is temporarily unavailable."
                }
            }
            Self::BadGateway => {
                if ru {
                    "Помощник по настройке вернул ошибку."
                } else {
                    "The setup assistant returned an error."
                }
            }
            Self::MalformedResponse => {
                if ru {
                    "Помощник по настройке вернул неожиданный ответ."
                } else {
                    "The setup assistant sent an unexpected answer."
                }
            }
        }
    }
    #[must_use]
    pub fn message(self, ru: bool) -> String {
        if let Self::RetryAfter(seconds) = self {
            let minutes = seconds.div_ceil(60);
            if ru {
                return format!("Лимит запросов исчерпан. Повторите через {minutes} мин.");
            }
            return format!("Request limit reached. Try again in {minutes} min.");
        }
        self.label(ru).into()
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label(false))
    }
}

impl std::error::Error for Error {}

/// True when a saved link or exactly one eligible VPNRouter subscription can
/// supply the gateway identity. No link or token is returned to the UI.
#[must_use]
pub fn has_identity() -> bool {
    has_identity_in(&AppStore)
}

/// True when `link` is a valid vpnctl subscription or device URL. The link is
/// inspected in memory only; nothing is read, saved or logged.
#[must_use]
pub fn valid_link(link: &str) -> bool {
    parse_supplied_link(link).is_some()
}

/// Ask the assistant to choose one of `choices` for this hardware.
///
/// An empty `link` reuses the saved subscription link or a sole discoverable
/// VPNRouter subscription. A non-empty link must be a valid vpnctl
/// subscription/device URL; after a successful answer it replaces the saved
/// link. Zero memory values mean "unknown".
///
/// # Errors
///
/// Returns [`Error`] for a missing/invalid link, invalid inputs, an unreachable
/// gateway, authentication/quota failures, or a malformed answer.
pub async fn choose(
    link: &str,
    ram: u64,
    vram: u64,
    choices: &[Choice],
    ru: bool,
) -> Result<Choice, Error> {
    choose_in(&AppStore, ENDPOINT, link, ram, vram, choices, ru).await
}

/// Ask the assistant to draft an editable call profile.
///
/// The description is the only user text sent to the gateway. An empty `link`
/// follows the same saved/discovered identity rule as [`choose`].
///
/// # Errors
///
/// Returns [`Error`] for a missing/invalid link, an invalid description, an
/// unreachable gateway, authentication/quota failures, or a malformed answer.
pub async fn draft_profile(link: &str, description: &str, ru: bool) -> Result<Draft, Error> {
    draft_profile_in(&AppStore, ENDPOINT, link, description, ru).await
}

/// The credential/discovery side effects used by the public entry points.
///
/// Tests substitute an in-memory store so no test can read or write the real
/// credential slot or the live VPNRouter configuration.
trait LinkStore: Send + Sync {
    fn saved(&self) -> Option<String>;
    fn discovered(&self) -> Option<String>;
    fn save(&self, link: &str);
}

struct AppStore;

impl LinkStore for AppStore {
    fn saved(&self) -> Option<String> {
        credentials::read(SecretSlot::Subscription).ok().flatten()
    }

    fn discovered(&self) -> Option<String> {
        discover_link()
    }

    fn save(&self, link: &str) {
        if credentials::write(SecretSlot::Subscription, link).is_err() {
            log::warn!("[guided_setup] the subscription link could not be saved");
        }
    }
}

fn has_identity_in(store: &dyn LinkStore) -> bool {
    stored_identity(store).is_some()
}

async fn choose_in(
    store: &dyn LinkStore,
    endpoint: &str,
    link: &str,
    ram: u64,
    vram: u64,
    choices: &[Choice],
    ru: bool,
) -> Result<Choice, Error> {
    let (identity, provided) = resolve_link(store, link)?;
    let choice = request_choice(endpoint, &identity, ram, vram, choices, ru).await?;
    if provided {
        store.save(&identity.link);
    }
    Ok(choice)
}

async fn draft_profile_in(
    store: &dyn LinkStore,
    endpoint: &str,
    link: &str,
    description: &str,
    ru: bool,
) -> Result<Draft, Error> {
    let (identity, provided) = resolve_link(store, link)?;
    let draft = request_profile(endpoint, &identity, description, ru).await?;
    if provided {
        store.save(&identity.link);
    }
    Ok(draft)
}

/// A parsed vpnctl identity. Deliberately has no `Debug`: the token and link
/// must never reach logs or diagnostics.
struct Identity {
    kind: IdentityKind,
    token: String,
    /// Canonical link without query, fragment or user info; the safe value to
    /// persist after a successful request.
    link: String,
}

impl Identity {
    fn is_loopback_fixture(&self) -> bool {
        self.token == SYNTHETIC_LOOPBACK_TOKEN || self.is_bundle_fixture()
    }

    fn is_bundle_fixture(&self) -> bool {
        self.token == SYNTHETIC_BUNDLE_TOKEN
    }
}

#[derive(Clone, Copy)]
enum IdentityKind {
    Subscription,
    Device,
}

impl IdentityKind {
    const fn header(self) -> &'static str {
        match self {
            Self::Subscription => "subscription",
            Self::Device => "device",
        }
    }

    fn valid(self, token: &str) -> bool {
        match self {
            Self::Subscription => {
                !token.is_empty()
                    && token.len() <= MAX_SUBSCRIPTION_TOKEN_BYTES
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            }
            Self::Device => {
                token.len() == DEVICE_ID_BYTES
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            }
        }
    }
}

fn resolve_link(store: &dyn LinkStore, link: &str) -> Result<(Identity, bool), Error> {
    if !link.trim().is_empty() {
        return parse_supplied_link(link)
            .map(|identity| (identity, true))
            .ok_or(Error::InvalidLink);
    }
    stored_identity(store)
        .map(|identity| (identity, false))
        .ok_or(Error::MissingLink)
}

fn resolve_answer_identity(store: &dyn LinkStore, link: &str) -> Result<Identity, Error> {
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    if link.trim().is_empty() {
        if let Some(identity) = store
            .saved()
            .and_then(|saved| parse_link(&saved))
            .filter(Identity::is_bundle_fixture)
        {
            return Ok(identity);
        }
    }
    resolve_link(store, link).map(|(identity, _)| identity)
}

fn parse_supplied_link(link: &str) -> Option<Identity> {
    parse_link(link).filter(|identity| {
        !identity.is_loopback_fixture() || cfg!(all(debug_assertions, feature = "setup-ui-test"))
    })
}

fn stored_identity(store: &dyn LinkStore) -> Option<Identity> {
    fn parse_stored(link: String) -> Option<Identity> {
        parse_link(&link).filter(|identity| !identity.is_loopback_fixture())
    }

    store
        .saved()
        .and_then(parse_stored)
        .or_else(|| store.discovered().and_then(parse_stored))
}

/// Accept the two subscription URL shapes and the VPNRouter device URL shape.
/// VPNRouter accepts identities only at the owner's HTTPS origin. A format
/// query can accompany the subscription URL and is discarded before saving.
fn parse_link(raw: &str) -> Option<Identity> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_LINK_BYTES
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    let mut url = Url::parse(trimmed).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("ninitux.com")
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let (kind, token) = {
        let segments: Vec<&str> = url.path_segments()?.collect();
        match segments.as_slice() {
            ["sub", token] | ["api", "v1", "sub", token] => {
                (IdentityKind::Subscription, token.to_string())
            }
            ["api", "v1", "app", "config", token] => (IdentityKind::Device, token.to_string()),
            _ => return None,
        }
    };
    if !kind.valid(&token) {
        return None;
    }
    url.set_query(None);
    Some(Identity {
        kind,
        token,
        link: url.to_string(),
    })
}

async fn request_choice(
    endpoint: &str,
    identity: &Identity,
    ram: u64,
    vram: u64,
    choices: &[Choice],
    ru: bool,
) -> Result<Choice, Error> {
    validate_setup(ram, vram, choices)?;
    let offered: Vec<&str> = choices.iter().map(|choice| choice.id()).collect();
    let payload = serde_json::to_string(&WireRequest::Setup {
        schema: SCHEMA,
        locale: locale(ru),
        ram_gib: ram,
        vram_gib: vram,
        choices: offered,
    })
    .map_err(|_| Error::InvalidInput)?;
    if echoes_secret(&payload, &identity.token) {
        return Err(Error::InvalidInput);
    }

    let body = post(endpoint, identity, &payload).await?;
    let reply: Reply<Selected> =
        serde_json::from_slice(&body).map_err(|_| Error::MalformedResponse)?;
    if reply.schema != SCHEMA || !choices.contains(&reply.result.choice) {
        return Err(Error::MalformedResponse);
    }
    Ok(reply.result.choice)
}

async fn request_profile(
    endpoint: &str,
    identity: &Identity,
    description: &str,
    ru: bool,
) -> Result<Draft, Error> {
    let description = description.trim();
    if !valid_text(description, MAX_DESCRIPTION_BYTES, true) {
        return Err(Error::InvalidInput);
    }
    let payload = serde_json::to_string(&WireRequest::Profile {
        schema: SCHEMA,
        locale: locale(ru),
        description,
    })
    .map_err(|_| Error::InvalidInput)?;
    if echoes_secret(&payload, &identity.token) {
        return Err(Error::InvalidInput);
    }

    let body = post(endpoint, identity, &payload).await?;
    let reply: Reply<WireDraft> =
        serde_json::from_slice(&body).map_err(|_| Error::MalformedResponse)?;
    if reply.schema != SCHEMA
        || !valid_text(&reply.result.name, MAX_NAME_BYTES, false)
        || !valid_text(&reply.result.context, MAX_CONTEXT_BYTES, true)
        || echoes_secret(&reply.result.name, &identity.token)
        || echoes_secret(&reply.result.context, &identity.token)
    {
        return Err(Error::MalformedResponse);
    }
    Ok(Draft {
        name: reply.result.name,
        context: reply.result.context,
    })
}

#[derive(Serialize)]
#[serde(tag = "task", rename_all = "snake_case")]
enum WireRequest<'a> {
    Setup {
        schema: u8,
        locale: &'static str,
        ram_gib: u64,
        vram_gib: u64,
        choices: Vec<&'a str>,
    },
    Profile {
        schema: u8,
        locale: &'static str,
        description: &'a str,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<T> {
    schema: u8,
    result: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selected {
    choice: Choice,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDraft {
    name: String,
    context: String,
}

fn validate_setup(ram: u64, vram: u64, choices: &[Choice]) -> Result<(), Error> {
    if ram > MAX_GIB
        || vram > MAX_GIB
        || choices.is_empty()
        || choices.len() > MAX_CHOICES
        || choices
            .iter()
            .enumerate()
            .any(|(index, choice)| choices[..index].contains(choice))
    {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

/// Mirrors the gateway's text contract: nonempty after trimming, within the
/// UTF-8 byte cap, no control characters except LF/tab in multiline fields,
/// and no bidi formatting controls.
fn valid_text(value: &str, max_bytes: usize, multiline: bool) -> bool {
    !value.trim().is_empty()
        && value.len() <= max_bytes
        && value.chars().all(|ch| !forbidden_char(ch, multiline))
}

fn forbidden_char(ch: char, multiline: bool) -> bool {
    (ch.is_control() && !(multiline && matches!(ch, '\n' | '\t')))
        || matches!(
            ch,
            '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

fn echoes_secret(value: &str, token: &str) -> bool {
    token.len() >= MIN_SECRET_ECHO_BYTES && value.contains(token)
}

const fn locale(ru: bool) -> &'static str {
    if ru {
        "ru"
    } else {
        "en"
    }
}

async fn post(endpoint: &str, identity: &Identity, payload: &str) -> Result<Vec<u8>, Error> {
    post_with(endpoint, identity, payload, legacy_post_error).await
}

async fn post_with<E: From<Error>>(
    endpoint: &str,
    identity: &Identity,
    payload: &str,
    map_status: fn(u16, Option<&str>) -> E,
) -> Result<Vec<u8>, E> {
    let fixture = identity.is_loopback_fixture();
    if fixture != fixture_endpoint_allowed(endpoint) {
        return Err(Error::InvalidLink.into());
    }
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    if endpoint == subscription::LOOPBACK_CATALOGUE && !identity.is_bundle_fixture() {
        return Err(Error::InvalidLink.into());
    }
    let mut builder = reqwest::Client::builder()
        // A redirect would move the credential to a different origin.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT);
    if fixture {
        builder = builder.no_proxy();
    }
    let client = builder.build().map_err(|_| Error::Offline)?;
    let response = client
        .post(endpoint)
        .header("x-vpnctl-identity", identity.kind.header())
        .bearer_auth(&identity.token)
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .header("user-agent", concat!("Suflyor/", env!("CARGO_PKG_VERSION")))
        .body(payload.to_owned())
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status().as_u16();
    if status == 429 {
        if let Some(seconds) = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| *v > 0)
        {
            return Err(Error::RetryAfter(seconds).into());
        }
    }
    match status {
        200 => read_bounded(response).await.map_err(E::from),
        403 | 503 | 504 => {
            // Use only recognized wire codes, with the same response size
            // limit as success. Never forward gateway error text.
            let code = read_bounded(response)
                .await
                .ok()
                .and_then(|body| serde_json::from_slice::<WireError>(&body).ok());
            Err(map_status(
                status,
                code.as_ref().map(|code| code.error.as_str()),
            ))
        }
        _ => Err(map_status(status, None)),
    }
}

fn legacy_post_error(status: u16, code: Option<&str>) -> Error {
    match (status, code) {
        (403, Some("subscription_expired" | "subscription_lapsed")) => Error::AccessExpired,
        (503, Some("p100_offline")) => Error::Offline,
        (504, Some("upstream_timeout")) => Error::Timeout,
        _ => status_error(status),
    }
}

#[derive(Deserialize)]
struct WireError {
    error: String,
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
fn fixture_endpoint_allowed(endpoint: &str) -> bool {
    endpoint == ASSISTANT_LOOPBACK_ENDPOINT
        || p100::is_loopback_endpoint(endpoint)
        || endpoint == subscription::LOOPBACK_CATALOGUE
}

#[cfg(not(all(debug_assertions, feature = "setup-ui-test")))]
fn fixture_endpoint_allowed(_: &str) -> bool {
    false
}

async fn read_bounded(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(Error::MalformedResponse);
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await.map_err(request_error)? {
            Some(chunk) => {
                if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
                    return Err(Error::MalformedResponse);
                }
                body.extend_from_slice(&chunk);
            }
            None => return Ok(body),
        }
    }
}

fn request_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Offline
    }
}

fn status_error(status: u16) -> Error {
    match status {
        400 => Error::Rejected,
        401 => Error::AccessExpired,
        403 => Error::AccessDisabled,
        409 => Error::Busy,
        413 => Error::TooLarge,
        429 => Error::RateLimited,
        502 => Error::BadGateway,
        503 => Error::Unavailable,
        300..=399 | 500..=599 => Error::BadGateway,
        _ => Error::Rejected,
    }
}

// ── VPNRouter subscription discovery ────────────────────────────────────────

/// Read the sole enabled (or legacy) VPNRouter subscription URL from its own
/// config. The token is returned only to be parsed in memory; callers never
/// log it. Ambiguity is not guessed.
fn discover_link() -> Option<String> {
    vpnrouter_config_paths()
        .into_iter()
        .find_map(|path| read_vpnrouter_link(&path))
}

fn read_vpnrouter_link(path: &std::path::Path) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_CONFIG_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    discover_from_reader(BufReader::new(file.take(MAX_CONFIG_BYTES)))
}

fn vpnrouter_config_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut paths = Vec::new();
        if let Some(root) = std::env::var_os("ProgramData") {
            let root = PathBuf::from(root);
            paths.push(root.join("VPNRouter").join("config.yaml"));
            paths.push(root.join("VPNRouterBusiness").join("config.yaml"));
        }
        paths
    }
    #[cfg(target_os = "macos")]
    {
        let Some(root) = dirs::config_dir() else {
            return Vec::new();
        };
        vec![
            root.join("VPNRouter").join("config.yaml"),
            root.join("VPNRouterBusiness").join("config.yaml"),
        ]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let Some(root) = dirs::config_dir() else {
            return Vec::new();
        };
        vec![
            root.join("vpnrouter").join("config.yaml"),
            root.join("VPNRouter").join("config.yaml"),
        ]
    }
    #[cfg(not(any(windows, unix)))]
    {
        Vec::new()
    }
}

/// Parse the small, known slice of VPNRouter's `config.yaml` without a YAML
/// dependency. Only `app.subscription_url` and `app.subscriptions[].url` are
/// read; cached servers and unrelated app fields are ignored.
fn discover_from_reader<R: BufRead>(reader: R) -> Option<String> {
    let mut in_app = false;
    let mut app_key_indent = 0usize;
    let mut legacy: Option<String> = None;
    let mut entries: Vec<(Option<String>, bool)> = Vec::new();
    let mut in_subscriptions = false;
    let mut subscriptions_indent = 0usize;
    let mut item_indent: Option<usize> = None;
    let mut entry_key_indent = 0usize;
    let mut current_entry: Option<(Option<String>, bool)> = None;

    for line in reader.lines() {
        let line = line.ok()?;
        let line = line.strip_suffix('\r').unwrap_or(&line);
        let line = line.strip_prefix('\u{feff}').unwrap_or(line);
        let line = strip_comment(line);
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - trimmed.len();

        if indent == 0 {
            if in_app {
                if let Some(entry) = current_entry.take() {
                    entries.push(entry);
                }
                break;
            }
            if trimmed == "app:" {
                in_app = true;
            }
            continue;
        }
        if !in_app {
            continue;
        }

        if in_subscriptions {
            let item = trimmed.starts_with('-')
                && trimmed
                    .as_bytes()
                    .get(1)
                    .is_none_or(|byte| byte.is_ascii_whitespace());
            if indent < subscriptions_indent || (indent == subscriptions_indent && !item) {
                if let Some(entry) = current_entry.take() {
                    entries.push(entry);
                }
                in_subscriptions = false;
            } else {
                if item {
                    // Nested `servers:` items are deeper than the subscription
                    // item and must not start a new subscription entry.
                    if item_indent.is_none_or(|existing| indent <= existing) {
                        item_indent = Some(indent);
                        if let Some(entry) = current_entry.take() {
                            entries.push(entry);
                        }
                        let rest = &trimmed[1..];
                        let rest_trimmed = rest.trim_start();
                        entry_key_indent = indent + 1 + (rest.len() - rest_trimmed.len());
                        current_entry = Some((None, true));
                        if let Some((key, value)) = key_value(rest_trimmed) {
                            apply_entry_key(key, value, &mut current_entry);
                        }
                    }
                } else if indent == entry_key_indent {
                    if let Some((key, value)) = key_value(trimmed) {
                        apply_entry_key(key, value, &mut current_entry);
                    }
                }
                continue;
            }
        }

        if app_key_indent == 0 {
            app_key_indent = indent;
        }
        if indent != app_key_indent {
            continue;
        }
        let Some((key, value)) = key_value(trimmed) else {
            continue;
        };
        match key {
            "subscription_url" => legacy = Some(unquote(value).to_owned()),
            "subscriptions" if value.is_empty() => {
                in_subscriptions = true;
                subscriptions_indent = indent;
                item_indent = None;
                current_entry = None;
            }
            _ => {}
        }
    }

    if let Some(entry) = current_entry.take() {
        entries.push(entry);
    }
    eligible_link(legacy.as_deref(), &entries)
}

fn apply_entry_key(key: &str, value: &str, entry: &mut Option<(Option<String>, bool)>) {
    let Some((url, enabled)) = entry.as_mut() else {
        return;
    };
    match key {
        "url" if url.is_none() => *url = Some(unquote(value).to_owned()),
        "enabled" => *enabled = parse_bool(unquote(value)).unwrap_or(true),
        _ => {}
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("yes")
        || value.eq_ignore_ascii_case("on")
    {
        Some(true)
    } else if value.eq_ignore_ascii_case("false")
        || value.eq_ignore_ascii_case("no")
        || value.eq_ignore_ascii_case("off")
    {
        Some(false)
    } else {
        None
    }
}

fn eligible_link(legacy: Option<&str>, entries: &[(Option<String>, bool)]) -> Option<String> {
    let mut links: Vec<String> = Vec::new();
    for (url, enabled) in entries {
        if !*enabled {
            continue;
        }
        let Some(url) = url.as_deref() else {
            continue;
        };
        let Some(identity) = parse_link(url) else {
            continue;
        };
        if !links.contains(&identity.link) {
            links.push(identity.link);
        }
    }
    if links.len() == 1 {
        return links.pop();
    }
    // A subscription list, even an all-disabled one, supersedes the legacy
    // single-URL field in VPNRouter. Never guess between several enabled links.
    if !entries.is_empty() {
        return None;
    }
    legacy.and_then(|url| parse_link(url).map(|identity| identity.link))
}

fn key_value(text: &str) -> Option<(&str, &str)> {
    let (key, rest) = text.split_once(':')?;
    let key = key.trim();
    let separated = rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t');
    (!key.is_empty() && separated).then_some((key, rest.trim()))
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes.first().copied();
        let last = bytes.last().copied();
        if (first == Some(b'"') && last == Some(b'"'))
            || (first == Some(b'\'') && last == Some(b'\''))
        {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut previous_space = true;
    for (index, ch) in line.char_indices() {
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch == '#' && previous_space {
                    return line[..index].trim_end();
                }
            }
        }
        previous_space = ch.is_whitespace();
    }
    line.trim_end()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use serde_json::json;
    use std::io::Cursor;
    use std::sync::mpsc::Receiver;
    use std::sync::Mutex;

    const TOKEN: &str = "synthetic_subscription_token";
    const LINK: &str = "https://ninitux.com/api/v1/sub/synthetic_subscription_token";
    const LINK_WITH_QUERY: &str =
        "https://ninitux.com/api/v1/sub/synthetic_subscription_token?format=mihomo";
    const DEVICE: &str = "0123456789abcdef0123456789abcdef";
    const DEVICE_LINK: &str =
        "https://ninitux.com/api/v1/app/config/0123456789abcdef0123456789abcdef";

    struct TestStore {
        saved: Option<String>,
        discovered: Option<String>,
        writes: Mutex<Vec<String>>,
    }

    impl TestStore {
        fn new(saved: Option<&str>, discovered: Option<&str>) -> Self {
            Self {
                saved: saved.map(str::to_owned),
                discovered: discovered.map(str::to_owned),
                writes: Mutex::new(Vec::new()),
            }
        }

        fn written(&self) -> Vec<String> {
            self.writes.lock().unwrap().clone()
        }
    }

    impl LinkStore for TestStore {
        fn saved(&self) -> Option<String> {
            self.saved.clone()
        }

        fn discovered(&self) -> Option<String> {
            self.discovered.clone()
        }

        fn save(&self, link: &str) {
            self.writes.lock().unwrap().push(link.to_owned());
        }
    }

    struct Captured {
        headers: Vec<(String, String)>,
        body: String,
    }

    fn serve_once(
        status: u16,
        body: String,
        location: Option<String>,
    ) -> (String, Receiver<Captured>) {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("start test server");
        let endpoint = format!("http://{}", server.server_addr());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok(mut request) = server.recv() {
                let headers = request
                    .headers()
                    .iter()
                    .map(|header| (header.field.to_string(), header.value.as_str().to_owned()))
                    .collect();
                let mut request_body = String::new();
                let _ = std::io::Read::read_to_string(request.as_reader(), &mut request_body);
                let _ = sender.send(Captured {
                    headers,
                    body: request_body,
                });
                let mut response = tiny_http::Response::from_string(body)
                    .with_status_code(tiny_http::StatusCode(status));
                if let Some(location) = location {
                    if let Ok(header) =
                        tiny_http::Header::from_bytes(&b"Location"[..], location.as_bytes())
                    {
                        response = response.with_header(header);
                    }
                }
                let _ = request.respond(response);
            }
        });
        (endpoint, receiver)
    }

    fn captured_header<'a>(captured: &'a Captured, name: &str) -> Option<&'a str> {
        captured
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn test_identity(link: &str) -> Identity {
        parse_link(link).expect("valid test link")
    }

    fn captured_request(receiver: Receiver<Captured>) -> Captured {
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("request was sent")
    }

    #[test]
    fn parses_subscription_and_device_links() {
        let subscription = test_identity(LINK_WITH_QUERY);
        assert_eq!(subscription.kind.header(), "subscription");
        assert_eq!(subscription.token, TOKEN);
        assert_eq!(subscription.link, LINK);

        let short = test_identity("https://ninitux.com/sub/synthetic_token");
        assert_eq!(short.kind.header(), "subscription");
        assert_eq!(short.token, "synthetic_token");
        assert_eq!(short.link, "https://ninitux.com/sub/synthetic_token");

        let device = test_identity(DEVICE_LINK);
        assert_eq!(device.kind.header(), "device");
        assert_eq!(device.token, DEVICE);
        assert_eq!(device.link, DEVICE_LINK);
    }

    #[test]
    fn rejects_links_outside_the_vpnctl_shapes() {
        for link in [
            "https://example.com/sub/synthetic_token",
            "http://ninitux.com/sub/synthetic_token",
            "https://ninitux.com:8443/sub/synthetic_token",
            "https://ninitux.com/sub/synthetic_token#unexpected",
            "https://ninitux.com/sub//synthetic_token",
            "synthetic_subscription_token",
            "ftp://ninitux.com/api/v1/sub/synthetic_subscription_token",
            "https://ninitux.com/api/v1/sub/",
            "https://ninitux.com/api/v1/sub/synthetic_subscription_token/extra",
            "https://ninitux.com/api/v1/app/config/0123456789ABCDEF0123456789ABCDEF",
            "https://ninitux.com/api/v1/app/config/short",
            "https://user:pass@ninitux.com/api/v1/sub/synthetic_subscription_token",
            "https://ninitux.com/api/v1/sub/token with space",
            "https://ninitux.com/api/v1/sub/token%2Fextra",
        ] {
            assert!(parse_link(link).is_none(), "must reject {link}");
        }
    }

    #[test]
    fn chooses_saved_or_discovered_identity() {
        let store = TestStore::new(Some(LINK), None);
        let (identity, provided) = resolve_link(&store, "").expect("saved link");
        assert_eq!(identity.token, TOKEN);
        assert!(!provided);

        let store = TestStore::new(None, Some(DEVICE_LINK));
        let (identity, provided) = resolve_link(&store, "").expect("discovered link");
        assert_eq!(identity.kind.header(), "device");
        assert!(!provided);

        let store = TestStore::new(Some("not a link"), Some(DEVICE_LINK));
        let (identity, provided) = resolve_link(&store, "").expect("discovered fallback");
        assert_eq!(identity.kind.header(), "device");
        assert!(!provided);

        let store = TestStore::new(Some("not a link"), None);
        assert!(matches!(resolve_link(&store, ""), Err(Error::MissingLink)));
    }

    #[test]
    fn an_explicit_link_wins_and_is_marked_for_saving() {
        let store = TestStore::new(Some(DEVICE_LINK), Some(DEVICE_LINK));
        let (identity, provided) = resolve_link(&store, LINK_WITH_QUERY).expect("explicit link");
        assert_eq!(identity.link, LINK);
        assert!(provided);

        assert!(matches!(
            resolve_link(&store, "not a link"),
            Err(Error::InvalidLink)
        ));
    }

    #[test]
    fn has_identity_accepts_saved_or_discovered_links() {
        assert!(has_identity_in(&TestStore::new(Some(LINK), None)));
        assert!(has_identity_in(&TestStore::new(None, Some(DEVICE_LINK))));
        assert!(has_identity_in(&TestStore::new(
            Some("broken"),
            Some(DEVICE_LINK)
        )));
        assert!(!has_identity_in(&TestStore::new(Some("broken"), None)));
        assert!(!has_identity_in(&TestStore::new(None, None)));
    }

    #[test]
    fn text_rules_match_the_gateway_contract() {
        assert!(valid_text("ok", MAX_NAME_BYTES, false));
        assert!(!valid_text("   ", MAX_NAME_BYTES, false));
        assert!(!valid_text("a\nb", MAX_NAME_BYTES, false));
        assert!(valid_text("a\nb", MAX_CONTEXT_BYTES, true));
        assert!(!valid_text("a\rb", MAX_CONTEXT_BYTES, true));
        assert!(!valid_text("\u{202e}abc", MAX_NAME_BYTES, false));
        assert!(!valid_text(&"я".repeat(49), MAX_NAME_BYTES, false));
        assert!(valid_text(&"я".repeat(48), MAX_NAME_BYTES, false));
        assert!(valid_text(
            &"я".repeat(MAX_DESCRIPTION_BYTES / 2),
            MAX_DESCRIPTION_BYTES,
            true
        ));
        assert!(!valid_text(
            &"я".repeat(MAX_DESCRIPTION_BYTES / 2 + 1),
            MAX_DESCRIPTION_BYTES,
            true
        ));
    }

    #[test]
    fn setup_inputs_are_bounded_and_distinct() {
        assert!(validate_setup(0, 0, &[Choice::UseInstalled]).is_ok());
        assert!(validate_setup(
            MAX_GIB,
            MAX_GIB,
            &[
                Choice::UseInstalled,
                Choice::StrataSq10,
                Choice::StrataSq15,
                Choice::ConnectServer,
            ]
        )
        .is_ok());
        assert!(matches!(
            validate_setup(MAX_GIB + 1, 0, &[Choice::UseInstalled]),
            Err(Error::InvalidInput)
        ));
        assert!(matches!(
            validate_setup(0, 0, &[]),
            Err(Error::InvalidInput)
        ));
        assert!(matches!(
            validate_setup(0, 0, &[Choice::UseInstalled, Choice::UseInstalled]),
            Err(Error::InvalidInput)
        ));
        assert!(matches!(
            validate_setup(
                0,
                0,
                &[
                    Choice::UseInstalled,
                    Choice::StrataSq10,
                    Choice::StrataSq15,
                    Choice::ConnectServer,
                    Choice::UseInstalled,
                ]
            ),
            Err(Error::InvalidInput)
        ));
    }

    #[test]
    fn choice_wire_ids_are_stable() {
        assert_eq!(
            serde_json::to_string(&Choice::UseInstalled).unwrap(),
            "\"use_installed\""
        );
        assert_eq!(
            serde_json::to_string(&Choice::StrataSq10).unwrap(),
            "\"strata_sq10\""
        );
        assert_eq!(
            serde_json::to_string(&Choice::StrataSq15).unwrap(),
            "\"strata_sq15\""
        );
        assert_eq!(
            serde_json::to_string(&Choice::ConnectServer).unwrap(),
            "\"connect_server\""
        );
    }

    #[test]
    fn endpoint_is_fixed() {
        assert_eq!(ENDPOINT, "https://ninitux.com/api/v1/assistant/suflyor");
    }

    #[test]
    fn labels_are_localized() {
        assert!(Error::RetryAfter(16_542).message(true).contains("276 мин"));
        assert_eq!(
            Error::MissingLink.label(false),
            "Add your VPNRouter subscription link to continue."
        );
        assert_ne!(
            Error::MissingLink.label(true),
            Error::MissingLink.label(false)
        );
        assert!(Error::MissingLink.label(true).contains("VPNRouter"));
        assert_eq!(
            Error::AccessExpired.label(false),
            "This subscription is no longer active. Add a current VPNRouter link."
        );
    }

    #[tokio::test]
    async fn plan_checks_indexes_against_the_actual_bounded_payload() {
        let store = TestStore::new(None, None);
        let candidates = vec![
            SetupCandidate {
                source: SetupSource::Installed,
                label: "A".repeat(112),
                download_mib: 0
            };
            32
        ];
        for (index, valid) in [(0, true), (31, false)] {
            let (endpoint,receiver)=serve_once(200,json!({"schema":2,"result":{"order":[index],"disable_screenshots":true,"answer_style":"short"}}).to_string(),None);
            let result = plan_in(
                &store,
                &endpoint,
                LINK,
                "Short answers, no screenshots",
                &candidates,
                true,
            )
            .await;
            assert_eq!(result.is_ok(), valid);
            let captured = captured_request(receiver);
            assert!(captured.body.len() <= 2048 && !captured.body.contains(TOKEN));
            let wire: serde_json::Value = serde_json::from_str(&captured.body).unwrap();
            assert_eq!(wire["schema"], 2);
            assert!(wire["candidates"].as_array().unwrap().len() < 32);
        }
        assert_eq!(store.written().len(), 1);
    }

    #[tokio::test]
    async fn setup_request_uses_vpnctl_headers_and_the_schema() {
        let (endpoint, receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"choice":"strata_sq10"}}).to_string(),
            None,
        );
        let identity = test_identity(LINK);
        let choice = request_choice(
            &endpoint,
            &identity,
            32,
            8,
            &[Choice::StrataSq10, Choice::ConnectServer],
            true,
        )
        .await
        .expect("setup answer");
        assert_eq!(choice, Choice::StrataSq10);

        let captured = captured_request(receiver);
        assert_eq!(
            captured_header(&captured, "x-vpnctl-identity"),
            Some("subscription")
        );
        let expected_authorization = format!("Bearer {TOKEN}");
        assert_eq!(
            captured_header(&captured, "authorization"),
            Some(expected_authorization.as_str())
        );
        let payload: serde_json::Value = serde_json::from_str(&captured.body).expect("JSON body");
        assert_eq!(payload["schema"], 1);
        assert_eq!(payload["locale"], "ru");
        assert_eq!(payload["task"], "setup");
        assert_eq!(payload["ram_gib"], 32);
        assert_eq!(payload["vram_gib"], 8);
        assert_eq!(payload["choices"], json!(["strata_sq10", "connect_server"]));
        assert!(!captured.body.contains(TOKEN));
    }

    #[tokio::test]
    async fn device_identity_uses_the_device_header() {
        let (endpoint, receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"choice":"use_installed"}}).to_string(),
            None,
        );
        let choice = request_choice(
            &endpoint,
            &test_identity(DEVICE_LINK),
            0,
            0,
            &[Choice::UseInstalled],
            false,
        )
        .await
        .expect("setup answer");
        assert_eq!(choice, Choice::UseInstalled);

        let captured = captured_request(receiver);
        assert_eq!(
            captured_header(&captured, "x-vpnctl-identity"),
            Some("device")
        );
        let expected_authorization = format!("Bearer {DEVICE}");
        assert_eq!(
            captured_header(&captured, "authorization"),
            Some(expected_authorization.as_str())
        );
    }

    #[tokio::test]
    async fn setup_accepts_only_an_offered_choice() {
        let (endpoint, _receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"choice":"connect_server"}}).to_string(),
            None,
        );
        let result = request_choice(
            &endpoint,
            &test_identity(LINK),
            0,
            0,
            &[Choice::StrataSq10],
            false,
        )
        .await;
        assert!(matches!(result, Err(Error::MalformedResponse)));
    }

    #[tokio::test]
    async fn setup_rejects_bad_schema_extra_fields_and_bad_json() {
        for body in [
            json!({"schema":2,"result":{"choice":"use_installed"}}).to_string(),
            json!({"schema":1,"result":{"choice":"use_installed","extra":true}}).to_string(),
            json!({"schema":1,"result":{"choice":"use_installed"},"extra":true}).to_string(),
            "not json".to_string(),
        ] {
            let (endpoint, _receiver) = serve_once(200, body, None);
            let result = request_choice(
                &endpoint,
                &test_identity(LINK),
                0,
                0,
                &[Choice::UseInstalled],
                false,
            )
            .await;
            assert!(matches!(result, Err(Error::MalformedResponse)));
        }
    }

    #[tokio::test]
    async fn profile_uses_the_trimmed_description_and_validates_the_draft() {
        let (endpoint, receiver) = serve_once(
            200,
            json!({
                "schema": 1,
                "result": {
                    "name": "Rust answers",
                    "context": "Answer briefly.\nUse facts."
                }
            })
            .to_string(),
            None,
        );
        let draft = request_profile(
            &endpoint,
            &test_identity(LINK),
            "  Explain Rust ownership.  ",
            false,
        )
        .await
        .expect("profile draft");
        assert_eq!(draft.name, "Rust answers");
        assert_eq!(draft.context, "Answer briefly.\nUse facts.");

        let captured = captured_request(receiver);
        let payload: serde_json::Value = serde_json::from_str(&captured.body).expect("JSON body");
        assert_eq!(payload["schema"], 1);
        assert_eq!(payload["locale"], "en");
        assert_eq!(payload["task"], "profile");
        assert_eq!(payload["description"], "Explain Rust ownership.");
        assert!(!captured.body.contains(TOKEN));
    }

    #[tokio::test]
    async fn profile_rejects_invalid_or_secret_echoing_output() {
        for body in [
            json!({"schema":1,"result":{"name":"a\nb","context":"ok"}}).to_string(),
            json!({"schema":1,"result":{"name":"\u{202e}abc","context":"ok"}}).to_string(),
            json!({"schema":2,"result":{"name":"ok","context":"ok"}}).to_string(),
            json!({"schema":1,"result":{"name":format!("x {TOKEN}"),"context":"ok"}}).to_string(),
            json!({"schema":1,"result":{"name":"ok","context":format!("use {TOKEN}")}}).to_string(),
        ] {
            let (endpoint, _receiver) = serve_once(200, body, None);
            let result =
                request_profile(&endpoint, &test_identity(LINK), "Describe the call.", false).await;
            assert!(matches!(result, Err(Error::MalformedResponse)));
        }
    }

    #[tokio::test]
    async fn profile_rejects_a_description_that_echoes_the_credential() {
        let description = format!("Use {TOKEN} in the prompt");
        let result = request_profile(
            "http://127.0.0.1:1/",
            &test_identity(LINK),
            &description,
            false,
        )
        .await;
        assert!(matches!(result, Err(Error::InvalidInput)));
    }

    #[tokio::test]
    async fn profile_rejects_empty_description() {
        let result =
            request_profile("http://127.0.0.1:1/", &test_identity(LINK), "   ", false).await;
        assert!(matches!(result, Err(Error::InvalidInput)));
    }

    #[tokio::test]
    async fn gateway_statuses_have_specific_errors() {
        for (status, expected) in [
            (400, Error::Rejected),
            (401, Error::AccessExpired),
            (403, Error::AccessDisabled),
            (413, Error::TooLarge),
            (429, Error::RateLimited),
            (502, Error::BadGateway),
            (503, Error::Unavailable),
        ] {
            let (endpoint, _receiver) = serve_once(status, "{}".to_string(), None);
            let result = request_choice(
                &endpoint,
                &test_identity(LINK),
                0,
                0,
                &[Choice::UseInstalled],
                false,
            )
            .await;
            assert!(
                matches!(result, Err(error) if error == expected),
                "status {status}"
            );
        }
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let (endpoint, _receiver) =
            serve_once(302, String::new(), Some("http://127.0.0.1:1/".to_string()));
        let result = request_choice(
            &endpoint,
            &test_identity(LINK),
            0,
            0,
            &[Choice::UseInstalled],
            false,
        )
        .await;
        assert!(matches!(result, Err(Error::BadGateway)));
    }

    #[tokio::test]
    async fn oversized_responses_are_rejected() {
        let (endpoint, _receiver) = serve_once(200, "x".repeat(MAX_RESPONSE_BYTES + 1), None);
        let result = request_choice(
            &endpoint,
            &test_identity(LINK),
            0,
            0,
            &[Choice::UseInstalled],
            false,
        )
        .await;
        assert!(matches!(result, Err(Error::MalformedResponse)));
    }

    #[tokio::test]
    async fn successful_request_saves_the_canonical_link() {
        let (endpoint, _receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"choice":"use_installed"}}).to_string(),
            None,
        );
        let store = TestStore::new(None, None);
        let choice = choose_in(
            &store,
            &endpoint,
            LINK_WITH_QUERY,
            8,
            32,
            &[Choice::UseInstalled],
            false,
        )
        .await
        .expect("setup choice");
        assert_eq!(choice, Choice::UseInstalled);
        assert_eq!(store.written(), vec![LINK.to_string()]);
    }

    #[tokio::test]
    async fn a_successful_new_link_replaces_the_saved_one() {
        let (endpoint, _receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"choice":"use_installed"}}).to_string(),
            None,
        );
        let store = TestStore::new(
            Some("https://ninitux.com/api/v1/sub/expired_saved_token"),
            None,
        );
        let choice = choose_in(
            &store,
            &endpoint,
            LINK_WITH_QUERY,
            0,
            0,
            &[Choice::UseInstalled],
            false,
        )
        .await
        .expect("setup choice");
        assert_eq!(choice, Choice::UseInstalled);
        assert_eq!(store.written(), vec![LINK.to_string()]);
    }

    #[tokio::test]
    async fn failed_request_does_not_save_the_link() {
        let (endpoint, _receiver) = serve_once(401, "{}".to_string(), None);
        let store = TestStore::new(None, None);
        let result = choose_in(
            &store,
            &endpoint,
            LINK,
            0,
            0,
            &[Choice::UseInstalled],
            false,
        )
        .await;
        assert!(matches!(result, Err(Error::AccessExpired)));
        assert!(store.written().is_empty());
    }

    #[tokio::test]
    async fn saved_identity_is_reused_without_rewriting_it() {
        let (endpoint, _receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"choice":"strata_sq15"}}).to_string(),
            None,
        );
        let store = TestStore::new(Some(LINK), None);
        let choice = choose_in(&store, &endpoint, "", 64, 16, &[Choice::StrataSq15], false)
            .await
            .expect("setup choice");
        assert_eq!(choice, Choice::StrataSq15);
        assert!(store.written().is_empty());
    }

    #[tokio::test]
    async fn successful_profile_saves_the_canonical_link() {
        let (endpoint, _receiver) = serve_once(
            200,
            json!({"schema":1,"result":{"name":"Call notes","context":"Answer briefly."}})
                .to_string(),
            None,
        );
        let store = TestStore::new(None, None);
        let draft = draft_profile_in(
            &store,
            &endpoint,
            LINK_WITH_QUERY,
            "A short customer call.",
            false,
        )
        .await
        .expect("profile draft");
        assert_eq!(draft.name, "Call notes");
        assert_eq!(store.written(), vec![LINK.to_string()]);
    }

    #[test]
    fn discovers_a_legacy_subscription_url() {
        let config =
            format!("app:\r\n  log_level: info\r\n  subscription_url: \"{LINK}\" # saved link\r\n");
        assert_eq!(
            discover_from_reader(Cursor::new(config)),
            Some(LINK.to_string())
        );
    }

    #[test]
    fn discovers_the_sole_enabled_subscription_and_ignores_cached_servers() {
        let config = format!(
            "app:
  config_mode: generated
  subscriptions:
  - name: main
    url: {LINK}
    enabled: true
    servers:
    - name: node
      server: 192.0.2.1
      port: 443
  - name: backup
    url: https://ninitux.com/api/v1/sub/other_token
    enabled: false
"
        );
        assert_eq!(
            discover_from_reader(Cursor::new(config)),
            Some(LINK.to_string())
        );
    }

    #[test]
    fn discovery_rejects_ambiguity_and_disabled_entries() {
        let ambiguous = format!(
            "app:
  subscriptions:
  - url: {LINK}
  - url: https://ninitux.com/api/v1/sub/other_token
"
        );
        assert!(discover_from_reader(Cursor::new(ambiguous)).is_none());

        let disabled = format!(
            "app:
  subscription_url: {LINK}
  subscriptions:
  - url: https://ninitux.com/api/v1/sub/other_token
    enabled: false
"
        );
        assert!(discover_from_reader(Cursor::new(disabled)).is_none());
    }

    #[test]
    fn discovery_ignores_other_url_bearing_sections() {
        let config = format!(
            "profile_sources:
- type: local
  url: https://example.com/profile.json
app:
  user_free_sources:
  - name: free
    url: https://example.com/free
  subscriptions:
  - name: main
    url: \"{LINK}\"
    enabled: true
"
        );
        assert_eq!(
            discover_from_reader(Cursor::new(config)),
            Some(LINK.to_string())
        );
    }

    #[test]
    fn discovery_deduplicates_the_same_link() {
        let config = format!(
            "app:
  subscriptions:
  - url: {LINK}
  - url: {LINK}
"
        );
        assert_eq!(
            discover_from_reader(Cursor::new(config)),
            Some(LINK.to_string())
        );
    }

    #[test]
    fn discovery_stops_at_the_end_of_the_app_block() {
        let config = format!(
            "app:
  subscription_url: {LINK}
other:
  url: https://example.com/api/v1/sub/wrong
"
        );
        assert_eq!(
            discover_from_reader(Cursor::new(config)),
            Some(LINK.to_string())
        );
    }

    #[test]
    fn discovery_ignores_an_invalid_subscription_url() {
        let config = "app:\n  subscription_url: https://example.com/not-a-vpnctl-link\n";
        assert!(discover_from_reader(Cursor::new(config)).is_none());
    }
}
