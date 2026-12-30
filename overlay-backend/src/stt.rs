//! Live and one-shot speech-to-text pipelines.
//!
//! Consumes AudioChunk from `audio.rs`, runs a tiny per-source VAD/buffer,
//! and submits each utterance to the configured speech recognizer when it
//! finishes or reaches the buffer limit.

use crate::audio::{AudioChunk, AudioSource, TARGET_SAMPLE_RATE};
use crate::config::SttBackendCfg;
use crate::guided_setup::subscription::{Capabilities, Operation, ServiceAccess, ServiceCatalogue};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

const GROQ_STT_URL: &str = "https://api.groq.com/openai/v1/audio/transcriptions";
/// Models-list endpoint — used by `test_connection` to validate the
/// Groq API key without uploading audio.
const GROQ_MODELS_URL: &str = "https://api.groq.com/openai/v1/models";
pub(crate) const SUBSCRIPTION_STT_MAX_SECONDS: u64 = 60;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
const GIGAAM_UNSUPPORTED: &str = "local GigaAM STT is not supported on this platform";

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod gigaam_v4;
pub mod overlap;

/// Isolate the transcribe-rs dependency on supported desktop platforms.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod gigaam_shim {
    use std::path::Path;
    use transcribe_rs::onnx::gigaam::GigaAMModel;
    use transcribe_rs::onnx::Quantization;
    use transcribe_rs::{SpeechModel, TranscribeOptions};

    pub(super) enum Model {
        V3(GigaAMModel),
        V4(super::gigaam_v4::Model),
    }

    pub(super) fn configure_accelerator(use_gpu: bool) {
        #[cfg(windows)]
        let pref = if use_gpu {
            transcribe_rs::OrtAccelerator::DirectMl
        } else {
            transcribe_rs::OrtAccelerator::CpuOnly
        };
        #[cfg(target_os = "macos")]
        let pref = if use_gpu {
            transcribe_rs::OrtAccelerator::CoreMl
        } else {
            transcribe_rs::OrtAccelerator::CpuOnly
        };
        #[cfg(target_os = "linux")]
        let pref = if use_gpu && cfg!(feature = "cuda") {
            transcribe_rs::OrtAccelerator::Cuda
        } else {
            transcribe_rs::OrtAccelerator::CpuOnly
        };
        transcribe_rs::set_ort_accelerator(pref);
        log::info!("GigaAM ONNX Runtime accelerator = {pref}");
    }

    /// Load under the configured ORT accelerator, falling back to CPU if the
    /// platform provider (DirectML/Core ML) cannot build this model.
    pub(super) fn load(dir: &str) -> anyhow::Result<Model> {
        #[cfg(all(target_os = "linux", feature = "cuda"))]
        {
            static RUNTIME: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
            RUNTIME
                .get_or_init(|| {
                    let library = std::env::current_exe()
                        .map_err(|error| error.to_string())?
                        .parent()
                        .ok_or("speech runtime directory unavailable")?
                        .join("speech-gpu/libonnxruntime.so");
                    ort::init_from(library)
                        .map_err(|error| error.to_string())?
                        .with_telemetry(false)
                        .commit();
                    Ok(())
                })
                .as_ref()
                .map_err(|error| anyhow::anyhow!("speech runtime: {error}"))?;
        }
        if let Some(precision) =
            crate::local_ai::GigaamV4Precision::installed_precision(Path::new(dir))
        {
            return super::gigaam_v4::Model::load(Path::new(dir), precision).map(Model::V4);
        }
        // CUDA kernels cover the FP32 graph; dynamic-int8 convolutions can
        // otherwise leave the expensive layers on CPU despite a CUDA session.
        let quantization = if cfg!(all(target_os = "linux", feature = "cuda"))
            && transcribe_rs::get_ort_accelerator() == transcribe_rs::OrtAccelerator::Cuda
            && Path::new(dir).join("model.onnx").is_file()
        {
            Quantization::FP32
        } else {
            Quantization::Int8
        };
        match GigaAMModel::load(Path::new(dir), &quantization) {
            Ok(m) => Ok(Model::V3(m)),
            Err(_)
                if transcribe_rs::get_ort_accelerator()
                    != transcribe_rs::OrtAccelerator::CpuOnly =>
            {
                log::warn!("GigaAM accelerator load failed; falling back to CPU");
                transcribe_rs::set_ort_accelerator(transcribe_rs::OrtAccelerator::CpuOnly);
                GigaAMModel::load(Path::new(dir), &Quantization::Int8)
                    .map(Model::V3)
                    .map_err(|e| anyhow::anyhow!("{e}"))
            }
            Err(e) => Err(anyhow::anyhow!("{e}")),
        }
    }

    impl Model {
        /// One transcription. `samples` is f32 mono 16 kHz in [-1, 1].
        pub(super) fn cancellable(
            &mut self,
            samples: &[f32],
            options: &ort::session::RunOptions,
        ) -> anyhow::Result<String> {
            match self {
                Self::V3(model) => model
                    .transcribe_with_run_options(samples, Some(options))
                    .map(|r| r.text)
                    .map_err(|e| anyhow::anyhow!("GigaAM transcribe: {e}")),
                Self::V4(model) => model.recognize(samples, Some(options)),
            }
        }

        pub(super) fn transcribe_f32(&mut self, samples: &[f32]) -> anyhow::Result<String> {
            match self {
                Self::V3(model) => model
                    .transcribe(samples, &TranscribeOptions::default())
                    .map(|r| r.text)
                    .map_err(|e| anyhow::anyhow!("GigaAM transcribe: {e}")),
                Self::V4(model) => model.transcribe(samples),
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod gigaam_shim {
    /// Placeholder handle that keeps the shared STT code shape. Never
    /// constructed on this platform — `load` always fails.
    pub(super) struct Model;

    pub(super) fn configure_accelerator(_use_gpu: bool) {
        log::info!(
            "GigaAM accelerator selection skipped: local GigaAM STT is not \
             supported on this platform"
        );
    }

    pub(super) fn load(_dir: &str) -> anyhow::Result<Model> {
        Err(unsupported())
    }

    impl Model {
        pub(super) fn transcribe_f32(&mut self, _samples: &[f32]) -> anyhow::Result<String> {
            Err(unsupported())
        }
    }

    fn unsupported() -> anyhow::Error {
        anyhow::anyhow!(super::GIGAAM_UNSUPPORTED)
    }
}

/// Public error when the GigaAM folder holds no model file at all.
pub const GIGAAM_NOT_DOWNLOADED: &str = "GigaAM: model not downloaded";
/// Public error when the model file is there but the runtime could not load it.
pub const GIGAAM_LOAD_FAILED: &str = "GigaAM: model failed to load (see log)";

/// Load the local GigaAM package. V3 can restore its bundled vocabulary.
fn load_gigaam(dir: &str) -> Result<gigaam_shim::Model> {
    if cfg!(any(windows, target_os = "macos", target_os = "linux")) {
        let path = std::path::Path::new(dir);
        if !crate::local_ai::gigaam_model_file_exists(path) {
            anyhow::bail!(GIGAAM_NOT_DOWNLOADED);
        }
        match crate::local_ai::repair_gigaam_vocab(path) {
            Ok(true) => log::info!("GigaAM vocab.txt was missing; restored the bundled copy"),
            Ok(false) => {}
            Err(_) => log::warn!("GigaAM vocab.txt restore failed"),
        }
    }
    gigaam_shim::load(dir)
}

fn public_gigaam_load_error(_error: anyhow::Error, public_message: &'static str) -> anyhow::Error {
    log::warn!("GigaAM load failed");
    anyhow::anyhow!(public_message)
}

/// Runtime selection for GigaAM v3. A provider can delegate individual
/// operators to the CPU. This is not a measurement of hardware utilisation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GigaamAccelerator {
    Cpu,
    DirectMl,
    CoreMl,
    Cuda,
}

/// Read the same selection used by the loader, including its explicit CPU
/// fallback. Before startup configures a provider there is no selection yet.
#[must_use]
pub fn gigaam_accelerator() -> Option<GigaamAccelerator> {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        use transcribe_rs::OrtAccelerator;
        match transcribe_rs::get_ort_accelerator() {
            OrtAccelerator::CpuOnly => Some(GigaamAccelerator::Cpu),
            OrtAccelerator::DirectMl => Some(GigaamAccelerator::DirectMl),
            OrtAccelerator::CoreMl => Some(GigaamAccelerator::CoreMl),
            OrtAccelerator::Cuda => Some(GigaamAccelerator::Cuda),
            _ => None,
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    None
}

/// Select the ONNX Runtime execution provider for the in-process GigaAM model.
///
/// Must be called once at startup, BEFORE any GigaAM model is loaded: the ORT
/// session builder reads this global preference when it creates the session.
/// `use_gpu` selects DirectML on Windows, Core ML on macOS and CUDA in a
/// CUDA-enabled Linux build. CPU remains the fallback.
pub fn configure_gigaam_accelerator(use_gpu: bool) {
    gigaam_shim::configure_accelerator(use_gpu);
}

/// Phase E6 v27 — connection test for the Settings "STT" tab. GETs the
/// Groq models list with the bearer; HTTP 2xx means the key is valid +
/// the endpoint is reachable. 10s timeout. Does NOT log the key.
pub async fn test_connection(api_key: String) -> Result<String> {
    test_connection_at(GROQ_MODELS_URL, api_key).await
}

async fn test_connection_at(models_url: &str, api_key: String) -> Result<String> {
    if api_key.trim().is_empty() {
        return Err(anyhow::anyhow!("no Groq API key set"));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("build reqwest client")?;
    // Generic on transport failure, like the whisper-server branch below: the
    // error chain of reqwest names the request URL and, behind a proxy, the
    // proxy host. The Settings status line shows this text.
    let resp = match client.get(models_url).bearer_auth(&api_key).send().await {
        Ok(r) => r,
        Err(e) => {
            log::warn!(
                "STT Groq models GET failed ({})",
                crate::ai::control::transport_failure_kind(&e)
            );
            anyhow::bail!("Groq API unreachable");
        }
    };
    let status = resp.status();
    if status.is_success() {
        Ok(format!("HTTP {} — key valid", status.as_u16()))
    } else if let Some(rate_limit) = crate::RateLimit::from_response(&resp) {
        Err(anyhow::Error::new(rate_limit).context("Speech provider rate-limited"))
    } else {
        Err(anyhow::anyhow!("HTTP {} — check key", status.as_u16()))
    }
}

/// Backend-aware connection test for the Settings "STT" tab. Cloud → ping Groq
/// models; local Whisper → ping the whisper-server; GigaAM → verify the model
/// files actually load; subscription → confirm the pinned grant without audio.
/// Never logs secrets.
pub async fn test_connection_backend(backend: &SttBackendCfg) -> Result<String> {
    match backend {
        SttBackendCfg::Cloud { api_key, .. } => test_connection(api_key.clone()).await,
        SttBackendCfg::Subscription { id, processor } => {
            connect_subscription_stt("", id, processor).await?;
            Ok("Subscription speech access confirmed".into())
        }
        SttBackendCfg::Whisper {
            base_url, bearer, ..
        } => {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .context("build reqwest client")?;
            let url = format!("{}/models", base_url.trim_end_matches('/'));
            let mut req = client.get(&url);
            if !bearer.trim().is_empty() {
                req = req.bearer_auth(bearer);
            }
            // Generic on transport failure: a reqwest error's chain embeds the
            // request `url` (which may carry embedded credentials or private LAN
            // hostnames). Log the high-level transport failure kind instead of {e:#}
            // so credentials/hosts never reach the shareable overlay-host.log.
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    log::warn!(
                        "STT whisper-server GET failed ({})",
                        crate::ai::control::transport_failure_kind(&e)
                    );
                    anyhow::bail!("whisper-server unreachable");
                }
            };
            // whisper.cpp has no /models route, so a 404/405 here still means the
            // server is UP and reachable (a truly-down server fails at send()).
            // Report that plainly instead of a scary raw 404.
            let status = resp.status();
            if status.is_success() {
                Ok(format!("HTTP {} — whisper-server ready", status.as_u16()))
            } else if matches!(
                status,
                reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::METHOD_NOT_ALLOWED
            ) {
                Ok("whisper-server reachable (no models route)".to_string())
            } else if let Some(rate_limit) = crate::RateLimit::from_response(&resp) {
                Err(anyhow::Error::new(rate_limit).context("Speech provider rate-limited"))
            } else {
                anyhow::bail!("Whisper connection check: HTTP {status}");
            }
        }
        SttBackendCfg::Gigaam { model_dir } => {
            let dir = model_dir.clone();
            tokio::task::spawn_blocking(move || {
                // An explicit package test must open fresh files. Avoid a
                // second speculative model if it overlaps the startup load.
                let _loading = GIGAAM_CACHE.loading.lock();
                GIGAAM_CACHE.clear(true);
                load_gigaam(&dir)
                    .map(|_model| "GigaAM model loaded OK".to_string())
                    .map_err(|e| {
                        if e.to_string() == GIGAAM_NOT_DOWNLOADED {
                            e
                        } else {
                            public_gigaam_load_error(e, GIGAAM_LOAD_FAILED)
                        }
                    })
            })
            .await
            .map_err(|e| anyhow::anyhow!("GigaAM test join: {e}"))?
        }
    }
}

/// Synchronous one-shot validation that a GigaAM model directory actually
/// loads. Used by the session-start path (which is sync + on the UI thread) to
/// fail fast with a clear error BEFORE the capture/STT pipeline spins up,
/// mirroring the cloud "Groq key not set" bail. Blocks for the load duration
/// (~0.5 s) — acceptable for a once-per-session start gate. The validated model
/// remains in the shared cache so `spawn` does not immediately load it again.
/// On unsupported platforms this always fails with an explicit error.
pub fn validate_gigaam_dir(model_dir: &str) -> Result<()> {
    shared_gigaam_model(model_dir).map(|_model| ())
}
/// Fallback Groq model id if config doesn't specify one. Both "whisper-large-v3"
/// (most accurate) and "whisper-large-v3-turbo" (~3× faster) are valid.
const DEFAULT_GROQ_MODEL: &str = "whisper-large-v3";

/// Below this RMS we consider it silence. Lowered from 200 → 50:
/// A50 Stream Out + YouTube speech can be quiet; 50 still rejects pure silence
/// (which has RMS ≈ 5-20 from interface noise) while catching whispers.
const VAD_RMS_THRESHOLD: f32 = 50.0;
/// How long silence must persist to flush an utterance (ms).
const VAD_HANG_MS: u64 = 800;
/// Force flush for System loopback audio if buffer is this long (seconds).
// ponytail: a 5s cap forcibly bisected multi-clause questions; 10s aligns with natural pauses and full questions.
const SYSTEM_MAX_UTTERANCE_SEC: u64 = 10;
/// Force flush for Microphone audio if buffer is this long (seconds).
const DEFAULT_MAX_UTTERANCE_SEC: u64 = 10;

#[must_use]
fn utterance_cap_sec(source: AudioSource) -> u64 {
    match source {
        AudioSource::System => SYSTEM_MAX_UTTERANCE_SEC,
        AudioSource::Mic => DEFAULT_MAX_UTTERANCE_SEC,
    }
}

fn utterance_flush_decision(
    duration_sec: f32,
    silent_run_ms: u64,
    had_voice: bool,
    cap_sec: u64,
) -> (bool, bool) {
    let forced_by_size = duration_sec >= cap_sec as f32;
    (
        (silent_run_ms >= VAD_HANG_MS && had_voice) || forced_by_size,
        forced_by_size,
    )
}
/// Skip flushing buffers shorter than this (avoid sending noise).
const MIN_UTTERANCE_SEC: f32 = 0.4;
/// Anti-hallucination: require this fraction of 200ms chunks to be above
/// VAD threshold. One isolated spike + 5s of silence = noise burst, not
/// real speech. Whisper hallucinates ("subscribe to my channel", "опыт
/// опыт опыт") on such buffers, so we drop them.
const MIN_VOICE_CHUNK_RATIO: f32 = 0.25;
/// Anti-hallucination: even with voice ratio OK, mean RMS over the WHOLE
/// buffer must be at least this fraction of the VAD threshold. Catches
/// "noise floor + 1 keyboard click" pattern.
const MIN_MEAN_RMS_FRACTION: f32 = 0.6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlushReason {
    #[default]
    Silence,
    MaxDuration,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranscriptEvent {
    pub source: AudioSource,
    pub text: String,
    pub timestamp_ms: u64,
    pub segment_id: u64,
    pub flush_reason: FlushReason,
    pub speech_end_ts_ms: u64,
}

#[derive(Clone, Copy)]
struct TranscriptMetadata {
    source: AudioSource,
    timestamp_ms: u64,
    segment_id: u64,
    flush_reason: FlushReason,
    speech_end_ts_ms: u64,
}

#[derive(Debug, Deserialize)]
struct GroqResponse {
    text: String,
}

// Bound queued and active utterances together. At 10 s per utterance,
// 32 mono 16 kHz buffers hold about 10 MiB of PCM, excluding allocation slack.
const MAX_LIVE_REQUESTS: usize = 32;

/// A live utterance has a consumer only for the lifetime of the session.
/// Closing the input alone is different: the consumer may still be draining.
struct LiveRequest {
    capacity: Arc<tokio::sync::Semaphore>,
    slots: Arc<tokio::sync::Semaphore>,
    tx: mpsc::Sender<TranscriptEvent>,
    health: Arc<crate::health::HealthSignals>,
    metadata: TranscriptMetadata,
    sample_count: usize,
}

impl LiveRequest {
    fn submit(self, request: impl std::future::Future<Output = Result<String>> + Send + 'static) {
        // Waiting here would stop draining the same input used by the recorder.
        // Shed this transcription only when the recognizer falls too far behind.
        let Ok(capacity) = self.capacity.try_acquire_owned() else {
            log::warn!(
                "STT backlog full; skipped one {:?} utterance",
                self.metadata.source
            );
            return;
        };
        tokio::spawn(async move {
            let _capacity = capacity;
            // Watch for stop while queued, during HTTP I/O and during backoff.
            // A native inference already running on the blocking pool finishes
            // on its own, but its result no longer reaches the next session.
            tokio::select! {
                biased;
                _ = self.tx.closed() => {}
                () = async {
                    let Ok(_permit) = self.slots.acquire().await else { return };
                    if self.tx.is_closed() {
                        return;
                    }
                    let result = request.await;
                    if !self.tx.is_closed() {
                        finish_transcript(
                            result, self.metadata, self.sample_count,
                            &self.tx, &self.health,
                        ).await;
                    }
                } => {}
            }
        });
    }
}

fn whisper_http_target(backend: &SttBackendCfg) -> Option<(String, Option<String>, String)> {
    match backend {
        SttBackendCfg::Cloud { api_key, model } => Some((
            GROQ_STT_URL.to_string(),
            Some(api_key.clone()),
            model.clone(),
        )),
        SttBackendCfg::Whisper {
            base_url,
            bearer,
            model,
        } => {
            let url = format!("{}/audio/transcriptions", base_url.trim_end_matches('/'));
            let bearer = (!bearer.trim().is_empty()).then(|| bearer.clone());
            Some((url, bearer, model.clone()))
        }
        SttBackendCfg::Gigaam { .. } | SttBackendCfg::Subscription { .. } => None,
    }
}

/// Spawn the STT pipeline. Returns receiver of TranscriptEvent.
///
/// `backend` selects the transcription engine: cloud Groq, a local
/// whisper.cpp server, subscription speech, or in-process GigaAM. All the
/// VAD buffering + anti-hallucination logic below is backend-independent.
///
/// `whisper_prompt` (optional) biases recognition toward specific terms —
/// see `build_whisper_prompt`. It is only sent to the Whisper backends
/// (cloud / local whisper-server); GigaAM has no prompt input and ignores it.
pub fn spawn(
    audio_rx: mpsc::Receiver<AudioChunk>,
    backend: SttBackendCfg,
    language: Option<String>,
    whisper_prompt: Option<String>,
    health: Arc<crate::health::HealthSignals>,
) -> mpsc::Receiver<TranscriptEvent> {
    spawn_live(audio_rx, backend, language, whisper_prompt, health, None)
}

fn supports_early_recognition(backend: &SttBackendCfg) -> bool {
    // Only the in-process recognizer exposes cancellable, isolated decoding.
    // The CPU sessions below have been measured with concurrent generation.
    // An HTTP URL, even on loopback, cannot establish these properties.
    use crate::local_ai::GigaamV4Precision;
    match backend {
        SttBackendCfg::Gigaam { model_dir } => {
            match GigaamV4Precision::installed_precision(std::path::Path::new(model_dir)) {
                Some(precision) => precision == GigaamV4Precision::Int8,
                None => gigaam_accelerator() == Some(GigaamAccelerator::Cpu),
            }
        }
        SttBackendCfg::Cloud { .. }
        | SttBackendCfg::Subscription { .. }
        | SttBackendCfg::Whisper { .. } => false,
    }
}

pub fn spawn_live(
    mut audio_rx: mpsc::Receiver<AudioChunk>,
    backend: SttBackendCfg,
    language: Option<String>,
    whisper_prompt: Option<String>,
    health: std::sync::Arc<crate::health::HealthSignals>,
    offer: Option<overlap::Offer>,
) -> mpsc::Receiver<TranscriptEvent> {
    let plan = overlap::Plan::new(&backend, offer);
    let (tx, rx) = mpsc::channel::<TranscriptEvent>(64);

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    if matches!(&backend, SttBackendCfg::Gigaam { .. }) {
        log::error!("local GigaAM STT is not supported on this platform");
        drop(tx);
        return rx;
    }

    let capacity = Arc::new(tokio::sync::Semaphore::new(MAX_LIVE_REQUESTS));
    // Limit active calls independently of the backlog. Do not park
    // extra blocking workers on GigaAM's single shared model mutex.
    let concurrency = if matches!(&backend, SttBackendCfg::Gigaam { .. }) {
        1
    } else {
        6
    };
    let slots = Arc::new(tokio::sync::Semaphore::new(concurrency));

    tokio::spawn(async move {
        // Resolve the one shared GigaAM model OFF the async executor when the
        // local backend is selected. Live and ad-hoc flows serialize on this
        // model instead of retaining separate hundreds-of-MiB ORT sessions.
        // A load failure leaves the pipeline producing no transcripts (the
        // Settings "Test" button surfaces the real error to the user).
        let gigaam: Option<SharedGigaamModel> =
            if let SttBackendCfg::Gigaam { model_dir } = &backend {
                let dir = model_dir.clone();
                match tokio::task::spawn_blocking(move || shared_gigaam_model(&dir)).await {
                    Ok(Ok(model)) => {
                        log::info!("STT GigaAM model ready");
                        Some(model)
                    }
                    Ok(Err(_)) => {
                        log::error!("STT GigaAM load failed; local STT paused");
                        None
                    }
                    Err(_) => {
                        log::error!("STT GigaAM load task join failed");
                        None
                    }
                }
            } else {
                None
            };

        // `reqwest::Client::builder().build()` only fails if TLS init
        // fails — that's a process-wide TLS backend initialization failure,
        // not a recoverable runtime condition. Exempt from `expect_used` deny.
        #[allow(
            clippy::expect_used,
            reason = "TLS-init failure is non-recoverable at process startup"
        )]
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("reqwest client");

        // Resolve the HTTP target (url, optional bearer, model) once for the
        // Whisper-style backends only.
        let http_target = whisper_http_target(&backend);

        // Per-source rolling buffer + silence tracking
        let mut buffers: HashMap<AudioSource, Utterance> = HashMap::new();
        let mut next_segment_id = 1u64;
        let mut tts_suppressed_sources: HashSet<AudioSource> = HashSet::new();

        let mut max_rms_log: HashMap<AudioSource, (f32, u64)> = HashMap::new();
        while let Some(chunk) = audio_rx.recv().await {
            // Drain remaining input so the upstream recorder can finish
            // teeing the capture tail, without restarting stopped-session STT.
            if tx.is_closed() {
                buffers.clear();
                continue;
            }
            // Health: bump audio-frame timestamp. Chunks arrive every ~200ms
            // so this is plenty granular for the 15s "degraded" threshold.
            health.last_audio_frame_ms.store(
                crate::journal::now_unix_ms() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            // Drop read-aloud audio at ingestion, not only when a VAD buffer
            // eventually flushes. Exact Tera DONE can then unmute immediately
            // without submitting the buffered tail of the spoken tile.
            if crate::tts::should_suppress_stt() {
                buffers.remove(&chunk.source);
                if tts_suppressed_sources.insert(chunk.source) {
                    log::info!(
                        "STT suppression entered for {:?} — read-aloud playback active",
                        chunk.source
                    );
                }
                continue;
            }
            if tts_suppressed_sources.remove(&chunk.source) {
                log::info!(
                    "STT suppression cleared for {:?} — starting a fresh buffer",
                    chunk.source
                );
            }
            let mic_active = plan.active()
                && chunk.source == AudioSource::System
                && buffers.get(&AudioSource::Mic).is_some_and(|m| m.had_voice);
            let utt = buffers.entry(chunk.source).or_default();
            let rms = utt.append(&chunk.pcm_i16);
            // Every ~5s log the max RMS we saw — helps diagnose silent/missing capture.
            let entry = max_rms_log.entry(chunk.source).or_insert((0.0, 0));
            if rms > entry.0 {
                entry.0 = rms;
            }
            entry.1 = entry.1.saturating_add(1);
            if entry.1 >= 25 {
                log::info!(
                    "STT [{:?}] last 5s max-RMS={:.1} (VAD threshold {})",
                    chunk.source,
                    entry.0,
                    VAD_RMS_THRESHOLD
                );
                entry.0 = 0.0;
                entry.1 = 0;
            }
            let chunk_duration_ms = (chunk.pcm_i16.len() as u64 * 1000) / TARGET_SAMPLE_RATE as u64;

            if rms < VAD_RMS_THRESHOLD {
                utt.silent_run_ms = utt.silent_run_ms.saturating_add(chunk_duration_ms);
            } else {
                // H (fable) — snap the utterance start to VOICE ONSET, not the buffer's first
                // chunk. Each channel's first captured chunk is ~t0 and the buffer accumulates
                // leading silence until voice arrives, so without this the first voiced line on
                // BOTH channels inherited start≈0 and displayed "00:00" (wrong order + timecodes).
                // timestamp_ms is stamped at chunk END. Zero is a valid onset
                // for the first block, so only had_voice tracks initialization.
                if !utt.had_voice {
                    if chunk.source == AudioSource::System {
                        plan.before_first_voice(utt, chunk.pcm_i16.len());
                    }
                    utt.start_ts_ms = chunk.timestamp_ms.saturating_sub(chunk_duration_ms);
                }
                utt.silent_run_ms = 0;
                utt.had_voice = true;
                utt.speech_end_ts_ms = chunk.timestamp_ms;
            }

            let dur_sec = utt.gate.sample_count as f32 / TARGET_SAMPLE_RATE as f32;
            let cap_sec = utterance_cap_sec(chunk.source);
            let (mut should_flush, forced_by_size) =
                utterance_flush_decision(dur_sec, utt.silent_run_ms, utt.had_voice, cap_sec);
            if plan.active() && chunk.source == AudioSource::System {
                if let Some(model) = &gigaam {
                    utt.work.extend(rms, utt.silent_run_ms);
                    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
                    if !mic_active && !should_flush {
                        plan.try_begin(utt, model, &slots, chunk.pcm_i16.len(), rms);
                    }
                    if should_flush
                        && !forced_by_size
                        && utt.work.wait_for_continuation(utt.silent_run_ms)
                    {
                        #[cfg(feature = "setup-ui-test")]
                        log::info!(
                            "STT waiting for continuation after {} ms",
                            utt.silent_run_ms
                        );
                        should_flush = false;
                    }
                }
            }
            if forced_by_size {
                // info, not warn (v0.17.1 audit): the size-cap flush is normal,
                // designed behavior for continuous speech — a warn read like an
                // error in the tester log once the log facade went live.
                log::info!(
                    "STT forced flush for {:?}: {:.1}s buffer reached cap ({}s) — \
                     had_voice={} silent_run={}ms (VAD threshold {})",
                    chunk.source,
                    dur_sec,
                    cap_sec,
                    utt.had_voice,
                    utt.silent_run_ms,
                    VAD_RMS_THRESHOLD,
                );
            }

            let finished = should_flush.then(|| std::mem::take(utt));
            if plan.active() && chunk.source == AudioSource::Mic && rms >= VAD_RMS_THRESHOLD {
                // Yield before the microphone can queue for a recognition slot.
                if let Some(system) = buffers.get_mut(&AudioSource::System) {
                    system.work.mic_interrupted();
                }
            }
            if let Some(to_send) = finished {
                buffers.remove(&chunk.source);

                // Anti-hallucination gate: buffer must look like real speech.
                // Catches "background noise + keyboard click" patterns that
                // would otherwise trip Whisper into producing fake transcripts.
                let speech_like = to_send.gate.likely_speech();
                if !speech_like {
                    log::info!(
                        "noise-gate dropped {:?} buffer ({:.1}s) — pre-STT",
                        chunk.source,
                        dur_sec
                    );
                }
                // Anti-feedback: drop EITHER source while the read-aloud plays.
                // The system loopback hears the TTS directly; the MIC picks up the
                // speakers' acoustic echo (the tester saw read-aloud text appear on
                // the bar — the mic path was previously ungated). Both would be
                // transcribed (shown on the bar / answered by the AI). The user is
                // listening to the read-aloud, not talking, so suppressing both is
                // correct; `is_speaking` clears shortly after playback ends.
                let tts_feedback = crate::tts::should_suppress_stt();
                if tts_feedback {
                    log::info!(
                        "dropped {:?} buffer ({dur_sec:.1}s) — read-aloud is playing",
                        chunk.source
                    );
                }
                if to_send.had_voice && dur_sec >= MIN_UTTERANCE_SEC && speech_like && !tts_feedback
                {
                    let src = chunk.source;
                    let sample_count = to_send.samples.len();
                    let metadata = TranscriptMetadata {
                        source: src,
                        timestamp_ms: to_send.start_ts_ms,
                        segment_id: next_segment_id,
                        flush_reason: if to_send.silent_run_ms >= VAD_HANG_MS {
                            FlushReason::Silence
                        } else {
                            FlushReason::MaxDuration
                        },
                        speech_end_ts_ms: to_send.speech_end_ts_ms,
                    };
                    next_segment_id = next_segment_id.saturating_add(1);
                    let job = LiveRequest {
                        capacity: capacity.clone(),
                        slots: slots.clone(),
                        tx: tx.clone(),
                        health: health.clone(),
                        metadata,
                        sample_count,
                    };

                    if let Some(model) = &gigaam {
                        // In-process GigaAM — run inference on a blocking thread.
                        let model = model.clone();
                        let samples = to_send.samples;
                        log::info!(
                            "STT submitting {:?}: {} samples ({:.1}s, gigaam)",
                            src,
                            sample_count,
                            dur_sec
                        );
                        #[cfg(feature = "setup-ui-test")]
                        log::info!(
                            "STT boundary segment={} speech_end={} flush={}",
                            metadata.segment_id,
                            metadata.speech_end_ts_ms,
                            chunk.timestamp_ms
                        );
                        let mut work = to_send.work;
                        work.on_boundary(&samples, metadata);
                        job.submit(work.finish(model, samples, metadata, plan.cost_monitor()));
                    } else if let SttBackendCfg::Subscription { id, processor } = &backend {
                        let id = id.clone();
                        let processor = processor.clone();
                        job.submit(async move {
                            transcribe_subscription_once("", &id, &processor, &to_send.samples)
                                .await
                        });
                    } else if let Some((url, bearer, model)) = http_target.clone() {
                        // Cloud Groq or local whisper-server — HTTP multipart.
                        let client = client.clone();
                        let language = language.clone();
                        let whisper_prompt = whisper_prompt.clone();
                        log::info!(
                            "STT submitting {:?}: {} samples ({:.1}s, HTTP)",
                            src,
                            sample_count,
                            dur_sec
                        );
                        job.submit(async move {
                            transcribe(
                                &client,
                                &url,
                                bearer.as_deref(),
                                &to_send.samples,
                                language.as_deref(),
                                whisper_prompt.as_deref(),
                                &model,
                            )
                            .await
                        });
                    }
                }
            }
        }
        log::info!("STT pipeline exit");
    });

    rx
}

#[derive(Default)]
struct Utterance {
    work: overlap::Work,
    samples: Vec<i16>,
    gate: SpeechGate,
    start_ts_ms: u64,
    speech_end_ts_ms: u64,
    silent_run_ms: u64,
    had_voice: bool,
}

impl Utterance {
    fn append(&mut self, samples: &[i16]) -> f32 {
        let rms = self.gate.push(samples);
        if self.samples.is_empty() {
            // An idle digital input can deliver hours of exact zeros. Keep its
            // duration for the flush cap and the noise gate, and materialize
            // the prefix only if the recognizer could need the recording.
            if rms == 0.0 {
                return rms;
            }
            self.samples.reserve(self.gate.sample_count);
            self.samples
                .resize(self.gate.sample_count - samples.len(), 0);
        }
        self.samples.extend_from_slice(samples);
        rms
    }
}

/// Pre-Whisper noise gate. Returns true for likely speech. Prevents hallucinations
/// like "subscribe to my channel" / "продолжение следует" / repetition
/// loops that fire when the model sees mostly-silent input.
///
/// Two tests must both pass to consider it speech:
///   1. Mean RMS over the WHOLE buffer ≥ VAD_RMS_THRESHOLD * MIN_MEAN_RMS_FRACTION
///   2. Fraction of 200ms chunks above VAD threshold ≥ MIN_VOICE_CHUNK_RATIO
pub fn buffer_likely_speech(samples: &[i16]) -> bool {
    let mut gate = SpeechGate::default();
    gate.push(samples);
    gate.likely_speech()
}

const GATE_BLOCK: usize = TARGET_SAMPLE_RATE as usize / 5;

/// Device callbacks are not necessarily 200 ms long. Compute the RMS for each
/// callback and the gate's fixed 200 ms blocks in one pass, carrying only the
/// unfinished block's energy between callbacks. The sums of squared i16 samples
/// in a live utterance are exact in f64, regardless of callback boundaries.
#[derive(Default)]
struct SpeechGate {
    sample_count: usize,
    energy: f64,
    partial_energy: f64,
    voiced_blocks: usize,
}

impl SpeechGate {
    fn push(&mut self, mut samples: &[i16]) -> f32 {
        let len = samples.len();
        if len == 0 {
            return 0.0;
        }
        let mut chunk_energy = 0.0;
        while !samples.is_empty() {
            let remaining = GATE_BLOCK - self.sample_count % GATE_BLOCK;
            let (part, tail) = samples.split_at(remaining.min(samples.len()));
            let sum = block_energy(part);
            chunk_energy += sum;
            self.partial_energy += sum;
            self.sample_count += part.len();
            if part.len() == remaining {
                if rms_from_energy(self.partial_energy, GATE_BLOCK) > VAD_RMS_THRESHOLD {
                    self.voiced_blocks += 1;
                }
                self.partial_energy = 0.0;
            }
            samples = tail;
        }
        self.energy += chunk_energy;
        rms_from_energy(chunk_energy, len)
    }

    fn likely_speech(&self) -> bool {
        if self.sample_count == 0 {
            return false;
        }
        let mean = rms_from_energy(self.energy, self.sample_count);
        if mean < VAD_RMS_THRESHOLD * MIN_MEAN_RMS_FRACTION {
            log::debug!(
                "noise-gate: skip — mean RMS {:.1} < {:.1}",
                mean,
                VAD_RMS_THRESHOLD * MIN_MEAN_RMS_FRACTION
            );
            return false;
        }
        let tail = self.sample_count % GATE_BLOCK;
        let voiced_tail =
            tail != 0 && rms_from_energy(self.partial_energy, tail) > VAD_RMS_THRESHOLD;
        let voiced = self.voiced_blocks + usize::from(voiced_tail);
        let total = self.sample_count.div_ceil(GATE_BLOCK);
        let ratio = voiced as f32 / total as f32;
        if ratio < MIN_VOICE_CHUNK_RATIO {
            log::debug!(
                "noise-gate: skip — voice ratio {:.0}% < {:.0}%",
                ratio * 100.0,
                MIN_VOICE_CHUNK_RATIO * 100.0
            );
            return false;
        }
        true
    }
}

/// Post-Whisper hallucination filter. Returns true if text looks like a
/// Whisper hallucination (silence/noise → fabricated phrase). Drop those.
///
/// Known patterns observed in the wild:
/// - "Thank you for watching", "Subscribe to my channel" (YouTube-trained)
/// - "Продолжение следует", "Спасибо за просмотр" (Russian YT artifacts)
/// - Repetition loops: "опыт опыт опыт опыт"
/// - Single very-short non-word: ".", "—", "..."
/// - Only punctuation/whitespace
pub fn is_likely_hallucination(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    // Pure punctuation / no alphanumeric chars at all.
    if !trimmed.chars().any(|c| c.is_alphanumeric()) {
        return true;
    }
    let lower = trimmed.to_lowercase();

    // Only suppress complete stock phrases. A quoted phrase or a job title
    // inside a genuine utterance is not evidence of silence.
    const KNOWN_HALLUCINATIONS: &[&str] = &[
        // English
        "subscribe to my channel",
        "subscribe to our channel",
        "thanks for watching",
        "thank you for watching",
        "please like and subscribe",
        "don't forget to subscribe",
        // Russian / YouTube
        "продолжение следует",
        "спасибо за просмотр",
        "подпишись на канал",
        "подпишитесь на канал",
        "не забудьте подписаться",
        "не забудьте подписаться на канал",
        "ставьте лайки",
        // Common gibberish leak from training data
        "субтитры подогнал",
        "редактор субтитров",
        // Live-test 2026-05-25: Russian YouTube subtitlers — Whisper
        // hallucinates these as the audio's "credits line" during silence.
        "субтитры создавал",
        "субтитры от",
        "dimatorzok",
        "dima torzok",
        "субтитры подготовил",
        "перевод субтитров",
        "автор субтитров",
    ];
    let phrase = lower.trim_matches(|c: char| !c.is_alphanumeric());
    if KNOWN_HALLUCINATIONS.contains(&phrase) {
        return true;
    }

    // Repetition loop: same word repeated ≥3 times in a row.
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.len() >= 3 {
        // Same-word loop ("опыт опыт опыт ...")
        let all_same = words.iter().all(|w| *w == words[0]);
        if all_same {
            return true;
        }
        // Same 2-word phrase repeated ("опыт работы опыт работы опыт работы")
        if words.len() >= 6 && words.len().is_multiple_of(2) {
            let pair_match = (0..words.len() / 2)
                .all(|i| words[2 * i] == words[0] && words[2 * i + 1] == words[1]);
            if pair_match {
                return true;
            }
        }
    }

    false
}

#[cfg(test)]
fn rms_i16(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let energy = samples
        .chunks(TARGET_SAMPLE_RATE as usize / 5)
        .map(block_energy)
        .sum();
    rms_from_energy(energy, samples.len())
}

// The sum of 3200 squared i16 samples fits exactly in i64 even at full scale.
fn block_energy(block: &[i16]) -> f64 {
    block.iter().map(|&s| i64::from(s).pow(2)).sum::<i64>() as f64
}

fn rms_from_energy(energy: f64, count: usize) -> f32 {
    (energy / count as f64).sqrt() as f32
}

/// Process-global single-entry GigaAM cache shared by live sessions and
/// ad-hoc transcription. One model costs hundreds of MiB; keeping separate
/// live and one-shot copies exceeded 1 GiB on Apple Silicon. The model mutex
/// intentionally serialises simultaneous live/PTT inference to keep one copy.
type SharedGigaamModel = Arc<Mutex<gigaam_shim::Model>>;
static GIGAAM_CACHE: GigaamCache<SharedGigaamModel> = GigaamCache::new();

struct GigaamCache<T> {
    // Serialize expensive loads, but never make a stop or settings change
    // wait for a speculative model load.
    loading: parking_lot::Mutex<()>,
    state: parking_lot::Mutex<GigaamState<T>>,
}

struct GigaamState<T> {
    model: Option<(String, T)>,
    // Only a stop, backend change or accelerator change invalidates waiting
    // requests. Two real callers queued together should still share a model.
    generation: u64,
    startup: bool,
}

impl<T: Clone> GigaamCache<T> {
    const fn new() -> Self {
        Self {
            loading: parking_lot::Mutex::new(()),
            state: parking_lot::Mutex::new(GigaamState {
                model: None,
                generation: 0,
                startup: true,
            }),
        }
    }

    fn claim(&self, dir: &str, load: impl FnOnce() -> Result<T>) -> Result<T> {
        // Capture the generation before waiting for an expensive warm-up.
        let generation = self.state.lock().generation;
        self.claim_in(generation, dir, load)
    }

    fn claim_in(&self, generation: u64, dir: &str, load: impl FnOnce() -> Result<T>) -> Result<T> {
        let _loading = self.loading.lock();
        let stale_warmup = {
            let mut state = self.state.lock();
            if state.generation != generation {
                // Finish the in-flight request without repopulating or
                // evicting the model chosen after a reset.
                drop(state);
                return load();
            }
            let startup = std::mem::take(&mut state.startup);
            if let Some((cached, model)) = &state.model {
                if cached == dir {
                    return Ok(model.clone());
                }
            }
            if startup {
                state.model.take()
            } else {
                None
            }
        };
        // A different model was selected while startup was in progress.
        // Release the unused one before allocating its replacement.
        drop(stale_warmup);
        let model = load()?;
        let mut state = self.state.lock();
        if state.generation == generation {
            state.model = Some((dir.to_owned(), model.clone()));
        }
        Ok(model)
    }

    fn warm(&self, dir: &str, load: impl FnOnce() -> Result<T>) -> Result<bool> {
        let Some(_loading) = self.loading.try_lock() else {
            return Ok(false);
        };
        {
            let state = self.state.lock();
            if !state.startup || state.model.is_some() {
                return Ok(false);
            }
        }
        let model = load()?;
        let mut state = self.state.lock();
        if !state.startup {
            return Ok(false);
        }
        state.model = Some((dir.to_owned(), model));
        Ok(true)
    }

    fn clear(&self, startup_only: bool) {
        let retired = {
            let mut state = self.state.lock();
            if startup_only {
                if !state.startup {
                    return;
                }
            } else {
                state.generation = state.generation.wrapping_add(1);
            }
            state.startup = false;
            state.model.take()
        };
        // An ORT session may take time to release. Drop it outside the lock.
        drop(retired);
    }
}

fn shared_gigaam_model(model_dir: &str) -> Result<SharedGigaamModel> {
    GIGAAM_CACHE.claim(model_dir, || {
        Ok(Arc::new(Mutex::new(load_gigaam(model_dir)?)))
    })
}

/// A short hand-off to a session or push-to-talk, never a second model.
/// Settings tests still perform their own fresh package validation.
pub async fn warm_local_at_startup(backend: SttBackendCfg) -> Result<bool> {
    let model_dir = match backend {
        SttBackendCfg::Gigaam { model_dir } => model_dir,
        SttBackendCfg::Whisper { .. } => {
            return test_connection_backend(&backend).await.map(|_| true)
        }
        _ => return Ok(false),
    };
    let warmed = tokio::task::spawn_blocking(move || {
        GIGAAM_CACHE.warm(&model_dir, || {
            Ok(Arc::new(Mutex::new(load_gigaam(&model_dir)?)))
        })
    })
    .await
    .map_err(|_| anyhow::anyhow!(GIGAAM_LOAD_FAILED))?
    .map_err(|error| public_gigaam_load_error(error, GIGAAM_LOAD_FAILED))?;
    if warmed {
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            let _ = tokio::task::spawn_blocking(|| GIGAAM_CACHE.clear(true)).await;
        });
    }
    Ok(warmed)
}

/// Drop the cache's strong model handle. In-flight live/ad-hoc calls retain
/// their own `Arc` until they finish. Call after accelerator/provider changes
/// and at session stop so idle memory returns to the OS when work is complete.
pub fn reset_gigaam_cache() {
    GIGAAM_CACHE.clear(false);
}

/// Public one-shot transcription helper for ad-hoc flows (e.g. prep recording).
/// Provider-aware: cloud Groq, subscription speech, local whisper-server, or in-process GigaAM
/// (shared through `GIGAAM_CACHE` with the live pipeline so repeated or
/// simultaneous calls reuse one memory-bounded model instance).
pub async fn transcribe_once(
    backend: &SttBackendCfg,
    pcm: &[i16],
    language: Option<&str>,
    whisper_prompt: Option<&str>,
) -> Result<String> {
    match backend {
        SttBackendCfg::Subscription { id, processor } => {
            transcribe_subscription_once("", id, processor, pcm).await
        }
        SttBackendCfg::Cloud { .. } | SttBackendCfg::Whisper { .. } => {
            let (url, bearer, model) =
                whisper_http_target(backend).context("missing Whisper transcription endpoint")?;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .context("build client")?;
            transcribe(
                &client,
                &url,
                bearer.as_deref(),
                pcm,
                language,
                whisper_prompt,
                &model,
            )
            .await
        }
        SttBackendCfg::Gigaam { model_dir } => {
            let dir = model_dir.clone();
            let pcm = pcm.to_vec();
            tokio::task::spawn_blocking(move || {
                let model = shared_gigaam_model(&dir).map_err(|e| {
                    // Don't surface the model_dir path (it embeds the user's
                    // username) into a screen-capturable tile.
                    public_gigaam_load_error(e, "local STT model failed to load (see log)")
                })?;
                gigaam_transcribe(&model, &pcm)
            })
            .await
            .map_err(|e| anyhow::anyhow!("GigaAM join: {e}"))?
        }
    }
}

/// An empty link uses the normal saved/discoverable identity.
async fn transcribe_subscription_once(
    link: &str,
    id: &str,
    processor: &str,
    pcm: &[i16],
) -> Result<String> {
    anyhow::ensure!(
        !pcm.is_empty()
            && pcm.len() as u64 <= SUBSCRIPTION_STT_MAX_SECONDS * u64::from(TARGET_SAMPLE_RATE),
        "Subscription speech requires a recording of up to 60 seconds"
    );
    let access = connect_subscription_stt(link, id, processor).await?;
    Ok(access.transcribe(pcm).await?)
}

async fn connect_subscription_stt(link: &str, id: &str, processor: &str) -> Result<ServiceAccess> {
    anyhow::ensure!(
        !id.trim().is_empty() && !processor.trim().is_empty(),
        "Subscription speech has no confirmed processor; choose it again in setup"
    );
    let catalogue = ServiceCatalogue::load(link).await?;
    validate_subscription_stt_grant(catalogue.capabilities(), id, processor)?;
    Ok(catalogue.connect(Operation::Stt, id).await?)
}

fn validate_subscription_stt_grant(
    capabilities: &Capabilities,
    id: &str,
    processor: &str,
) -> Result<()> {
    anyhow::ensure!(
        capabilities
            .stt
            .iter()
            .any(|entry| entry.id == id && entry.processor == processor),
        "The selected subscription speech grant or processor changed; confirm it again in setup"
    );
    Ok(())
}

async fn transcribe(
    client: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    pcm: &[i16],
    language: Option<&str>,
    prompt: Option<&str>,
    stt_model: &str,
) -> Result<String> {
    // Encode WAV once; reuse on retries.
    let wav = encode_wav_pcm_i16_mono_16k(pcm)?;

    // Exponential backoff: 0s, 1s, 2s (3 attempts total).
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0u32..3 {
        if attempt > 0 {
            let delay = std::time::Duration::from_millis(1000 * (1u64 << (attempt - 1)));
            tokio::time::sleep(delay).await;
            log::info!("STT retry attempt {} (after {:?})", attempt + 1, delay);
        }

        match transcribe_once_attempt(client, url, bearer, &wav, language, prompt, stt_model).await
        {
            Ok(text) => return Ok(text),
            Err(e) => {
                let msg = format!("{e:#}");
                if e.is::<crate::RateLimit>() || is_permanent_error(&msg) {
                    return Err(e);
                }
                log::warn!("STT attempt {} failed", attempt + 1);
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("STT failed after 3 attempts")))
}

/// Classify error message into "won't get better with retries". Used by
/// the STT retry loop to short-circuit auth/quota errors instead of
/// hammering Groq with 3 attempts.
///
/// Transport failures, 5xx, and 408 may be retried. Typed rate limits exit
/// through the separate throttling branch.
fn is_permanent_error(msg: &str) -> bool {
    // 401 invalid key, 403 IP-blocked, 404 model not found, 413 payload too large
    msg.contains("HTTP 401")
        || msg.contains("HTTP 403")
        || msg.contains("HTTP 404")
        || msg.contains("HTTP 413")
}

async fn transcribe_once_attempt(
    client: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    wav: &[u8],
    language: Option<&str>,
    prompt: Option<&str>,
    stt_model: &str,
) -> Result<String> {
    let part = reqwest::multipart::Part::bytes(wav.to_vec())
        .file_name("audio.wav")
        .mime_str("audio/wav")?;

    // Use configured model; fall back to default if empty.
    let model = if stt_model.is_empty() {
        DEFAULT_GROQ_MODEL
    } else {
        stt_model
    };
    let mut form = reqwest::multipart::Form::new()
        .text("model", model.to_string())
        .text("response_format", "json")
        .text("temperature", "0")
        .part("file", part);
    if let Some(lang) = language {
        if !lang.is_empty() {
            form = form.text("language", lang.to_string());
        }
    }
    // Whisper `prompt` parameter (OpenAI-compatible) biases the decoder
    // toward this vocabulary. Critical for technical terms in Russian
    // speech: without it "kubernetes" gets phonetised to "кобернетес".
    if let Some(p) = prompt {
        if !p.is_empty() {
            form = form.text("prompt", p.to_string());
        }
    }

    let mut req = client.post(url);
    if let Some(b) = bearer {
        req = req.bearer_auth(b);
    }
    // Generic on transport failure: a reqwest error's chain embeds the request
    // `url` (which may carry embedded credentials or private LAN IP), which must
    // NOT surface in the screen-capturable PTT tile, Diagnostics field, or the
    // shareable overlay-host.log. Log transport failure kind only; return a
    // secret-free message. Network errors stay retryable (no "HTTP 4xx" in the
    // text, so is_permanent_error keeps them in the loop).
    let resp = match req.multipart(form).send().await {
        Ok(r) => r,
        Err(e) => {
            log::warn!(
                "STT POST transport error ({})",
                crate::ai::control::transport_failure_kind(&e)
            );
            anyhow::bail!("STT network error");
        }
    };

    if !resp.status().is_success() {
        if let Some(rate_limit) = crate::RateLimit::from_response(&resp) {
            return Err(anyhow::Error::new(rate_limit).context("Speech provider rate-limited"));
        }
        let status = resp.status();
        // Keep the status (drives is_permanent_error + tells the user 401 vs 5xx)
        // but DROP the response body everywhere: it can carry paths/internals/
        // transcript that would paint into the PTT tile AND land in the shareable
        // "Собрать логи" export (P0-1). Log status + size only.
        let body = resp.text().await.unwrap_or_default();
        log::warn!(
            "{}",
            crate::http_log::http_error_line("STT", status.as_u16(), body.len())
        );
        anyhow::bail!("STT HTTP {status}");
    }

    let parsed: GroqResponse = resp
        .json()
        .await
        .map_err(|_| anyhow::anyhow!("parse stt json"))?;
    Ok(parsed.text)
}

/// Shared post-transcription handling for every backend: drop empty results,
/// apply the hallucination filter, bump the health timestamp on success, and
/// emit the `TranscriptEvent`.
async fn finish_transcript(
    result: Result<String>,
    metadata: TranscriptMetadata,
    sample_count: usize,
    tx: &mpsc::Sender<TranscriptEvent>,
    health: &crate::health::HealthSignals,
) {
    let src = metadata.source;
    match result {
        Ok(text) if !text.trim().is_empty() => {
            if is_likely_hallucination(&text) {
                // Log a COUNT, never the recognized text — overlay-host.log is
                // shareable (the "Collect logs" button) and must not carry the
                // user's meeting transcript.
                log::info!(
                    "STT [{:?}] hallucination filtered ({} chars)",
                    src,
                    text.chars().count()
                );
            } else {
                health.last_stt_ok_ms.store(
                    crate::journal::now_unix_ms() as u64,
                    std::sync::atomic::Ordering::Relaxed,
                );
                // COUNT only — never the recognized text (shareable log; no
                // meeting transcript in it).
                log::info!("STT got text [{:?}]: {} chars", src, text.chars().count());
                let _ = tx
                    .send(TranscriptEvent {
                        source: src,
                        text,
                        timestamp_ms: metadata.timestamp_ms,
                        segment_id: metadata.segment_id,
                        flush_reason: metadata.flush_reason,
                        speech_end_ts_ms: metadata.speech_end_ts_ms,
                    })
                    .await;
            }
        }
        Ok(_) => log::warn!(
            "STT returned EMPTY for {:?} ({} samples) — heard silence/noise",
            src,
            sample_count
        ),
        Err(e) if e.is::<crate::RateLimit>() => log::warn!("STT rate limited for {:?}", src),
        Err(_) => log::warn!("STT failed for {:?}", src),
    }
}

fn float_samples(pcm: &[i16]) -> Vec<f32> {
    pcm.iter().map(|&s| f32::from(s) / 32768.0).collect()
}

/// Run one in-process GigaAM transcription (called on a blocking thread).
/// Converts i16 PCM (16 kHz mono) to f32 in [-1, 1] then runs the shared model
/// under its mutex. GigaAM is Russian-specialised and takes no prompt.
fn gigaam_transcribe(model: &Arc<Mutex<gigaam_shim::Model>>, pcm: &[i16]) -> Result<String> {
    let f32s = float_samples(pcm);
    // Recover from a poisoned mutex instead of erroring out: a single ORT
    // panic on one utterance must not brick STT for the rest of the session
    // (the model's internal state is re-entrant per transcribe call).
    let mut m = model.lock().unwrap_or_else(|p| p.into_inner());
    m.transcribe_f32(&f32s)
}

/// Canonical Latin spellings of high-frequency loanwords that Whisper
/// notoriously cyrillicises wrong on Russian-language audio. Listed
/// FIRST in the Whisper prompt so the decoder biases strongest toward
/// these spellings — empirically Whisper weights the first ~50 tokens
/// of the prompt heaviest.
///
/// Curated from live-test mistranscriptions (#101 — alias scan): we
/// observed "Кубернетес" / "докер" / "имидж" / "Демеск" / "Прокмаст"
/// where Latin spelling would have been recognised by detector.
/// ~80 most-confusable Latin-spelled tech terms. Budget: ≤500 chars so
/// the user's trigger_keywords + meeting_context still fit in Whisper's
/// 700-char prompt window. Curated 2026-05-25 from real Russian-language
/// engineering transcripts (live tests + interview audio corpora) where
/// Whisper consistently mangled the spelling.
const CANONICAL_TECH_VOCAB: &str = "kubernetes k8s k3s docker containerd \
podman gitlab github jenkins ansible terraform helm kustomize argocd \
prometheus grafana alertmanager loki tempo jaeger elasticsearch kibana \
opensearch fluentbit fluentd vector etcd consul vault nomad nginx haproxy \
envoy traefik istio linkerd cilium calico flannel ingress service \
postgres pgbouncer mysql mariadb mongo redis memcached cassandra clickhouse \
cockroachdb kafka rabbitmq nats activemq pulsar \
aws gcp azure ec2 s3 rds eks gke aks lambda dynamodb cloudfront vpc iam \
proxmox vmware xcp openstack kvm qemu libvirt \
runner registry alpine debian ubuntu rhel systemd cgroup namespace \
dmesg journalctl iptables nftables bpf ebpf \
pipeline compose container image network cache volume statefulset \
deployment daemonset job cronjob configmap secret pvc";

/// Compose a Whisper `prompt` from the canonical tech vocab + user's
/// trigger keywords + a trimmed meeting context. Whisper uses this as
/// recent-context priming — terms appearing here are spelled correctly
/// in output far more often than without.
///
/// Layout, ordered by decoder weight (most influential first):
///   1. Canonical Latin tech vocab (constant, ~200 chars)
///   2. User's per-profile trigger keywords (config)
///   3. Trimmed meeting_context (whatever fits)
///
/// Groq Whisper inherits original limit ~224 tokens (≈800 chars). Cap.
///
/// Returns None if user has nothing custom — just CANONICAL_TECH_VOCAB
/// alone is too generic to bias correctly.
pub fn build_whisper_prompt(keywords: &str, meeting_context: &str) -> Option<String> {
    // Keep a safety margin below the provider's 896-character limit.
    const MAX_CHARS: usize = 700;

    let kw: Vec<&str> = keywords.split_whitespace().collect();
    let ctx = meeting_context.trim();
    if kw.is_empty() && ctx.is_empty() {
        return None;
    }

    let mut out = String::with_capacity(MAX_CHARS);
    // Lead with the canonical tech vocab so Whisper biases strongest here.
    // "Англоязычные термины пишутся латиницей" hints the decoder to keep
    // Latin spellings for the listed words even when audio is ambiguous.
    out.push_str(
        "Технический разговор о DevOps и SRE. Англоязычные термины \
                  пишутся латиницей: ",
    );

    // Reserve user keywords and a context snippet before trimming the
    // generic vocabulary. Keywords alone can exceed the full budget.
    let kw_joined = if !kw.is_empty() {
        Some(kw.join(", "))
    } else {
        None
    };
    let kw_section_len = kw_joined
        .as_ref()
        .map(|s| ". Дополнительно: ".chars().count() + s.chars().count())
        .unwrap_or(0);
    let ctx_section_min = if !ctx.is_empty() {
        ". Контекст: ".chars().count() + 80
    } else {
        0
    };
    let header_used = out.chars().count();
    let vocab_budget = MAX_CHARS
        .saturating_sub(header_used)
        .saturating_sub(kw_section_len)
        .saturating_sub(ctx_section_min);
    if vocab_budget >= CANONICAL_TECH_VOCAB.chars().count() {
        out.push_str(CANONICAL_TECH_VOCAB);
    } else {
        // Truncate vocab on whitespace boundary so we don't end mid-token
        // (Whisper would otherwise treat "kuberne" as a noise token).
        let trimmed: String = CANONICAL_TECH_VOCAB.chars().take(vocab_budget).collect();
        let cut = trimmed.rfind(' ').unwrap_or(trimmed.len());
        out.push_str(&trimmed[..cut]);
    }

    if let Some(joined) = kw_joined {
        out.push_str(". Дополнительно: ");
        out.push_str(&joined);
    }
    if !ctx.is_empty() {
        let remaining = MAX_CHARS.saturating_sub(out.chars().count() + 20);
        if remaining > 50 {
            let snippet: String = ctx.chars().take(remaining).collect();
            out.push_str(". Контекст: ");
            out.push_str(&snippet);
        }
    }

    if let Some((boundary, _)) = out.char_indices().nth(MAX_CHARS) {
        out.truncate(boundary);
    }
    Some(out)
}

/// Minimal RIFF WAVE encoder (PCM int16 mono, 16 kHz).
fn encode_wav_pcm_i16_mono_16k(pcm: &[i16]) -> Result<Vec<u8>> {
    let data_size = (pcm.len() * 2) as u32;
    let riff_size = 36 + data_size;
    let mut out = Vec::with_capacity(44 + data_size as usize);

    out.write_all(b"RIFF")?;
    out.write_all(&riff_size.to_le_bytes())?;
    out.write_all(b"WAVE")?;

    // fmt chunk
    out.write_all(b"fmt ")?;
    out.write_all(&16u32.to_le_bytes())?; // chunk size
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&1u16.to_le_bytes())?; // mono
    out.write_all(&TARGET_SAMPLE_RATE.to_le_bytes())?; // sample rate
    out.write_all(&(TARGET_SAMPLE_RATE * 2).to_le_bytes())?; // byte rate
    out.write_all(&2u16.to_le_bytes())?; // block align
    out.write_all(&16u16.to_le_bytes())?; // bits per sample

    // data chunk
    out.write_all(b"data")?;
    out.write_all(&data_size.to_le_bytes())?;
    for &s in pcm {
        out.write_all(&s.to_le_bytes())?;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn startup_hands_one_model_to_live_session_without_reloading() -> Result<()> {
        let cache = GigaamCache::new();
        let model = Arc::new(7);
        assert!(cache.warm("one", || Ok(model.clone()))?);
        let live = cache.claim("one", || panic!("loaded twice"))?;
        cache.clear(true);
        let ptt = cache.claim("one", || panic!("expired an active model"))?;
        assert!(Arc::ptr_eq(&live, &ptt));
        assert!(Arc::ptr_eq(&live, &model));
        cache.clear(false);
        assert!(!cache.warm("one", || panic!("warm after stop"))?);
        assert_eq!(Arc::strong_count(&model), 3);
        Ok(())
    }

    #[test]
    fn startup_drops_unclaimed_models_and_honours_a_reset_during_load() -> Result<()> {
        let cache = GigaamCache::new();
        let model = Arc::new(1);
        assert!(cache.warm("one", || Ok(model.clone()))?);
        cache.clear(true);
        assert_eq!(Arc::strong_count(&model), 1);

        let cache = GigaamCache::new();
        assert!(!cache.warm("one", || {
            cache.clear(false);
            Ok(model.clone())
        })?);
        assert_eq!(Arc::strong_count(&model), 1);
        let current = cache.claim("two", || Ok(Arc::new(2)))?;
        assert_eq!(*current, 2);
        assert!(!cache.warm("one", || panic!("late startup"))?);
        Ok(())
    }

    #[test]
    fn startup_waiter_cannot_restore_a_model_after_a_reset() -> Result<()> {
        let cache = GigaamCache::new();
        let queued = cache.state.lock().generation;
        assert!(!cache.warm("old", || {
            cache.clear(false);
            Ok(Arc::new(1))
        })?);
        let fresh = cache.claim("new", || Ok(Arc::new(2)))?;
        let stale = cache.claim_in(queued, "old", || Ok(Arc::new(1)))?;
        assert_eq!(Arc::strong_count(&stale), 1);
        assert!(Arc::ptr_eq(
            &fresh,
            &cache.claim("new", || panic!("evicted"))?
        ));

        let racing = cache.claim("third", || {
            cache.clear(false);
            Ok(Arc::new(3))
        })?;
        assert_eq!(Arc::strong_count(&racing), 1);
        assert!(cache.state.lock().model.is_none());
        Ok(())
    }

    #[test]
    fn changing_the_model_retires_a_warmup_even_if_loading_fails() -> Result<()> {
        let cache = GigaamCache::new();
        let previous = Arc::new(1);
        assert!(cache.warm("one", || Ok(previous.clone()))?);
        assert!(cache
            .claim("two", || {
                assert_eq!(Arc::strong_count(&previous), 1);
                anyhow::bail!("unavailable")
            })
            .is_err());
        assert_eq!(Arc::strong_count(&previous), 1);
        Ok(())
    }

    #[tokio::test]
    async fn startup_does_not_probe_cloud_or_subscription_speech() -> Result<()> {
        for backend in [
            SttBackendCfg::Cloud {
                api_key: String::new(),
                model: String::new(),
            },
            SttBackendCfg::Subscription {
                id: String::new(),
                processor: String::new(),
            },
        ] {
            assert!(!warm_local_at_startup(backend).await?);
        }
        Ok(())
    }

    #[test]
    fn subscription_stt_requires_exact_id_and_processor_in_speech_catalogue() {
        use crate::guided_setup::subscription::Speech;

        let mut capabilities = Capabilities {
            answers: vec![],
            stt: vec![Speech {
                id: "speech-v1".into(),
                name: "Speech".into(),
                processor: "Example Speech".into(),
            }],
            tts: vec![],
        };
        let check = |capabilities: &Capabilities, id: &str, processor: &str| {
            validate_subscription_stt_grant(capabilities, id, processor).is_ok()
        };
        assert!(check(&capabilities, "speech-v1", "Example Speech"));
        assert!(!check(&capabilities, "speech-v2", "Example Speech"));
        assert!(!check(&capabilities, "speech-v1", "example speech"));
        assert!(!check(&capabilities, "speech-v1", "Example Speech "));
        capabilities.stt[0].processor = "Replacement Speech".into();
        assert!(!check(&capabilities, "speech-v1", "Example Speech"));
        capabilities.tts = std::mem::take(&mut capabilities.stt);
        assert!(!check(&capabilities, "speech-v1", "Replacement Speech"));
    }

    #[tokio::test]
    async fn subscription_stt_rejects_missing_consent_and_oversized_pcm_before_catalogue() {
        let oversized =
            vec![0; (SUBSCRIPTION_STT_MAX_SECONDS * u64::from(TARGET_SAMPLE_RATE)) as usize + 1];
        for pcm in [&[][..], oversized.as_slice()] {
            let error = transcribe_subscription_once("invalid", "speech-v1", "Example Speech", pcm)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("up to 60 seconds"));
        }
        for (id, processor) in [("", "Example Speech"), ("speech-v1", " ")] {
            let error = transcribe_subscription_once("invalid", id, processor, &[1])
                .await
                .unwrap_err();
            assert!(error.to_string().contains("no confirmed processor"));
        }
    }

    #[test]
    fn live_utterance_flushes_at_per_source_caps_or_four_silent_chunks() {
        assert_eq!(SYSTEM_MAX_UTTERANCE_SEC, 10);
        assert_eq!(DEFAULT_MAX_UTTERANCE_SEC, 10);
        assert_eq!(VAD_HANG_MS, 800);

        let sys_cap = utterance_cap_sec(AudioSource::System);
        let mic_cap = utterance_cap_sec(AudioSource::Mic);
        assert_eq!(sys_cap, 10);
        assert_eq!(mic_cap, 10);

        // Utterance stays buffered at 9.9s and flushes at 10.0s
        assert_eq!(
            utterance_flush_decision(9.9, 600, true, sys_cap),
            (false, false)
        );
        assert_eq!(
            utterance_flush_decision(10.0, 0, false, sys_cap),
            (true, true)
        );
        assert_eq!(
            utterance_flush_decision(9.9, 600, true, mic_cap),
            (false, false)
        );
        assert_eq!(
            utterance_flush_decision(10.0, 0, false, mic_cap),
            (true, true)
        );

        // 800ms voice-silence flushes before cap
        assert_eq!(
            utterance_flush_decision(2.0, 800, true, sys_cap),
            (true, false)
        );
        assert_eq!(
            utterance_flush_decision(5.0, 800, true, mic_cap),
            (true, false)
        );
    }

    #[test]
    fn permanent_error_classification_survives_redaction() {
        // After secret-redaction, non-2xx errors keep the status (so auth/quota
        // stay permanent → no pointless retries) while the body is dropped.
        assert!(is_permanent_error("STT HTTP 401 Unauthorized"));
        assert!(is_permanent_error("STT HTTP 403 Forbidden"));
        assert!(is_permanent_error("STT HTTP 404 Not Found"));
        assert!(is_permanent_error("STT HTTP 413 Payload Too Large"));
        // Transport failures are now generic + retryable (carry no HTTP status).
        assert!(!is_permanent_error("STT network error"));
        assert!(!is_permanent_error("whisper-server unreachable"));
        // 5xx retry; HTTP 429 is handled by the typed branch.
        assert!(!is_permanent_error("STT HTTP 500 Internal Server Error"));
        assert!(!is_permanent_error("STT HTTP 429 Too Many Requests"));
    }

    #[test]
    fn wav_header_is_44_bytes() {
        let pcm = vec![0i16; 1600]; // 100 ms
        let wav = encode_wav_pcm_i16_mono_16k(&pcm).unwrap();
        assert_eq!(wav.len(), 44 + pcm.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
    }

    /// INTEGRATION: encode PCM → decode with a real WAV library (hound) →
    /// confirm samples + format match. This is what actually proves Whisper
    /// can read what we send (vs just checking magic bytes).
    #[test]
    fn wav_roundtrip_through_hound_preserves_samples_and_format() {
        // Deterministic non-trivial signal: triangle-ish wave + DC offset.
        let pcm_in: Vec<i16> = (0..1600)
            .map(|i| {
                let phase = (i * 7) % 1000 - 500;
                (phase * 30) as i16
            })
            .collect();

        let wav_bytes = encode_wav_pcm_i16_mono_16k(&pcm_in).unwrap();

        let cursor = std::io::Cursor::new(wav_bytes);
        let reader = hound::WavReader::new(cursor).expect("hound must accept our WAV");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1, "must be mono");
        assert_eq!(
            spec.sample_rate, 16_000,
            "must be 16 kHz (Whisper requirement)"
        );
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);

        let pcm_out: Vec<i16> = reader.into_samples::<i16>().map(|r| r.unwrap()).collect();
        assert_eq!(pcm_out.len(), pcm_in.len(), "sample count must match");
        assert_eq!(pcm_out, pcm_in, "samples must be bit-exact after roundtrip");
    }

    #[test]
    fn rms_of_zeros_is_zero() {
        assert_eq!(rms_i16(&[0, 0, 0, 0]), 0.0);
    }

    #[test]
    fn rms_of_const_is_const() {
        let v: Vec<i16> = vec![100; 1000];
        let r = rms_i16(&v);
        assert!((r - 100.0).abs() < 0.01);
    }

    #[test]
    fn rms_handles_empty_input_without_div_by_zero() {
        // RMS of [] must not NaN/inf — should be 0.
        assert_eq!(rms_i16(&[]), 0.0);
    }

    #[test]
    fn rms_ignores_sign_via_squaring() {
        // |-100| == |+100| under RMS (squared then sqrt).
        let pos: Vec<i16> = vec![100; 500];
        let neg: Vec<i16> = vec![-100; 500];
        assert!((rms_i16(&pos) - rms_i16(&neg)).abs() < 0.01);
    }

    #[test]
    fn rms_max_amplitude_does_not_overflow_or_nan() {
        // i16::MAX squared as f64 is well within range, but i16::MIN squared
        // is special (|-32768| > i16::MAX). Make sure f64 path handles it.
        let v: Vec<i16> = vec![i16::MIN; 100];
        let r = rms_i16(&v);
        assert!(r.is_finite(), "RMS of i16::MIN must not be NaN/inf");
        assert!((r - 32768.0).abs() < 1.0, "expected ≈32768, got {r}");
    }

    // ── WAV encoder edge cases ──

    #[test]
    fn wav_with_empty_pcm_produces_valid_header_only() {
        let wav = encode_wav_pcm_i16_mono_16k(&[]).unwrap();
        assert_eq!(wav.len(), 44, "header is exactly 44 bytes for 0-sample PCM");
        // data chunk size (bytes 40..44) must be 0.
        assert_eq!(&wav[40..44], &[0, 0, 0, 0], "data chunk size = 0");
        // RIFF size (bytes 4..8) = 36 + 0
        assert_eq!(&wav[4..8], &36u32.to_le_bytes());
    }

    #[test]
    fn wav_riff_size_matches_actual_content_length() {
        // 1000 samples = 2000 bytes data → RIFF size = 36 + 2000 = 2036
        let pcm = vec![0i16; 1000];
        let wav = encode_wav_pcm_i16_mono_16k(&pcm).unwrap();
        let riff_size = u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]);
        assert_eq!(riff_size, 2036);
        let data_size = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]);
        assert_eq!(data_size, 2000);
    }

    #[tokio::test]
    async fn stt_transport_failure_kind_does_not_leak_urls() {
        // Construct an actual reqwest::Error containing sensitive credentials in the URL
        let client = reqwest::Client::builder().build().unwrap();
        let err = client
            .get("http://user:secret_pass@127.0.0.1:1/test")
            .send()
            .await
            .unwrap_err();

        // Ensure {err:#} would have leaked the URL/credentials
        let err_chain = format!("{err:#}");
        assert!(
            err_chain.contains("secret_pass") || err_chain.contains("127.0.0.1"),
            "reqwest error chain should contain URL details"
        );

        // Verify transport_failure_kind returns only a safe category label
        let kind = crate::ai::control::transport_failure_kind(&err);
        assert!(!kind.contains("user"));
        assert!(!kind.contains("secret_pass"));
        assert!(!kind.contains("http"));
        assert!(!kind.contains("127.0.0.1"));
        assert!(matches!(
            kind,
            "connect" | "timeout" | "request" | "transport"
        ));
    }

    #[tokio::test]
    async fn cloud_connection_test_reports_a_transport_failure_without_the_url() {
        // A local listener that accepts one connection and closes it without an
        // HTTP answer: a transport failure that does not depend on a free port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || drop(listener.accept()));
        let err = test_connection_at(&url, "dummy_key_123".to_string())
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(format!("{err:#}"), "Groq API unreachable");
    }

    #[tokio::test]
    async fn whisper_probe_accepts_missing_models_route_but_not_rate_limit() {
        for status in [200, 401, 403, 404, 405, 429, 503] {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let backend = SttBackendCfg::Whisper {
                base_url: format!("http://{}", server.server_addr()),
                bearer: "example-token".into(),
                model: "test".into(),
            };
            let worker =
                std::thread::spawn(move || {
                    let request = server
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    assert_eq!(request.url(), "/models");
                    assert!(request
                        .headers()
                        .iter()
                        .any(|h| h.field.equiv("Authorization")
                            && h.value.as_str() == "Bearer example-token"));
                    request
                        .respond(tiny_http::Response::empty(status).with_header(
                            tiny_http::Header::from_bytes("Retry-After", "90").unwrap(),
                        ))
                        .unwrap();
                });
            let result = test_connection_backend(&backend).await;
            worker.join().unwrap();
            assert_eq!(result.is_ok(), matches!(status, 200 | 404 | 405));
            if status == 429 {
                let error = result.unwrap_err();
                assert_eq!(
                    error
                        .downcast_ref::<crate::RateLimit>()
                        .unwrap()
                        .retry_after_secs,
                    Some(90)
                );
            }
        }
    }

    #[tokio::test]
    async fn speech_post_does_not_retry_on_rate_limit() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/audio/transcriptions", server.server_addr());
        let worker = std::thread::spawn(move || {
            let mut request = server
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(request.url(), "/audio/transcriptions");
            std::io::copy(request.as_reader(), &mut std::io::sink()).unwrap();
            request
                .respond(
                    tiny_http::Response::empty(429)
                        .with_header(tiny_http::Header::from_bytes("Retry-After", "90").unwrap()),
                )
                .unwrap();
        });
        let error = transcribe(
            &reqwest::Client::new(),
            &url,
            None,
            &[0; 320],
            None,
            None,
            "test",
        )
        .await
        .unwrap_err();
        worker.join().unwrap();
        assert!(format!("{error:#}").contains("Speech provider rate-limited"));
        assert_eq!(
            error
                .downcast_ref::<crate::RateLimit>()
                .unwrap()
                .retry_after_secs,
            Some(90)
        );
    }

    // ── build_whisper_prompt ──

    #[test]
    fn whisper_prompt_returns_none_for_empty_inputs() {
        assert!(build_whisper_prompt("", "").is_none());
        assert!(build_whisper_prompt("   ", "   ").is_none());
    }

    #[test]
    fn whisper_prompt_never_exceeds_groq_hard_limit() {
        for (term, context) in [
            ("расшифровка", "Контекст встречи"),
            ("term001", ""),
            ("verylongtermname0001", "context that should be dropped"),
        ] {
            let keywords: String = (0..100).map(|i| format!("{term}{i} ")).collect();
            let prompt = build_whisper_prompt(&keywords, context).unwrap();
            assert_eq!(prompt.chars().count(), 700);
            assert!(prompt.contains(&format!("Дополнительно: {term}")));
            assert!(!prompt.contains("Контекст:"));
        }
    }

    #[test]
    fn whisper_prompt_includes_keywords_for_bias() {
        let p = build_whisper_prompt("custom-tool another", "").unwrap();
        assert!(p.contains("custom-tool"));
        assert!(p.contains("another"));
        // Comma-separated for natural language flow
        assert!(p.contains("custom-tool, another"));
    }

    #[test]
    fn whisper_prompt_leads_with_canonical_tech_vocab() {
        // Canonical English tech vocab must be present FIRST (highest decoder weight).
        // Only assert words near the START of CANONICAL_TECH_VOCAB — words at
        // the tail (e.g. "dmesg", "proxmox") may legitimately get trimmed when
        // the per-user budget is reserved (e.g. 500-char trigger_keywords).
        // The bias for highest-priority terms is still preserved.
        let p = build_whisper_prompt("etcd", "").unwrap();
        assert!(
            p.contains("kubernetes"),
            "canonical vocab must include kubernetes"
        );
        assert!(p.contains("docker"));
        assert!(p.contains("gitlab"));
        assert!(p.contains("ansible"));
        assert!(p.contains("prometheus"));
        // Canonical vocab appears before user keywords
        let canon_pos = p.find("kubernetes").unwrap();
        let user_pos = p.find("etcd").unwrap();
        assert!(
            canon_pos < user_pos,
            "canonical vocab must precede user keywords"
        );
    }

    #[test]
    fn whisper_prompt_includes_context_snippet_after_keywords() {
        let p = build_whisper_prompt("custom-queue", "Senior SRE interview").unwrap();
        let kw_pos = p.find("Дополнительно: custom-queue").unwrap();
        let ctx_pos = p.find("Контекст: Senior SRE interview").unwrap();
        assert!(kw_pos < ctx_pos);
    }

    #[test]
    fn whisper_prompt_keywords_only_no_context_section() {
        let p = build_whisper_prompt("kubernetes", "").unwrap();
        assert!(
            !p.contains("Контекст:"),
            "no context section when context empty"
        );
    }

    #[test]
    fn whisper_prompt_context_only_no_terms_section() {
        let p = build_whisper_prompt("", "Interview about cloud infra").unwrap();
        assert!(
            !p.contains("Дополнительно:"),
            "no terms section when keywords empty"
        );
        assert!(p.contains("Interview"));
    }

    // ── Anti-hallucination tests ──

    #[test]
    fn cpu_cycle_silent_input_defers_only_the_exact_zero_prefix() {
        let mut utt = Utterance::default();
        let silence = vec![0; GATE_BLOCK];
        for _ in 0..50 {
            assert_eq!(utt.append(&silence), 0.0);
        }
        assert_eq!(utt.gate.sample_count, TARGET_SAMPLE_RATE as usize * 10);
        assert_eq!(utt.samples.capacity(), 0);
        assert!(!utt.gate.likely_speech());

        let mut utt = Utterance::default();
        let mut expected = vec![];
        for chunk in [&silence[..], &[0, 0, -1], &[0, 0], &[321, -456], &silence] {
            expected.extend_from_slice(chunk);
            assert_eq!(utt.append(chunk), rms_i16(chunk));
            assert_eq!(utt.gate.sample_count, expected.len());
            if expected.len() > GATE_BLOCK {
                assert_eq!(utt.samples, expected);
            }
        }
    }

    #[test]
    fn cpu_cycle_streaming_gate_matches_device_and_fixed_block_boundaries() {
        // The old live path measured each device chunk, then re-read the
        // complete utterance in fixed blocks when it flushed.
        fn previous_gate(samples: &[i16]) -> bool {
            let blocks = samples.chunks(GATE_BLOCK);
            let total = blocks.len();
            let mut energy = 0.0;
            let mut voiced = 0;
            for block in blocks {
                let sum = block_energy(block);
                energy += sum;
                if rms_from_energy(sum, block.len()) > VAD_RMS_THRESHOLD {
                    voiced += 1;
                }
            }
            total > 0
                && rms_from_energy(energy, samples.len())
                    >= VAD_RMS_THRESHOLD * MIN_MEAN_RMS_FRACTION
                && voiced as f32 / total as f32 >= MIN_VOICE_CHUNK_RATIO
        }

        let pcm: Vec<_> = (0..160_000)
            .map(|i| [0, 49, 50, -51, 29, 30, 31, i16::MIN, i16::MAX][i / GATE_BLOCK % 9])
            .collect();
        for step in [1, 201, 3199, 3200, 3201, 3413, 6400, 12_345, 160_000] {
            let mut gate = SpeechGate::default();
            assert!(!gate.likely_speech());
            for chunk in pcm.chunks(step) {
                assert_eq!(gate.push(chunk), rms_i16(chunk));
                if step > 1000 || gate.sample_count % GATE_BLOCK == 0 {
                    assert_eq!(
                        gate.likely_speech(),
                        previous_gate(&pcm[..gate.sample_count]),
                        "step {step}, {} samples",
                        gate.sample_count
                    );
                }
            }
            assert_eq!(gate.push(&[]), 0.0);
            assert_eq!(gate.sample_count, pcm.len());
        }

        if std::env::var_os("SUFLYOR_PERF").is_some() {
            use std::hint::black_box;
            for step in [GATE_BLOCK, 3413] {
                for streaming in [false, true] {
                    let start = std::time::Instant::now();
                    for _ in 0..100 {
                        let mut gate = SpeechGate::default();
                        for chunk in black_box(&pcm).chunks(step) {
                            black_box(if streaming {
                                gate.push(chunk)
                            } else {
                                rms_i16(chunk)
                            });
                        }
                        black_box(if streaming {
                            gate.likely_speech()
                        } else {
                            previous_gate(&pcm)
                        });
                    }
                    eprintln!(
                        "cpu_cycle_gate step={step} streaming={streaming} samples=16000000 elapsed_us={}",
                        start.elapsed().as_micros()
                    );
                }
            }
        }
    }

    #[test]
    fn noise_gate_matches_two_pass_reference_at_thresholds_and_partial_blocks() {
        fn rms(samples: &[i16]) -> f32 {
            let energy: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
            (energy / samples.len() as f64).sqrt() as f32
        }
        for len in [1, 3199, 3200, 3201, 9601, 12799, 12800, 12801, 160_000] {
            for amplitude in [
                i16::MIN,
                -51,
                -50,
                0,
                29,
                30,
                31,
                49,
                50,
                51,
                60,
                61,
                i16::MAX,
            ] {
                let mut pcm = vec![amplitude; len];
                for silent in [0, 1, 3, 4] {
                    pcm[..len.min(silent * 3200)].fill(0);
                    let blocks = pcm.chunks(3200);
                    let total = blocks.len();
                    let voiced = blocks
                        .filter(|block| rms(block) > VAD_RMS_THRESHOLD)
                        .count();
                    let expected = rms(&pcm) >= VAD_RMS_THRESHOLD * MIN_MEAN_RMS_FRACTION
                        && voiced as f32 / total as f32 >= MIN_VOICE_CHUNK_RATIO;
                    assert_eq!(rms_i16(&pcm), rms(&pcm));
                    assert_eq!(
                        buffer_likely_speech(&pcm),
                        expected,
                        "{len} {amplitude} {silent}"
                    );
                }
            }
        }
    }

    #[test]
    fn noise_gate_rejects_pure_silence() {
        let silent = vec![0i16; 16000 * 2]; // 2s of silence
        assert!(!buffer_likely_speech(&silent));
    }

    #[test]
    fn noise_gate_rejects_low_level_noise() {
        // Random low-amplitude noise — below VAD threshold mean.
        let noise: Vec<i16> = (0..32000).map(|i| ((i * 7) % 30 - 15) as i16).collect();
        assert!(!buffer_likely_speech(&noise), "low noise should be skipped");
    }

    #[test]
    fn noise_gate_rejects_silence_plus_one_spike() {
        // 2s silence + 100ms loud spike. Voice ratio < 25% → drop.
        let mut buf = vec![0i16; 32000];
        for sample in buf.iter_mut().take(1600) {
            // 100ms at start
            *sample = 5000;
        }
        assert!(!buffer_likely_speech(&buf), "isolated spike isn't speech");
    }

    #[test]
    fn noise_gate_accepts_sustained_speech() {
        // 2s of sustained signal above threshold.
        let speech: Vec<i16> = (0..32000)
            .map(|i| ((i as f32 * 0.1).sin() * 5000.0) as i16)
            .collect();
        assert!(
            buffer_likely_speech(&speech),
            "sustained signal should pass"
        );
    }

    #[tokio::test]
    async fn live_backlog_releases_pcm_on_overflow_and_on_stop() {
        let (tx, rx) = mpsc::channel(1);
        let capacity = Arc::new(tokio::sync::Semaphore::new(MAX_LIVE_REQUESTS));
        let slots = Arc::new(tokio::sync::Semaphore::new(0));
        for segment_id in 0..MAX_LIVE_REQUESTS as u64 + 5 {
            let job = LiveRequest {
                capacity: capacity.clone(),
                slots: slots.clone(),
                tx: tx.clone(),
                health: Arc::default(),
                sample_count: 3200,
                metadata: TranscriptMetadata {
                    source: AudioSource::Mic,
                    timestamp_ms: 0,
                    segment_id,
                    flush_reason: FlushReason::Silence,
                    speech_end_ts_ms: 200,
                },
            };
            job.submit(std::future::pending());
        }
        assert_eq!(rx.sender_strong_count(), MAX_LIVE_REQUESTS + 1);
        assert_eq!(capacity.available_permits(), 0);
        drop(rx);
        let _all = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            capacity.acquire_many(MAX_LIVE_REQUESTS as u32),
        )
        .await
        .unwrap()
        .unwrap();
    }

    #[test]
    fn hallucination_filter_drops_empty_or_punct() {
        assert!(is_likely_hallucination(""));
        assert!(is_likely_hallucination("   "));
        assert!(is_likely_hallucination("..."));
        assert!(is_likely_hallucination(" — "));
    }

    #[test]
    fn hallucination_filter_drops_known_phrases() {
        assert!(is_likely_hallucination("Subscribe to my channel!"));
        assert!(is_likely_hallucination("Thanks for watching."));
        assert!(is_likely_hallucination("Спасибо за просмотр"));
        assert!(is_likely_hallucination("Продолжение следует..."));
        assert!(is_likely_hallucination("Не забудьте подписаться на канал"));
    }

    #[test]
    fn hallucination_filter_drops_repetition_loop() {
        assert!(is_likely_hallucination("опыт опыт опыт опыт"));
        assert!(is_likely_hallucination("foo foo foo"));
        // 2-word loop
        assert!(is_likely_hallucination(
            "опыт работы опыт работы опыт работы"
        ));
    }

    #[test]
    fn hallucination_filter_accepts_real_speech() {
        assert!(!is_likely_hallucination("А что такое etcd?"));
        assert!(!is_likely_hallucination("Я пять лет работаю корректором"));
        assert!(!is_likely_hallucination("Корректор проверит главу"));
        assert!(!is_likely_hallucination(
            "Фраза «Спасибо за просмотр» здесь лишняя"
        ));
        assert!(!is_likely_hallucination(
            "Расскажи как ты диагностировал бы такое"
        ));
        assert!(
            !is_likely_hallucination("Спасибо за ответ"),
            "not a YT phrase"
        );
        // Edge: repeated word but not a loop.
        assert!(!is_likely_hallucination(
            "опыт работы и опыт жизни — оба важны"
        ));
    }

    #[test]
    fn transient_errors_keep_retrying() {
        // 5xx + network: must NOT be classified permanent
        assert!(!is_permanent_error("HTTP 500: internal server error"));
        assert!(!is_permanent_error("HTTP 502: bad gateway"));
        assert!(!is_permanent_error("HTTP 503: service unavailable"));
        assert!(!is_permanent_error("HTTP 504: gateway timeout"));
        // 408 + 429 are intentionally retryable
        assert!(!is_permanent_error("HTTP 408: request timeout"));
        assert!(!is_permanent_error("HTTP 429: rate limited"));
        // Network failures
        assert!(!is_permanent_error("connection reset by peer"));
        assert!(!is_permanent_error("dns lookup failed"));
        assert!(!is_permanent_error("tcp timed out"));
    }

    // ── Unsupported-platform GigaAM seam ──

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    #[test]
    fn gigaam_shim_load_unsupported_off_windows() {
        let err = gigaam_shim::load("nonexistent-model-dir")
            .err()
            .unwrap_or_else(|| anyhow::anyhow!("GigaAM unexpectedly loaded"));
        assert!(
            err.to_string().contains("not supported"),
            "load must fail unsupported, got: {err}"
        );
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    #[test]
    fn validate_gigaam_dir_unsupported_off_windows() {
        assert!(validate_gigaam_dir("nonexistent-model-dir").is_err());
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    #[test]
    fn configure_gigaam_accelerator_honest_noop_off_windows() {
        // Must not panic — the session-start path calls it unconditionally.
        configure_gigaam_accelerator(true);
        configure_gigaam_accelerator(false);
    }
}
