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
            .retry(reqwest::retry::never())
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

    // A live recording keeps the same Model for the entire session. Replace
    // a lost child before a new utterance, never replay a failed upload.
    async fn recognize(slot: &mut Option<Self>, dir: &Path, wav: &[u8]) -> Result<String> {
        if slot.as_mut().is_none_or(|s| s.alive().is_err()) {
            *slot = None;
            *slot = Some(Self::start(dir).await?);
        }
        let result = slot.as_mut().context(STOPPED)?.transcribe(wav).await;
        if result.is_err() {
            *slot = None;
        }
        result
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
        // Cold session starts and child restarts need an authenticated
        // identity, without decoding a second, synthetic utterance. Setup
        // and the explicit Settings check run the speech probe separately.
        self.verify_identity().await
    }

    async fn verify_identity(&mut self) -> Result<()> {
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
        self.alive()
    }

    async fn transcribe(&mut self, wav: &[u8]) -> Result<String> {
        // Recheck identity before every upload. A port may have been reused
        // since the previous utterance. Never retry the audio via another route.
        self.verify_identity().await?;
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

fn check_speech(text: &str) -> Result<()> {
    let text = text.to_lowercase();
    ensure!(
        text.contains("open") && text.contains("server"),
        "Local GigaAM speech check failed"
    );
    Ok(())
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
                    Ok((rt, session)) => {
                        if ready.send(Ok(())).is_err() {
                            return;
                        }
                        let mut slot = Some(session);
                        for (wav, reply) in queue {
                            let result = rt.block_on(Session::recognize(&mut slot, &dir, &wav));
                            if reply.send(result).is_err() {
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

    pub(super) fn check(&mut self) -> Result<()> {
        check_speech(&self.transcribe(&pcm(PROBE))?)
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
        let path = dir.to_str().unwrap();
        let started = std::time::Instant::now();
        let prepared = crate::stt::prepare_gigaam_dir(path).unwrap();
        let setup = started.elapsed();
        prepared.activate();
        let started = std::time::Instant::now();
        crate::stt::validate_gigaam_dir(path).unwrap();
        let warm = started.elapsed();
        crate::stt::reset_gigaam_cache();
        let started = std::time::Instant::now();
        crate::stt::validate_gigaam_dir(path).unwrap();
        eprintln!(
            "RNN-T setup with speech {setup:?}, cached start {warm:?}, cold start {:?}",
            started.elapsed()
        );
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

        // Simulate a child lost between utterances. The same worker slot
        // must serve the next utterance using a new, verified identity.
        let mut session = Session::start(&dir).await.unwrap();
        // Simulate an occupied loopback port. A different server returning
        // success to an anonymous request must receive no key or speech.
        let other = tiny_http::Server::http("127.0.0.1:0").unwrap();
        session.url = format!("http://{}/v1", other.server_addr());
        let observed = thread::spawn(move || {
            let request = other.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            assert_eq!(request.method(), &tiny_http::Method::Get);
            assert_eq!(request.url(), "/v1/models");
            assert!(!request
                .headers()
                .iter()
                .any(|h| h.field.equiv("Authorization")));
            request.respond(tiny_http::Response::empty(200)).unwrap();
            assert!(other
                .recv_timeout(Duration::from_millis(200))
                .unwrap()
                .is_none());
        });
        assert!(session.probe().await.is_err());
        observed.join().unwrap();

        let old_id = session.id.clone();
        session.child.kill().unwrap();
        session.child.wait().unwrap();
        let mut slot = Some(session);
        let wav = encode_wav_pcm_i16_mono_16k(&ru).unwrap();
        let text = Session::recognize(&mut slot, &dir, &wav).await.unwrap();
        assert_ne!(slot.as_ref().unwrap().id, old_id);
        assert!(text.to_lowercase().contains("погода"));

        // A failed identity check must reject this upload without replaying
        // it. The next request is free to start a clean child.
        slot.as_mut().unwrap().id = "stale".to_owned();
        assert!(Session::recognize(&mut slot, &dir, &wav).await.is_err());
        assert!(slot.is_none());
        let text = Session::recognize(&mut slot, &dir, &wav).await.unwrap();
        assert!(text.to_lowercase().contains("сегодня"));
    }
}
