//! Experimental ChatGPT-subscription sign-in through the official Codex
//! `app-server` stdio protocol.
//!
//! Suflyor never reads or writes Codex tokens. The official child process owns
//! the device-code flow and stores credentials in the platform keyring
//! (`cli_auth_credentials_store = "keyring"`) under an isolated `CODEX_HOME`.
//! Experimental live answers use only the official app-server protocol. Every
//! turn is ephemeral, model-pinned, environment-less, and confined to
//! Suflyor's empty workspace under an app-owned permission profile that denies
//! all model-command filesystem and network access. Unexpected tool activity
//! is interrupted and any protocol drift or added capability fails closed.

use crate::ai::{ChatMessage, ContentPart, MessageContent, TokenUsage};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const TURN_TIMEOUT: Duration = Duration::from_secs(3 * 60);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SECURE_PROFILE: &str = "suflyor-text-only";
const MAX_MODEL_PAGES: usize = 64;
const MAX_MODELS_PER_PAGE: usize = 100;
const MAX_MODELS_TOTAL: usize = 1_000;
const MAX_CURSOR_BYTES: usize = 4_096;
const MAX_DELTA_BYTES: usize = 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_DATA_URL_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGES_PER_TURN: usize = 4;
const APP_SERVER_ARGS: &[&str] = &[
    "app-server",
    "--stdio",
    "--strict-config",
    "-c",
    "cli_auth_credentials_store=\"keyring\"",
    #[cfg(windows)]
    "-c",
    #[cfg(windows)]
    "windows.sandbox=\"elevated\"",
    "-c",
    "default_permissions=\"suflyor-text-only\"",
    "-c",
    "permissions.suflyor-text-only.filesystem.:root=\"deny\"",
    "-c",
    "permissions.suflyor-text-only.network.enabled=false",
];

static LOGIN_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy)]
pub struct LoginAttempt(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    NotInstalled,
    SignedOut,
    SignInRequired,
    SignedIn { plan: Option<String> },
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginEvent {
    AwaitingUser {
        verification_url: String,
        user_code: String,
    },
    SignedIn {
        plan: Option<String>,
    },
    SignInRequired,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexModel {
    pub id: String,
    pub display_name: String,
    pub is_default: bool,
    pub default_reasoning_effort: Option<String>,
    pub reasoning_efforts: Vec<String>,
    pub input_modalities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSnapshot {
    pub account: AccountState,
    pub models: Vec<CodexModel>,
    /// Sanitized account-window summary. It never contains account ids, URLs,
    /// credentials, or raw server error text.
    pub rate_limits: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEvent {
    Start { id: String },
    Delta { text: String },
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnFailure {
    NotInstalled,
    SignedOut,
    InvalidModel,
    UnsupportedSecurityProfile,
    SecurityViolation,
    ModelMismatch,
    Cancelled,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TurnNotification {
    Delta(String),
    Usage { input: u64, output: u64 },
    Completed,
    SafeItemLifecycle,
    SafeReasoningUpdate,
    RateLimitsUpdated,
    SafeStartupStatus,
    SafeThreadStatus,
    SafeWarning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RpcFailure {
    NotInstalled,
    Io,
    Timeout,
    Protocol,
    Cancelled,
    Security,
    ModelMismatch,
    SignedOut,
    InvalidModel,
    UnsupportedSecurity,
}

struct AppServer {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Result<Value, RpcFailure>>,
}

impl Drop for AppServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl AppServer {
    fn start(experimental: bool) -> Result<Self, RpcFailure> {
        let (codex_home, workspace) = isolated_paths()?;
        fs::create_dir_all(&codex_home).map_err(|_| RpcFailure::Io)?;
        fs::create_dir_all(&workspace).map_err(|_| RpcFailure::Io)?;
        let candidates =
            codex_executable_candidates(std::env::var_os("PATH").as_deref(), desktop_bin());
        first_initialized(candidates, |executable| {
            let child = spawn_app_server(executable, &codex_home, &workspace)
                .map_err(|_| RpcFailure::NotInstalled)?;
            let mut server = Self::from_child(child)?;
            server.initialize_with_experimental(experimental)?;
            Ok(server)
        })
    }

    fn from_child(mut child: Child) -> Result<Self, RpcFailure> {
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io);
        };
        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let value = line
                    .map_err(|_| RpcFailure::Io)
                    .and_then(|line| serde_json::from_str(&line).map_err(|_| RpcFailure::Protocol));
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            let mut seen = std::collections::HashSet::new();
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(class) = classify_app_server_stderr(&line) {
                    if seen.insert(class) {
                        log::info!("[suflyor-codex] app-server diagnostic={class}");
                    }
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            messages,
        })
    }

    fn initialize_with_experimental(&mut self, experimental: bool) -> Result<(), RpcFailure> {
        self.request(1, "initialize", initialize_params(experimental))?;
        self.write(json!({"method":"initialized","params":{}}))?;
        Ok(())
    }

    fn write(&mut self, value: Value) -> Result<(), RpcFailure> {
        serde_json::to_writer(&mut self.stdin, &value).map_err(|_| RpcFailure::Io)?;
        self.stdin.write_all(b"\n").map_err(|_| RpcFailure::Io)?;
        self.stdin.flush().map_err(|_| RpcFailure::Io)
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value, RpcFailure> {
        self.write(rpc_request(id, method, params))?;
        self.wait_for_response(id, REQUEST_TIMEOUT)
    }

    fn request_secure(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcFailure> {
        self.write(rpc_request(id, method, params))?;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let message = recv_until(&self.messages, deadline)?;
        if message.get("method").is_some() || message.get("id").and_then(Value::as_u64) != Some(id)
        {
            return Err(RpcFailure::Security);
        }
        if message.get("error").is_some() {
            return Err(RpcFailure::Protocol);
        }
        message.get("result").cloned().ok_or(RpcFailure::Protocol)
    }

    fn wait_for_response(&self, id: u64, timeout: Duration) -> Result<Value, RpcFailure> {
        let deadline = Instant::now() + timeout;
        loop {
            let message = recv_until(&self.messages, deadline)?;
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if message.get("error").is_some() {
                return Err(RpcFailure::Protocol);
            }
            return message.get("result").cloned().ok_or(RpcFailure::Protocol);
        }
    }
}

fn initialize_params(experimental: bool) -> Value {
    json!({
        "clientInfo": {
            "name": "suflyor",
            "title": "suflyor",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "capabilities": {
            "experimentalApi": experimental,
            "mcpServerOpenaiFormElicitation": false,
            "requestAttestation": false,
            "optOutNotificationMethods": [
                "thread/started",
                "turn/started"
            ]
        }
    })
}

/// Read account state, the complete account-aware model catalog, and the
/// official rate-limit snapshot in a single isolated app-server session.
#[must_use]
pub fn provider_snapshot() -> ProviderSnapshot {
    match provider_snapshot_inner() {
        Ok(snapshot) => snapshot,
        Err(RpcFailure::NotInstalled) => ProviderSnapshot {
            account: AccountState::NotInstalled,
            models: Vec::new(),
            rate_limits: None,
        },
        Err(_) => ProviderSnapshot {
            account: AccountState::Error,
            models: Vec::new(),
            rate_limits: None,
        },
    }
}

fn provider_snapshot_inner() -> Result<ProviderSnapshot, RpcFailure> {
    let mut server = AppServer::start(true)?;
    let account =
        parse_account_state(&server.request(2, "account/read", json!({"refreshToken":false}))?)?;
    if !matches!(account, AccountState::SignedIn { .. }) {
        return Ok(ProviderSnapshot {
            account,
            models: Vec::new(),
            rate_limits: None,
        });
    }
    let models = list_models_paginated(&mut server, 10)?;
    let rate_limits = server
        .request(100, "account/rateLimits/read", Value::Null)
        .ok()
        .and_then(|value| parse_rate_limits(&value));
    Ok(ProviderSnapshot {
        account,
        models,
        rate_limits,
    })
}

fn list_models_paginated(
    server: &mut AppServer,
    first_id: u64,
) -> Result<Vec<CodexModel>, RpcFailure> {
    let mut models = Vec::new();
    let mut cursor: Option<String> = None;
    for request_id in (first_id..).take(MAX_MODEL_PAGES) {
        let page = server.request(
            request_id,
            "model/list",
            json!({"cursor":cursor,"includeHidden":false,"limit":100}),
        )?;
        cursor = append_model_page(&mut models, &page)?;
        if cursor.is_none() {
            return Ok(models);
        }
    }
    Err(RpcFailure::Protocol)
}

fn append_model_page(
    models: &mut Vec<CodexModel>,
    page: &Value,
) -> Result<Option<String>, RpcFailure> {
    let data = page
        .get("data")
        .and_then(Value::as_array)
        .ok_or(RpcFailure::Protocol)?;
    if data.len() > MAX_MODELS_PER_PAGE
        || models.len().saturating_add(data.len()) > MAX_MODELS_TOTAL
    {
        return Err(RpcFailure::Protocol);
    }
    for value in data {
        let model = parse_model(value)?;
        if models
            .iter()
            .any(|existing: &CodexModel| existing.id == model.id)
        {
            return Err(RpcFailure::Protocol);
        }
        models.push(model);
    }
    match page.get("nextCursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(cursor)) if !cursor.is_empty() && cursor.len() <= MAX_CURSOR_BYTES => {
            Ok(Some(cursor.clone()))
        }
        _ => Err(RpcFailure::Protocol),
    }
}

fn parse_model(value: &Value) -> Result<CodexModel, RpcFailure> {
    let id = value
        .get("model")
        .and_then(Value::as_str)
        .and_then(safe_model_id)
        .ok_or(RpcFailure::Protocol)?;
    let display_name = value
        .get("displayName")
        .and_then(Value::as_str)
        .and_then(safe_display_label)
        .unwrap_or_else(|| id.clone());
    let reasoning_efforts = reasoning_effort_array(value.get("supportedReasoningEfforts"))?;
    let input_modalities = string_array(value.get("inputModalities"), 8, 24)?;
    let default_reasoning_effort = value
        .get("defaultReasoningEffort")
        .and_then(Value::as_str)
        .and_then(safe_short_label);
    Ok(CodexModel {
        id,
        display_name,
        is_default: value
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        default_reasoning_effort,
        reasoning_efforts,
        input_modalities,
    })
}

fn string_array(
    value: Option<&Value>,
    max_items: usize,
    max_len: usize,
) -> Result<Vec<String>, RpcFailure> {
    let Some(array) = value.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    if array.len() > max_items {
        return Err(RpcFailure::Protocol);
    }
    array
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|text| !text.is_empty() && text.len() <= max_len && text.is_ascii())
                .map(str::to_string)
                .ok_or(RpcFailure::Protocol)
        })
        .collect()
}

fn reasoning_effort_array(value: Option<&Value>) -> Result<Vec<String>, RpcFailure> {
    let Some(array) = value.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    if array.len() > 16 {
        return Err(RpcFailure::Protocol);
    }
    array
        .iter()
        .map(|item| {
            item.get("reasoningEffort")
                .and_then(Value::as_str)
                .and_then(safe_short_label)
                .ok_or(RpcFailure::Protocol)
        })
        .collect()
}

fn parse_rate_limits(value: &Value) -> Option<String> {
    let snapshot = value.get("rateLimits").unwrap_or(value);
    let primary = snapshot.get("primary")?;
    let used = primary.get("usedPercent")?.as_i64()?.clamp(0, 100);
    let window = primary.get("windowDurationMins").and_then(Value::as_i64);
    Some(window.map_or_else(
        || format!("{used}% used"),
        |minutes| format!("{used}% used / {minutes} min"),
    ))
}

fn safe_model_id(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/' | b':')
        }))
    .then(|| value.to_string())
}

fn safe_short_label(value: &str) -> Option<String> {
    (!value.is_empty() && value.len() <= 32 && value.is_ascii()).then(|| value.to_string())
}

fn safe_display_label(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 96
        && value.is_ascii()
        && !value.chars().any(char::is_control))
    .then(|| value.to_string())
}

/// Reserve a device-login attempt before its worker thread starts. Starting a
/// new attempt invalidates any older one, including workers not scheduled yet.
#[must_use]
pub fn begin_device_login() -> LoginAttempt {
    LoginAttempt(LOGIN_GENERATION.fetch_add(1, Ordering::SeqCst) + 1)
}

/// Cancel a pending device login without changing the stored account.
pub fn cancel_pending_login() {
    LOGIN_GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// Run the official device-code flow. The caller decides how to present and
/// open the verification URL; this function never launches a browser.
pub fn device_login(attempt: LoginAttempt, mut notify: impl FnMut(LoginEvent)) {
    let result = device_login_inner(attempt.0, &mut notify);
    match result {
        Ok(()) | Err(RpcFailure::Cancelled) => {}
        Err(_) => notify(LoginEvent::Error),
    }
}

fn device_login_inner(
    generation: u64,
    notify: &mut impl FnMut(LoginEvent),
) -> Result<(), RpcFailure> {
    ensure_current_login(generation)?;
    let mut server = AppServer::start(false)?;
    ensure_current_login(generation)?;

    let current = server.request(2, "account/read", json!({"refreshToken":false}))?;
    ensure_current_login(generation)?;
    if let AccountState::SignedIn { plan } = parse_account_state(&current)? {
        notify(LoginEvent::SignedIn { plan });
        return Ok(());
    }

    let started = server.request(
        3,
        "account/login/start",
        json!({"type":"chatgptDeviceCode"}),
    )?;
    ensure_current_login(generation)?;
    let login_id = started
        .get("loginId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(RpcFailure::Protocol)?
        .to_string();
    let verification_url = started
        .get("verificationUrl")
        .and_then(Value::as_str)
        .filter(|value| allowed_signin_url(value))
        .ok_or(RpcFailure::Protocol)?
        .to_string();
    let user_code = started
        .get("userCode")
        .and_then(Value::as_str)
        .filter(|value| valid_user_code(value))
        .ok_or(RpcFailure::Protocol)?
        .to_string();
    ensure_current_login(generation)?;
    notify(LoginEvent::AwaitingUser {
        verification_url,
        user_code,
    });

    let deadline = Instant::now() + LOGIN_TIMEOUT;
    loop {
        ensure_current_login(generation)?;
        let slice_deadline = deadline.min(Instant::now() + Duration::from_secs(1));
        let message = match recv_until(&server.messages, slice_deadline) {
            Ok(message) => message,
            Err(RpcFailure::Timeout) if Instant::now() < deadline => continue,
            Err(error) => return Err(error),
        };
        match parse_login_notification(&message, &login_id)? {
            LoginProgress::Ignore => {}
            LoginProgress::Failed => {
                notify(LoginEvent::SignInRequired);
                return Ok(());
            }
            LoginProgress::Completed => {
                let state = server.request(4, "account/read", json!({"refreshToken":false}))?;
                match parse_account_state(&state)? {
                    AccountState::SignedIn { plan } => notify(LoginEvent::SignedIn { plan }),
                    _ => notify(LoginEvent::SignInRequired),
                }
                return Ok(());
            }
        }
    }
}

fn ensure_current_login(generation: u64) -> Result<(), RpcFailure> {
    (LOGIN_GENERATION.load(Ordering::SeqCst) == generation)
        .then_some(())
        .ok_or(RpcFailure::Cancelled)
}

/// Cancel a pending login and ask the official app-server to clear its stored
/// subscription credential. No credential bytes enter Suflyor memory.
#[must_use]
pub fn disconnect() -> AccountState {
    cancel_pending_login();
    match disconnect_inner() {
        Ok(()) => AccountState::SignedOut,
        Err(RpcFailure::NotInstalled) => AccountState::NotInstalled,
        Err(_) => AccountState::Error,
    }
}

fn disconnect_inner() -> Result<(), RpcFailure> {
    let mut server = AppServer::start(false)?;
    let _ = server.request(2, "account/logout", json!({}))?;
    Ok(())
}

/// Execute one model-pinned, text-only turn. Returning `false` from `notify`
/// cancels the turn and tears down the short-lived app-server child.
pub fn run_turn(
    model: &str,
    reasoning_effort: Option<&str>,
    messages: &[ChatMessage],
    mut notify: impl FnMut(TurnEvent) -> bool,
) -> Result<TokenUsage, TurnFailure> {
    run_turn_inner(model, reasoning_effort, messages, &mut notify).map_err(map_turn_failure)
}

fn map_turn_failure(failure: RpcFailure) -> TurnFailure {
    match failure {
        RpcFailure::NotInstalled => TurnFailure::NotInstalled,
        RpcFailure::Cancelled => TurnFailure::Cancelled,
        RpcFailure::Security => TurnFailure::SecurityViolation,
        RpcFailure::ModelMismatch => TurnFailure::ModelMismatch,
        RpcFailure::SignedOut => TurnFailure::SignedOut,
        RpcFailure::InvalidModel => TurnFailure::InvalidModel,
        RpcFailure::UnsupportedSecurity => TurnFailure::UnsupportedSecurityProfile,
        RpcFailure::Protocol | RpcFailure::Io | RpcFailure::Timeout => TurnFailure::Unavailable,
    }
}

fn run_turn_inner(
    model: &str,
    reasoning_effort: Option<&str>,
    messages: &[ChatMessage],
    notify: &mut impl FnMut(TurnEvent) -> bool,
) -> Result<TokenUsage, RpcFailure> {
    let selected_model = safe_model_id(model).ok_or(RpcFailure::InvalidModel)?;
    let selected_effort = reasoning_effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(safe_reasoning_effort)
        .transpose()?;
    let input = secure_turn_input(messages)?;
    let (_, workspace) = isolated_paths()?;
    fs::create_dir_all(&workspace).map_err(|_| RpcFailure::Io)?;
    ensure_workspace_empty(&workspace)?;
    let workspace_text = workspace.to_string_lossy().to_string();

    let mut server =
        AppServer::start(true).map_err(|failure| turn_stage_failure("initialize", failure))?;
    let account = server
        .request(2, "account/read", json!({"refreshToken":false}))
        .map_err(|failure| turn_stage_failure("account", failure))?;
    if !matches!(
        parse_account_state(&account)?,
        AccountState::SignedIn { .. }
    ) {
        return Err(RpcFailure::SignedOut);
    }
    require_secure_profile(&mut server, &workspace_text)
        .map_err(|failure| turn_stage_failure("profile", failure))?;

    let thread_result = server
        .request_secure(
            20,
            "thread/start",
            secure_thread_params(&selected_model, &workspace_text),
        )
        .map_err(|failure| turn_stage_failure("thread-start", failure))?;
    let thread_id = validate_thread_contract(&thread_result, &selected_model, &workspace)
        .map_err(|failure| turn_stage_failure("thread-contract", failure))?;
    let turn_request = secure_turn_params(
        &thread_id,
        &selected_model,
        selected_effort.as_deref(),
        &workspace_text,
        input,
    );
    server
        .write(rpc_request(21, "turn/start", turn_request))
        .map_err(|failure| turn_stage_failure("turn-start", failure))?;

    let mut turn_id: Option<String> = None;
    let result = receive_turn(
        &mut server,
        &thread_id,
        &selected_model,
        selected_effort.as_deref(),
        &workspace,
        &mut turn_id,
        notify,
    )
    .map_err(|failure| turn_stage_failure("turn-events", failure));
    if result.is_err() {
        interrupt_turn(&mut server, &thread_id, turn_id.as_deref());
    }
    result
}

fn turn_stage_failure(stage: &'static str, failure: RpcFailure) -> RpcFailure {
    log::warn!("[suflyor-codex] turn stage={stage} failure={failure:?}");
    failure
}

fn receive_turn(
    server: &mut AppServer,
    thread_id: &str,
    model: &str,
    reasoning_effort: Option<&str>,
    workspace: &Path,
    turn_id: &mut Option<String>,
    notify: &mut impl FnMut(TurnEvent) -> bool,
) -> Result<TokenUsage, RpcFailure> {
    let mut usage = TokenUsage {
        finish_reason: "stop".into(),
        ..TokenUsage::default()
    };
    let mut output_bytes = 0_usize;
    let deadline = Instant::now() + TURN_TIMEOUT;
    loop {
        let message = recv_until(&server.messages, deadline)?;
        if message.get("method").is_some() && message.get("id").is_some() {
            log::warn!("[suflyor-codex] unexpected server request during turn");
            return Err(RpcFailure::Security);
        }
        if message.get("id").and_then(Value::as_u64) == Some(21) {
            if turn_id.is_some() {
                log::warn!("[suflyor-codex] duplicate turn/start response");
                return Err(RpcFailure::Protocol);
            }
            if message.get("error").is_some() {
                log::warn!("[suflyor-codex] turn/start returned error");
                return Err(RpcFailure::Protocol);
            }
            let result = message.get("result").ok_or_else(|| {
                log::warn!("[suflyor-codex] turn/start missing result");
                RpcFailure::Protocol
            })?;
            let turn = result.get("turn").ok_or_else(|| {
                log::warn!("[suflyor-codex] turn/start missing turn");
                RpcFailure::Protocol
            })?;
            validate_safe_items(turn.get("items"))?;
            let id = turn
                .get("id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or(RpcFailure::Protocol)?
                .to_string();
            *turn_id = Some(id.clone());
            emit_turn_event(notify, TurnEvent::Start { id })?;
            continue;
        }
        if message.get("method").and_then(Value::as_str) == Some("thread/settings/updated") {
            validate_thread_settings_update(
                &message,
                thread_id,
                model,
                reasoning_effort,
                workspace,
            )?;
            continue;
        }
        if turn_id.is_none()
            && message.get("method").and_then(Value::as_str)
                == Some("mcpServer/startupStatus/updated")
        {
            continue;
        }
        let active_turn = turn_id.as_deref().ok_or_else(|| {
            let method = message
                .get("method")
                .and_then(Value::as_str)
                .filter(|value| value.len() <= 96 && value.is_ascii())
                .unwrap_or("missing");
            log::warn!("[suflyor-codex] notification before turn response method={method}");
            RpcFailure::Protocol
        })?;
        let parsed = parse_turn_notification(&message, thread_id, active_turn)?;
        match parsed {
            TurnNotification::Delta(text) => {
                output_bytes = output_bytes.saturating_add(text.len());
                if output_bytes > MAX_OUTPUT_BYTES {
                    return Err(RpcFailure::Protocol);
                }
                emit_turn_event(notify, TurnEvent::Delta { text })?;
            }
            TurnNotification::Usage { input, output } => {
                usage.input = input;
                usage.output = output;
            }
            TurnNotification::Completed => {
                emit_turn_event(notify, TurnEvent::Done)?;
                return Ok(usage);
            }
            TurnNotification::SafeItemLifecycle
            | TurnNotification::SafeReasoningUpdate
            | TurnNotification::RateLimitsUpdated
            | TurnNotification::SafeStartupStatus
            | TurnNotification::SafeThreadStatus
            | TurnNotification::SafeWarning => {}
        }
    }
}

fn emit_turn_event(
    notify: &mut impl FnMut(TurnEvent) -> bool,
    event: TurnEvent,
) -> Result<(), RpcFailure> {
    notify(event).then_some(()).ok_or(RpcFailure::Cancelled)
}

fn parse_turn_notification(
    message: &Value,
    thread_id: &str,
    turn_id: &str,
) -> Result<TurnNotification, RpcFailure> {
    match message.get("method").and_then(Value::as_str) {
        Some("item/agentMessage/delta") => {
            let params = matching_turn_params(message, thread_id, Some(turn_id))?;
            let delta = params
                .get("delta")
                .and_then(Value::as_str)
                .filter(|text| text.len() <= MAX_DELTA_BYTES)
                .ok_or(RpcFailure::Protocol)?;
            Ok(TurnNotification::Delta(delta.to_string()))
        }
        Some("thread/tokenUsage/updated") => {
            let params = matching_turn_params(message, thread_id, Some(turn_id))?;
            let last = params
                .get("tokenUsage")
                .and_then(|value| value.get("last"))
                .ok_or(RpcFailure::Protocol)?;
            Ok(TurnNotification::Usage {
                input: nonnegative_u64(last.get("inputTokens")),
                output: nonnegative_u64(last.get("outputTokens")),
            })
        }
        Some("turn/completed") => {
            let turn = matching_completed_turn(message, thread_id, turn_id)?;
            if turn.get("status").and_then(Value::as_str) != Some("completed") {
                return Err(RpcFailure::Protocol);
            }
            validate_safe_items(turn.get("items"))?;
            Ok(TurnNotification::Completed)
        }
        Some("model/rerouted") => Err(RpcFailure::ModelMismatch),
        Some("account/rateLimits/updated") => message
            .get("params")
            .and_then(|params| params.get("rateLimits"))
            .filter(|rate_limits| rate_limits.is_object())
            .map(|_| TurnNotification::RateLimitsUpdated)
            .ok_or(RpcFailure::Protocol),
        Some("mcpServer/startupStatus/updated") => Ok(TurnNotification::SafeStartupStatus),
        Some("thread/status/changed") => {
            let params = matching_turn_params(message, thread_id, None)?;
            let status = params.get("status").ok_or(RpcFailure::Protocol)?;
            match status.get("type").and_then(Value::as_str) {
                Some("idle") => Ok(TurnNotification::SafeThreadStatus),
                Some("active")
                    if status
                        .get("activeFlags")
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty) =>
                {
                    Ok(TurnNotification::SafeThreadStatus)
                }
                Some("active") => {
                    log::warn!("[suflyor-codex] thread waiting on approval or user input");
                    Err(RpcFailure::Security)
                }
                _ => Err(RpcFailure::Protocol),
            }
        }
        Some("warning") => {
            let params = message.get("params").ok_or(RpcFailure::Protocol)?;
            if params
                .get("threadId")
                .is_some_and(|value| !value.is_null() && value.as_str() != Some(thread_id))
            {
                return Err(RpcFailure::Security);
            }
            params
                .get("message")
                .and_then(Value::as_str)
                .filter(|value| value.len() <= 4_096)
                .map(|_| TurnNotification::SafeWarning)
                .ok_or(RpcFailure::Protocol)
        }
        Some("item/started") | Some("item/completed") => {
            let params = matching_turn_params(message, thread_id, Some(turn_id))?;
            let item_type = params
                .get("item")
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str);
            if matches!(
                item_type,
                Some("userMessage" | "agentMessage" | "reasoning")
            ) {
                Ok(TurnNotification::SafeItemLifecycle)
            } else {
                let item_type = item_type
                    .filter(|value| value.len() <= 64 && value.is_ascii())
                    .unwrap_or("missing");
                log::warn!("[suflyor-codex] denied non-text turn item={item_type}");
                Err(RpcFailure::Security)
            }
        }
        Some(
            "item/reasoning/summaryTextDelta"
            | "item/reasoning/summaryPartAdded"
            | "item/reasoning/textDelta",
        ) => {
            let _ = matching_turn_params(message, thread_id, Some(turn_id))?;
            Ok(TurnNotification::SafeReasoningUpdate)
        }
        method => {
            if let Some(method) = method.filter(|value| {
                !value.is_empty()
                    && value.len() <= 96
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-')
                    })
            }) {
                log::warn!("[suflyor-codex] unexpected turn method={method}");
            }
            Err(RpcFailure::Security)
        }
    }
}

fn validate_safe_items(items: Option<&Value>) -> Result<(), RpcFailure> {
    let items = items
        .and_then(Value::as_array)
        .ok_or(RpcFailure::Protocol)?;
    if items.len() > 128 {
        return Err(RpcFailure::Protocol);
    }
    items
        .iter()
        .all(|item| {
            matches!(
                item.get("type").and_then(Value::as_str),
                Some("userMessage" | "agentMessage" | "reasoning")
            )
        })
        .then_some(())
        .ok_or(RpcFailure::Security)
}

fn secure_turn_input(messages: &[ChatMessage]) -> Result<Vec<Value>, RpcFailure> {
    if messages.is_empty() {
        return Err(RpcFailure::Protocol);
    }
    let mut prompt = String::new();
    let mut image_urls = Vec::new();
    for message in messages {
        let role = match message.role.as_str() {
            "system" | "user" | "assistant" => message.role.as_str(),
            _ => return Err(RpcFailure::Protocol),
        };
        let text = match &message.content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(parts) => {
                let mut texts = Vec::new();
                for part in parts {
                    match part {
                        ContentPart::Text { text } => texts.push(text.as_str()),
                        ContentPart::ImageUrl { image_url }
                            if role == "user" && safe_image_data_url(&image_url.url) =>
                        {
                            image_urls.push(image_url.url.clone());
                            if image_urls.len() > MAX_IMAGES_PER_TURN {
                                return Err(RpcFailure::Protocol);
                            }
                        }
                        ContentPart::ImageUrl { .. } => return Err(RpcFailure::Security),
                    }
                }
                texts.join("\n")
            }
        };
        if prompt.len().saturating_add(text.len()) > 2 * 1024 * 1024 {
            return Err(RpcFailure::Protocol);
        }
        prompt.push_str(role);
        prompt.push_str(":\n");
        prompt.push_str(&text);
        prompt.push_str("\n\n");
    }
    let mut input = vec![json!({"type":"text","text":prompt,"text_elements":[]})];
    input.extend(
        image_urls
            .into_iter()
            .map(|url| json!({"type":"image","url":url})),
    );
    Ok(input)
}

fn safe_image_data_url(value: &str) -> bool {
    let payload = value
        .strip_prefix("data:image/jpeg;base64,")
        .or_else(|| value.strip_prefix("data:image/png;base64,"));
    payload.is_some_and(|payload| {
        !payload.is_empty()
            && value.len() <= MAX_IMAGE_DATA_URL_BYTES
            && payload
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
    })
}

fn secure_thread_params(model: &str, workspace: &str) -> Value {
    json!({
        "model": model,
        "cwd": workspace,
        "ephemeral": true,
        "approvalPolicy": "never",
        "permissions": SECURE_PROFILE,
        "runtimeWorkspaceRoots": [workspace],
        "selectedCapabilityRoots": [],
        "environments": [],
        "dynamicTools": [],
        "allowProviderModelFallback": false,
        "experimentalRawEvents": false,
        "baseInstructions": "Return only a text answer. Do not use tools, files, web, apps, skills, plugins, hooks, MCP, collaboration, or environments.",
        "config": {
            "web_search": "disabled",
            "mcp_servers": {},
            "shell_environment_policy": {"inherit": "none"}
        }
    })
}

fn secure_turn_params(
    thread_id: &str,
    model: &str,
    reasoning_effort: Option<&str>,
    workspace: &str,
    input: Vec<Value>,
) -> Value {
    let mut params = json!({
        "threadId": thread_id,
        "model": model,
        "cwd": workspace,
        "approvalPolicy": "never",
        "permissions": SECURE_PROFILE,
        "runtimeWorkspaceRoots": [workspace],
        "environments": [],
        "input": input
    });
    if let Some(effort) = reasoning_effort {
        params["effort"] = Value::String(effort.to_string());
    }
    params
}

fn validate_thread_settings_update(
    message: &Value,
    thread_id: &str,
    model: &str,
    reasoning_effort: Option<&str>,
    workspace: &Path,
) -> Result<(), RpcFailure> {
    let params = message.get("params").ok_or(RpcFailure::Protocol)?;
    require_contract(
        params.get("threadId").and_then(Value::as_str) == Some(thread_id),
        "settings-thread-id",
    )?;
    let settings = params.get("threadSettings").ok_or(RpcFailure::Protocol)?;
    if settings.get("model").and_then(Value::as_str) != Some(model) {
        return Err(RpcFailure::ModelMismatch);
    }
    require_contract(
        settings.get("approvalPolicy").and_then(Value::as_str) == Some("never"),
        "settings-approval-policy",
    )?;
    let cwd = settings
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or(RpcFailure::Protocol)?;
    require_contract(paths_match(Path::new(cwd), workspace), "settings-cwd")?;
    let sandbox = settings.get("sandboxPolicy").ok_or(RpcFailure::Protocol)?;
    require_contract(
        sandbox.get("type").and_then(Value::as_str) == Some("readOnly"),
        "settings-sandbox-type",
    )?;
    require_contract(
        !sandbox
            .get("networkAccess")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "settings-sandbox-network",
    )?;
    if let Some(profile) = settings
        .get("activePermissionProfile")
        .filter(|value| !value.is_null())
    {
        require_contract(
            profile.get("id").and_then(Value::as_str) == Some(SECURE_PROFILE),
            "settings-permission-profile",
        )?;
    }
    if let Some(expected) = reasoning_effort {
        require_contract(
            settings.get("effort").and_then(Value::as_str) == Some(expected),
            "settings-reasoning-effort",
        )?;
    }
    Ok(())
}

fn safe_reasoning_effort(value: &str) -> Result<String, RpcFailure> {
    const ALLOWED: &[&str] = &[
        "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
    ];
    ALLOWED
        .contains(&value)
        .then(|| value.to_owned())
        .ok_or(RpcFailure::InvalidModel)
}

fn require_secure_profile(server: &mut AppServer, workspace: &str) -> Result<(), RpcFailure> {
    let result = server.request_secure(
        3,
        "permissionProfile/list",
        json!({"cwd":workspace,"cursor":null,"limit":100}),
    )?;
    let data = result
        .get("data")
        .and_then(Value::as_array)
        .ok_or(RpcFailure::Protocol)?;
    data.iter()
        .any(|profile| {
            profile.get("id").and_then(Value::as_str) == Some(SECURE_PROFILE)
                && profile.get("allowed").and_then(Value::as_bool) == Some(true)
        })
        .then_some(())
        .ok_or(RpcFailure::UnsupportedSecurity)
}

fn validate_thread_contract(
    result: &Value,
    model: &str,
    workspace: &Path,
) -> Result<String, RpcFailure> {
    if result.get("model").and_then(Value::as_str) != Some(model) {
        return Err(RpcFailure::ModelMismatch);
    }
    require_contract(
        result.get("approvalPolicy").and_then(Value::as_str) == Some("never"),
        "approval-policy",
    )?;
    require_contract(
        result
            .get("activePermissionProfile")
            .and_then(|value| value.get("id"))
            .and_then(Value::as_str)
            == Some(SECURE_PROFILE),
        "permission-profile",
    )?;
    require_contract(
        result
            .get("sandbox")
            .and_then(|value| value.get("type"))
            .and_then(Value::as_str)
            == Some("readOnly"),
        "sandbox-type",
    )?;
    require_contract(
        result
            .get("sandbox")
            .and_then(|value| value.get("networkAccess"))
            .and_then(Value::as_bool)
            == Some(false),
        "sandbox-network",
    )?;
    require_contract(
        result
            .get("instructionSources")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty),
        "instruction-sources",
    )?;
    let cwd = result
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or(RpcFailure::Protocol)?;
    require_contract(paths_match(Path::new(cwd), workspace), "cwd")?;
    let roots = result
        .get("runtimeWorkspaceRoots")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            let _ = require_contract(false, "workspace-roots-present");
            RpcFailure::Security
        })?;
    let roots_match = roots.iter().all(|root| {
        root.as_str()
            .is_some_and(|root| paths_match(Path::new(root), workspace))
    });
    if !roots_match {
        log::warn!(
            "[suflyor-codex] workspace roots count={} all_match={roots_match}",
            roots.len()
        );
        return Err(RpcFailure::Security);
    }
    result
        .get("thread")
        .and_then(|value| value.get("id"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or(RpcFailure::Protocol)
}

fn require_contract(valid: bool, field: &'static str) -> Result<(), RpcFailure> {
    if valid {
        Ok(())
    } else {
        log::warn!("[suflyor-codex] security contract mismatch={field}");
        Err(RpcFailure::Security)
    }
}

fn paths_match(actual: &Path, expected: &Path) -> bool {
    match (fs::canonicalize(actual), fs::canonicalize(expected)) {
        (Ok(actual), Ok(expected)) => actual == expected,
        _ => actual == expected,
    }
}

fn matching_turn_params<'a>(
    message: &'a Value,
    thread_id: &str,
    turn_id: Option<&str>,
) -> Result<&'a Value, RpcFailure> {
    let params = message.get("params").ok_or(RpcFailure::Protocol)?;
    if params.get("threadId").and_then(Value::as_str) != Some(thread_id) {
        log::warn!("[suflyor-codex] notification thread id mismatch");
        return Err(RpcFailure::Security);
    }
    if let Some(expected) = turn_id {
        if params.get("turnId").and_then(Value::as_str) != Some(expected) {
            log::warn!("[suflyor-codex] notification turn id mismatch");
            return Err(RpcFailure::Security);
        }
    }
    Ok(params)
}

fn matching_completed_turn<'a>(
    message: &'a Value,
    thread_id: &str,
    turn_id: &str,
) -> Result<&'a Value, RpcFailure> {
    let params = message.get("params").ok_or(RpcFailure::Protocol)?;
    if params.get("threadId").and_then(Value::as_str) != Some(thread_id) {
        return Err(RpcFailure::Security);
    }
    let turn = params.get("turn").ok_or(RpcFailure::Protocol)?;
    if turn.get("id").and_then(Value::as_str) != Some(turn_id) {
        return Err(RpcFailure::Security);
    }
    Ok(turn)
}

fn interrupt_turn(server: &mut AppServer, thread_id: &str, turn_id: Option<&str>) {
    if let Some(turn_id) = turn_id {
        let _ = server.write(rpc_request(
            99,
            "turn/interrupt",
            json!({"threadId":thread_id,"turnId":turn_id}),
        ));
    }
}

fn nonnegative_u64(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_i64)
        .and_then(|number| u64::try_from(number).ok())
        .unwrap_or(0)
}

fn ensure_workspace_empty(workspace: &Path) -> Result<(), RpcFailure> {
    let mut entries = fs::read_dir(workspace).map_err(|_| RpcFailure::Io)?;
    if entries.next().is_some() {
        return Err(RpcFailure::Security);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginProgress {
    Ignore,
    Completed,
    Failed,
}

fn parse_login_notification(value: &Value, login_id: &str) -> Result<LoginProgress, RpcFailure> {
    if value.get("method").and_then(Value::as_str) != Some("account/login/completed") {
        return Ok(LoginProgress::Ignore);
    }
    let params = value.get("params").ok_or(RpcFailure::Protocol)?;
    if params.get("loginId").and_then(Value::as_str) != Some(login_id) {
        return Ok(LoginProgress::Ignore);
    }
    Ok(
        if params.get("success").and_then(Value::as_bool) == Some(true) {
            LoginProgress::Completed
        } else {
            LoginProgress::Failed
        },
    )
}

fn parse_account_state(result: &Value) -> Result<AccountState, RpcFailure> {
    let Some(account) = result.get("account") else {
        return Err(RpcFailure::Protocol);
    };
    if account.is_null() {
        return Ok(AccountState::SignedOut);
    }
    let account_type = account
        .get("type")
        .and_then(Value::as_str)
        .ok_or(RpcFailure::Protocol)?;
    if account_type != "chatgpt" {
        return Ok(AccountState::SignInRequired);
    }
    let plan = account
        .get("planType")
        .and_then(Value::as_str)
        .and_then(safe_plan_label);
    Ok(AccountState::SignedIn { plan })
}

fn safe_plan_label(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
    .then(|| value.to_string())
}

fn recv_until(
    receiver: &Receiver<Result<Value, RpcFailure>>,
    deadline: Instant,
) -> Result<Value, RpcFailure> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(RpcFailure::Timeout)?;
    match receiver.recv_timeout(remaining) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err(RpcFailure::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(RpcFailure::Io),
    }
}

#[must_use]
pub fn allowed_signin_url(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    matches!(host, "auth.openai.com" | "chatgpt.com")
}

fn valid_user_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn isolated_paths() -> Result<(PathBuf, PathBuf), RpcFailure> {
    let root = dirs::data_local_dir()
        .ok_or(RpcFailure::Io)?
        .join("suflyor")
        .join("codex-provider");
    Ok((root.join("home"), root.join("empty-workspace")))
}

fn spawn_app_server(
    executable: &Path,
    codex_home: &Path,
    workspace: &Path,
) -> std::io::Result<Child> {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .args(APP_SERVER_ARGS)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in [
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(unix)]
    for name in [
        "HOME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env("CODEX_HOME", codex_home);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn()
}

/// Map app-server stderr to bounded, non-secret diagnostics. Raw child text
/// is never forwarded because it may gain account or endpoint details in a
/// future Codex version.
fn classify_app_server_stderr(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("filesystem path") || lower.contains("permission profile") {
        Some("security-config-rejected")
    } else if lower.contains("unknown configuration") || lower.contains("unrecognized") {
        Some("config-version-mismatch")
    } else if lower.contains("access is denied") || lower.contains("permission denied") {
        Some("executable-access-denied")
    } else if lower.contains("credential") || lower.contains("keyring") {
        Some("credential-store-error")
    } else {
        None
    }
}

fn rpc_request(id: u64, method: &str, params: Value) -> Value {
    json!({"method":method,"id":id,"params":params})
}

/// Try another installation only during process startup. After the
/// handshake, account operations and turns are never replayed on a fallback.
fn first_initialized<T>(
    candidates: Vec<PathBuf>,
    mut start: impl FnMut(&Path) -> Result<T, RpcFailure>,
) -> Result<T, RpcFailure> {
    let mut last_failure = RpcFailure::NotInstalled;
    for path in candidates {
        match start(&path) {
            Ok(server) => return Ok(server),
            Err(RpcFailure::NotInstalled) => continue,
            Err(error @ (RpcFailure::Io | RpcFailure::Protocol)) => last_failure = error,
            Err(error) => return Err(error),
        }
    }
    Err(last_failure)
}

fn desktop_bin() -> Option<PathBuf> {
    if cfg!(windows) {
        dirs::data_local_dir().map(|local| local.join("OpenAI").join("Codex").join("bin"))
    } else {
        None
    }
}

fn codex_executable_candidates(
    search_path: Option<&std::ffi::OsStr>,
    bundled: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    // Prefer the actual Desktop bundle over WindowsApps execution aliases.
    if let Some(bundled) = bundled {
        if let Ok(entries) = fs::read_dir(bundled) {
            candidates.extend(
                entries
                    .flatten()
                    .map(|entry| entry.path().join("codex.exe")),
            );
        }
    }
    if let Some(path) = search_path {
        let executable = format!("codex{}", std::env::consts::EXE_SUFFIX);
        candidates.extend(std::env::split_paths(path).map(|dir| dir.join(&executable)));
    }
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|path| path.is_file() && seen.insert(path.clone()));
    candidates
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_non_secret_account_states() {
        assert_eq!(
            parse_account_state(&json!({"account":null})).unwrap(),
            AccountState::SignedOut
        );
        assert_eq!(
            parse_account_state(&json!({"account":{"type":"chatgpt","email":"private@example.test","planType":"plus"}})).unwrap(),
            AccountState::SignedIn { plan: Some("plus".into()) }
        );
        assert_eq!(
            parse_account_state(&json!({"account":{"type":"apiKey"}})).unwrap(),
            AccountState::SignInRequired
        );
    }

    #[test]
    fn login_state_machine_ignores_other_ids_and_never_surfaces_error_text() {
        let secret = "sk-sensitive-refresh-token";
        assert_eq!(
            parse_login_notification(
                &json!({"method":"account/login/completed","params":{"loginId":"other","success":false,"error":secret}}),
                "ours"
            )
            .unwrap(),
            LoginProgress::Ignore
        );
        assert_eq!(
            parse_login_notification(
                &json!({"method":"account/login/completed","params":{"loginId":"ours","success":false,"error":secret}}),
                "ours"
            )
            .unwrap(),
            LoginProgress::Failed
        );
    }

    #[test]
    fn malformed_and_reauth_responses_fail_closed() {
        assert_eq!(parse_account_state(&json!({})), Err(RpcFailure::Protocol));
        assert_eq!(
            parse_account_state(&json!({"account":{"type":"chatgpt","planType":"<token>"}}))
                .unwrap(),
            AccountState::SignedIn { plan: None }
        );
        assert_eq!(
            parse_login_notification(
                &json!({"method":"account/login/completed","params":{}}),
                "ours"
            ),
            Ok(LoginProgress::Ignore)
        );
    }

    #[test]
    fn timeout_is_deterministic() {
        let (_sender, receiver) = mpsc::channel();
        assert_eq!(
            recv_until(&receiver, Instant::now() + Duration::from_millis(1)),
            Err(RpcFailure::Timeout)
        );
    }

    #[test]
    fn receiver_drop_on_terminal_done_is_still_a_cancellation() {
        let mut dropped = |_event| false;
        assert_eq!(
            emit_turn_event(&mut dropped, TurnEvent::Done),
            Err(RpcFailure::Cancelled)
        );
    }

    #[test]
    fn executable_detection_and_fallback_use_real_candidate_order() {
        let temp = TempDir::new().unwrap();
        let first = temp.path().join("old");
        let second = temp.path().join("working");
        let search_path = std::env::join_paths([&first, &first, &second]).unwrap();
        let resolve = || codex_executable_candidates(Some(&search_path), None);
        assert!(resolve().is_empty());
        let name = format!("codex{}", std::env::consts::EXE_SUFFIX);
        for dir in [&first, &second] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(&name), b"fixture").unwrap();
        }
        let candidates = resolve();
        assert_eq!(candidates, [first.join(&name), second.join(&name)]);
        for failure in [
            RpcFailure::NotInstalled,
            RpcFailure::Io,
            RpcFailure::Protocol,
        ] {
            let chosen = first_initialized(candidates.clone(), |path| {
                if path.starts_with(&first) {
                    Err(failure)
                } else {
                    Ok(path.to_owned())
                }
            });
            assert_eq!(chosen, Ok(second.join(&name)));
        }
        let mut attempts = 0;
        let result = first_initialized(candidates, |_| {
            attempts += 1;
            Err::<(), _>(RpcFailure::Security)
        });
        assert_eq!(result, Err(RpcFailure::Security));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn app_server_stderr_is_classified_without_forwarding_raw_details() {
        assert_eq!(
            classify_app_server_stderr("filesystem path x must be absolute"),
            Some("security-config-rejected")
        );
        assert_eq!(
            classify_app_server_stderr("unknown configuration key private.value"),
            Some("config-version-mismatch")
        );
        assert_eq!(classify_app_server_stderr("token=secret"), None);
    }

    #[test]
    fn only_official_https_login_hosts_are_accepted() {
        assert!(allowed_signin_url("https://auth.openai.com/codex/device"));
        assert!(allowed_signin_url("https://chatgpt.com/auth"));
        assert!(!allowed_signin_url("http://auth.openai.com/codex/device"));
        assert!(!allowed_signin_url(
            "https://auth.openai.com.evil.test/device"
        ));
    }

    #[test]
    fn user_codes_are_bounded_ascii() {
        assert!(valid_user_code("ABCD-1234"));
        assert!(!valid_user_code(""));
        assert!(!valid_user_code("ABCD 1234"));
        assert!(!valid_user_code(&"A".repeat(33)));
    }

    #[test]
    fn stable_json_rpc_requests_match_official_wire_shape() {
        assert_eq!(
            rpc_request(
                3,
                "account/login/start",
                json!({"type":"chatgptDeviceCode"})
            ),
            json!({
                "method":"account/login/start",
                "id":3,
                "params":{"type":"chatgptDeviceCode"}
            })
        );
        let account = rpc_request(2, "account/read", json!({"refreshToken":false}));
        assert!(account.get("jsonrpc").is_none());
        assert_eq!(account["params"]["refreshToken"], false);
    }

    #[test]
    fn experimental_security_contract_is_explicit_and_model_pinned_twice() {
        assert!(APP_SERVER_ARGS.contains(&"--strict-config"));
        assert_eq!(
            APP_SERVER_ARGS.contains(&"windows.sandbox=\"elevated\""),
            cfg!(windows)
        );
        assert!(APP_SERVER_ARGS.contains(&"default_permissions=\"suflyor-text-only\""));
        assert!(
            APP_SERVER_ARGS.contains(&"permissions.suflyor-text-only.filesystem.:root=\"deny\"")
        );
        assert!(APP_SERVER_ARGS.contains(&"permissions.suflyor-text-only.network.enabled=false"));
        let initialize = initialize_params(true);
        assert_eq!(initialize["capabilities"]["experimentalApi"], true);
        assert_eq!(
            initialize["capabilities"]["mcpServerOpenaiFormElicitation"],
            false
        );
        assert_eq!(initialize["capabilities"]["requestAttestation"], false);
        assert_eq!(
            initialize["capabilities"]["optOutNotificationMethods"],
            json!(["thread/started", "turn/started"])
        );

        let thread = secure_thread_params("gpt-5.4", r"C:\safe\empty");
        assert_eq!(thread["model"], "gpt-5.4");
        assert_eq!(thread["ephemeral"], true);
        assert_eq!(thread["approvalPolicy"], "never");
        assert_eq!(thread["permissions"], SECURE_PROFILE);
        assert_eq!(thread["runtimeWorkspaceRoots"], json!([r"C:\safe\empty"]));
        assert_eq!(thread["selectedCapabilityRoots"], json!([]));
        assert_eq!(thread["environments"], json!([]));
        assert_eq!(thread["dynamicTools"], json!([]));
        assert_eq!(thread["allowProviderModelFallback"], false);
        assert_eq!(thread["experimentalRawEvents"], false);
        assert_eq!(thread["config"]["web_search"], "disabled");
        assert_eq!(thread["config"]["mcp_servers"], json!({}));
        assert_eq!(
            thread["config"]["shell_environment_policy"]["inherit"],
            "none"
        );

        let turn = secure_turn_params(
            "thread-1",
            "gpt-5.4",
            Some("high"),
            r"C:\safe\empty",
            vec![json!({"type":"text","text":"hello","text_elements":[]})],
        );
        assert_eq!(turn["model"], "gpt-5.4");
        assert_eq!(turn["approvalPolicy"], "never");
        assert_eq!(turn["permissions"], SECURE_PROFILE);
        assert_eq!(turn["effort"], "high");
        assert_eq!(turn["environments"], json!([]));
        assert_eq!(turn["input"].as_array().unwrap().len(), 1);
        assert_eq!(turn["input"][0]["type"], "text");
        let wire = format!("{thread}{turn}");
        assert!(!wire.contains("shellCommand"));
        assert!(!wire.contains("dynamicToolCall"));
        assert!(!wire.contains("process/"));
        assert_eq!(safe_reasoning_effort("xhigh"), Ok("xhigh".into()));
        assert_eq!(
            safe_reasoning_effort("high\nmalicious"),
            Err(RpcFailure::InvalidModel)
        );
    }

    #[test]
    fn model_catalog_preserves_account_metadata_and_rejects_unsafe_ids() {
        let model = parse_model(&json!({
            "model":"gpt-5.4-codex",
            "displayName":"GPT-5.4 Codex",
            "isDefault":true,
            "defaultReasoningEffort":"high",
            "supportedReasoningEfforts":[
                {"reasoningEffort":"medium","description":"Balanced"},
                {"reasoningEffort":"high","description":"Deeper reasoning"}
            ],
            "inputModalities":["text","image"]
        }))
        .unwrap();
        assert_eq!(model.id, "gpt-5.4-codex");
        assert_eq!(model.display_name, "GPT-5.4 Codex");
        assert!(model.is_default);
        assert_eq!(
            model.reasoning_efforts,
            ["medium".to_string(), "high".to_string()]
        );
        assert_eq!(model.default_reasoning_effort.as_deref(), Some("high"));
        assert_eq!(
            model.input_modalities,
            ["text".to_string(), "image".to_string()]
        );
        assert_eq!(
            parse_model(&json!({"model":"gpt 5 <token>","displayName":"bad"})),
            Err(RpcFailure::Protocol)
        );
        assert_eq!(
            parse_model(&json!({
                "model":"gpt-safe",
                "supportedReasoningEfforts":["high"]
            })),
            Err(RpcFailure::Protocol)
        );
    }

    #[test]
    fn paginated_catalog_cursor_and_duplicate_exact_model_fail_closed() {
        let first = json!({"data":[{"model":"gpt-a","displayName":"A"}],"nextCursor":"next"});
        let second = json!({"data":[{"model":"gpt-b","displayName":"B"}],"nextCursor":null});
        let mut models = Vec::new();
        assert_eq!(
            append_model_page(&mut models, &first).unwrap(),
            Some("next".into())
        );
        assert_eq!(append_model_page(&mut models, &second).unwrap(), None);
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            ["gpt-a", "gpt-b"]
        );
        let duplicate = json!({"data":[{"model":"gpt-a","displayName":"Again"}],"nextCursor":null});
        assert_eq!(
            append_model_page(&mut models, &duplicate),
            Err(RpcFailure::Protocol)
        );
        let oversized_page = json!({
            "data": (0..=MAX_MODELS_PER_PAGE)
                .map(|index| json!({"model":format!("gpt-{index}")}))
                .collect::<Vec<_>>(),
            "nextCursor": null
        });
        assert_eq!(
            append_model_page(&mut Vec::new(), &oversized_page),
            Err(RpcFailure::Protocol)
        );
        let oversized_cursor = json!({
            "data": [],
            "nextCursor": "x".repeat(MAX_CURSOR_BYTES + 1)
        });
        assert_eq!(
            append_model_page(&mut Vec::new(), &oversized_cursor),
            Err(RpcFailure::Protocol)
        );
    }

    #[test]
    fn thread_contract_requires_exact_model_profile_workspace_and_no_network() {
        let workspace = Path::new(r"C:\safe\empty");
        let response = json!({
            "model":"gpt-5.4",
            "approvalPolicy":"never",
            "activePermissionProfile":{"id":SECURE_PROFILE},
            "sandbox":{"type":"readOnly","networkAccess":false},
            "cwd":r"C:\safe\empty",
            "runtimeWorkspaceRoots":[r"C:\safe\empty"],
            "instructionSources":[],
            "thread":{"id":"thread-1"}
        });
        assert_eq!(
            validate_thread_contract(&response, "gpt-5.4", workspace).unwrap(),
            "thread-1"
        );
        let mut stricter = response.clone();
        stricter["runtimeWorkspaceRoots"] = json!([]);
        assert_eq!(
            validate_thread_contract(&stricter, "gpt-5.4", workspace).unwrap(),
            "thread-1"
        );
        let mut escaped = response.clone();
        escaped["runtimeWorkspaceRoots"] = json!([r"C:\outside"]);
        assert_eq!(
            validate_thread_contract(&escaped, "gpt-5.4", workspace),
            Err(RpcFailure::Security)
        );
        let mut rerouted = response.clone();
        rerouted["model"] = json!("gpt-other");
        assert_eq!(
            validate_thread_contract(&rerouted, "gpt-5.4", workspace),
            Err(RpcFailure::ModelMismatch)
        );
        let mut networked = response.clone();
        networked["sandbox"]["networkAccess"] = json!(true);
        assert_eq!(
            validate_thread_contract(&networked, "gpt-5.4", workspace),
            Err(RpcFailure::Security)
        );
        let mut missing_network = response.clone();
        missing_network["sandbox"]
            .as_object_mut()
            .unwrap()
            .remove("networkAccess");
        assert_eq!(
            validate_thread_contract(&missing_network, "gpt-5.4", workspace),
            Err(RpcFailure::Security)
        );
        let mut missing_sources = response;
        missing_sources
            .as_object_mut()
            .unwrap()
            .remove("instructionSources");
        assert_eq!(
            validate_thread_contract(&missing_sources, "gpt-5.4", workspace),
            Err(RpcFailure::Security)
        );
    }

    #[test]
    fn streaming_ids_are_exact_and_tool_items_are_denied() {
        let delta = json!({"method":"item/agentMessage/delta","params":{
            "threadId":"thread-1","turnId":"turn-1","delta":"hello"
        }});
        assert_eq!(
            parse_turn_notification(&delta, "thread-1", "turn-1"),
            Ok(TurnNotification::Delta("hello".into()))
        );
        assert_eq!(
            parse_turn_notification(&delta, "other", "turn-1"),
            Err(RpcFailure::Security)
        );
        let usage = json!({"method":"thread/tokenUsage/updated","params":{
            "threadId":"thread-1","turnId":"turn-1",
            "tokenUsage":{"last":{"inputTokens":17,"outputTokens":9}}
        }});
        assert_eq!(
            parse_turn_notification(&usage, "thread-1", "turn-1"),
            Ok(TurnNotification::Usage {
                input: 17,
                output: 9
            })
        );
        let completed = json!({"method":"turn/completed","params":{
            "threadId":"thread-1",
            "turn":{"id":"turn-1","status":"completed","items":[]}
        }});
        assert_eq!(
            parse_turn_notification(&completed, "thread-1", "turn-1"),
            Ok(TurnNotification::Completed)
        );
        assert_eq!(
            parse_turn_notification(&completed, "thread-1", "other"),
            Err(RpcFailure::Security)
        );
        let unsafe_completed = json!({"method":"turn/completed","params":{
            "threadId":"thread-1",
            "turn":{"id":"turn-1","status":"completed","items":[{"type":"commandExecution"}]}
        }});
        assert_eq!(
            parse_turn_notification(&unsafe_completed, "thread-1", "turn-1"),
            Err(RpcFailure::Security)
        );
        let rate_limits = json!({"method":"account/rateLimits/updated","params":{
            "rateLimits":{"primary":{"usedPercent":13}}
        }});
        assert_eq!(
            parse_turn_notification(&rate_limits, "thread-1", "turn-1"),
            Ok(TurnNotification::RateLimitsUpdated)
        );
        assert_eq!(
            parse_turn_notification(
                &json!({"method":"account/rateLimits/updated","params":{}}),
                "thread-1",
                "turn-1"
            ),
            Err(RpcFailure::Protocol)
        );
        let lifecycle = json!({"method":"item/started","params":{
            "threadId":"thread-1","turnId":"turn-1","item":{"type":"agentMessage"}
        }});
        assert_eq!(
            parse_turn_notification(&lifecycle, "thread-1", "turn-1"),
            Ok(TurnNotification::SafeItemLifecycle)
        );
        let user_lifecycle = json!({"method":"item/started","params":{
            "threadId":"thread-1","turnId":"turn-1","item":{"type":"userMessage"}
        }});
        assert_eq!(
            parse_turn_notification(&user_lifecycle, "thread-1", "turn-1"),
            Ok(TurnNotification::SafeItemLifecycle)
        );
        let active = json!({"method":"thread/status/changed","params":{
            "threadId":"thread-1","status":{"type":"active","activeFlags":[]}
        }});
        assert_eq!(
            parse_turn_notification(&active, "thread-1", "turn-1"),
            Ok(TurnNotification::SafeThreadStatus)
        );
        let approval = json!({"method":"thread/status/changed","params":{
            "threadId":"thread-1","status":{"type":"active","activeFlags":["waitingForApproval"]}
        }});
        assert_eq!(
            parse_turn_notification(&approval, "thread-1", "turn-1"),
            Err(RpcFailure::Security)
        );
        let warning = json!({"method":"warning","params":{
            "threadId":"thread-1","message":"safe account notice"
        }});
        assert_eq!(
            parse_turn_notification(&warning, "thread-1", "turn-1"),
            Ok(TurnNotification::SafeWarning)
        );
        let reasoning = json!({"method":"item/reasoning/summaryTextDelta","params":{
            "threadId":"thread-1","turnId":"turn-1","delta":"private reasoning"
        }});
        assert_eq!(
            parse_turn_notification(&reasoning, "thread-1", "turn-1"),
            Ok(TurnNotification::SafeReasoningUpdate)
        );
        for denied in [
            "commandExecution",
            "fileChange",
            "mcpToolCall",
            "dynamicToolCall",
            "webSearch",
            "imageGeneration",
        ] {
            let item = json!({"method":"item/started","params":{
                "threadId":"thread-1","turnId":"turn-1","item":{"type":denied}
            }});
            assert_eq!(
                parse_turn_notification(&item, "thread-1", "turn-1"),
                Err(RpcFailure::Security)
            );
        }
        assert_eq!(
            parse_turn_notification(
                &json!({"method":"permissions/requestApproval","params":{}}),
                "thread-1",
                "turn-1"
            ),
            Err(RpcFailure::Security)
        );
        assert_eq!(
            parse_turn_notification(
                &json!({"method":"model/rerouted","params":{}}),
                "thread-1",
                "turn-1"
            ),
            Err(RpcFailure::ModelMismatch)
        );
    }

    #[test]
    fn image_input_accepts_only_bounded_inline_user_images() {
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Parts(vec![
                ContentPart::Text {
                    text: "read".into(),
                },
                ContentPart::ImageUrl {
                    image_url: crate::ai::ImageUrl {
                        url: "data:image/png;base64,QUJDRA==".into(),
                    },
                },
            ]),
        }];
        let input = secure_turn_input(&messages).unwrap();
        assert_eq!(input.len(), 2);
        assert_eq!(input[0]["type"], "text");
        assert_eq!(input[1]["type"], "image");
        assert_eq!(input[1]["url"], "data:image/png;base64,QUJDRA==");

        let remote = vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Parts(vec![ContentPart::ImageUrl {
                image_url: crate::ai::ImageUrl {
                    url: "https://example.test/private.png".into(),
                },
            }]),
        }];
        assert_eq!(secure_turn_input(&remote), Err(RpcFailure::Security));
    }

    #[test]
    fn settings_update_for_explicit_effort_must_preserve_safe_contract() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().to_string_lossy();
        let update = json!({
            "method":"thread/settings/updated",
            "params":{
                "threadId":"thread-1",
                "threadSettings":{
                    "model":"gpt-5.6-luna",
                    "effort":"low",
                    "approvalPolicy":"never",
                    "cwd":path,
                    "sandboxPolicy":{"type":"readOnly","networkAccess":false},
                    "activePermissionProfile":{"id":SECURE_PROFILE}
                }
            }
        });
        assert_eq!(
            validate_thread_settings_update(
                &update,
                "thread-1",
                "gpt-5.6-luna",
                Some("low"),
                temp.path()
            ),
            Ok(())
        );
        let mut unsafe_update = update;
        unsafe_update["params"]["threadSettings"]["sandboxPolicy"]["networkAccess"] =
            Value::Bool(true);
        assert_eq!(
            validate_thread_settings_update(
                &unsafe_update,
                "thread-1",
                "gpt-5.6-luna",
                Some("low"),
                temp.path()
            ),
            Err(RpcFailure::Security)
        );
    }

    #[test]
    fn nonempty_workspace_fails_closed() {
        let temp = TempDir::new().unwrap();
        assert!(ensure_workspace_empty(temp.path()).is_ok());
        fs::write(temp.path().join("unexpected.txt"), b"x").unwrap();
        assert_eq!(
            ensure_workspace_empty(temp.path()),
            Err(RpcFailure::Security)
        );
    }

    #[test]
    fn rate_limit_summary_uses_only_the_window_and_usage() {
        assert_eq!(
            parse_rate_limits(
                &json!({"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":300},"token":"sk-secret"}})
            ),
            Some("42% used / 300 min".into())
        );
        assert_eq!(
            parse_rate_limits(&json!({"primary": {"usedPercent": "private"}})),
            None
        );
    }
}
