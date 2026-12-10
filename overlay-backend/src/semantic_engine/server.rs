use super::{prompt_text, Intent, OpenTileSummary, SuggestedTarget, CONTEXT_TOKENS};
use anyhow::{ensure, Context, Result};
use reqwest::{Client, Method};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const MODEL: &str = "suflyor-semantic";
const MAX_REPLY_BYTES: usize = 512 * 1024;

pub(super) enum QueryError {
    ContextLimit,
    Transport(anyhow::Error),
}

impl From<anyhow::Error> for QueryError {
    fn from(error: anyhow::Error) -> Self {
        Self::Transport(error)
    }
}

pub(super) struct Server {
    child: Option<Child>,
    base_url: String,
    client: Client,
    key: String,
    _key_file: tempfile::NamedTempFile,
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
    architecture: ModelArchitecture,
}

#[derive(Deserialize)]
struct ModelArchitecture {
    input_modalities: Vec<String>,
    output_modalities: Vec<String>,
}

#[derive(Deserialize)]
struct DecisionResponse {
    answers: BTreeMap<String, Choice>,
    usage: Usage,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(rename = "type")]
    kind: String,
    choice: String,
    probabilities: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: usize,
    output_tokens: usize,
}

const ROUTES: [(&str, &str); 5] = [
    (
        "QUESTION",
        "Complete standalone question, direct or indirect.",
    ),
    ("TASK", "Complete request for an explanation or solution."),
    ("FOLLOW_UP", "Complete follow-up question or request referring back to a prior topic, answer, or option."),
    (
        "STATEMENT",
        "No answer expected: statement, acknowledgement, rhetorical or quoted question.",
    ),
    (
        "INCOMPLETE",
        "Unfinished question or request; wait for more.",
    ),
];

fn decision_request(
    state: &str,
    name: &str,
    instructions: &str,
    criteria: &BTreeMap<String, String>,
) -> Value {
    json!({
        "state": state,
        "questions": {
            (name): {
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria
            }
        }
    })
}

impl DecisionResponse {
    fn validate(mut self, name: &str, criteria: &BTreeMap<String, String>) -> Result<Choice> {
        ensure!(self.answers.len() == 1, "expected one SystemOne answer");
        let answer = self
            .answers
            .remove(name)
            .context("missing SystemOne answer")?;
        ensure!(
            answer.kind == "choice" && self.usage.input_tokens > 0 && self.usage.output_tokens == 0,
            "expected native SystemOne classification"
        );
        ensure!(
            answer.probabilities.len() == criteria.len()
                && criteria.keys().all(|key| answer
                    .probabilities
                    .get(key)
                    .is_some_and(|score| score.is_finite() && (0.0..=1.0).contains(score)))
                && (answer.probabilities.values().sum::<f64>() - 1.0).abs() < 0.01,
            "invalid SystemOne probabilities"
        );
        let probability = *answer
            .probabilities
            .get(&answer.choice)
            .context("missing selected probability")?;
        ensure!(
            answer
                .probabilities
                .values()
                .all(|score| *score <= probability),
            "SystemOne choice does not match the scores"
        );
        Ok(answer)
    }
}

impl Server {
    pub(super) fn start(
        executable: &Path,
        model: &Path,
        threads: usize,
        gpu_offload: bool,
    ) -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(1))
            .build()
            .context("create loopback semantic client")?;
        let mut random = [0; 32];
        getrandom::getrandom(&mut random)
            .map_err(|_| anyhow::anyhow!("create private semantic server key"))?;
        let key = crate::download::hex(&random);
        let mut key_file =
            tempfile::NamedTempFile::new().context("create semantic server key file")?;
        writeln!(key_file, "{key}").context("write semantic server key file")?;
        let reserved =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("reserve semantic port")?;
        let port = reserved.local_addr()?.port();
        let mut cmd = Command::new(executable);
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("LLAMA_ARG_")
            {
                cmd.env_remove(name);
            }
        }
        if gpu_offload {
            cmd.args(["-ngl", "99"]);
        } else {
            cmd.args(["--device", "none", "-ngl", "0"]);
        }
        cmd.arg("-m")
            .arg(model)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["--alias", MODEL, "--api-key-file"])
            .arg(key_file.path())
            .args(["-np", "1", "--no-mmproj", "--offline", "--prio", "-1"])
            .args([
                "-c",
                &CONTEXT_TOKENS.to_string(),
                "-b",
                &CONTEXT_TOKENS.to_string(),
                "-ub",
                &CONTEXT_TOKENS.to_string(),
                "-t",
                &threads.to_string(),
            ])
            .args([
                "-tb",
                &threads.to_string(),
                "--no-webui",
                "--no-warmup",
                "--no-cache-prompt",
                "--no-context-shift",
                "--cache-ram",
                "0",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        drop(reserved);
        let child = crate::local_ai::spawn_owned(&mut cmd)?;
        Ok(Self {
            child: Some(child),
            base_url: format!("http://127.0.0.1:{port}"),
            client,
            key,
            _key_file: key_file,
        })
    }

    pub(super) async fn ready(&mut self) -> Result<()> {
        loop {
            self.check_child()?;
            if let Ok(response) = self
                .client
                .get(format!("{}/health", self.base_url))
                .timeout(Duration::from_secs(1))
                .send()
                .await
            {
                if response.status().is_success() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let unauthenticated = self
            .client
            .get(format!("{}/v1/models", self.base_url))
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("semantic server identity probe failed"))?;
        ensure!(
            unauthenticated.status() == reqwest::StatusCode::UNAUTHORIZED,
            "semantic server did not require its private key"
        );
        let models: ModelsResponse = self.request(Method::GET, "/v1/models", None).await?;
        ensure!(
            models.data.len() == 1
                && models.data.first().is_some_and(|model| {
                    model.id == MODEL
                        && model.architecture.input_modalities == ["text"]
                        && model.architecture.output_modalities == ["decisions"]
                }),
            "llama.cpp does not expose a text-only native decision model"
        );
        self.classify_route("Current (system): How does an index work?")
            .await
            .map_err(|_| anyhow::anyhow!("semantic classification probe failed"))?;
        self.check_child()
    }

    pub(super) async fn classify_route(
        &mut self,
        state: &str,
    ) -> Result<(Intent, f64), QueryError> {
        let criteria = ROUTES
            .into_iter()
            .map(|(key, description)| (key.into(), description.into()))
            .collect();
        let answer = self.classify(state, "route", "Classify Current speech only. Technical interview, Russian or English with possible ASR errors.", &criteria).await?;
        let intent = Intent::from_label(&answer.choice).context("unknown semantic route")?;
        let answer_probability = ["QUESTION", "TASK", "FOLLOW_UP"]
            .into_iter()
            .filter_map(|key| answer.probabilities.get(key))
            .sum::<f64>()
            .min(1.0);
        Ok((intent, answer_probability))
    }

    pub(super) async fn classify_target_tile(
        &mut self,
        state: &str,
        candidates: &[&OpenTileSummary],
    ) -> Result<SuggestedTarget, QueryError> {
        let mut criteria = BTreeMap::from([
            (
                "NEW_TILE".into(),
                "Start a new tile: change of subject, not a continuation of any listed tile."
                    .into(),
            ),
            (
                "UNRESOLVED".into(),
                "The referent cannot be resolved, or competing tiles are equally plausible.".into(),
            ),
        ]);
        let tiles: BTreeMap<_, _> = candidates
            .iter()
            .enumerate()
            .map(|(index, tile)| {
                let key = format!("TILE_{}", index + 1);
                criteria.insert(
                    key.clone(),
                    format!(
                        "Continue tile #{} (recency rank {} of {}; 1 is newest{}): {} — {}",
                        tile.tile_number,
                        index + 1,
                        candidates.len(),
                        if tile.busy {
                            "; answer in progress"
                        } else {
                            ""
                        },
                        prompt_text(&tile.title, 64),
                        prompt_text(&tile.excerpt, 94)
                    ),
                );
                (key, *tile)
            })
            .collect();
        let answer = self.classify(state, "target_tile", "Route the Current follow-up. Prefer a matching topic over recency. Use recency for a bare reference when the immediately preceding topic is clear. Similar words alone do not establish a match.", &criteria).await?;
        let probability = *answer
            .probabilities
            .get(&answer.choice)
            .context("missing semantic target probability")?;
        Ok(match answer.choice.as_str() {
            "NEW_TILE" => SuggestedTarget::NewTile { probability },
            "UNRESOLVED" => SuggestedTarget::Unresolved { probability },
            _ => SuggestedTarget::for_tile(
                tiles.get(&answer.choice).context("unknown semantic tile")?,
                probability,
            ),
        })
    }

    async fn classify(
        &mut self,
        state: &str,
        name: &str,
        instructions: &str,
        criteria: &BTreeMap<String, String>,
    ) -> Result<Choice, QueryError> {
        self.check_child()?;
        let response: DecisionResponse = match self
            .request(
                Method::POST,
                "/v1/systemone",
                Some(decision_request(state, name, instructions, criteria)),
            )
            .await
        {
            Ok(response) => response,
            Err(error)
                if error.downcast_ref::<reqwest::StatusCode>()
                    == Some(&reqwest::StatusCode::BAD_REQUEST) =>
            {
                return Err(QueryError::ContextLimit);
            }
            Err(error) => return Err(error.into()),
        };
        self.check_child()?;
        Ok(response.validate(name, criteria)?)
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base_url))
            .bearer_auth(&self.key);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut reply = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("semantic server transport failure"))?;
        if !reply.status().is_success() {
            return Err(anyhow::Error::msg(reply.status()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = reply
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("semantic server response was interrupted"))?
        {
            ensure!(
                bytes.len().saturating_add(chunk.len()) <= MAX_REPLY_BYTES,
                "semantic server response exceeded its byte limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid semantic server response"))
    }

    fn check_child(&mut self) -> Result<()> {
        let child = self.child.as_mut().context("semantic server is stopped")?;
        ensure!(child.try_wait()?.is_none(), "semantic server exited");
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub(super) fn is_running(&mut self) -> bool {
        self.check_child().is_ok()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}
