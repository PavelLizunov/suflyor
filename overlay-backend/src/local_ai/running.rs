//! Universal loopback discovery for local model servers on Windows, macOS,
//! and Linux: enumerates live local listening TCP sockets (IPv4 and IPv6) plus
//! well-known ports, probes read-only model listing endpoints strictly over
//! loopback (no proxy, no redirects, no credentials, no generation requests),
//! and discovers both recognized engines (Strata, Basalt, PolyStrata, Maya,
//! Ollama, LM Studio, llama.cpp, llama-swap, vLLM, SGLang, TabbyAPI, MLX…) and
//! any unknown ("other") OpenAI-compatible server on any port.

#[cfg(any(windows, target_os = "linux"))]
use std::collections::HashMap;
use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_CONCURRENT_PROBES: usize = 8;
const MAX_CANDIDATE_PORTS: usize = 64;
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const PROBE_HTTP_TIMEOUT: Duration = Duration::from_secs(2);
const HEALTH_HTTP_TIMEOUT: Duration = Duration::from_secs(1);
const DEFAULT_SCAN_BUDGET: Duration = Duration::from_secs(10);
const MAX_PROBE_BODY_BYTES: usize = 512 * 1024;
/// Bound per-server model list so a hostile/huge `/v1/models` response cannot
/// exhaust memory or freeze Settings UI rendering.
pub const MAX_MODELS_PER_SERVER: usize = 100;
const MAX_MODEL_ID_CHARS: usize = 256;
const MAX_DISPLAY_MODEL_CHARS: usize = 96;

/// A local model server that confirmed compatibility on a loopback port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    /// Recognizable engine display name ("Ollama", "LM Studio", "Strata",
    /// "Basalt", "PolyStrata", "llama.cpp", "vLLM", "MLX"…), or empty for any
    /// unknown/custom compatible server (UI displays "Compatible server").
    pub name: String,
    pub port: u16,
    pub base_url: String,
    /// Every nonempty model ID advertised by this endpoint (bounded).
    pub models: Vec<String>,
    /// When the engine exposes currently resident models (e.g. Ollama `/api/ps`),
    /// lists only models actively loaded in RAM/VRAM rather than idle tags on disk.
    pub loaded_models: Option<Vec<String>>,
    /// Its `/health` says it is Strata with the model loaded.
    pub strata_ready: bool,
    /// Optional local process name when OS socket enumeration could read it.
    pub process_name: Option<String>,
}

/// A local loopback server that returned HTTP 401/403 with API-like signals on
/// `/v1/models`, kept separate from verified servers until the user supplies a
/// bearer token for that specific address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequiredServer {
    pub name: String,
    pub port: u16,
    pub base_url: String,
    pub process_name: Option<String>,
}

/// Result of one universal local server discovery scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerDiscoveryReport {
    pub servers: Vec<RunningServer>,
    pub auth_required: Vec<AuthRequiredServer>,
    /// True when OS socket enumeration was restricted, one address family
    /// failed, or candidate ports exceeded the scan cap; fallback probing of
    /// well-known ports still ran.
    pub scan_incomplete: bool,
    /// True when the caller explicitly cancelled this scan.
    pub cancelled: bool,
    /// True when the scan hit its overall time budget before finishing all probes.
    pub timed_out: bool,
    /// Backwards-compatible union of `cancelled || timed_out`.
    pub cancelled_or_timed_out: bool,
}

/// Privacy-safe display label for a server-advertised model ID so absolute
/// local paths, usernames, URLs, or control characters cannot leak during
/// screen-sharing. API requests still use the exact raw `id`.
#[must_use]
pub fn safe_model_display_name(raw_id: &str) -> String {
    let cleaned: String = raw_id
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let looks_like_url = lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://");
    let has_drive_prefix = trimmed.len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':';
    let slash_count = trimmed.matches('/').count();
    let looks_like_path = looks_like_url
        || has_drive_prefix
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || slash_count >= 2;
    let display = if looks_like_path {
        let no_query = trimmed
            .split(['?', '#'])
            .next()
            .unwrap_or(trimmed)
            .trim_end_matches(['/', '\\']);
        no_query
            .rsplit(['/', '\\'])
            .next()
            .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
            .unwrap_or("local-model")
    } else {
        trimmed
    };
    let mut out = String::new();
    for (idx, ch) in display.chars().enumerate() {
        if idx >= MAX_DISPLAY_MODEL_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn normalized_loopback_endpoint(base_url: &str) -> Option<(String, u16, String)> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let rest = trimmed.strip_prefix("http://")?;
    let (authority, path) = rest
        .split_once('/')
        .map_or((rest, ""), |(a, p)| (a, p.trim_end_matches('/')));
    let (host, port_str) = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split_once("]:")?
    } else {
        authority.rsplit_once(':')?
    };
    let port = port_str.parse::<u16>().ok()?;
    let host_lc = host.to_ascii_lowercase();
    Some((host_lc, port, path.to_ascii_lowercase()))
}

impl RunningServer {
    /// The local provider already points at this exact server address (host +
    /// port + path) and at a model it serves. `localhost` matches `127.0.0.1`,
    /// while distinct loopback addresses (`127.0.0.1`, `127.0.0.2`, `[::1]`)
    /// stay distinct.
    #[must_use]
    pub fn is_current(&self, base_url: &str, model: &str) -> bool {
        let same_url = match (
            normalized_loopback_endpoint(base_url),
            normalized_loopback_endpoint(&self.base_url),
        ) {
            (Some((h1, p1, path1)), Some((h2, p2, path2))) => {
                let host_eq = h1 == h2
                    || (h1 == "localhost" && h2 == "127.0.0.1")
                    || (h2 == "localhost" && h1 == "127.0.0.1");
                host_eq && p1 == p2 && path1 == path2
            }
            _ => base_url
                .trim()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(self.base_url.trim().trim_end_matches('/')),
        };
        same_url && self.models.iter().any(|m| m == model)
    }

    /// The model to use: the saved one when this server has it, else the first
    /// non-embedding model.
    #[must_use]
    pub fn pick_model(&self, saved: &str) -> String {
        self.models
            .iter()
            .find(|m| m.as_str() == saved)
            .or_else(|| {
                self.models
                    .iter()
                    .find(|m| !m.to_ascii_lowercase().contains("embed"))
            })
            .or_else(|| self.models.first())
            .cloned()
            .unwrap_or_default()
    }
}

/// Well-known fallback ports probed alongside live OS listening sockets.
/// Includes `:8080` and `:8090` so externally run servers (Maya, llama-swap,
/// custom servers) are discovered when Suflyor does not own those ports.
const KNOWN_PORTS: &[(u16, &str)] = &[
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8080, ""),
    (8081, ""),
    (8090, ""),
    (8091, "PolyStrata"),
    (8092, "Basalt"),
    (8000, ""),
    (8001, ""),
    (1337, "Jan"),
    (5001, "KoboldCpp"),
    (4891, "GPT4All"),
    (5000, ""),
    (17870, "Plinth"),
    (18080, ""),
];

/// Well-known non-LLM system, database, print, mail, and remote-desktop ports
/// that are never probed during loopback socket discovery.
const EXCLUDED_PORTS: &[u16] = &[
    22, 25, 53, 80, 110, 135, 139, 143, 443, 445, 548, 587, 631, 993, 995, 1433, 1521, 1716, 2049,
    3306, 3389, 5353, 5432, 5672, 5900, 5901, 6379, 6443, 9090, 9200, 11211, 27017,
];

/// Local non-LLM system/desktop process names skipped before sending HTTP probes.
const EXCLUDED_PROCESSES: &[&str] = &[
    "sshd",
    "cupsd",
    "postgres",
    "mysqld",
    "mariadbd",
    "redis-server",
    "mongod",
    "systemd-resolve",
    "mdnsresponder",
    "controlcenter",
    "rapportd",
    "airplayxpchelper",
    "spotify",
    "discord",
    "firefox",
    "chrome",
    "chromium",
    "msedge",
    "overlay-host",
    "suflyord",
    "suflyor-tts",
    "suflyor-teratts",
    "suflyor-mlx",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidatePort {
    ip: IpAddr,
    port: u16,
    is_wildcard: bool,
    pid: Option<u32>,
    hint_name: String,
    process_name: Option<String>,
    priority: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProbeOutcome {
    Server(RunningServer),
    AuthRequired(AuthRequiredServer),
}

fn known_port_hint(port: u16) -> Option<&'static str> {
    KNOWN_PORTS
        .iter()
        .find_map(|&(p, name)| (p == port).then_some(name))
}

fn is_excluded_port(port: u16) -> bool {
    if port == 0 || EXCLUDED_PORTS.contains(&port) {
        return true;
    }
    // Never probe our own embedded Slint UI MCP port when active.
    if let Ok(raw) = std::env::var("SLINT_MCP_PORT") {
        if raw.trim().parse::<u16>().ok() == Some(port) {
            return true;
        }
    }
    false
}

fn is_excluded_process(name: Option<&str>) -> bool {
    let Some(raw) = name else {
        return false;
    };
    let lower = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim_end_matches(".exe")
        .to_ascii_lowercase();
    EXCLUDED_PROCESSES.iter().any(|p| *p == lower)
}

fn engine_name_from_hint(
    port_hint: &str,
    process_name: Option<&str>,
    server_header: Option<&str>,
    strata_health: Option<bool>,
) -> String {
    let proc_lower = process_name
        .map(|s| {
            s.rsplit(['/', '\\'])
                .next()
                .unwrap_or(s)
                .trim_end_matches(".exe")
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let hdr_lower = server_header.unwrap_or_default().to_ascii_lowercase();

    if proc_lower.contains("polystrata") || hdr_lower.contains("polystrata") {
        return "PolyStrata".into();
    }
    if proc_lower.contains("basalt") || hdr_lower.contains("basalt") {
        return "Basalt".into();
    }
    if strata_health.is_some() || proc_lower.contains("strata") || hdr_lower.contains("strata") {
        return "Strata".into();
    }
    if proc_lower.contains("ollama") || hdr_lower.contains("ollama") {
        return "Ollama".into();
    }
    if proc_lower.contains("lm-studio")
        || proc_lower == "lms"
        || proc_lower.contains("lmstudio")
        || hdr_lower.contains("lm studio")
    {
        return "LM Studio".into();
    }
    if proc_lower.contains("llama-swap") || hdr_lower.contains("llama-swap") {
        return "llama-swap".into();
    }
    if proc_lower.contains("llama-server") || hdr_lower.contains("llama.cpp") {
        return "llama.cpp".into();
    }
    if proc_lower.contains("maya") || hdr_lower.contains("maya") {
        return "Maya".into();
    }
    if proc_lower.contains("vllm") || hdr_lower.contains("vllm") {
        return "vLLM".into();
    }
    if proc_lower.contains("sglang") || hdr_lower.contains("sglang") {
        return "SGLang".into();
    }
    if proc_lower.contains("tabby") || hdr_lower.contains("tabby") {
        return "TabbyAPI".into();
    }
    if proc_lower.contains("mlx") || hdr_lower.contains("mlx") {
        return "MLX".into();
    }
    if proc_lower.contains("kobold") || hdr_lower.contains("kobold") {
        return "KoboldCpp".into();
    }
    if proc_lower.contains("plinth") || hdr_lower.contains("plinth") {
        return "Plinth".into();
    }
    port_hint.to_string()
}

fn push_bounded_model_id(out: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    if out.len() >= MAX_MODELS_PER_SERVER {
        return;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_MODEL_ID_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return;
    }
    if seen.insert(trimmed.to_string()) {
        out.push(trimmed.to_string());
    }
}

fn advertised_models(body: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(arr) = json.get("data").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        push_bounded_model_id(&mut out, &mut seen, id);
        if out.len() >= MAX_MODELS_PER_SERVER {
            break;
        }
    }
    out
}

fn ollama_tag_models(body: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(arr) = json.get("models").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let id = item
            .get("name")
            .or_else(|| item.get("model"))
            .and_then(|v| v.as_str());
        let Some(id) = id else {
            continue;
        };
        push_bounded_model_id(&mut out, &mut seen, id);
        if out.len() >= MAX_MODELS_PER_SERVER {
            break;
        }
    }
    out
}

fn strata_health_from_json(
    json: &serde_json::Value,
    port: u16,
    process_name: Option<&str>,
    server_header: Option<&str>,
    models: &[String],
) -> Option<bool> {
    let loaded = json.get("loaded").and_then(serde_json::Value::as_bool)?;
    let proc_lc = process_name.unwrap_or_default().to_ascii_lowercase();
    let hdr_lc = server_header.unwrap_or_default().to_ascii_lowercase();
    let mentions_strata = proc_lc.contains("strata")
        || hdr_lc.contains("strata")
        || json
            .get("engine")
            .or_else(|| json.get("server"))
            .or_else(|| json.get("name"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|v| v.to_ascii_lowercase().contains("strata"))
        || models.iter().any(|m| {
            let ml = m.to_ascii_lowercase();
            ml.starts_with("inkling") || ml.contains("strata")
        });
    if mentions_strata || port == 8090 {
        Some(loaded)
    } else {
        None
    }
}

fn looks_like_model_api_auth(
    content_type: Option<&str>,
    www_auth: Option<&str>,
    body: &str,
    port: u16,
    process_name: Option<&str>,
    server_header: Option<&str>,
) -> bool {
    let ct_lc = content_type.unwrap_or_default().to_ascii_lowercase();
    let trimmed_body = body.trim_start();
    let body_is_html = ct_lc.contains("text/html")
        || trimmed_body.starts_with("<!")
        || trimmed_body
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("<html"));
    if body_is_html {
        return false;
    }
    if www_auth
        .map(|v| v.to_ascii_lowercase())
        .is_some_and(|v| v.contains("bearer"))
    {
        return true;
    }
    if ct_lc.contains("json") {
        return true;
    }
    if serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .is_some_and(|v| {
            v.get("error").is_some() || v.get("detail").is_some() || v.get("message").is_some()
        })
    {
        return true;
    }
    // On well-known LLM ports or confirmed LLM engine processes/headers, also
    // accept minimal non-HTML 401/403 responses (e.g. empty body or plain text).
    let engine_known = !engine_name_from_hint("", process_name, server_header, None).is_empty();
    (known_port_hint(port).is_some() || engine_known)
        && (trimmed_body.is_empty() || ct_lc.starts_with("text/plain") || ct_lc.is_empty())
}

fn build_loopback_probe_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(PROBE_CONNECT_TIMEOUT)
        .timeout(PROBE_HTTP_TIMEOUT)
        .build()
        .ok()
}

async fn read_bounded_text(mut resp: reqwest::Response) -> String {
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remain = MAX_PROBE_BODY_BYTES.saturating_sub(buf.len());
        if remain == 0 {
            break;
        }
        let take = chunk.len().min(remain);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= MAX_PROBE_BODY_BYTES {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn loopback_origin(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
    }
}

async fn probe_candidate(
    client: &reqwest::Client,
    candidate: &CandidatePort,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Option<ProbeOutcome> {
    if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
        return None;
    }

    let origin = loopback_origin(candidate.ip, candidate.port);
    let v1_base = format!("{origin}/v1");
    let v1_models_url = format!("{v1_base}/models");

    let mut base_url = v1_base.clone();
    let mut models = Vec::new();
    let mut server_header: Option<String> = None;
    let mut detected_ollama = false;

    match client
        .get(&v1_models_url)
        .timeout(PROBE_HTTP_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            server_header = resp
                .headers()
                .get(reqwest::header::SERVER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let www_auth = resp
                .headers()
                .get(reqwest::header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let body = read_bounded_text(resp).await;

            if status.is_success() {
                models = advertised_models(&body);
            } else if matches!(status.as_u16(), 401 | 403)
                && looks_like_model_api_auth(
                    content_type.as_deref(),
                    www_auth.as_deref(),
                    &body,
                    candidate.port,
                    candidate.process_name.as_deref(),
                    server_header.as_deref(),
                )
            {
                // A conventional port and an auth challenge alone do not
                // identify an engine. Keep only independent engine evidence.
                let name = engine_name_from_hint(
                    "",
                    candidate.process_name.as_deref(),
                    server_header.as_deref(),
                    None,
                );
                return Some(ProbeOutcome::AuthRequired(AuthRequiredServer {
                    name,
                    port: candidate.port,
                    base_url: v1_base,
                    process_name: candidate.process_name.clone(),
                }));
            }
        }
        Err(err) if err.is_connect() => {
            // Closed port or unreachable loopback listener: stop immediately
            // without sending fallback probes.
            return None;
        }
        Err(_) => {}
    }

    // Fallback 1: Ollama native `/api/tags` (exposes OpenAI API at `/v1`).
    if models.is_empty() && !cancel.load(Ordering::Relaxed) && Instant::now() < deadline {
        let tags_url = format!("{origin}/api/tags");
        if let Ok(resp) = client
            .get(&tags_url)
            .timeout(HEALTH_HTTP_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())))
            .send()
            .await
        {
            if resp.status().is_success() {
                if server_header.is_none() {
                    server_header = resp
                        .headers()
                        .get(reqwest::header::SERVER)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                }
                let body = read_bounded_text(resp).await;
                let tag_models = ollama_tag_models(&body);
                if !tag_models.is_empty() {
                    models = tag_models;
                    base_url = v1_base;
                    detected_ollama = true;
                }
            }
        }
    }

    // Fallback 2: minimal OpenAI-compatible servers mounted at `/models` without `/v1`.
    if models.is_empty() && !cancel.load(Ordering::Relaxed) && Instant::now() < deadline {
        let root_models_url = format!("{origin}/models");
        if let Ok(resp) = client
            .get(&root_models_url)
            .timeout(HEALTH_HTTP_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())))
            .send()
            .await
        {
            if resp.status().is_success() {
                if server_header.is_none() {
                    server_header = resp
                        .headers()
                        .get(reqwest::header::SERVER)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                }
                let body = read_bounded_text(resp).await;
                let root_models = advertised_models(&body);
                if !root_models.is_empty() {
                    models = root_models;
                    base_url = origin.clone();
                }
            }
        }
    }

    if models.is_empty() {
        return None;
    }

    // Optional read-only `/health` probe to detect Strata `loaded` status.
    let mut strata_health: Option<bool> = None;
    if !cancel.load(Ordering::Relaxed) && Instant::now() < deadline {
        let health_url = format!("{origin}/health");
        if let Ok(resp) = client
            .get(&health_url)
            .timeout(HEALTH_HTTP_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())))
            .send()
            .await
        {
            if resp.status().is_success() {
                let body = read_bounded_text(resp).await;
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
                    strata_health = strata_health_from_json(
                        &json,
                        candidate.port,
                        candidate.process_name.as_deref(),
                        server_header.as_deref(),
                        &models,
                    );
                }
            }
        }
    }

    let hint = if detected_ollama && candidate.hint_name.is_empty() {
        "Ollama"
    } else {
        candidate.hint_name.as_str()
    };
    let name = engine_name_from_hint(
        hint,
        candidate.process_name.as_deref(),
        server_header.as_deref(),
        strata_health,
    );

    // For Ollama, check `/api/ps` (read-only) so duplicate-load warnings only
    // fire for models actually resident in memory, not idle tags on disk.
    let mut loaded_models: Option<Vec<String>> = None;
    if (detected_ollama || name == "Ollama")
        && !cancel.load(Ordering::Relaxed)
        && Instant::now() < deadline
    {
        let ps_url = format!("{origin}/api/ps");
        if let Ok(resp) = client
            .get(&ps_url)
            .timeout(HEALTH_HTTP_TIMEOUT.min(deadline.saturating_duration_since(Instant::now())))
            .send()
            .await
        {
            if resp.status().is_success() {
                let body = read_bounded_text(resp).await;
                if serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|j| j.get("models").and_then(|v| v.as_array()).map(|_| ()))
                    .is_some()
                {
                    loaded_models = Some(ollama_tag_models(&body));
                }
            }
        }
    }

    Some(ProbeOutcome::Server(RunningServer {
        name,
        port: candidate.port,
        base_url,
        models,
        loaded_models,
        strata_ready: strata_health == Some(true),
        process_name: candidate.process_name.clone(),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawListener {
    ip: IpAddr,
    port: u16,
    is_wildcard: bool,
    pid: Option<u32>,
    process_name: Option<String>,
    inode: Option<u64>,
}

/// Pure parser for Linux `/proc/net/tcp` and `/proc/net/tcp6`.
#[allow(dead_code)]
fn parse_proc_net_tcp(content: &str, ipv6: bool) -> Vec<RawListener> {
    let mut out = Vec::new();
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let local = cols[1];
        let state = cols[3];
        // TCP_LISTEN == 0x0A
        if !state.eq_ignore_ascii_case("0A") {
            continue;
        }
        let inode = cols
            .get(9)
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0);
        let Some((addr_hex, port_hex)) = local.split_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        if !ipv6 {
            if addr_hex.len() != 8 {
                continue;
            }
            let Ok(raw) = u32::from_str_radix(addr_hex, 16) else {
                continue;
            };
            let ip = Ipv4Addr::from(raw.to_ne_bytes());
            if ip.is_loopback() {
                out.push(RawListener {
                    ip: IpAddr::V4(ip),
                    port,
                    is_wildcard: false,
                    pid: None,
                    process_name: None,
                    inode,
                });
            } else if ip.is_unspecified() {
                out.push(RawListener {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    is_wildcard: true,
                    pid: None,
                    process_name: None,
                    inode,
                });
            }
        } else {
            if addr_hex.len() != 32 {
                continue;
            }
            let mut bytes = [0u8; 16];
            let mut ok = true;
            for i in 0..4 {
                let start = i * 8;
                match u32::from_str_radix(&addr_hex[start..start + 8], 16) {
                    Ok(word) => bytes[i * 4..(i + 1) * 4].copy_from_slice(&word.to_ne_bytes()),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let ip = Ipv6Addr::from(bytes);
            if ip.is_unspecified() {
                // Dual-stack wildcard: probe both IPv4 and IPv6 loopback, marked
                // wildcard so same-process dual-stack listeners can deduplicate.
                out.push(RawListener {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    is_wildcard: true,
                    pid: None,
                    process_name: None,
                    inode,
                });
                out.push(RawListener {
                    ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    port,
                    is_wildcard: true,
                    pid: None,
                    process_name: None,
                    inode,
                });
            } else if ip.is_loopback() {
                out.push(RawListener {
                    ip: IpAddr::V6(ip),
                    port,
                    is_wildcard: false,
                    pid: None,
                    process_name: None,
                    inode,
                });
            } else if let Some(v4) = ip.to_ipv4_mapped() {
                if v4.is_loopback() {
                    out.push(RawListener {
                        ip: IpAddr::V4(v4),
                        port,
                        is_wildcard: false,
                        pid: None,
                        process_name: None,
                        inode,
                    });
                } else if v4.is_unspecified() {
                    out.push(RawListener {
                        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        port,
                        is_wildcard: true,
                        pid: None,
                        process_name: None,
                        inode,
                    });
                }
            }
        }
    }
    out
}

/// Pure parser for `lsof -nP -iTCP -sTCP:LISTEN -F pcn` output (macOS).
#[allow(dead_code)]
fn parse_lsof_listeners(stdout: &str) -> Vec<RawListener> {
    let mut out = Vec::new();
    let mut current_pid: Option<u32> = None;
    let mut current_cmd: Option<String> = None;
    for line in stdout.lines() {
        let Some(tag) = line.as_bytes().first().copied() else {
            continue;
        };
        let rest = &line[1..];
        match tag {
            b'p' => {
                current_pid = rest.trim().parse::<u32>().ok().filter(|&p| p > 0);
                current_cmd = None;
            }
            b'c' => {
                let cmd = rest.trim();
                current_cmd = (!cmd.is_empty()).then(|| cmd.to_string());
            }
            b'n' => {
                let endpoint = rest.split_whitespace().next().unwrap_or("");
                let Some((host, port_str)) = endpoint.rsplit_once(':') else {
                    continue;
                };
                let Ok(port) = port_str.parse::<u16>() else {
                    continue;
                };
                if port == 0 {
                    continue;
                }
                let clean_host = host.trim_start_matches('[').trim_end_matches(']');
                if clean_host == "*" {
                    out.push(RawListener {
                        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        port,
                        is_wildcard: true,
                        pid: current_pid,
                        process_name: current_cmd.clone(),
                        inode: None,
                    });
                    out.push(RawListener {
                        ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                        port,
                        is_wildcard: true,
                        pid: current_pid,
                        process_name: current_cmd.clone(),
                        inode: None,
                    });
                } else if clean_host.eq_ignore_ascii_case("localhost") {
                    out.push(RawListener {
                        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        port,
                        is_wildcard: false,
                        pid: current_pid,
                        process_name: current_cmd.clone(),
                        inode: None,
                    });
                } else if let Ok(ip) = clean_host.parse::<IpAddr>() {
                    match ip {
                        IpAddr::V4(v4) if v4.is_loopback() => {
                            out.push(RawListener {
                                ip: IpAddr::V4(v4),
                                port,
                                is_wildcard: false,
                                pid: current_pid,
                                process_name: current_cmd.clone(),
                                inode: None,
                            });
                        }
                        IpAddr::V4(v4) if v4.is_unspecified() => {
                            out.push(RawListener {
                                ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                                port,
                                is_wildcard: true,
                                pid: current_pid,
                                process_name: current_cmd.clone(),
                                inode: None,
                            });
                        }
                        IpAddr::V6(v6) if v6.is_loopback() => {
                            out.push(RawListener {
                                ip: IpAddr::V6(v6),
                                port,
                                is_wildcard: false,
                                pid: current_pid,
                                process_name: current_cmd.clone(),
                                inode: None,
                            });
                        }
                        IpAddr::V6(v6) if v6.is_unspecified() => {
                            out.push(RawListener {
                                ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                                port,
                                is_wildcard: true,
                                pid: current_pid,
                                process_name: current_cmd.clone(),
                                inode: None,
                            });
                            out.push(RawListener {
                                ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                                port,
                                is_wildcard: true,
                                pid: current_pid,
                                process_name: current_cmd.clone(),
                                inode: None,
                            });
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn linux_resolve_socket_inodes(needed: &HashSet<u64>) -> HashMap<u64, (u32, String)> {
    const MAX_PROCS: usize = 512;
    const MAX_FDS: usize = 8192;
    let mut resolved = HashMap::new();
    if needed.is_empty() {
        return resolved;
    }
    let Ok(proc_dir) = std::fs::read_dir("/proc") else {
        return resolved;
    };
    let mut scanned_procs = 0usize;
    let mut scanned_fds = 0usize;
    for entry in proc_dir.flatten() {
        if resolved.len() >= needed.len() || scanned_procs >= MAX_PROCS || scanned_fds >= MAX_FDS {
            break;
        }
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        scanned_procs += 1;
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = std::fs::read_dir(fd_dir) else {
            continue;
        };
        let mut comm_cache: Option<String> = None;
        for fd in fds.flatten() {
            if resolved.len() >= needed.len() || scanned_fds >= MAX_FDS {
                break;
            }
            scanned_fds += 1;
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let Some(inode) = target
                .to_str()
                .and_then(|s| s.strip_prefix("socket:["))
                .and_then(|s| s.strip_suffix(']'))
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if needed.contains(&inode) && !resolved.contains_key(&inode) {
                let comm = comm_cache.get_or_insert_with(|| {
                    std::fs::read_to_string(entry.path().join("comm"))
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default()
                });
                resolved.insert(inode, (pid, comm.clone()));
            }
        }
    }
    resolved
}

#[cfg(target_os = "linux")]
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    let mut listeners = Vec::new();
    let v4_ok = match std::fs::read_to_string("/proc/net/tcp") {
        Ok(v4) => {
            listeners.extend(parse_proc_net_tcp(&v4, false));
            true
        }
        Err(_) => false,
    };
    let v6_ok = match std::fs::read_to_string("/proc/net/tcp6") {
        Ok(v6) => {
            listeners.extend(parse_proc_net_tcp(&v6, true));
            true
        }
        Err(_) => false,
    };
    let needed: HashSet<u64> = listeners.iter().filter_map(|l| l.inode).collect();
    let inode_map = linux_resolve_socket_inodes(&needed);
    for listener in &mut listeners {
        if let Some((pid, comm)) = listener.inode.and_then(|i| inode_map.get(&i)) {
            listener.pid = Some(*pid);
            if !comm.is_empty() {
                listener.process_name = Some(comm.clone());
            }
        }
    }
    (listeners, !v4_ok || !v6_ok)
}

#[cfg(target_os = "macos")]
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return (Vec::new(), true);
    };
    // Drain stdout concurrently on a helper thread so a large listener table
    // can never fill the OS pipe buffer and deadlock `try_wait()`.
    let Some(mut stdout_pipe) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return (Vec::new(), true);
    };
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let exited_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = reader.join().unwrap_or_default();
    let Some(status) = exited_status else {
        return (Vec::new(), true);
    };
    if stdout.is_empty() && !status.success() {
        return (Vec::new(), true);
    }
    let text = String::from_utf8_lossy(&stdout);
    (parse_lsof_listeners(&text), false)
}

#[cfg(windows)]
fn process_name_for_pid(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return None;
    }
    // SAFETY: Win32 handle opened with limited query rights and always closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
}

#[cfg(windows)]
fn fetch_windows_tcp_table(family: u32) -> Option<(Vec<u32>, usize)> {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER,
    };
    let mut size: u32 = 0;
    for _ in 0..3 {
        if size == 0 {
            // SAFETY: Sizing query with null buffer per Win32 GetExtendedTcpTable API.
            let rc = unsafe {
                GetExtendedTcpTable(
                    None,
                    &mut size,
                    false,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if (rc != ERROR_INSUFFICIENT_BUFFER.0 && rc != 0) || size == 0 {
                return None;
            }
        }
        let mut buf = vec![0u32; (size as usize + 64).div_ceil(std::mem::size_of::<u32>())];
        let mut actual = (buf.len() * std::mem::size_of::<u32>()) as u32;
        // SAFETY: Buffer is u32-aligned and `actual` matches its exact byte size.
        let rc2 = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut actual,
                false,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if rc2 == 0 && (actual as usize) >= std::mem::size_of::<u32>() {
            return Some((buf, actual as usize));
        }
        if rc2 == ERROR_INSUFFICIENT_BUFFER.0 && actual > 0 {
            size = actual;
            continue;
        }
        return None;
    }
    None
}

#[cfg(windows)]
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    use windows::Win32::NetworkManagement::IpHelper::{
        MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    let mut out = Vec::new();
    let mut pid_names: HashMap<u32, Option<String>> = HashMap::new();

    // IPv4 listeners
    let v4_ok = if let Some((buf, actual)) = fetch_windows_tcp_table(u32::from(AF_INET.0)) {
        // SAFETY: Buffer is u32-aligned and size-checked; rows follow dwNumEntries.
        unsafe {
            let table = &*(buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>());
            let count = table.dwNumEntries as usize;
            let max_rows = actual.saturating_sub(std::mem::size_of::<u32>())
                / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
            for row in rows {
                let ip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                if port == 0 {
                    continue;
                }
                let pid = (row.dwOwningPid != 0).then_some(row.dwOwningPid);
                let proc_name = pid_names
                    .entry(row.dwOwningPid)
                    .or_insert_with(|| process_name_for_pid(row.dwOwningPid))
                    .clone();
                if ip.is_loopback() {
                    out.push(RawListener {
                        ip: IpAddr::V4(ip),
                        port,
                        is_wildcard: false,
                        pid,
                        process_name: proc_name,
                        inode: None,
                    });
                } else if ip.is_unspecified() {
                    out.push(RawListener {
                        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        port,
                        is_wildcard: true,
                        pid,
                        process_name: proc_name,
                        inode: None,
                    });
                }
            }
        }
        true
    } else {
        false
    };

    // IPv6 listeners
    let v6_ok = if let Some((buf, actual)) = fetch_windows_tcp_table(u32::from(AF_INET6.0)) {
        // SAFETY: Buffer is u32-aligned and size-checked; rows follow dwNumEntries.
        unsafe {
            let table = &*(buf.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>());
            let count = table.dwNumEntries as usize;
            let max_rows = actual.saturating_sub(std::mem::size_of::<u32>())
                / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
            for row in rows {
                let ip = Ipv6Addr::from(row.ucLocalAddr);
                let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                if port == 0 {
                    continue;
                }
                let pid = (row.dwOwningPid != 0).then_some(row.dwOwningPid);
                let proc_name = pid_names
                    .entry(row.dwOwningPid)
                    .or_insert_with(|| process_name_for_pid(row.dwOwningPid))
                    .clone();
                if ip.is_loopback() {
                    out.push(RawListener {
                        ip: IpAddr::V6(ip),
                        port,
                        is_wildcard: false,
                        pid,
                        process_name: proc_name,
                        inode: None,
                    });
                } else if ip.is_unspecified() {
                    out.push(RawListener {
                        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        port,
                        is_wildcard: true,
                        pid,
                        process_name: proc_name.clone(),
                        inode: None,
                    });
                    out.push(RawListener {
                        ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                        port,
                        is_wildcard: true,
                        pid,
                        process_name: proc_name,
                        inode: None,
                    });
                }
            }
        }
        true
    } else {
        false
    };

    (out, !v4_ok || !v6_ok)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    (Vec::new(), true)
}

fn collect_candidates(os_listeners: Vec<RawListener>) -> (Vec<CandidatePort>, bool) {
    // 1. Collect excluded `(ip, port)` endpoints from live OS listeners FIRST
    // so excluded non-LLM processes on well-known ports are never probed.
    let mut excluded_targets: HashSet<(IpAddr, u16)> = HashSet::new();
    for listener in &os_listeners {
        if is_excluded_process(listener.process_name.as_deref()) {
            excluded_targets.insert((listener.ip, listener.port));
            if listener.is_wildcard {
                excluded_targets.insert((IpAddr::V4(Ipv4Addr::LOCALHOST), listener.port));
                excluded_targets.insert((IpAddr::V6(Ipv6Addr::LOCALHOST), listener.port));
            }
        }
    }

    let mut map: BTreeMap<(u16, IpAddr), CandidatePort> = BTreeMap::new();

    for &(port, hint) in KNOWN_PORTS {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        if is_excluded_port(port) || excluded_targets.contains(&(ip, port)) {
            continue;
        }
        map.insert(
            (port, ip),
            CandidatePort {
                ip,
                port,
                is_wildcard: false,
                pid: None,
                hint_name: hint.to_string(),
                process_name: None,
                priority: 0,
            },
        );
    }

    for listener in os_listeners {
        if is_excluded_port(listener.port)
            || is_excluded_process(listener.process_name.as_deref())
            || excluded_targets.contains(&(listener.ip, listener.port))
        {
            continue;
        }
        let hint = known_port_hint(listener.port).unwrap_or("");
        let priority = if known_port_hint(listener.port).is_some() {
            0
        } else {
            1
        };
        map.entry((listener.port, listener.ip))
            .and_modify(|existing| {
                if existing.process_name.is_none() {
                    existing.process_name = listener.process_name.clone();
                }
                if existing.pid.is_none() {
                    existing.pid = listener.pid;
                }
                existing.is_wildcard |= listener.is_wildcard;
            })
            .or_insert(CandidatePort {
                ip: listener.ip,
                port: listener.port,
                is_wildcard: listener.is_wildcard,
                pid: listener.pid,
                hint_name: hint.to_string(),
                process_name: listener.process_name,
                priority,
            });
    }

    let mut list: Vec<CandidatePort> = map.into_values().collect();
    list.sort_by_key(|c| (c.priority, c.port, c.ip.is_ipv6(), c.ip));
    let truncated = list.len() > MAX_CANDIDATE_PORTS;
    list.truncate(MAX_CANDIDATE_PORTS);
    (list, truncated)
}

/// Discover all running local model servers (known engines and unknown/custom
/// OpenAI-compatible servers on any loopback port) plus auth-required servers.
///
/// Bounded by concurrency (8), per-probe timeout (2s), overall budget (10s),
/// and optional cancellation token. Call off the UI thread.
#[must_use]
pub fn discover_running_servers(cancel: Option<&Arc<AtomicBool>>) -> ServerDiscoveryReport {
    let cancel_flag = cancel
        .cloned()
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    if cancel_flag.load(Ordering::Relaxed) {
        return ServerDiscoveryReport {
            cancelled: true,
            cancelled_or_timed_out: true,
            ..ServerDiscoveryReport::default()
        };
    }
    let deadline = Instant::now() + DEFAULT_SCAN_BUDGET;
    let (os_listeners, enum_incomplete) = enumerate_os_listeners();
    let (candidates, truncated) = collect_candidates(os_listeners);
    discover_candidates(
        candidates,
        enum_incomplete || truncated,
        cancel_flag,
        deadline,
    )
}

#[derive(Debug, Clone)]
struct ProbedRecord {
    candidate: CandidatePort,
    outcome: ProbeOutcome,
}

fn same_dual_stack_wildcard(a: &ProbedRecord, b: &ProbedRecord) -> bool {
    if a.candidate.port != b.candidate.port
        || !a.candidate.is_wildcard
        || !b.candidate.is_wildcard
        || a.candidate.ip == b.candidate.ip
    {
        return false;
    }
    // Only deduplicate IPv4/IPv6 wildcard bindings when both report the exact
    // same OS PID; matching model lists or process names without a PID does not
    // prove both sockets belong to a single process.
    matches!((a.candidate.pid, b.candidate.pid), (Some(p1), Some(p2)) if p1 == p2)
}

fn discover_candidates(
    candidates: Vec<CandidatePort>,
    scan_incomplete: bool,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
) -> ServerDiscoveryReport {
    let Some(client) = build_loopback_probe_client() else {
        return ServerDiscoveryReport {
            scan_incomplete: true,
            ..ServerDiscoveryReport::default()
        };
    };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ServerDiscoveryReport {
            scan_incomplete: true,
            ..ServerDiscoveryReport::default()
        };
    };

    rt.block_on(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PROBES));
        let results: Arc<Mutex<Vec<ProbedRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let mut handles = Vec::with_capacity(candidates.len());

        for candidate in candidates {
            if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                break;
            }
            let sem_c = sem.clone();
            let client_c = client.clone();
            let cancel_c = cancel.clone();
            let results_c = results.clone();
            handles.push(tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire().await else {
                    return;
                };
                if let Some(outcome) =
                    probe_candidate(&client_c, &candidate, &cancel_c, deadline).await
                {
                    if let Ok(mut guard) = results_c.lock() {
                        guard.push(ProbedRecord { candidate, outcome });
                    }
                }
            }));
        }

        for handle in handles {
            let _ = handle.await;
        }

        let mut items = results
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        // Deterministic ordering: port ascending, IPv4 before IPv6, exact IP ascending.
        items.sort_by_key(|r| (r.candidate.port, r.candidate.ip.is_ipv6(), r.candidate.ip));

        // Deduplicate by exact normalized base_url, collapsing IPv6 into IPv4
        // ONLY when both listeners belong to the same dual-stack wildcard process.
        let mut kept: Vec<ProbedRecord> = Vec::new();
        let mut seen_server_urls: HashSet<String> = HashSet::new();
        let mut seen_auth_urls: HashSet<String> = HashSet::new();

        for rec in items {
            if kept.iter().any(|prev| same_dual_stack_wildcard(prev, &rec)) {
                continue;
            }
            match &rec.outcome {
                ProbeOutcome::Server(s) => {
                    let key = s.base_url.to_ascii_lowercase();
                    if seen_server_urls.insert(key) {
                        kept.push(rec);
                    }
                }
                ProbeOutcome::AuthRequired(a) => {
                    let key = a.base_url.to_ascii_lowercase();
                    if !seen_server_urls.contains(&key) && seen_auth_urls.insert(key) {
                        kept.push(rec);
                    }
                }
            }
        }

        let mut servers = Vec::new();
        let mut auth_required = Vec::new();
        for rec in kept {
            match rec.outcome {
                ProbeOutcome::Server(s) => servers.push(s),
                ProbeOutcome::AuthRequired(a) => {
                    let key = a.base_url.to_ascii_lowercase();
                    if !seen_server_urls.contains(&key) {
                        auth_required.push(a);
                    }
                }
            }
        }

        let cancelled = cancel.load(Ordering::Relaxed);
        let timed_out = !cancelled && Instant::now() >= deadline;
        ServerDiscoveryReport {
            servers,
            auth_required,
            scan_incomplete: scan_incomplete || timed_out,
            cancelled,
            timed_out,
            cancelled_or_timed_out: cancelled || timed_out,
        }
    })
}

/// Convenience wrapper returning all confirmed running servers.
/// Callers keep it off the UI thread.
#[must_use]
pub fn find_running_servers() -> Vec<RunningServer> {
    discover_running_servers(None).servers
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn catalogue_keeps_exact_advertised_ids_skips_blanks_and_caps_count() {
        let body = r#"{"data":[{"id":"qwen3:8b"},{"id":"nomic-embed-text:latest"},{"id":""},{"id":"llama3.2"},{"id":"qwen3:8b"}]}"#;
        assert_eq!(
            advertised_models(body),
            vec!["qwen3:8b", "nomic-embed-text:latest", "llama3.2"]
        );
        assert!(advertised_models("not json").is_empty());
        assert!(advertised_models(r#"{"data":[]}"#).is_empty());
        assert!(advertised_models(r#"{"hello":"world"}"#).is_empty());

        // Cap extreme model counts so huge responses cannot blow up UI memory.
        let many: Vec<String> = (0..250).map(|i| format!(r#"{{"id":"m-{i}"}}"#)).collect();
        let big_body = format!(r#"{{"data":[{}]}}"#, many.join(","));
        assert_eq!(advertised_models(&big_body).len(), MAX_MODELS_PER_SERVER);
    }

    #[test]
    fn safe_model_display_name_hides_paths_urls_and_control_chars() {
        assert_eq!(
            safe_model_display_name(r"C:\Users\alice\models\qwen3-8b.gguf"),
            "qwen3-8b.gguf"
        );
        assert_eq!(
            safe_model_display_name("/home/alice/private/gemma-12b.gguf"),
            "gemma-12b.gguf"
        );
        assert_eq!(
            safe_model_display_name("https://internal.corp/secret/model-v1?token=abc"),
            "model-v1"
        );
        assert_eq!(
            safe_model_display_name("mlx-community/Qwen3-8B-4bit"),
            "mlx-community/Qwen3-8B-4bit"
        );
        assert_eq!(safe_model_display_name("qwen3:8b\n\r"), "qwen3:8b");
    }

    #[test]
    fn ollama_tags_parser_extracts_unique_models() {
        let body = r#"{"models":[{"name":"gemma4:12b"},{"model":"qwen3:30b"},{"name":""}]}"#;
        assert_eq!(ollama_tag_models(body), vec!["gemma4:12b", "qwen3:30b"]);
    }

    #[test]
    fn current_server_distinguishes_loopback_addresses_on_same_port() {
        let server = RunningServer {
            name: "Ollama".into(),
            port: 11434,
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec!["qwen3:8b".into(), "llama3.2".into()],
            loaded_models: None,
            strata_ready: false,
            process_name: None,
        };
        assert!(server.is_current("http://localhost:11434/v1/", "llama3.2"));
        assert!(!server.is_current("http://[::1]:11434/v1", "llama3.2"));
        assert!(!server.is_current("http://127.0.0.2:11434/v1", "llama3.2"));
        assert!(!server.is_current("http://127.0.0.1:11434/v1", "gemma"));
        assert!(!server.is_current("http://127.0.0.1:8080/v1", "llama3.2"));
        assert_eq!(server.pick_model("llama3.2"), "llama3.2");
        assert_eq!(server.pick_model("gemma"), "qwen3:8b");
    }

    #[test]
    fn proc_net_tcp_parser_preserves_exact_loopback_ips_inodes_and_skips_lan() {
        let lo_v4 = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
        let lo2_v4 = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 2]));
        let lan_v4 = format!("{:08X}", u32::from_ne_bytes([192, 168, 0, 5]));
        let tcp4 = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
               0: {lo_v4}:23A3 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 111\n\
               1: {lo2_v4}:23A3 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 222\n\
               2: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 333\n\
               3: {lan_v4}:23A4 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 444\n\
               4: {lo_v4}:23A5 00000000:0000 01 00000000:00000000 00:00000000 00000000  1000 0 555\n"
        );
        let parsed4 = parse_proc_net_tcp(&tcp4, false);
        assert_eq!(parsed4.len(), 3);
        assert_eq!(parsed4[0].ip, IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(parsed4[0].inode, Some(111));
        assert_eq!(parsed4[1].ip, IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));
        assert_eq!(parsed4[1].inode, Some(222));
        assert_eq!(parsed4[2].port, 0x1F90); // 8080
        assert!(parsed4[2].is_wildcard);

        let lo_v6_word3 = format!("{:08X}", u32::from_ne_bytes([0, 0, 0, 1]));
        let tcp6 = format!(
            "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode\n\
               0: 000000000000000000000000{lo_v6_word3}:23A6 00000000000000000000000000000000:0000 0A 0:0 0:0 0 1000 0 666\n"
        );
        let parsed6 = parse_proc_net_tcp(&tcp6, true);
        assert_eq!(parsed6.len(), 1);
        assert_eq!(parsed6[0].port, 0x23A6);
        assert_eq!(parsed6[0].ip, IpAddr::V6(Ipv6Addr::LOCALHOST));
        assert_eq!(parsed6[0].inode, Some(666));
    }

    #[test]
    fn excluded_process_on_known_port_is_excluded_before_merging_known_ports() {
        let listeners = vec![RawListener {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 8080,
            is_wildcard: false,
            pid: Some(42),
            process_name: Some("chrome.exe".into()),
            inode: None,
        }];
        let (candidates, truncated) = collect_candidates(listeners);
        assert!(!truncated);
        assert!(
            !candidates
                .iter()
                .any(|c| c.port == 8080 && c.ip == IpAddr::V4(Ipv4Addr::LOCALHOST)),
            "excluded process on known port 8080 must never be probed"
        );
    }

    #[test]
    fn candidate_truncation_marks_scan_incomplete() {
        let listeners: Vec<RawListener> = (20000..20100)
            .map(|port| RawListener {
                ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                is_wildcard: false,
                pid: None,
                process_name: Some("custom".into()),
                inode: None,
            })
            .collect();
        let (candidates, truncated) = collect_candidates(listeners);
        assert_eq!(candidates.len(), MAX_CANDIDATE_PORTS);
        assert!(truncated);
    }

    #[test]
    fn html_401_on_known_port_and_generic_health_loaded_are_rejected() {
        assert!(!looks_like_model_api_auth(
            Some("text/html; charset=utf-8"),
            None,
            "<html><body>Login</body></html>",
            8080,
            None,
            None,
        ));
        assert!(looks_like_model_api_auth(
            Some("application/json"),
            Some("Bearer"),
            r#"{"error":"unauthorized"}"#,
            19444,
            None,
            None,
        ));
        // Unrelated server on port 9999 returning `{"loaded": true}` is NOT Strata.
        let generic = serde_json::json!({"loaded": true});
        assert_eq!(
            strata_health_from_json(&generic, 9999, Some("python"), None, &["qwen3".into()]),
            None
        );
        assert_eq!(
            strata_health_from_json(&generic, 8090, None, None, &["inkling-2-mini-sq-10".into()]),
            Some(true)
        );
    }

    #[test]
    fn lsof_parser_extracts_loopback_pid_and_wildcard_with_process_names() {
        let sample = "\
p1234
cmy-custom-llm
n127.0.0.1:9123
n127.0.0.2:9123
n[::1]:9124
n192.168.0.10:9125
p5678
collama
n*:11434
";
        let parsed = parse_lsof_listeners(sample);
        assert!(parsed.iter().any(|l| l.port == 9123
            && l.ip == IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))
            && l.pid == Some(1234)
            && l.process_name.as_deref() == Some("my-custom-llm")));
        assert!(parsed.iter().any(|l| l.port == 9123
            && l.ip == IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
            && l.pid == Some(1234)));
        assert!(parsed.iter().any(|l| l.port == 9124
            && l.ip == IpAddr::V6(Ipv6Addr::LOCALHOST)
            && l.process_name.as_deref() == Some("my-custom-llm")));
        assert!(!parsed.iter().any(|l| l.port == 9125));
        assert!(parsed.iter().any(|l| l.port == 11434
            && l.is_wildcard
            && l.pid == Some(5678)
            && l.process_name.as_deref() == Some("ollama")));
    }

    #[test]
    fn unknown_compatible_server_on_arbitrary_port_is_discovered() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v1/models") {
                    r#"{"data":[{"id":"deepseek-custom-v4"}]}"#
                } else {
                    r#"{"status":"ok"}"#
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let report = discover_candidates(
            vec![CandidatePort {
                ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                is_wildcard: false,
                pid: None,
                hint_name: String::new(),
                process_name: Some("mystery-engine".into()),
                priority: 1,
            }],
            false,
            Arc::new(AtomicBool::new(false)),
            Instant::now() + Duration::from_secs(5),
        );
        assert_eq!(report.servers.len(), 1);
        assert!(report.auth_required.is_empty());
        assert_eq!(report.servers[0].port, port);
        assert_eq!(report.servers[0].name, "");
        assert_eq!(report.servers[0].models, vec!["deepseek-custom-v4"]);
        assert_eq!(
            report.servers[0].base_url,
            format!("http://127.0.0.1:{port}/v1")
        );
    }

    #[test]
    fn independent_ipv4_and_ipv6_servers_on_same_port_stay_separate() {
        let v4_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = v4_listener.local_addr().unwrap().port();
        let Ok(v6_listener) = std::net::TcpListener::bind(format!("[::1]:{port}")) else {
            // Host without IPv6 loopback — skip live dual-bind portion gracefully.
            return;
        };
        std::thread::spawn(move || {
            for stream in v4_listener.incoming().take(4) {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v1/models") {
                    r#"{"data":[{"id":"open-v4-model"}]}"#
                } else {
                    r#"{"status":"ok"}"#
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        std::thread::spawn(move || {
            for stream in v6_listener.incoming().take(4) {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"error":"unauthorized"}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let report = discover_candidates(
            vec![
                CandidatePort {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    is_wildcard: false,
                    pid: Some(100),
                    hint_name: String::new(),
                    process_name: Some("open-v4".into()),
                    priority: 1,
                },
                CandidatePort {
                    ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    port,
                    is_wildcard: false,
                    pid: Some(200),
                    hint_name: String::new(),
                    process_name: Some("auth-v6".into()),
                    priority: 1,
                },
            ],
            false,
            Arc::new(AtomicBool::new(false)),
            Instant::now() + Duration::from_secs(5),
        );
        assert_eq!(report.servers.len(), 1);
        assert_eq!(
            report.servers[0].base_url,
            format!("http://127.0.0.1:{port}/v1")
        );
        assert_eq!(report.auth_required.len(), 1);
        assert_eq!(
            report.auth_required[0].base_url,
            format!("http://[::1]:{port}/v1")
        );
    }

    #[test]
    fn auth_required_server_is_reported_separately_and_non_llm_http_is_ignored() {
        let auth_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let auth_port = auth_listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in auth_listener.incoming().take(3) {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"error":"unauthorized"}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let html_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let html_port = html_listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in html_listener.incoming().take(3) {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = "<html><body>Hello dashboard</body></html>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let report = discover_candidates(
            vec![
                CandidatePort {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port: auth_port,
                    is_wildcard: false,
                    pid: None,
                    hint_name: String::new(),
                    process_name: Some("guarded-llm".into()),
                    priority: 1,
                },
                CandidatePort {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port: html_port,
                    is_wildcard: false,
                    pid: None,
                    hint_name: String::new(),
                    process_name: Some("web-app".into()),
                    priority: 1,
                },
            ],
            false,
            Arc::new(AtomicBool::new(false)),
            Instant::now() + Duration::from_secs(5),
        );
        assert!(report.servers.is_empty());
        assert_eq!(report.auth_required.len(), 1);
        assert_eq!(report.auth_required[0].port, auth_port);
        assert_eq!(
            report.auth_required[0].base_url,
            format!("http://127.0.0.1:{auth_port}/v1")
        );
    }

    #[test]
    fn unknown_pid_ipv4_and_ipv6_wildcard_servers_are_not_merged() {
        let make = |ip: IpAddr, pid: Option<u32>| ProbedRecord {
            candidate: CandidatePort {
                ip,
                port: 19999,
                is_wildcard: true,
                pid,
                hint_name: String::new(),
                process_name: Some("llama-server".into()),
                priority: 1,
            },
            outcome: ProbeOutcome::Server(RunningServer {
                name: "llama.cpp".into(),
                port: 19999,
                base_url: format!("{}/v1", loopback_origin(ip, 19999)),
                models: vec!["same-model".into()],
                loaded_models: None,
                strata_ready: false,
                process_name: Some("llama-server".into()),
            }),
        };
        let v4_unknown = make(IpAddr::V4(Ipv4Addr::LOCALHOST), None);
        let v6_unknown = make(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), None);
        assert!(
            !same_dual_stack_wildcard(&v4_unknown, &v6_unknown),
            "unknown-PID IPv4/IPv6 listeners must NOT be merged by heuristic"
        );
        let v4_same = make(IpAddr::V4(Ipv4Addr::LOCALHOST), Some(4242));
        let v6_same = make(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), Some(4242));
        assert!(same_dual_stack_wildcard(&v4_same, &v6_same));
        let v6_other = make(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), Some(4343));
        assert!(!same_dual_stack_wildcard(&v4_same, &v6_other));
    }
}
