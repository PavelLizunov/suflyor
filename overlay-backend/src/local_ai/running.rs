//! Universal loopback discovery for local model servers on Windows, macOS,
//! and Linux: enumerates live local listening TCP sockets (IPv4 and IPv6) plus
//! well-known ports, probes read-only model listing endpoints strictly over
//! loopback (no proxy, no redirects, no credentials, no generation requests),
//! and discovers both recognized engines (Strata, Basalt, PolyStrata, Maya,
//! Ollama, LM Studio, llama.cpp, llama-swap, vLLM, SGLang, TabbyAPI, MLX…) and
//! any unknown ("other") OpenAI-compatible server on any port.

use std::collections::{BTreeMap, HashSet};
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

/// A local model server that confirmed compatibility on a loopback port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    /// Recognizable engine display name ("Ollama", "LM Studio", "Strata",
    /// "Basalt", "PolyStrata", "llama.cpp", "vLLM", "MLX"…), or empty for any
    /// unknown/custom compatible server (UI displays "Compatible server").
    pub name: String,
    pub port: u16,
    pub base_url: String,
    /// Every nonempty model ID advertised by this endpoint.
    pub models: Vec<String>,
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
    /// True when OS socket enumeration was restricted or unavailable; fallback
    /// probing of well-known ports still ran.
    pub scan_incomplete: bool,
    /// True when the scan exited early because of cancellation or total timeout.
    pub cancelled_or_timed_out: bool,
}

impl RunningServer {
    /// The local provider already points at this server and at a model it
    /// serves.
    #[must_use]
    pub fn is_current(&self, base_url: &str, model: &str) -> bool {
        let same_url = super::is_loopback_v1_on_port(base_url, &self.port.to_string())
            || base_url
                .trim()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(self.base_url.trim().trim_end_matches('/'));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum LoopbackFamily {
    V4,
    V6,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidatePort {
    port: u16,
    family: LoopbackFamily,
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
        let trimmed = id.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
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
        let Some(trimmed) = id.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn looks_like_model_api_auth(
    content_type: Option<&str>,
    www_auth: Option<&str>,
    body: &str,
    port: u16,
) -> bool {
    if known_port_hint(port).is_some() {
        return true;
    }
    if www_auth
        .map(|v| v.to_ascii_lowercase())
        .is_some_and(|v| v.contains("bearer"))
    {
        return true;
    }
    if content_type
        .map(|v| v.to_ascii_lowercase())
        .is_some_and(|v| v.contains("json"))
    {
        return true;
    }
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .is_some_and(|v| v.get("error").is_some() || v.get("detail").is_some())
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

fn loopback_origin(family: LoopbackFamily, port: u16) -> String {
    match family {
        LoopbackFamily::V4 => format!("http://127.0.0.1:{port}"),
        LoopbackFamily::V6 => format!("http://[::1]:{port}"),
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

    let origin = loopback_origin(candidate.family, candidate.port);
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
                )
            {
                let name = engine_name_from_hint(
                    &candidate.hint_name,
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
                    strata_health = json.get("loaded").and_then(serde_json::Value::as_bool);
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

    Some(ProbeOutcome::Server(RunningServer {
        name,
        port: candidate.port,
        base_url,
        models,
        strata_ready: strata_health == Some(true),
        process_name: candidate.process_name.clone(),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawListener {
    port: u16,
    family: LoopbackFamily,
    process_name: Option<String>,
}

/// Pure parser for Linux `/proc/net/tcp` and `/proc/net/tcp6`.
#[allow(dead_code)]
fn parse_proc_net_tcp(content: &str, ipv6: bool) -> Vec<RawListener> {
    let mut out = Vec::new();
    for line in content.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let Some(_slot) = cols.next() else { continue };
        let Some(local) = cols.next() else { continue };
        let Some(_remote) = cols.next() else { continue };
        let Some(state) = cols.next() else { continue };
        // TCP_LISTEN == 0x0A
        if !state.eq_ignore_ascii_case("0A") {
            continue;
        }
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
            let ip = std::net::Ipv4Addr::from(raw.to_ne_bytes());
            if ip.is_loopback() || ip.is_unspecified() {
                out.push(RawListener {
                    port,
                    family: LoopbackFamily::V4,
                    process_name: None,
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
            let ip = std::net::Ipv6Addr::from(bytes);
            if ip.is_unspecified() {
                // Dual-stack wildcard: prefer IPv4 loopback first and also allow IPv6.
                out.push(RawListener {
                    port,
                    family: LoopbackFamily::V4,
                    process_name: None,
                });
                out.push(RawListener {
                    port,
                    family: LoopbackFamily::V6,
                    process_name: None,
                });
            } else if ip.is_loopback() {
                out.push(RawListener {
                    port,
                    family: LoopbackFamily::V6,
                    process_name: None,
                });
            } else if let Some(v4) = ip.to_ipv4_mapped() {
                if v4.is_loopback() || v4.is_unspecified() {
                    out.push(RawListener {
                        port,
                        family: LoopbackFamily::V4,
                        process_name: None,
                    });
                }
            }
        }
    }
    out
}

/// Pure parser for `lsof -nP -iTCP -sTCP:LISTEN -F cn` output (macOS).
#[allow(dead_code)]
fn parse_lsof_listeners(stdout: &str) -> Vec<RawListener> {
    let mut out = Vec::new();
    let mut current_cmd: Option<String> = None;
    for line in stdout.lines() {
        let Some(tag) = line.as_bytes().first().copied() else {
            continue;
        };
        let rest = &line[1..];
        match tag {
            b'p' => {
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
                        port,
                        family: LoopbackFamily::V4,
                        process_name: current_cmd.clone(),
                    });
                    out.push(RawListener {
                        port,
                        family: LoopbackFamily::V6,
                        process_name: current_cmd.clone(),
                    });
                } else if clean_host.eq_ignore_ascii_case("localhost") {
                    out.push(RawListener {
                        port,
                        family: LoopbackFamily::V4,
                        process_name: current_cmd.clone(),
                    });
                } else if let Ok(ip) = clean_host.parse::<std::net::IpAddr>() {
                    match ip {
                        std::net::IpAddr::V4(v4) if v4.is_loopback() || v4.is_unspecified() => {
                            out.push(RawListener {
                                port,
                                family: LoopbackFamily::V4,
                                process_name: current_cmd.clone(),
                            });
                        }
                        std::net::IpAddr::V6(v6) if v6.is_loopback() => {
                            out.push(RawListener {
                                port,
                                family: LoopbackFamily::V6,
                                process_name: current_cmd.clone(),
                            });
                        }
                        std::net::IpAddr::V6(v6) if v6.is_unspecified() => {
                            out.push(RawListener {
                                port,
                                family: LoopbackFamily::V4,
                                process_name: current_cmd.clone(),
                            });
                            out.push(RawListener {
                                port,
                                family: LoopbackFamily::V6,
                                process_name: current_cmd.clone(),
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
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    let mut listeners = Vec::new();
    let mut ok_any = false;
    if let Ok(v4) = std::fs::read_to_string("/proc/net/tcp") {
        listeners.extend(parse_proc_net_tcp(&v4, false));
        ok_any = true;
    }
    if let Ok(v6) = std::fs::read_to_string("/proc/net/tcp6") {
        listeners.extend(parse_proc_net_tcp(&v6, true));
        ok_any = true;
    }
    (listeners, !ok_any)
}

#[cfg(target_os = "macos")]
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "cn"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return (Vec::new(), true);
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return (Vec::new(), true);
            }
        }
    }
    let Ok(output) = child.wait_with_output() else {
        return (Vec::new(), true);
    };
    if output.stdout.is_empty() && !output.status.success() {
        return (Vec::new(), true);
    }
    let text = String::from_utf8_lossy(&output.stdout);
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
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    let mut out = Vec::new();
    let mut pid_names: std::collections::HashMap<u32, Option<String>> =
        std::collections::HashMap::new();
    let mut any_ok = false;

    // IPv4 listeners
    let mut size: u32 = 0;
    // SAFETY: Standard two-call GetExtendedTcpTable buffer sizing pattern.
    let rc = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            false,
            u32::from(AF_INET.0),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if (rc == ERROR_INSUFFICIENT_BUFFER.0 || rc == 0) && size > 0 {
        let mut buf = vec![0u32; (size as usize + 64).div_ceil(std::mem::size_of::<u32>())];
        let mut actual = (buf.len() * std::mem::size_of::<u32>()) as u32;
        let rc2 = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut actual,
                false,
                u32::from(AF_INET.0),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if rc2 == 0 && (actual as usize) >= std::mem::size_of::<u32>() {
            any_ok = true;
            // SAFETY: Buffer is u32-aligned and size-checked; rows follow dwNumEntries.
            unsafe {
                let table = &*(buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>());
                let count = table.dwNumEntries as usize;
                let max_rows = (actual as usize).saturating_sub(std::mem::size_of::<u32>())
                    / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
                let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
                for row in rows {
                    let ip = std::net::Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                    let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                    if port != 0 && (ip.is_loopback() || ip.is_unspecified()) {
                        let proc_name = pid_names
                            .entry(row.dwOwningPid)
                            .or_insert_with(|| process_name_for_pid(row.dwOwningPid))
                            .clone();
                        out.push(RawListener {
                            port,
                            family: LoopbackFamily::V4,
                            process_name: proc_name,
                        });
                    }
                }
            }
        }
    }

    // IPv6 listeners
    let mut size6: u32 = 0;
    let rc6 = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size6,
            false,
            u32::from(AF_INET6.0),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if (rc6 == ERROR_INSUFFICIENT_BUFFER.0 || rc6 == 0) && size6 > 0 {
        let mut buf = vec![0u32; (size6 as usize + 64).div_ceil(std::mem::size_of::<u32>())];
        let mut actual = (buf.len() * std::mem::size_of::<u32>()) as u32;
        let rc6_2 = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut actual,
                false,
                u32::from(AF_INET6.0),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if rc6_2 == 0 && (actual as usize) >= std::mem::size_of::<u32>() {
            any_ok = true;
            // SAFETY: Buffer is u32-aligned and size-checked; rows follow dwNumEntries.
            unsafe {
                let table = &*(buf.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>());
                let count = table.dwNumEntries as usize;
                let max_rows = (actual as usize).saturating_sub(std::mem::size_of::<u32>())
                    / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
                let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
                for row in rows {
                    let ip = std::net::Ipv6Addr::from(row.ucLocalAddr);
                    let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                    if port == 0 {
                        continue;
                    }
                    let proc_name = pid_names
                        .entry(row.dwOwningPid)
                        .or_insert_with(|| process_name_for_pid(row.dwOwningPid))
                        .clone();
                    if ip.is_loopback() {
                        out.push(RawListener {
                            port,
                            family: LoopbackFamily::V6,
                            process_name: proc_name,
                        });
                    } else if ip.is_unspecified() {
                        out.push(RawListener {
                            port,
                            family: LoopbackFamily::V4,
                            process_name: proc_name.clone(),
                        });
                        out.push(RawListener {
                            port,
                            family: LoopbackFamily::V6,
                            process_name: proc_name,
                        });
                    }
                }
            }
        }
    }

    (out, !any_ok)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn enumerate_os_listeners() -> (Vec<RawListener>, bool) {
    (Vec::new(), true)
}

fn collect_candidates(os_listeners: Vec<RawListener>) -> Vec<CandidatePort> {
    // Key by (port, family) while keeping V4 ahead of V6 on the same port.
    let mut map: BTreeMap<(u16, u8), CandidatePort> = BTreeMap::new();

    for &(port, hint) in KNOWN_PORTS {
        if is_excluded_port(port) {
            continue;
        }
        map.insert(
            (port, 0),
            CandidatePort {
                port,
                family: LoopbackFamily::V4,
                hint_name: hint.to_string(),
                process_name: None,
                priority: 0,
            },
        );
    }

    for listener in os_listeners {
        if is_excluded_port(listener.port) || is_excluded_process(listener.process_name.as_deref())
        {
            continue;
        }
        let fam_key = match listener.family {
            LoopbackFamily::V4 => 0,
            LoopbackFamily::V6 => 1,
        };
        let hint = known_port_hint(listener.port).unwrap_or("");
        let priority = if known_port_hint(listener.port).is_some() {
            0
        } else {
            1
        };
        map.entry((listener.port, fam_key))
            .and_modify(|existing| {
                if existing.process_name.is_none() {
                    existing.process_name = listener.process_name.clone();
                }
            })
            .or_insert(CandidatePort {
                port: listener.port,
                family: listener.family,
                hint_name: hint.to_string(),
                process_name: listener.process_name,
                priority,
            });
    }

    let mut list: Vec<CandidatePort> = map.into_values().collect();
    list.sort_by_key(|c| (c.priority, c.port, matches!(c.family, LoopbackFamily::V6)));
    list.truncate(MAX_CANDIDATE_PORTS);
    list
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
    let deadline = Instant::now() + DEFAULT_SCAN_BUDGET;
    let (os_listeners, scan_incomplete) = enumerate_os_listeners();
    let candidates = collect_candidates(os_listeners);
    discover_candidates(candidates, scan_incomplete, cancel_flag, deadline)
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
        let results: Arc<Mutex<Vec<(u16, ProbeOutcome)>>> = Arc::new(Mutex::new(Vec::new()));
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
                        guard.push((candidate.port, outcome));
                    }
                }
            }));
        }

        for handle in handles {
            let _ = handle.await;
        }

        let mut servers = Vec::new();
        let mut auth_required = Vec::new();
        let mut seen_server_ports = HashSet::new();
        let mut seen_auth_ports = HashSet::new();

        let mut items = results
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        items.sort_by_key(|(port, _)| *port);

        for (port, outcome) in items {
            match outcome {
                ProbeOutcome::Server(s) => {
                    if seen_server_ports.insert(port) {
                        servers.push(s);
                    }
                }
                ProbeOutcome::AuthRequired(a) => {
                    if !seen_server_ports.contains(&port) && seen_auth_ports.insert(port) {
                        auth_required.push(a);
                    }
                }
            }
        }
        // Drop any auth entry if another family on the same port succeeded cleanly.
        auth_required.retain(|a| !seen_server_ports.contains(&a.port));

        ServerDiscoveryReport {
            servers,
            auth_required,
            scan_incomplete,
            cancelled_or_timed_out: cancel.load(Ordering::Relaxed) || Instant::now() >= deadline,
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
    fn catalogue_keeps_exact_advertised_ids_and_skips_blanks() {
        let body = r#"{"data":[{"id":"qwen3:8b"},{"id":"nomic-embed-text:latest"},{"id":""},{"id":"llama3.2"},{"id":"qwen3:8b"}]}"#;
        assert_eq!(
            advertised_models(body),
            vec!["qwen3:8b", "nomic-embed-text:latest", "llama3.2"]
        );
        assert!(advertised_models("not json").is_empty());
        assert!(advertised_models(r#"{"data":[]}"#).is_empty());
        assert!(advertised_models(r#"{"hello":"world"}"#).is_empty());
    }

    #[test]
    fn ollama_tags_parser_extracts_unique_models() {
        let body = r#"{"models":[{"name":"gemma4:12b"},{"model":"qwen3:30b"},{"name":""}]}"#;
        assert_eq!(ollama_tag_models(body), vec!["gemma4:12b", "qwen3:30b"]);
    }

    #[test]
    fn current_server_and_model_choice() {
        let server = RunningServer {
            name: "Ollama".into(),
            port: 11434,
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec!["qwen3:8b".into(), "llama3.2".into()],
            strata_ready: false,
            process_name: None,
        };
        assert!(server.is_current("http://localhost:11434/v1/", "llama3.2"));
        assert!(!server.is_current("http://127.0.0.1:11434/v1", "gemma"));
        assert!(!server.is_current("http://127.0.0.1:8080/v1", "llama3.2"));
        assert_eq!(server.pick_model("llama3.2"), "llama3.2");
        assert_eq!(server.pick_model("gemma"), "qwen3:8b");
    }

    #[test]
    fn proc_net_tcp_parser_handles_ipv4_ipv6_loopback_and_skips_lan_only() {
        // On little-endian targets: 0100007F == 127.0.0.1, 00000000 == 0.0.0.0, 0500A8C0 == 192.168.0.5
        let lo_v4 = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
        let lan_v4 = format!("{:08X}", u32::from_ne_bytes([192, 168, 0, 5]));
        let tcp4 = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
               0: {lo_v4}:23A3 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 1\n\
               1: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 2\n\
               2: {lan_v4}:23A4 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000 0 3\n\
               3: {lo_v4}:23A5 00000000:0000 01 00000000:00000000 00:00000000 00000000  1000 0 4\n"
        );
        let parsed4 = parse_proc_net_tcp(&tcp4, false);
        assert_eq!(parsed4.len(), 2);
        assert_eq!(parsed4[0].port, 0x23A3); // 9123
        assert_eq!(parsed4[0].family, LoopbackFamily::V4);
        assert_eq!(parsed4[1].port, 0x1F90); // 8080

        let lo_v6_word3 = format!("{:08X}", u32::from_ne_bytes([0, 0, 0, 1]));
        let tcp6 = format!(
            "  sl  local_address                         remote_address                        st\n\
               0: 000000000000000000000000{lo_v6_word3}:23A6 00000000000000000000000000000000:0000 0A\n"
        );
        let parsed6 = parse_proc_net_tcp(&tcp6, true);
        assert_eq!(parsed6.len(), 1);
        assert_eq!(parsed6[0].port, 0x23A6);
        assert_eq!(parsed6[0].family, LoopbackFamily::V6);
    }

    #[test]
    fn lsof_parser_extracts_loopback_and_wildcard_with_process_names() {
        let sample = "\
p1234
cmy-custom-llm
n127.0.0.1:9123
n[::1]:9124
n192.168.0.10:9125
p5678
collama
n*:11434
";
        let parsed = parse_lsof_listeners(sample);
        assert!(parsed.iter().any(|l| l.port == 9123
            && l.family == LoopbackFamily::V4
            && l.process_name.as_deref() == Some("my-custom-llm")));
        assert!(parsed.iter().any(|l| l.port == 9124
            && l.family == LoopbackFamily::V6
            && l.process_name.as_deref() == Some("my-custom-llm")));
        assert!(!parsed.iter().any(|l| l.port == 9125));
        assert!(parsed
            .iter()
            .any(|l| l.port == 11434 && l.process_name.as_deref() == Some("ollama")));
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
                port,
                family: LoopbackFamily::V4,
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
                    port: auth_port,
                    family: LoopbackFamily::V4,
                    hint_name: String::new(),
                    process_name: None,
                    priority: 1,
                },
                CandidatePort {
                    port: html_port,
                    family: LoopbackFamily::V4,
                    hint_name: String::new(),
                    process_name: None,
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
}
