//! One CPU recognizer per cached GigaAM model. A dedicated runtime owns the
//! loopback client and child, including when called from a Tokio blocking task.
use super::{encode_wav_pcm_i16_mono_16k, transcribe_once_attempt};
use crate::local_ai::GigaamRnnt;
use anyhow::{ensure, Context, Result};
use std::net::TcpListener;
use std::path::Path;
use std::process::Child;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const PROBE: &[u8] = include_bytes!("../../assets/gigaam-rnnt-check.s16");
const STOPPED: &str = "Local GigaAM RNN-T stopped";

fn pcm(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect()
}

struct Session {
    child: Child,
    _identity: tempfile::TempDir,
    id: String,
    client: reqwest::Client,
    url: String,
    key: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Never locate a child by port, process name or a saved PID.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn matches_identity(models: &serde_json::Value, id: &str) -> bool {
    models["data"].as_array().is_some_and(|entries| {
        entries.len() == 1 && entries[0]["id"] == id && entries[0]["backend"] == "gigaam"
    })
}

impl Session {
    async fn start(dir: &Path) -> Result<Self> {
        let mut bytes = [0_u8; 24];
        getrandom::getrandom(&mut bytes)
            .map_err(|_| anyhow::anyhow!("Cannot generate session key"))?;
        let key = crate::download::hex(&bytes);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(45))
            .build()?;
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let url = format!("http://127.0.0.1:{port}/v1");
        let (child, id, identity) = GigaamRnnt::spawn(dir, port, &key)?;
        let mut session = Self {
            child,
            _identity: identity,
            id,
            client,
            url,
            key,
        };
        tokio::time::timeout(Duration::from_secs(30), session.probe())
            .await
            .context("GigaAM RNN-T startup timed out")??;
        Ok(session)
    }

    fn alive(&mut self) -> Result<()> {
        ensure!(self.child.try_wait()?.is_none(), STOPPED);
        Ok(())
    }

    async fn probe(&mut self) -> Result<()> {
        let models = format!("{}/models", self.url);
        loop {
            self.alive()?;
            match self.client.get(&models).send().await {
                Ok(reply) => {
                    ensure!(
                        reply.status() == reqwest::StatusCode::UNAUTHORIZED,
                        "Unexpected local STT listener"
                    );
                    break;
                }
                Err(error) if error.is_connect() => {
                    tokio::time::sleep(Duration::from_millis(40)).await
                }
                Err(_) => anyhow::bail!("Local STT readiness failed"),
            }
        }
        let result = self
            .transcribe(&encode_wav_pcm_i16_mono_16k(&pcm(PROBE))?)
            .await?
            .to_lowercase();
        ensure!(
            result.contains("open") && result.contains("server"),
            "Local GigaAM speech check failed"
        );
        Ok(())
    }

    async fn transcribe(&mut self, wav: &[u8]) -> Result<String> {
        // Recheck identity before every upload. A port may have been reused
        // since the previous utterance. Never retry the audio via another route.
        self.alive()?;
        let reply = self
            .client
            .get(format!("{}/models", self.url))
            .bearer_auth(&self.key)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("GigaAM RNN-T unavailable"))?;
        ensure!(
            reply.status() == reqwest::StatusCode::OK,
            "Local STT authorization failed"
        );
        let models = reply
            .json::<serde_json::Value>()
            .await
            .map_err(|_| anyhow::anyhow!("Invalid GigaAM identity reply"))?;
        ensure!(
            matches_identity(&models, &self.id),
            "Unexpected local STT identity"
        );
        self.alive()?;
        let text = transcribe_once_attempt(
            &self.client,
            &format!("{}/audio/transcriptions", self.url),
            Some(&self.key),
            wav,
            None,
            None,
            "gigaam-v4-e2e-rnnt",
        )
        .await?;
        self.alive()?;
        Ok(text)
    }
}

type Request = (Vec<u8>, mpsc::Sender<Result<String>>);

pub(super) struct Model {
    requests: Option<mpsc::SyncSender<Request>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Model {
    pub(super) fn load(dir: &Path) -> Result<Self> {
        let (ready, startup) = mpsc::channel();
        let (requests, queue) = mpsc::sync_channel::<Request>(1);
        let dir = dir.to_owned();
        let worker = thread::Builder::new()
            .name("gigaam-rnnt".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let result = runtime.map_err(anyhow::Error::from).and_then(|rt| {
                    let session = rt.block_on(Session::start(&dir))?;
                    Ok((rt, session))
                });
                match result {
                    Ok((rt, mut session)) => {
                        if ready.send(Ok(())).is_err() {
                            return;
                        }
                        for (wav, reply) in queue {
                            let result = rt.block_on(session.transcribe(&wav));
                            let failed = result.is_err();
                            if reply.send(result).is_err() || failed {
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                }
            })?;
        let model = Self {
            requests: Some(requests),
            thread: Some(worker),
        };
        startup.recv().context(STOPPED)??;
        Ok(model)
    }

    pub(super) fn stopped(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(thread::JoinHandle::is_finished)
    }

    pub(super) fn transcribe(&mut self, samples: &[i16]) -> Result<String> {
        let wav = encode_wav_pcm_i16_mono_16k(samples)?;
        let (reply, result) = mpsc::channel();
        self.requests
            .as_ref()
            .context(STOPPED)?
            .send((wav, reply))
            .map_err(|_| anyhow::anyhow!(STOPPED))?;
        result.recv().context(STOPPED)?
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn unrelated_listener_or_stale_instance_is_not_our_model() {
        let own = json!({"data":[{"id":"this-launch","backend":"gigaam"}]});
        assert!(matches_identity(&own, "this-launch"));
        assert!(!matches_identity(&own, "previous-launch"));
        assert!(!matches_identity(
            &json!({"data":[{"id":"this-launch","backend":"whisper"}]}),
            "this-launch"
        ));
        assert!(!matches_identity(&json!({"data":[]}), "this-launch"));
    }

    #[tokio::test]
    #[ignore = "opt-in pinned GigaAM RNN-T install and CPU speech test"]
    async fn real_gigaam_rnnt_recognizes_speech() {
        let root = std::env::var_os("SUFLYOR_GIGAAM_V4_TEST_MODELS").expect("temporary model root");
        let root = Path::new(&root);
        let dir = GigaamRnnt::install(root, &AtomicBool::new(false), &|_| {}).unwrap();
        assert!(GigaamRnnt::installed_in(&dir));
        let backend = crate::config::SttBackendCfg::Gigaam {
            model_dir: dir.to_string_lossy().into_owned(),
        };
        let english = pcm(PROBE);
        let text = crate::stt::transcribe_once(&backend, &english, None, None)
            .await
            .unwrap();
        assert!(text.to_lowercase().contains("github") && text.to_lowercase().contains("server"));
        let ru = pcm(include_bytes!("../../assets/gigaam-rnnt-ru.s16"));
        let mixed = [ru.as_slice(), &[0; 2250], &english].concat();
        for audio in [&ru, &mixed] {
            let text = crate::stt::transcribe_once(&backend, audio, None, None)
                .await
                .unwrap()
                .to_lowercase();
            assert!(text.contains("сегодня") && text.contains("погода"));
            if audio.len() > ru.len() {
                assert!(text.contains("github") && text.contains("server"));
            }
        }
        crate::stt::reset_gigaam_cache();
    }
}
