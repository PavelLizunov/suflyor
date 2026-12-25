//! Blocking client for the fixed P100 capacity gateway. Call from a regular
//! worker thread. The VPNRouter identity authenticates the three control
//! requests, and the separate stable P100 token authenticates model requests.

use std::sync::{OnceLock, RwLock};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::Identity;

pub use super::valid_link;

/// Localized failure without credential, URL or path material.
pub type SetupError = super::Error;

/// OpenAI-compatible base for the production P100 gateway.
pub const BASE_URL: &str = "https://ninitux.com/api/v1/suflyor/p100/v1";

pub fn remembered_or_installed_link() -> Option<String> {
    remembered_or_installed_in(&super::AppStore)
}

pub fn matches_current_identity(link: &str) -> bool {
    super::parse_supplied_link(link).is_some_and(|identity| {
        remembered_or_installed_link().as_deref() == Some(identity.link.as_str())
    })
}

fn remembered_or_installed_in(store: &dyn super::LinkStore) -> Option<String> {
    store
        .saved()
        .and_then(|link| super::parse_supplied_link(&link))
        .or_else(|| {
            store
                .discovered()
                .and_then(|link| super::parse_link(&link))
                .filter(|identity| !identity.is_loopback_fixture())
        })
        .map(|identity| identity.link)
}

/// Save the canonical identity after the gateway accepts it. A debug fixture
/// can restore from this slot when the wizard passes its link explicitly.
pub fn remember(link: &str) -> Result<(), SetupError> {
    remember_in(link, |canonical| {
        super::credentials::write(super::SecretSlot::Subscription, canonical)
            .map_err(|_| SetupError::Unavailable)
    })
}

fn remember_in(
    link: &str,
    save: impl FnOnce(&str) -> Result<(), SetupError>,
) -> Result<(), SetupError> {
    let identity = super::parse_supplied_link(link).ok_or(SetupError::InvalidLink)?;
    save(&identity.link)
}

/// Live runtime availability of the Ninitux AI (P100) endpoint observed in this
/// process. Never persisted: keeps UI readouts honest when the server swaps or
/// removes models instead of echoing a stale `config.json` filename.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LiveState {
    /// Not probed yet in this session.
    #[default]
    Unchecked,
    /// Server confirmed an active model (`state == available`).
    Available { model: String },
    /// Server is reachable but currently busy (`state == busy`).
    Busy { model: String },
    /// Server confirmed unavailable (`offline` / `unknown`) or unreachable.
    Unavailable,
}

static LIVE_STATE: OnceLock<RwLock<LiveState>> = OnceLock::new();

fn live_lock() -> &'static RwLock<LiveState> {
    LIVE_STATE.get_or_init(|| RwLock::new(LiveState::Unchecked))
}

/// Pure conversion from a validated gateway [`Status`] to [`LiveState`].
#[must_use]
pub fn live_state_from_status(status: &Status) -> LiveState {
    let model = status.model.trim().to_string();
    match status.state {
        Capacity::Available if !model.is_empty() => LiveState::Available { model },
        Capacity::Busy => LiveState::Busy { model },
        Capacity::Available | Capacity::Offline | Capacity::Unknown => LiveState::Unavailable,
    }
}

/// Snapshot of the last live P100 state observed in this session.
#[must_use]
pub fn live_state() -> LiveState {
    live_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or(LiveState::Unchecked)
}

/// Record a validated gateway [`Status`] as the current session's live state.
pub fn record_status(status: &Status) -> LiveState {
    let next = live_state_from_status(status);
    if let Ok(mut guard) = live_lock().write() {
        *guard = next.clone();
    }
    next
}

/// Record a verified live model after connecting or receiving a successful reply.
pub fn record_connected(model: &str) {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(mut guard) = live_lock().write() {
        *guard = LiveState::Available {
            model: trimmed.to_string(),
        };
    }
}

/// Record that the Ninitux AI endpoint is currently unavailable or unreachable.
pub fn record_unavailable() {
    if let Ok(mut guard) = live_lock().write() {
        *guard = LiveState::Unavailable;
    }
}

/// Reset the in-memory live P100 state (used on route switch or tests).
pub fn reset_live_state() {
    if let Ok(mut guard) = live_lock().write() {
        *guard = LiveState::Unchecked;
    }
}

/// Pure display-model resolver: returns the confirmed live model when available,
/// `None` when the server is confirmed unavailable or busy without a model name
/// (never echoing a stale deleted filename from `config.json`), and falls back
/// to `saved` only while `Unchecked`.
#[must_use]
pub fn resolve_display_model(live: &LiveState, saved: &str) -> Option<String> {
    match live {
        LiveState::Available { model } | LiveState::Busy { model } => {
            let trimmed = model.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        LiveState::Unavailable => None,
        LiveState::Unchecked => {
            let trimmed = saved.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
    }
}

/// Pure request-model resolver: prefers the live server model when known,
/// falling back to `saved` when `Unchecked` or `Unavailable` (so a request can
/// still reach the gateway and trigger automatic model resync on recovery).
#[must_use]
pub fn resolve_request_model(live: &LiveState, saved: &str) -> String {
    match live {
        LiveState::Available { model } | LiveState::Busy { model } if !model.trim().is_empty() => {
            model.trim().to_string()
        }
        _ => saved.trim().to_string(),
    }
}

/// Display model for the Ninitux AI provider using the current session's live state.
#[must_use]
pub fn effective_display_model(saved: &str) -> Option<String> {
    resolve_display_model(&live_state(), saved)
}

/// Request model for the Ninitux AI provider using the current session's live state.
#[must_use]
pub fn live_model_or(saved: &str) -> String {
    resolve_request_model(&live_state(), saved)
}

/// Record `status` into [`LiveState`] and, if the server advertises a different
/// live model for an active `p100` route, update `cfg.ai_p100_model` and persist
/// best-effort. Returns `true` when `cfg.ai_p100_model` changed.
pub fn sync_config_from_status(cfg: &crate::config::SharedConfig, status: &Status) -> bool {
    let live = record_status(status);
    let new_model = match &live {
        LiveState::Available { model } | LiveState::Busy { model } if !model.is_empty() => {
            model.as_str()
        }
        _ => return false,
    };
    let mut guard = cfg.write();
    if guard.ai_provider != crate::config::P100_PROVIDER || guard.ai_p100_model == new_model {
        return false;
    }
    let mut next = guard.clone();
    next.ai_p100_model = new_model.to_string();
    *guard = next.clone();
    drop(guard);
    if let Err(err) = crate::config::save(&next) {
        log::warn!("p100 live model config sync save failed: {err:#}");
    }
    true
}

/// Current P100 capacity for the supplied identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capacity {
    Available,
    Busy,
    Offline,
    Unknown,
}

/// State of the latest capacity request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    None,
    Pending,
    Approved,
    Denied,
}

/// The current capacity and model. The model can be empty when unavailable.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub state: Capacity,
    pub model: String,
    pub request_state: RequestState,
}

pub fn subscriber_catalogue(
    link: &str,
) -> Result<Option<super::subscription::Capabilities>, SetupError> {
    let identity = super::resolve_answer_identity(&super::AppStore, link)?;
    if identity.is_loopback_fixture() && !identity.is_bundle_fixture() {
        return Ok(None);
    }
    compatible_catalogue_for(&identity, super::subscription::capabilities(&identity.link))
}

fn compatible_catalogue_for(
    identity: &Identity,
    catalogue: Result<super::subscription::Capabilities, super::subscription::SetupError>,
) -> Result<Option<super::subscription::Capabilities>, SetupError> {
    if identity.is_bundle_fixture()
        && matches!(catalogue, Err(super::subscription::SetupError::Unsupported))
    {
        return Err(SetupError::Unavailable);
    }
    compatible_catalogue(catalogue)
}

fn compatible_catalogue(
    catalogue: Result<super::subscription::Capabilities, super::subscription::SetupError>,
) -> Result<Option<super::subscription::Capabilities>, SetupError> {
    use super::subscription::SetupError as CatalogueError;
    match catalogue {
        Ok(grants) => Ok(Some(grants)),
        Err(CatalogueError::Unsupported) => Ok(None),
        Err(CatalogueError::NotAllowed) => Err(SetupError::NotGranted),
        Err(CatalogueError::Unauthorized) => Err(SetupError::AuthenticationFailed),
        Err(CatalogueError::Gateway(error)) => Err(error),
    }
}

pub fn catalogue_allows_p100(catalogue: Option<&super::subscription::Capabilities>) -> bool {
    catalogue.is_none_or(|grants| grants.answers.iter().any(|item| item.id == "p100"))
}

/// A verified P100 endpoint and its model bearer. The bearer stays out of
/// debug output.
#[derive(Clone)]
pub struct Connection {
    pub base_url: String,
    pub model: String,
    pub access_token: String,
}

/// Capacity request state and an optional validated Telegram enrollment link.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapacityRequest {
    pub request_state: RequestState,
    pub telegram_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireConnect {
    model: String,
    access_token: String,
}

/// Check P100 capacity. An empty link reuses a saved or discoverable identity.
pub fn status(link: &str) -> Result<Status, SetupError> {
    let (reply, identity, _) = call(link, Route::Status)?;
    validate_status(reply, &identity)
}

fn validate_status(reply: Status, identity: &Identity) -> Result<Status, SetupError> {
    let empty_unavailable =
        reply.model.is_empty() && matches!(reply.state, Capacity::Offline | Capacity::Unknown);
    if empty_unavailable || valid_model(&reply.model, identity) {
        Ok(reply)
    } else {
        Err(SetupError::MalformedResponse)
    }
}

/// Obtain the stable model bearer when a slot is available.
pub fn connect(link: &str) -> Result<Connection, SetupError> {
    let (reply, identity, base_url) = call(link, Route::Connect)?;
    validate_connection(reply, &identity, base_url)
}

fn validate_connection(
    reply: WireConnect,
    identity: &Identity,
    base_url: &str,
) -> Result<Connection, SetupError> {
    if !valid_model(&reply.model, identity)
        || !valid_token(&reply.access_token)
        || echoes_identity(&reply.access_token, identity)
        || reply.model.contains(reply.access_token.as_str())
    {
        return Err(SetupError::MalformedResponse);
    }
    Ok(Connection {
        base_url: base_url.to_owned(),
        model: reply.model,
        access_token: reply.access_token,
    })
}

/// Ask the gateway to start or retrieve a pending capacity request.
pub fn request(link: &str) -> Result<CapacityRequest, SetupError> {
    let (reply, identity, _) = call(link, Route::Request)?;
    validate_request(reply, &identity)
}

fn validate_request(
    reply: CapacityRequest,
    identity: &Identity,
) -> Result<CapacityRequest, SetupError> {
    if reply
        .telegram_url
        .as_deref()
        .is_some_and(|url| !valid_telegram_url(url, identity))
    {
        return Err(SetupError::MalformedResponse);
    }
    Ok(reply)
}

#[derive(Clone, Copy)]
enum Route {
    Status,
    Connect,
    Request,
}

impl Route {
    const fn path(self) -> &'static str {
        match self {
            Self::Status => "/status",
            Self::Connect => "/connect",
            Self::Request => "/request",
        }
    }

    fn endpoint(self, base_url: &str) -> Result<String, SetupError> {
        let prefix = base_url
            .strip_suffix("/v1")
            .ok_or(SetupError::Unavailable)?;
        Ok(format!("{prefix}{}", self.path()))
    }
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
pub(super) fn is_loopback_endpoint(endpoint: &str) -> bool {
    crate::config::P100_LOOPBACK_BASE_URL
        .strip_suffix("/v1")
        .and_then(|prefix| endpoint.strip_prefix(prefix))
        .is_some_and(|path| {
            [Route::Status, Route::Connect, Route::Request]
                .iter()
                .any(|route| route.path() == path)
        })
}

fn model_base(identity: &Identity) -> Result<&'static str, SetupError> {
    if identity.is_loopback_fixture() {
        #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
        return Ok(crate::config::P100_LOOPBACK_BASE_URL);
        #[cfg(not(all(debug_assertions, feature = "setup-ui-test")))]
        return Err(SetupError::InvalidLink);
    }
    Ok(crate::config::P100_RELEASE_BASE_URL)
}

fn call<T: DeserializeOwned>(
    link: &str,
    route: Route,
) -> Result<(T, Identity, &'static str), SetupError> {
    let identity = super::resolve_answer_identity(&super::AppStore, link)?;
    let base_url = model_base(&identity)?;
    let endpoint = route.endpoint(base_url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| SetupError::Offline)?;
    let reply = runtime.block_on(exchange(&endpoint, &identity))?;
    Ok((reply, identity, base_url))
}

async fn exchange<T: DeserializeOwned>(
    endpoint: &str,
    identity: &Identity,
) -> Result<T, SetupError> {
    let body = super::post(endpoint, identity, "{}").await?;
    serde_json::from_slice(&body).map_err(|_| SetupError::MalformedResponse)
}

fn echoes_identity(value: &str, identity: &Identity) -> bool {
    value.contains(identity.token.as_str()) || value.contains(identity.link.as_str())
}

fn valid_model(value: &str, identity: &Identity) -> bool {
    super::valid_text(value, super::MAX_NAME_BYTES, false)
        && !echoes_identity(value, identity)
        && !valid_token(value)
}

fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_token(value: &str) -> bool {
    value
        .strip_prefix("p100_v1_")
        .is_some_and(|suffix| suffix.len() == 43 && is_base64url(suffix))
}

fn valid_telegram_url(value: &str, identity: &Identity) -> bool {
    let Some((bot, start)) = value
        .strip_prefix("https://t.me/")
        .and_then(|path| path.split_once("?start="))
    else {
        return false;
    };
    // Match the daemon's bot username and /start payload rules. The ASCII
    // allowlists also exclude URL escapes, other query pairs and fragments.
    (5..=32).contains(&bot.len())
        && bot
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && bot[bot.len() - 3..].eq_ignore_ascii_case("bot")
        && (16..=64).contains(&start.len())
        && is_base64url(start)
        && !echoes_identity(bot, identity)
        && !echoes_identity(start, identity)
        && !valid_token(start)
}

#[cfg(test)]
mod tests;
