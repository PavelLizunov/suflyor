//! Fixed-origin vpnctl subscription operations. Access tokens never enter configuration.
//!
//! All routes are POSTs under `/api/v1/suflyor/subscription`. The `connect` reply
//! echoes the request's `version`, `operation` and `id`, and adds `access_token`
//! (`suflyor_v1_` plus a base64url-alphabet suffix) and `expires_at` (Unix seconds).
//! The bearer alone identifies the model on the data routes. `answers` takes
//! versioned JSON with `prompt` and requests `thinking: "disabled"` for the
//! bundle's Flash aliases; `stt` takes raw `audio/wav`. Both return JSON
//! with `version` and `text`. `tts` takes versioned JSON with `text` and returns
//! raw `audio/wav` with a canonical RIFF PCM header.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Client, Request, Response};
use serde::{Deserialize, Serialize};

use super::super as setup;
use super::{
    catalogue_identity, exchange, valid_model_id, AppStore, Capabilities, Identity, SetupError,
};

const CONNECT: &str = "https://ninitux.com/api/v1/suflyor/subscription/connect";
const ANSWERS: &str = "https://ninitux.com/api/v1/suflyor/subscription/answers";
const STT: &str = "https://ninitux.com/api/v1/suflyor/subscription/stt";
const TTS: &str = "https://ninitux.com/api/v1/suflyor/subscription/tts";
const JSON: &str = "application/json";
const WAV: &str = "audio/wav";
const ACCESS_TAG: &str = "suflyor_v1_";
const MIN_SCOPE_TOKEN_BYTES: usize = 32;
const MAX_SCOPE_TOKEN_BYTES: usize = 128;
const MAX_ACCESS_LIFETIME: Duration = Duration::from_secs(120);
const MAX_CONNECT_REPLY_BYTES: usize = 1_024;
const MAX_ANSWER_PROMPT_BYTES: usize = 64 * 1_024;
const MAX_ANSWER_BYTES: usize = 24 * 1_024;
const MAX_TRANSCRIPT_BYTES: usize = 12 * 1_024;
const MAX_SYNTHESIS_TEXT_BYTES: usize = 4 * 1_024;
const PCM_RATE: u32 = 16_000;
const MAX_STT_SAMPLES: usize = PCM_RATE as usize * 60;
const MIN_TTS_RATE: u32 = 8_000;
const MAX_TTS_RATE: u32 = 48_000;
const MAX_TTS_SECONDS: u32 = 90;
const WAV_HEADER_BYTES: usize = 44;
const MAX_TTS_WAV_BYTES: usize = WAV_HEADER_BYTES + (MAX_TTS_RATE * MAX_TTS_SECONDS * 2) as usize;

/// The grant namespace and data-plane operation requested from vpnctl.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Answers,
    Stt,
    Tts,
}

impl Operation {
    const fn endpoint(self) -> &'static str {
        match self {
            Self::Answers => ANSWERS,
            Self::Stt => STT,
            Self::Tts => TTS,
        }
    }

    const fn media(self) -> (&'static str, &'static str) {
        match self {
            Self::Answers => (JSON, JSON),
            Self::Stt => (WAV, JSON),
            Self::Tts => (JSON, WAV),
        }
    }

    const fn max_response_bytes(self) -> usize {
        match self {
            Self::Answers => MAX_ANSWER_BYTES * 6 + 128,
            Self::Stt => MAX_TRANSCRIPT_BYTES * 6 + 128,
            Self::Tts => MAX_TTS_WAV_BYTES,
        }
    }
}

#[derive(Clone, Copy)]
enum ServiceRoute {
    Production,
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    BundleFixture,
}

impl ServiceRoute {
    fn for_identity(_identity: &Identity) -> Self {
        #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
        if _identity.is_bundle_fixture() {
            return Self::BundleFixture;
        }
        Self::Production
    }

    fn connect_endpoint(self) -> &'static str {
        match self {
            Self::Production => CONNECT,
            #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
            Self::BundleFixture => "http://127.0.0.1:19404/api/v1/suflyor/subscription/connect",
        }
    }

    fn data_endpoint(self, operation: Operation) -> Result<&'static str, ServiceError> {
        match self {
            Self::Production => Ok(operation.endpoint()),
            #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
            Self::BundleFixture => match operation {
                Operation::Answers => {
                    Ok("http://127.0.0.1:19404/api/v1/suflyor/subscription/answers")
                }
                Operation::Stt | Operation::Tts => Err(ServiceError::NotGranted),
            },
        }
    }
}

/// A failure containing no request data, authentication material, or upstream messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceError {
    InvalidInput,
    NotGranted,
    WrongOperation,
    Expired,
    Unsupported,
    Unauthorized,
    NotAllowed,
    Gateway(setup::Error),
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidInput => "Invalid subscription service input.",
            Self::NotGranted => {
                "The catalogue does not grant this model for the requested operation."
            }
            Self::WrongOperation => "This access is scoped to another subscription operation.",
            Self::Expired => "The subscription service access has expired.",
            Self::Unsupported => "The subscription service route is unavailable.",
            Self::Unauthorized => "The subscription service could not authenticate.",
            Self::NotAllowed => "The subscription does not allow this service operation.",
            Self::Gateway(_) => "The subscription service request failed.",
        })
    }
}

impl std::error::Error for ServiceError {}

impl From<setup::Error> for ServiceError {
    fn from(error: setup::Error) -> Self {
        Self::Gateway(error)
    }
}

/// Gateway-validated capabilities bound to the identity used to obtain them.
/// Keep only in memory; a change of VPNRouter link requires a new catalogue.
pub struct ServiceCatalogue {
    capabilities: Capabilities,
    identity: Identity,
    client: Client,
    route: ServiceRoute,
}

impl ServiceCatalogue {
    /// Fetch grants from the fixed catalogue route. An empty link may reuse the
    /// saved/discoverable VPNRouter identity. This never saves the link.
    pub async fn load(link: &str) -> Result<Self, SetupError> {
        let identity = catalogue_identity(&AppStore, link)?;
        let capabilities = exchange(&identity).await?;
        let route = ServiceRoute::for_identity(&identity);
        let client = client(route)?;
        Ok(Self {
            capabilities,
            identity,
            client,
            route,
        })
    }

    #[must_use]
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Exchange the identity for an opaque, short-lived operation-and-model grant.
    /// No traffic is sent for a malformed ID or an ID outside this operation's catalogue.
    pub async fn connect(
        &self,
        operation: Operation,
        id: &str,
    ) -> Result<ServiceAccess, ServiceError> {
        let (request, processor) = self.connect_request(operation, id)?;
        let body = send(&self.client, request, JSON, MAX_CONNECT_REPLY_BYTES).await?;
        let scope = parse_scope(
            &body,
            operation,
            id,
            processor,
            &self.identity,
            unix_now()?,
            Instant::now(),
        )?;
        Ok(ServiceAccess {
            client: self.client.clone(),
            scope,
            route: self.route,
        })
    }

    fn granted_processor(
        &self,
        operation: Operation,
        id: &str,
    ) -> Result<Option<&str>, ServiceError> {
        if !valid_model_id(id) {
            return Err(ServiceError::InvalidInput);
        }
        let entries = match operation {
            Operation::Answers => {
                return self
                    .capabilities
                    .answers
                    .iter()
                    .any(|entry| entry.id == id)
                    .then_some(None)
                    .ok_or(ServiceError::NotGranted)
            }
            Operation::Stt => &self.capabilities.stt,
            Operation::Tts => &self.capabilities.tts,
        };
        entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| Some(entry.processor.as_str()))
            .ok_or(ServiceError::NotGranted)
    }

    fn connect_request(
        &self,
        operation: Operation,
        id: &str,
    ) -> Result<(Request, Option<&str>), ServiceError> {
        self.route.data_endpoint(operation)?;
        let processor = self.granted_processor(operation, id)?;
        let body = encode_json(&ConnectRequest {
            version: super::VERSION,
            operation,
            id,
        })?;
        let request = self
            .client
            .post(self.route.connect_endpoint())
            .header(header::ACCEPT, JSON)
            .header(header::CONTENT_TYPE, JSON)
            .header(header::CACHE_CONTROL, "no-store")
            .header("x-vpnctl-identity", self.identity.kind.header())
            .bearer_auth(&self.identity.token)
            .body(body)
            .build()
            .map_err(|_| ServiceError::InvalidInput)?;
        Ok((request, processor))
    }
}

#[derive(Serialize)]
struct ConnectRequest<'a> {
    version: u8,
    operation: Operation,
    id: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectReply {
    version: u8,
    operation: Operation,
    id: String,
    processor: Option<String>,
    expires_at: u64,
    access_token: String,
}

struct Scope {
    operation: Operation,
    disable_thinking: bool,
    authorization: HeaderValue,
    expires_at: Duration,
    deadline: Instant,
}

impl Scope {
    fn check(
        &self,
        operation: Operation,
        now: Duration,
        instant: Instant,
    ) -> Result<(), ServiceError> {
        if operation != self.operation {
            return Err(ServiceError::WrongOperation);
        }
        if now >= self.expires_at || instant >= self.deadline {
            return Err(ServiceError::Expired);
        }
        Ok(())
    }
}

fn parse_scope(
    body: &[u8],
    operation: Operation,
    id: &str,
    processor: Option<&str>,
    identity: &Identity,
    now: Duration,
    instant: Instant,
) -> Result<Scope, ServiceError> {
    let invalid = setup::Error::MalformedResponse;
    if body.len() > MAX_CONNECT_REPLY_BYTES {
        return Err(invalid.into());
    }
    let reply: ConnectReply = serde_json::from_slice(body).map_err(|_| invalid)?;
    let expires_at = Duration::from_secs(reply.expires_at);
    let lifetime = expires_at.checked_sub(now).ok_or(invalid)?;
    if reply.version != super::VERSION
        || reply.operation != operation
        || reply.id != id
        || (operation != Operation::Answers) != processor.is_some()
        || reply.processor.as_deref() != processor
        || lifetime.is_zero()
        || lifetime > MAX_ACCESS_LIFETIME
    {
        return Err(invalid.into());
    }
    let token = reply.access_token;
    let secret = token.strip_prefix(ACCESS_TAG).ok_or(invalid)?;
    if !(MIN_SCOPE_TOKEN_BYTES..=MAX_SCOPE_TOKEN_BYTES).contains(&secret.len())
        || !secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || token == identity.token
        || secret == identity.token
        || setup::echoes_secret(&token, &identity.token)
    {
        return Err(invalid.into());
    }
    let mut authorization =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| invalid)?;
    authorization.set_sensitive(true);
    let deadline = instant.checked_add(lifetime).ok_or(invalid)?;
    Ok(Scope {
        operation,
        disable_thinking: operation == Operation::Answers && matches!(id, "deepseek" | "hy"),
        authorization,
        expires_at,
        deadline,
    })
}

fn unix_now() -> Result<Duration, ServiceError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ServiceError::Expired)
}

/// Private bearer and expiry for a single catalogue operation and model.
/// There is no accessor, serialization or `Debug` implementation for the bearer.
pub struct ServiceAccess {
    client: Client,
    scope: Scope,
    route: ServiceRoute,
}

impl ServiceAccess {
    /// Request a non-streaming answer to the supplied text, with no implicit context (64 KiB max).
    pub async fn answer(&self, prompt: &str) -> Result<String, ServiceError> {
        let request = self.answer_request(prompt)?;
        let body = self.send_data(Operation::Answers, request).await?;
        read_answer(&body, MAX_ANSWER_BYTES, &self.scope.authorization).map(|(text, _)| text)
    }

    /// Request a non-streaming answer with an explicit token budget (1..=4096)
    /// and optional upstream `finish_reason` (e.g. `"length"` or `"stop"`).
    pub async fn answer_with_limit(
        &self,
        prompt: &str,
        max_tokens: u32,
    ) -> Result<(String, Option<String>), ServiceError> {
        let clamped = max_tokens.clamp(1, MAX_ANSWER_TOKENS);
        let request = self.answer_request_with_limit(prompt, Some(clamped))?;
        let body = self.send_data(Operation::Answers, request).await?;
        read_answer(&body, MAX_ANSWER_BYTES, &self.scope.authorization)
    }

    /// Transcribe exactly the supplied mono 16 kHz signed PCM samples (up to 60 seconds).
    pub async fn transcribe(&self, pcm: &[i16]) -> Result<String, ServiceError> {
        let request = self.stt_request(pcm)?;
        let body = self.send_data(Operation::Stt, request).await?;
        read_text(&body, MAX_TRANSCRIPT_BYTES, &self.scope.authorization)
    }

    /// Synthesize the supplied text (4 KiB max) to a nonempty PCM16 mono WAV
    /// (8–48 kHz, up to 90 seconds), without playback or persistence.
    pub async fn synthesize(&self, text: &str) -> Result<Vec<u8>, ServiceError> {
        let request = self.tts_request(text)?;
        let body = self.send_data(Operation::Tts, request).await?;
        validate_wav(&body)?;
        Ok(body)
    }

    fn answer_request(&self, prompt: &str) -> Result<Request, ServiceError> {
        self.answer_request_with_limit(prompt, None)
    }

    fn answer_request_with_limit(
        &self,
        prompt: &str,
        max_tokens: Option<u32>,
    ) -> Result<Request, ServiceError> {
        self.data_request(Operation::Answers, || {
            if !valid_text(prompt, MAX_ANSWER_PROMPT_BYTES) {
                return Err(ServiceError::InvalidInput);
            }
            encode_json(&AnswerRequest {
                version: super::VERSION,
                prompt,
                thinking: self.scope.disable_thinking.then_some("disabled"),
                max_tokens,
            })
        })
    }

    fn stt_request(&self, pcm: &[i16]) -> Result<Request, ServiceError> {
        self.data_request(Operation::Stt, || encode_pcm(pcm))
    }

    fn tts_request(&self, text: &str) -> Result<Request, ServiceError> {
        self.data_request(Operation::Tts, || {
            if !valid_text(text, MAX_SYNTHESIS_TEXT_BYTES) {
                return Err(ServiceError::InvalidInput);
            }
            encode_json(&SynthesisRequest {
                version: super::VERSION,
                text,
            })
        })
    }

    fn data_request(
        &self,
        operation: Operation,
        body: impl FnOnce() -> Result<Vec<u8>, ServiceError>,
    ) -> Result<Request, ServiceError> {
        self.scope.check(operation, unix_now()?, Instant::now())?;
        let (input, output) = operation.media();
        self.client
            .post(self.route.data_endpoint(operation)?)
            .header(header::ACCEPT, output)
            .header(header::CONTENT_TYPE, input)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::AUTHORIZATION, self.scope.authorization.clone())
            .body(body()?)
            .build()
            .map_err(|_| ServiceError::InvalidInput)
    }

    async fn send_data(
        &self,
        operation: Operation,
        request: Request,
    ) -> Result<Vec<u8>, ServiceError> {
        self.scope.check(operation, unix_now()?, Instant::now())?;
        send(
            &self.client,
            request,
            operation.media().1,
            operation.max_response_bytes(),
        )
        .await
    }
}

const MAX_ANSWER_TOKENS: u32 = 4096;

#[derive(Serialize)]
struct AnswerRequest<'a> {
    version: u8,
    prompt: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
}

#[derive(Serialize)]
struct SynthesisRequest<'a> {
    version: u8,
    text: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextReply {
    version: u8,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerReply {
    version: u8,
    text: String,
    #[serde(default)]
    finish_reason: Option<String>,
}

fn encode_json(value: &impl Serialize) -> Result<Vec<u8>, ServiceError> {
    serde_json::to_vec(value).map_err(|_| ServiceError::InvalidInput)
}

fn valid_text(text: &str, limit: usize) -> bool {
    text.len() <= limit
        && !text.trim().is_empty()
        && !text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
}

fn read_text(
    body: &[u8],
    limit: usize,
    authorization: &HeaderValue,
) -> Result<String, ServiceError> {
    let invalid = setup::Error::MalformedResponse;
    let reply: TextReply = serde_json::from_slice(body).map_err(|_| invalid)?;
    validate_reply_text(reply.version, reply.text, limit, authorization)
}

fn read_answer(
    body: &[u8],
    limit: usize,
    authorization: &HeaderValue,
) -> Result<(String, Option<String>), ServiceError> {
    let invalid = setup::Error::MalformedResponse;
    let reply: AnswerReply = serde_json::from_slice(body).map_err(|_| invalid)?;
    let text = validate_reply_text(reply.version, reply.text, limit, authorization)?;
    let finish_reason = reply.finish_reason.and_then(|raw| {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 32
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            Some(trimmed.to_ascii_lowercase())
        } else {
            None
        }
    });
    Ok((text, finish_reason))
}

fn validate_reply_text(
    version: u8,
    text: String,
    limit: usize,
    authorization: &HeaderValue,
) -> Result<String, ServiceError> {
    let invalid = setup::Error::MalformedResponse;
    let token = authorization
        .to_str()
        .ok()
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(invalid)?;
    if version != super::VERSION || !valid_text(&text, limit) || text.contains(token) {
        return Err(invalid.into());
    }
    Ok(text)
}

fn encode_pcm(samples: &[i16]) -> Result<Vec<u8>, ServiceError> {
    if samples.is_empty() || samples.len() > MAX_STT_SAMPLES {
        return Err(ServiceError::InvalidInput);
    }
    let data_bytes = samples.len() * 2;
    let mut body = Vec::with_capacity(WAV_HEADER_BYTES + data_bytes);
    body.extend_from_slice(&wav_header(PCM_RATE, data_bytes as u32));
    for sample in samples {
        body.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(body)
}

fn validate_wav(body: &[u8]) -> Result<(), ServiceError> {
    let invalid = setup::Error::MalformedResponse;
    if body.len() <= WAV_HEADER_BYTES || body.len() > MAX_TTS_WAV_BYTES {
        return Err(invalid.into());
    }
    let data_bytes = (body.len() - WAV_HEADER_BYTES) as u32;
    let rate = u32::from_le_bytes(body[24..28].try_into().map_err(|_| invalid)?);
    if !(MIN_TTS_RATE..=MAX_TTS_RATE).contains(&rate)
        || !data_bytes.is_multiple_of(2)
        || data_bytes / 2 > rate * MAX_TTS_SECONDS
        || body[..WAV_HEADER_BYTES] != wav_header(rate, data_bytes)
    {
        return Err(invalid.into());
    }
    Ok(())
}

fn wav_header(rate: u32, data_bytes: u32) -> [u8; WAV_HEADER_BYTES] {
    let mut header = [0; WAV_HEADER_BYTES];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + data_bytes).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..24].copy_from_slice(&[1, 0, 1, 0]);
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    header[32..36].copy_from_slice(&[2, 0, 16, 0]);
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    header
}

fn client(route: ServiceRoute) -> Result<Client, setup::Error> {
    Client::builder()
        .https_only(matches!(route, ServiceRoute::Production))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(setup::CONNECT_TIMEOUT)
        .timeout(setup::REQUEST_TIMEOUT)
        .user_agent(concat!("Suflyor/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| setup::Error::Offline)
}

async fn send(
    client: &Client,
    request: Request,
    media: &str,
    limit: usize,
) -> Result<Vec<u8>, ServiceError> {
    let response = client
        .execute(request)
        .await
        .map_err(setup::request_error)?;
    response_status(response.status().as_u16(), response.headers())?;
    if !has_content_type(response.headers(), media) {
        return Err(setup::Error::MalformedResponse.into());
    }
    read_bounded(response, limit).await
}

fn response_status(status: u16, headers: &HeaderMap) -> Result<(), ServiceError> {
    match status {
        200 => Ok(()),
        401 => Err(ServiceError::Unauthorized),
        403 => Err(ServiceError::NotAllowed),
        404 => Err(ServiceError::Unsupported),
        429 => {
            let delay = headers
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|seconds| (1..=3_600).contains(seconds));
            Err(delay
                .map_or(setup::Error::RateLimited, setup::Error::RetryAfter)
                .into())
        }
        504 => Err(setup::Error::Timeout.into()),
        _ => Err(setup::status_error(status).into()),
    }
}

fn has_content_type(headers: &HeaderMap, expected: &str) -> bool {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let media = values.next().and_then(|value| value.to_str().ok());
    values.next().is_none()
        && media.is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|value| value.trim().eq_ignore_ascii_case(expected))
        })
}

async fn read_bounded(mut response: Response, limit: usize) -> Result<Vec<u8>, ServiceError> {
    if response
        .content_length()
        .is_some_and(|value| value > limit as u64)
    {
        return Err(setup::Error::MalformedResponse.into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(setup::request_error)? {
        if chunk.len() > limit - body.len() {
            return Err(setup::Error::MalformedResponse.into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests;
