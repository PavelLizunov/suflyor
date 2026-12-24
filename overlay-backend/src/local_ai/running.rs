//! Model servers that already run on this PC, so Settings can connect to one
//! in one click: Ollama, LM Studio, Jan, KoboldCpp, a Strata the user started
//! and other OpenAI-compatible servers on their usual loopback ports.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use super::{curl_success_body, LLAMA_PORT};

/// A server that answers `/v1/models` on a loopback port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    /// "Ollama", "LM Studio", "Strata"…, or empty when the port says nothing.
    pub name: String,
    pub port: u16,
    pub base_url: String,
    /// Every nonempty model ID advertised by this endpoint.
    pub models: Vec<String>,
    /// Its `/health` says it is Strata with the model loaded.
    pub strata_ready: bool,
}

impl RunningServer {
    /// The local provider already points at this server and at a model it
    /// serves.
    #[must_use]
    pub fn is_current(&self, base_url: &str, model: &str) -> bool {
        super::is_loopback_v1_on_port(base_url, &self.port.to_string())
            && self.models.iter().any(|m| m == model)
    }

    /// The model to use: the saved one when this server has it, else its first.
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

/// The usual ports of local model servers. :8080 is the built-in engine's
/// port and is not listed.
const KNOWN_PORTS: &[(u16, &str)] = &[
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (1337, "Jan"),
    (5001, "KoboldCpp"),
    (4891, "GPT4All"),
    (5000, "text-generation-webui"),
    (8000, ""),
    (8090, ""),
];

fn advertised_models(body: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| json.get("data")?.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("id")?.as_str().map(str::to_owned))
        .filter(|id| !id.trim().is_empty())
        .collect()
}

fn probe(port: u16, name: &str) -> Option<RunningServer> {
    // A closed port refuses at once; curl only runs for an open one.
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
    let base_url = format!("http://127.0.0.1:{port}/v1");
    let body = curl_success_body(&[
        "-f",
        "-sS",
        "--max-time",
        "2",
        &format!("{base_url}/models"),
    ])?;
    let models = advertised_models(&body);
    if models.is_empty() {
        return None;
    }
    // Strata's /health carries `loaded`, whatever port it runs on.
    let health = curl_success_body(&[
        "-f",
        "-sS",
        "--max-time",
        "2",
        &format!("http://127.0.0.1:{port}/health"),
    ])
    .and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok());
    let loaded = health
        .as_ref()
        .and_then(|h| h.get("loaded"))
        .map(|l| l.as_bool() == Some(true));
    // :8090 is the Strata engine's port: the app treats it as Strata, so a
    // server there is listed only when it is a Strata with its model loaded.
    if port == 8090 && loaded != Some(true) {
        return None;
    }
    Some(RunningServer {
        name: if loaded.is_some() { "Strata" } else { name }.to_string(),
        port,
        base_url,
        models,
        strata_ready: loaded == Some(true),
    })
}

/// Servers answering on the usual ports, probed in parallel (about two
/// seconds at most). Callers keep it off the UI thread.
#[must_use]
pub fn find_running_servers() -> Vec<RunningServer> {
    let handles: Vec<_> = KNOWN_PORTS
        .iter()
        .filter(|(port, _)| port.to_string() != LLAMA_PORT)
        .map(|&(port, name)| std::thread::spawn(move || probe(port, name)))
        .collect();
    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect()
}
