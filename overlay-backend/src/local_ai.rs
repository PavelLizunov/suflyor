//! In-app installer for the LOCAL AI stack (llama.cpp + Gemma, whisper.cpp +
//! Whisper-turbo, GigaAM-v3). This is the Rust port of `scripts/setup-local-ai.ps1`
//! so the user can install + launch everything from a button in Settings instead
//! of running a separate PowerShell script.
//!
//! Design: the whole pipeline is BLOCKING and runs on a caller-provided worker
//! thread (never the UI thread). It shells out to the same OS tools the script
//! relies on -- `curl.exe` (resilient resumable downloads; the HuggingFace Xet
//! CDN resets open-ended GETs, and `curl -C -` resumes to a known size) and
//! `tar.exe` (bsdtar, ships in Windows 10 1803+, extracts the release zips) --
//! plus `nvidia-smi` for GPU detection. The GitHub release JSON is fetched with
//! curl and parsed with serde_json, so there is no async runtime here at all.
//!
//! Progress is reported through a `&dyn Fn(Progress)` callback the UI turns into
//! `slint::invoke_from_event_loop` property updates.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

pub mod catalog;
mod gigaam_v4;
mod hardware_profile;
pub mod hub;
mod inventory;
mod model_choice;
mod model_state;
pub(crate) mod port_auth;
mod running;
mod strata;

pub use gigaam_v4::GigaamV4Precision;
pub use hardware_profile::*;
pub use inventory::*;
pub use model_choice::*;
pub use model_state::*;
pub use running::*;
pub use strata::*;

// ---- pinned model coordinates (HuggingFace) + exact sizes (integrity) -------
// RAM-safe fallback: Gemma 4 12B QAT. It is always installed so a machine that
// does not qualify for the 26B matrix, or whose 26B file disappears, still has
// a verified local model to launch.
pub(super) const GEMMA_URL: &str = "https://huggingface.co/unsloth/gemma-4-12B-it-qat-GGUF/resolve/980b060c40a8539ac159e0501a3e0f66a6365af3/gemma-4-12B-it-qat-UD-Q4_K_XL.gguf";
pub(super) const GEMMA_FILE: &str = "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf";
pub(super) const GEMMA_SIZE: u64 = 6_716_356_800;
pub(super) const GEMMA_SHA256: &str =
    "90fd44e29e0d7cffeb0fd00dc73cfdab9ed0b0e95306ecf7821ea634c940c370";

// The optional fast 4B profile (also the model the previous release installed).
// Pinned to an immutable Hugging Face revision with the exact LFS size + SHA-256
// (read from the revision's LFS pointer) so the on-demand 4B download verifies
// byte-for-byte and an upgraded install keeps recognising the file. Never
// resolved from /main. Keep recognising it during an upgrade: replacing its
// persisted model id with the new 12B filename before the user has downloaded
// 12B would leave an otherwise working installation with no launchable model.
pub(super) const LEGACY_GEMMA_URL: &str = "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/gemma-4-E4B-it-Q4_K_M.gguf";
pub(super) const LEGACY_GEMMA_FILE: &str = "gemma-4-E4B-it-Q4_K_M.gguf";
pub(super) const LEGACY_GEMMA_SIZE: u64 = 4_977_171_584;
pub(super) const LEGACY_GEMMA_SHA256: &str =
    "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87";
/// The 4B file size installed by releases before the immutable-revision pin.
/// Same filename, same model weights, 2 016 bytes shorter (different GGUF
/// metadata padding). Recognised as a complete, launchable artifact so an
/// upgraded install never corrupt-resumes or re-downloads a working file.
pub(super) const LEGACY_GEMMA_SIZE_PREV: u64 = 4_977_169_568;

// Owner-approved primary model. The byte size and SHA-256 are independently
// pinned from the immutable Hugging Face revision c099eb4.
pub(super) const GEMMA26_URL: &str = "https://huggingface.co/unsloth/gemma-4-26B-A4B-it-GGUF/resolve/c099eb4/gemma-4-26B-A4B-it-UD-Q2_K_XL.gguf";
pub(super) const GEMMA26_FILE: &str = "gemma-4-26B-A4B-it-UD-Q2_K_XL.gguf";
pub(super) const GEMMA26_SIZE: u64 = 10_546_934_240;
pub(super) const GEMMA26_SHA256: &str =
    "2a1d26dfe6ea00a467940a5728316af6edb366bbdba950d65b85d232392fb658";
pub(super) const MMPROJ26_URL: &str =
    "https://huggingface.co/unsloth/gemma-4-26B-A4B-it-GGUF/resolve/c099eb4/mmproj-F16.gguf";
pub(super) const MMPROJ26_FILE: &str = "mmproj-F16.gguf";
pub(super) const MMPROJ26_SIZE: u64 = 1_193_058_784;
pub(super) const MMPROJ26_SHA256: &str =
    "418a6d8723067cd712235facbbc5cba6c8fbbd413fc1292d2aace5a027d5a42f";

// Vision projector for the 12B fallback. Pinned to the same immutable Hugging
// Face revision as GEMMA_URL (size + SHA-256 verified identical; no redownload).
// Uses the model's own gemma4uv projector and is only attached on a compatible
// llama.cpp build.
pub(super) const MMPROJ_URL: &str =
    "https://huggingface.co/unsloth/gemma-4-12B-it-qat-GGUF/resolve/980b060c40a8539ac159e0501a3e0f66a6365af3/mmproj-F16.gguf";
pub(super) const MMPROJ_FILE: &str = "mmproj-12b-F16.gguf";
pub(super) const MMPROJ_SIZE: u64 = 175_115_840;
pub(super) const MMPROJ_SHA256: &str =
    "ecc4e93128da8363b7dbf2193eab98cf1142353f52ceaa0c95c0872997aaadd3";
/// Minimum llama.cpp release build (the `bNNNN` tag) that can load Gemma 4
/// "gemma4uv" projector. Below this we keep the 12B text-only (no crash).
pub(super) const GEMMA4UV_MIN_BUILD: u32 = 9626;
pub(super) const GEMMA26_MIN_BUILD: u32 = 9963;

pub(super) const WHISPER_URL: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin";
pub(super) const WHISPER_FILE: &str = "ggml-large-v3-turbo-q8_0.bin";
pub(super) const WHISPER_SIZE: u64 = 874_188_075;
pub(super) const WHISPER_SHA256: &str =
    "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1";
pub const WHISPER_MODEL_ID: &str = "whisper-large-v3-turbo";

pub(super) const GIGAAM_MODEL_URL: &str =
    "https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/main/v3_e2e_ctc.int8.onnx";
pub(super) const GIGAAM_MODEL_SIZE: u64 = 224_893_347;
pub(super) const GIGAAM_SHA256: &str =
    "2e3fcb7a7b66030336fd10c2fcfb033bd1dc7e1bf238fe5cfd83b1d0cfc9d28e";
pub(super) const GIGAAM_CUDA_URL: &str = "https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/322c3b29492673eb7d0b434bfa9dfb8653e34d02/v3_e2e_ctc.onnx";
pub(super) const GIGAAM_CUDA_SIZE: u64 = 885_950_079;
pub(super) const GIGAAM_CUDA_SHA256: &str =
    "377701bd33568f4733feec2db5b2dc12544fd09a5a5dfa69ccf55d161f84027a";
pub(super) const GIGAAM_VOCAB_URL: &str =
    "https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/main/v3_e2e_ctc_vocab.txt";
/// GigaAM-v3 vocab (2 KB, FIXED for this model) — BUNDLED via include_bytes so the
/// install never depends on the flaky HF download. HF has repeatedly served an
/// HTML error page for this tiny file, which (before v0.10.2) aborted the WHOLE
/// install at the vocab step → gemma never deployed + server never launched. The
/// download (`GIGAAM_VOCAB_URL` / `curl_small`) is kept only as a fallback.
pub(super) const GIGAAM_VOCAB: &[u8] = include_bytes!("../assets/gigaam-v3-vocab.txt");

pub(super) const LLAMA_REPO: &str = "ggml-org/llama.cpp";
pub(super) const WHISPER_REPO: &str = "ggml-org/whisper.cpp";

/// Local server endpoints the installer configures + launches.
pub const LLAMA_BASE_URL: &str = "http://127.0.0.1:8080/v1";
pub const WHISPER_BASE_URL: &str = "http://127.0.0.1:8081/v1";
pub(super) const LLAMA_PORT: &str = "8080";
pub(super) const WHISPER_PORT: &str = "8081";

const STRICT_LLAMA_READY_BUDGET: Duration = Duration::from_secs(120);

/// One owner for every destructive :8080 transition, including the async
/// live/prep swap used by meeting summaries.
pub fn lifecycle_lock() -> Arc<tokio::sync::Semaphore> {
    static LOCK: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    LOCK.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(1)))
        .clone()
}

pub fn blocking_acquire_lifecycle(
    lock: &Arc<tokio::sync::Semaphore>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    loop {
        match lock.clone().try_acquire_owned() {
            Ok(permit) => return Some(permit),
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                // ponytail: worker-only polling; replace if Tokio adds a
                // blocking owned-acquire API.
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(tokio::sync::TryAcquireError::Closed) => return None,
        }
    }
}

/// `install` returns this exact error message when the user cancels mid-run, so
/// the UI can show "Отменено" instead of treating it as a failure.
pub const CANCEL_SENTINEL: &str = "__cancelled__";

// ---- public API ------------------------------------------------------------

/// Options for an install run.
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// Install root (binaries + models). Default: `default_root()`.
    pub root: PathBuf,
    /// Force the CPU llama.cpp build even if an NVIDIA GPU is present.
    pub force_cpu: bool,
    /// Download and verify assets without stopping or starting any servers.
    pub download_only: bool,
    pub skip_llama: bool,
    pub skip_whisper: bool,
    pub skip_gigaam: bool,
    pub context: LocalContextPreset,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            root: default_root(),
            force_cpu: false,
            download_only: false,
            skip_llama: false,
            skip_whisper: false,
            skip_gigaam: false,
            context: LocalContextPreset::Auto,
        }
    }
}

/// Live progress messages emitted during an install.
#[derive(Debug, Clone)]
pub enum Progress {
    /// A new phase started (human-readable, already localised by the caller is
    /// not expected — these are short English step labels).
    Step(String),
    /// Byte progress for the current download.
    Bytes {
        label: String,
        done: u64,
        total: u64,
    },
    /// GPU/CPU verdict once the LLM server is up.
    Gpu(String),
}

/// What the UI needs after a successful install: the values to write into
/// `Config`, the GPU verdict, and the live server child handles (so the app can
/// kill them on quit).
#[derive(Debug)]
pub struct LocalAiResult {
    pub ai_local_model: String,
    /// `true` when the owner-approved 26B primary was selected (downloaded in
    /// download-only mode, started otherwise); `false` for the 12B fallback.
    pub ai_local_quality: bool,
    /// Whether the selected model has its matching projector available.
    pub ai_local_vision: bool,
    pub hardware_profile: HardwareModelProfile,
    pub stt_gigaam_dir: String,
    pub on_gpu: bool,
    pub cuda_version: Option<String>,
    pub servers: Vec<Child>,
}

/// Owns the server children while installation is in progress. Any error after
/// a server has launched drops this guard, which reaps every child instead of
/// leaving a local server running without a handle in `AppState`.
#[derive(Default)]
struct InstallServerCleanup {
    llama: Option<Child>,
    whisper: Option<Child>,
}

impl InstallServerCleanup {
    fn into_children(mut self) -> Vec<Child> {
        self.llama
            .take()
            .into_iter()
            .chain(self.whisper.take())
            .collect()
    }

    fn stop_llama(&mut self) {
        if let Some(mut child) = self.llama.take() {
            // A failed launch may still be alive without ever binding the port.
            if !matches!(child.try_wait(), Ok(Some(_))) {
                terminate_child_tree(child);
            }
        }
    }

    fn llama_ready(&mut self, alias: &str, cancel: &AtomicBool) -> Result<bool> {
        bail_if_cancelled(cancel)?;
        let ready = self.llama.as_mut().is_some_and(|child| {
            wait_for_model_or_cancel(
                LLAMA_BASE_URL,
                alias,
                STRICT_LLAMA_READY_BUDGET,
                child,
                cancel,
            )
        });
        bail_if_cancelled(cancel)?;
        Ok(ready)
    }
}

impl Drop for InstallServerCleanup {
    fn drop(&mut self) {
        self.stop_llama();
        if let Some(child) = self.whisper.take() {
            terminate_child_tree(child);
        }
    }
}

#[cfg(windows)]
fn system_memory_telemetry(pid: Option<u32>) -> Option<String> {
    let process = pid.map_or_else(
        || "$p=$null;".to_string(),
        |pid| format!("$p=Get-Process -Id {pid} -ErrorAction SilentlyContinue;"),
    );
    let out = run_capture(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "$os=Get-CimInstance Win32_OperatingSystem; \
                 $pf=(Get-CimInstance Win32_PageFileUsage | Measure-Object CurrentUsage -Sum).Sum; \
                 {process} \
                 $ws=if($p){{[math]::Round($p.WorkingSet64/1MB)}}else{{-1}}; \
                 $priv=if($p){{[math]::Round($p.PrivateMemorySize64/1MB)}}else{{-1}}; \
                 'free_ram_mib={{0}} pagefile_used_mib={{1}} working_set_mib={{2}} private_mib={{3}}' \
                 -f [math]::Round($os.FreePhysicalMemory/1KB),$pf,$ws,$priv"
            ),
        ],
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "linux")]
fn system_memory_telemetry(pid: Option<u32>) -> Option<String> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut mem_avail_kb: Option<u64> = None;
    let mut swap_total_kb: Option<u64> = None;
    let mut swap_free_kb: Option<u64> = None;
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            mem_avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("SwapTotal:") {
            swap_total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("SwapFree:") {
            swap_free_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        }
    }
    let free_ram_mib = mem_avail_kb.map(|k| k / 1024).unwrap_or(0);
    let swap_used_mib = match (swap_total_kb, swap_free_kb) {
        (Some(total), Some(free)) => total.saturating_sub(free) / 1024,
        _ => 0,
    };
    let (ws_mib, priv_mib) = if let Some(pid) = pid {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok();
        let mut rss_kb: i64 = -1;
        let mut data_kb: i64 = -1;
        if let Some(st) = status {
            for line in st.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    rss_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(-1);
                } else if let Some(rest) = line.strip_prefix("VmData:") {
                    data_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(-1);
                }
            }
        }
        (
            if rss_kb >= 0 { rss_kb / 1024 } else { -1 },
            if data_kb >= 0 { data_kb / 1024 } else { -1 },
        )
    } else {
        (-1, -1)
    };
    Some(format!(
        "free_ram_mib={free_ram_mib} pagefile_used_mib={swap_used_mib} working_set_mib={ws_mib} private_mib={priv_mib}"
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn system_memory_telemetry(_pid: Option<u32>) -> Option<String> {
    None
}

fn log_memory_telemetry(stage: &str, pid: Option<u32>, exited: bool) {
    let (gpu_used, gpu_total) = detect_nvidia_memory_mib()
        .map(|(used, total)| (used.to_string(), total.to_string()))
        .unwrap_or_else(|| ("unknown".to_string(), "unknown".to_string()));
    let system = system_memory_telemetry(pid).unwrap_or_else(|| {
        "free_ram_mib=unknown pagefile_used_mib=unknown working_set_mib=unknown private_mib=unknown"
            .to_string()
    });
    log::info!(
        "local-ai memory: stage={stage} pid={} exited={exited} \
         gpu_dedicated_used_mib={gpu_used} gpu_total_mib={gpu_total} {system}",
        pid.map_or_else(|| "none".to_string(), |pid| pid.to_string())
    );
}

fn warn_if_nvidia_vram_busy(on: Option<&dyn Fn(Progress)>) {
    log_memory_telemetry("before-launch", None, false);
    let Some(used_mib) = detect_nvidia_memory_mib()
        .map(|(used, _)| used)
        .filter(|used| *used >= 2048)
    else {
        return;
    };
    let used_gib = used_mib.div_ceil(1024);
    let message = format!(
        "[!] NVIDIA VRAM already uses about {used_gib} GiB. Close GPU-heavy apps or choose a lower profile if model loading fails."
    );
    log::warn!("local-ai: {message}");
    if let Some(on) = on {
        on(Progress::Step(message));
    }
}

/// A known CPU-only process need not free memory belonging to other apps.
/// Unknown ownership or incomplete NVIDIA telemetry retains the device guard.
fn llama_vram_before_stop(root: &Path) -> Option<u64> {
    let (used, _) = detect_nvidia_memory_mib()?;
    if used >= 2048 {
        if let Some(rec) = load_owned_process(root, LLAMA_PORT) {
            if pid_matches_owned_record(root, LLAMA_PORT, rec.pid)
                && nvidia_compute_active(rec.pid) == Some(false)
            {
                return None;
            }
        }
    }
    Some(used)
}

fn wait_for_nvidia_vram_release(before_mib: Option<u64>, budget: Duration) -> bool {
    let Some(before) = before_mib.filter(|used| *used >= 2048) else {
        return true;
    };
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if vram_has_released(before, detect_nvidia_memory_mib().map(|(used, _)| used)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn vram_has_released(before_mib: u64, after_mib: Option<u64>) -> bool {
    after_mib.is_some_and(|after| after.saturating_add(64) <= before_mib)
}

fn wait_for_nvidia_vram_baseline(baseline_mib: Option<u64>, budget: Duration) -> bool {
    let Some(baseline) = baseline_mib else {
        return true;
    };
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if vram_is_at_baseline(baseline, detect_nvidia_memory_mib().map(|(used, _)| used)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn vram_is_at_baseline(baseline_mib: u64, after_mib: Option<u64>) -> bool {
    after_mib.is_some_and(|after| after <= baseline_mib.saturating_add(64))
}

/// Keep saved routes intact: local vision can inherit the text-local endpoint,
/// even while answers use the cloud. Model availability is read from disk; an
/// explicit Use action records the chosen model only after it starts. Whisper
/// is untouched, and GigaAM moves only when the saved folder has no model.
pub fn apply_download_result(cfg: &mut crate::config::Config, res: &LocalAiResult) {
    let saved_gigaam = Path::new(cfg.stt_gigaam_dir.trim());
    let saved_has_model = gigaam_model_file_exists(saved_gigaam);
    if !res.stt_gigaam_dir.is_empty() && !saved_has_model {
        cfg.stt_gigaam_dir = res.stt_gigaam_dir.clone();
    }
}

/// Write the installer's resulting endpoints/models into a `Config`, switching
/// it to the local stack. Keep external keys scoped to their original server. The installed selection
/// wins over stale preferences, and the bundled single-model server never
/// inherits an external prep-model id.
pub fn apply_result(cfg: &mut crate::config::Config, res: &LocalAiResult) {
    model_state::retain_local_vision_token_origin(cfg, LLAMA_BASE_URL, true);
    cfg.ai_provider = "local".to_string();
    cfg.ai_local_base_url = LLAMA_BASE_URL.to_string();
    cfg.ai_local_bearer.clear();
    cfg.ai_local_ownership = crate::config::LocalServerOwnership::Managed;
    cfg.ai_local_model = res.ai_local_model.clone();
    cfg.ai_local_custom_gguf.clear();
    cfg.ai_local_prep_model.clear();
    cfg.ai_local_quality = res.ai_local_quality;
    cfg.ai_local_recipe = None;
    cfg.ai_local_thinking_override = None;
    // Default STT to Whisper (mixed RU+EN); the GigaAM dir is also filled so the
    // user can switch to GigaAM (best Russian) in Settings without re-installing.
    if cfg.stt_provider != "subscription" {
        cfg.stt_provider = "whisper".to_string();
        cfg.stt_whisper_url = WHISPER_BASE_URL.to_string();
        // The bundled server never needs the previous server's credential.
        cfg.stt_whisper_bearer.clear();
        cfg.stt_whisper_model = WHISPER_MODEL_ID.to_string();
        cfg.stt_gigaam_dir = res.stt_gigaam_dir.clone();
    }
    // A working projector selects the installed model for vision. Without it,
    // disable only routes to managed :8080, preserving separate endpoints.
    cfg.ai_local_vision = res.ai_local_vision;
    if cfg.ai_local_vision {
        cfg.vision_provider = "same".to_string();
    } else if vision_routes_to_managed_llama(cfg) {
        cfg.vision_provider = "off".to_string();
    }
}

/// Run the full install pipeline. BLOCKING — call from a worker thread. Reports
/// progress via `on`. Returns the values to persist + the live server handles.
pub fn install(
    opts: &InstallOptions,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<LocalAiResult> {
    if !opts.download_only && !opts.skip_llama && crate::deep_lock::deep_lock_active() {
        bail!(crate::deep_lock::BLOCKED_ERROR);
    }
    preflight().context("environment preflight failed")?;
    std::fs::create_dir_all(&opts.root)
        .with_context(|| format!("create install root {}", opts.root.display()))?;
    bail_if_cancelled(cancel)?;

    let llama_dir = opts.root.join("llama.cpp");
    let whisper_dir = opts.root.join("whisper.cpp");
    let gigaam_dir = opts.root.join("gigaam-v3");
    let gigaam_cuda = cfg!(all(target_os = "linux", feature = "cuda")) && !opts.force_cpu;
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let hardware_profile = detected_hardware_model_profile(opts.force_cpu);
    let mut prefer_quality = hardware_profile.uses_primary_26b();
    on(Progress::Step(hardware_profile_status(hardware_profile)));

    // curl -C - appends to partial models. Reserve only the missing bytes,
    // plus room for the archive and extraction of each missing engine.
    {
        let mut need: u64 = 0;
        if !opts.skip_llama {
            need += remaining_bytes(&llama_dir.join(GEMMA_FILE), GEMMA_SIZE);
            need += remaining_bytes(&llama_dir.join(MMPROJ_FILE), MMPROJ_SIZE);
            if prefer_quality {
                need += remaining_bytes(&llama_dir.join(GEMMA26_FILE), GEMMA26_SIZE);
                need += remaining_bytes(&llama_dir.join(MMPROJ26_FILE), MMPROJ26_SIZE);
            }
            if find_exe(&llama_dir, "llama-server.exe").is_none() {
                need += LLAMA_BINARIES_ALLOWANCE;
            }
        }
        if !opts.skip_whisper {
            need += remaining_bytes(&whisper_dir.join(WHISPER_FILE), WHISPER_SIZE);
            if find_exe(&whisper_dir, "whisper-server.exe").is_none()
                && find_exe(&whisper_dir, "server.exe").is_none()
            {
                need += WHISPER_BINARIES_ALLOWANCE;
            }
        }
        if !opts.skip_gigaam {
            need += remaining_bytes(&gigaam_dir.join("model.int8.onnx"), GIGAAM_MODEL_SIZE);
            if gigaam_cuda {
                need += remaining_bytes(&gigaam_dir.join("model.onnx"), GIGAAM_CUDA_SIZE);
            }
        }
        ensure_disk_space(&opts.root, need, on)?;
    }

    let gpu = if opts.force_cpu {
        GpuKind::None
    } else {
        detect_gpu()
    };
    let mut cuda_version: Option<String> = None;

    // ---- llama.cpp + Gemma -------------------------------------------------
    if !opts.skip_llama {
        on(Progress::Step("Installing llama.cpp".to_string()));
        cuda_version = ensure_llama_engine(&opts.root, gpu, cancel, on)?;
        if prefer_quality && !llama_build_supports_26b(&llama_dir) {
            on(Progress::Step(format!(
                "llama.cpp build b{GEMMA26_MIN_BUILD}+ is required for Gemma 26B — using Gemma 12B until the engine is updated"
            )));
            prefer_quality = false;
        }
        // Reuse an existing Gemma (e.g. a prior manual ~\llama.cpp) instead of
        // re-downloading 5 GB.
        let gemma_dest = llama_dir.join(GEMMA_FILE);
        if reuse_if_available(
            &gemma_dest,
            GEMMA_SIZE,
            GEMMA_SHA256,
            &[home.join("llama.cpp").join(GEMMA_FILE)],
        ) {
            on(Progress::Step("Reusing existing Gemma model".to_string()));
        } else {
            curl_resumable(GEMMA_URL, &gemma_dest, GEMMA_SIZE, "Gemma", cancel, on)?;
        }
        verify_sha256(&gemma_dest, GEMMA_SHA256, "Gemma model")?;

        // Vision projector (mmproj) — enables image reading on the same model so
        // F8 screenshots can be analysed locally without any cloud egress.
        let mmproj_dest = llama_dir.join(MMPROJ_FILE);
        if reuse_if_available(
            &mmproj_dest,
            MMPROJ_SIZE,
            MMPROJ_SHA256,
            &[home.join("llama.cpp").join(MMPROJ_FILE)],
        ) {
            on(Progress::Step(
                "Reusing existing vision projector".to_string(),
            ));
        } else {
            curl_resumable(
                MMPROJ_URL,
                &mmproj_dest,
                MMPROJ_SIZE,
                "Vision projector (mmproj)",
                cancel,
                on,
            )?;
        }
        verify_sha256(&mmproj_dest, MMPROJ_SHA256, "Vision projector")?;

        if prefer_quality {
            let primary_dest = llama_dir.join(GEMMA26_FILE);
            if reuse_if_available(
                &primary_dest,
                GEMMA26_SIZE,
                GEMMA26_SHA256,
                &[home.join("llama.cpp").join(GEMMA26_FILE)],
            ) {
                on(Progress::Step(
                    "Reusing existing Gemma 26B-A4B model".to_string(),
                ));
            } else {
                curl_resumable(
                    GEMMA26_URL,
                    &primary_dest,
                    GEMMA26_SIZE,
                    "Gemma 26B-A4B",
                    cancel,
                    on,
                )?;
            }
            verify_sha256(&primary_dest, GEMMA26_SHA256, "Gemma 26B-A4B model")?;
            cache_quality_model_verification(&primary_dest, true);

            download_quality_vision(&opts.root, cancel, on)?;
        }
    }

    // ---- whisper.cpp + Whisper-turbo --------------------------------------
    if !opts.skip_whisper {
        bail_if_cancelled(cancel)?;
        on(Progress::Step("Installing whisper.cpp".to_string()));
        std::fs::create_dir_all(&whisper_dir)?;
        if find_exe(&whisper_dir, "whisper-server.exe").is_none()
            && find_exe(&whisper_dir, "server.exe").is_none()
        {
            let force_cpu_whisper = gpu != GpuKind::Nvidia;
            let assets = github_build_release(WHISPER_REPO, |assets| {
                pick_whisper(assets, force_cpu_whisper).is_ok()
            })?
            .assets;
            // whisper.cpp ships CPU + cuBLAS(NVIDIA) builds only — no Vulkan; so GPU
            // whisper stays NVIDIA-only, AMD/Intel use the CPU whisper build (Баг2).
            let (url, size) = pick_whisper(&assets, gpu != GpuKind::Nvidia)?;
            download_and_extract(&url, size, "whisper.cpp", &whisper_dir, cancel, on)?;
        }
        let whisper_dest = whisper_dir.join(WHISPER_FILE);
        if reuse_if_available(
            &whisper_dest,
            WHISPER_SIZE,
            WHISPER_SHA256,
            &[home.join("whisper.cpp").join(WHISPER_FILE)],
        ) {
            on(Progress::Step("Reusing existing Whisper model".to_string()));
        } else {
            curl_resumable(
                WHISPER_URL,
                &whisper_dest,
                WHISPER_SIZE,
                "Whisper",
                cancel,
                on,
            )?;
        }
        on(Progress::Step("Verifying the Whisper download".into()));
        verify_sha256(&whisper_dest, WHISPER_SHA256, "Whisper model")?;
    }

    // ---- GigaAM-v3 (in-process; no server) — OPTIONAL local STT -----------
    // NON-FATAL (v0.10.2): GigaAM is the *optional* best-Russian STT; the default
    // STT is Whisper (see `apply_result`) and cloud Whisper also remains. So a
    // GigaAM hiccup must NOT abort the install before the llama-server (LLM)
    // launches. Before this, a tester's vocab.txt download (HF served an HTML
    // error page) aborted the whole install at the `?` → gemma never deployed +
    // server never started. Now we log + continue; `gigaam_ok` gates the dir we
    // hand back so STT cleanly stays on Whisper if GigaAM didn't complete.
    let mut gigaam_ok = false;
    if !opts.skip_gigaam {
        bail_if_cancelled(cancel)?;
        on(Progress::Step("Downloading GigaAM-v3".to_string()));
        let giga_res = (|| -> Result<()> {
            std::fs::create_dir_all(&gigaam_dir)?;
            // transcribe_rs loads exactly `model.int8.onnx` + `vocab.txt`.
            let giga_dest = gigaam_dir.join("model.int8.onnx");
            if !reuse_if_available(&giga_dest, GIGAAM_MODEL_SIZE, GIGAAM_SHA256, &[]) {
                curl_resumable(
                    GIGAAM_MODEL_URL,
                    &giga_dest,
                    GIGAAM_MODEL_SIZE,
                    "GigaAM",
                    cancel,
                    on,
                )?;
            }
            verify_sha256(&giga_dest, GIGAAM_SHA256, "GigaAM model")?;
            if gigaam_cuda {
                let fp32 = gigaam_dir.join("model.onnx");
                if !reuse_if_available(&fp32, GIGAAM_CUDA_SIZE, GIGAAM_CUDA_SHA256, &[]) {
                    curl_resumable(
                        GIGAAM_CUDA_URL,
                        &fp32,
                        GIGAAM_CUDA_SIZE,
                        "GigaAM CUDA",
                        cancel,
                        on,
                    )?;
                }
                verify_sha256(&fp32, GIGAAM_CUDA_SHA256, "GigaAM CUDA model")?;
            }
            // vocab.txt — write the BUNDLED copy (no flaky HF download for this
            // 2 KB file). Fall back to the network only if the embedded write fails.
            let vocab_dest = gigaam_dir.join("vocab.txt");
            if std::fs::write(&vocab_dest, GIGAAM_VOCAB).is_err() {
                curl_small(GIGAAM_VOCAB_URL, &vocab_dest)?;
            }
            Ok(())
        })();
        bail_if_cancelled(cancel)?;
        match giga_res {
            Ok(()) => gigaam_ok = true,
            Err(e) => {
                log::warn!(
                    "[local-ai] GigaAM STT setup failed — continuing (STT stays on Whisper): {e:#}"
                );
                on(Progress::Step(
                    "GigaAM STT unavailable — continuing".to_string(),
                ));
            }
        }
    }

    // ---- launch servers ----------------------------------------------------
    bail_if_cancelled(cancel)?;
    let mut servers = InstallServerCleanup::default();
    if !opts.download_only && !opts.skip_llama {
        // The lock may have been recorded while a long model download was in
        // progress. Recheck at the actual launch boundary.
        if crate::deep_lock::deep_lock_active() {
            bail!(crate::deep_lock::BLOCKED_ERROR);
        }
        on(Progress::Step("Starting llama-server :8080".to_string()));
        // The install makes llama.cpp the local engine; Strata would hold the GPU.
        catalog::desktop::stop_before_launch_locked()?;
        stop_strata();
        let exe = find_exe(&llama_dir, "llama-server.exe")
            .context("llama-server.exe not found after install")?;
        // Free :8080 of OUR stale/projector-less server so the fresh --mmproj
        // server can bind. Owner-aware: if a DIFFERENT app holds :8080, fail with
        // a clear conflict instead of killing it (audit P0.1).
        let had_llama = llama_reachable();
        let used_vram = had_llama
            .then(|| llama_vram_before_stop(&opts.root))
            .flatten();
        if !stop_listener_on_port(LLAMA_PORT, &opts.root) {
            bail!(
                "port :8080 is in use by another application — close it (or stop that server) and retry the local-AI install"
            );
        }
        if had_llama && !wait_for_nvidia_vram_release(used_vram, Duration::from_secs(10)) {
            bail!("VRAM did not release after stopping the previous local model");
        }
        std::thread::sleep(Duration::from_millis(800));
        warn_if_nvidia_vram_busy(Some(on));
        let gguf = selected_llama_gguf(
            &llama_dir,
            if prefer_quality {
                ManagedModel::Primary26B
            } else {
                ManagedModel::Fallback12B
            },
        );
        let gguf_s = gguf.to_string_lossy().into_owned();
        let alias = gguf
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mmproj =
            mmproj_for_model(&llama_dir, &gguf).map(|path| path.to_string_lossy().into_owned());
        let launch_profile = profile_for_model(hardware_profile, prefer_quality);
        let args = llama_server_args(
            &gguf_s,
            &alias,
            mmproj.as_deref(),
            gpu == GpuKind::None,
            launch_profile,
            opts.context,
            false,
        );
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        bail_if_cancelled(cancel)?;
        let child = launch_hidden(&exe, &arg_refs)?;
        record_owned_process(&opts.root, LLAMA_PORT, child.id());
        servers.llama = Some(child);
    }
    if !opts.download_only && !opts.skip_whisper {
        bail_if_cancelled(cancel)?;
        on(Progress::Step("Starting whisper-server :8081".to_string()));
        let exe = find_exe(&whisper_dir, "whisper-server.exe")
            .or_else(|| find_exe(&whisper_dir, "server.exe"))
            .context("whisper-server.exe not found after install")?;
        if !stop_listener_on_port(WHISPER_PORT, &opts.root) {
            bail!(
                "port :8081 is in use by another application - close it (or stop that server) and retry the local-AI install"
            );
        }
        std::thread::sleep(Duration::from_millis(300));
        let bin = whisper_dir.join(WHISPER_FILE);
        bail_if_cancelled(cancel)?;
        let child = launch_whisper(&exe, &bin)?;
        record_owned_process(&opts.root, WHISPER_PORT, child.id());
        servers.whisper = Some(child);
    }

    // ---- wait for llama readiness + verify GPU offload --------------------
    let mut on_gpu = false;
    let mut effective_gpu = gpu;
    if !opts.download_only && !opts.skip_llama {
        on(Progress::Step("Waiting for the model to load".to_string()));
        // The user-facing message (shown as the tile's {e}) must be actionable RU;
        // the inner detail only reaches the log via {e:#}.
        const NOT_READY_RU: &str =
            "Локальная модель установилась, но не смогла запуститься на этом \
             компьютере (не успела прогреться). Попробуйте переустановить, либо \
             включите облачный AI в Настройках → AI.";
        // P0.2: fail (or fall back) if the model never loads or can't generate —
        // don't report success on a wedged server.
        // A stale listener can answer generic readiness while the child we just
        // launched has already failed to bind. Require both that exact child to
        // remain alive and that `/models` advertises the alias it was launched
        // with before this install can persist its profile.
        let expected_alias = if prefer_quality {
            GEMMA26_FILE
        } else {
            GEMMA_FILE
        };
        let ready: Result<()> = servers.llama_ready(expected_alias, cancel)?
            .then_some(())
            .ok_or_else(|| {
                anyhow!(
                    "the newly launched llama-server did not become ready with model {expected_alias}"
                )
            });
        if let Err(e) = ready {
            // If a GPU launch cannot become ready, restore the always-installed
            // 12B fallback. A failed 26B first retries 12B with llama.cpp's
            // automatic GPU fit; a failed 12B (or failed GPU-fit retry) gets one
            // final CPU launch.
            if gpu != GpuKind::None {
                log::warn!(
                    "local-ai: selected launch not ready ({e:#}); falling back to Gemma 12B"
                );
                on(Progress::Step(
                    "Primary model did not start — using Gemma 12B".to_string(),
                ));
                bail_if_cancelled(cancel)?;
                servers.stop_llama();
                if !stop_listener_on_port(LLAMA_PORT, &opts.root) {
                    return Err(anyhow!(
                        "could not reclaim :8080 after the failed llama launch"
                    ))
                    .context(NOT_READY_RU);
                }
                std::thread::sleep(Duration::from_millis(800));
                let exe2 = find_exe(&llama_dir, "llama-server.exe")
                    .context("llama-server.exe missing for 12B fallback")?;
                let gguf2 = llama_dir.join(GEMMA_FILE);
                let gguf2_s = gguf2.to_string_lossy().into_owned();
                let mmproj2 = mmproj_for_model(&llama_dir, &gguf2)
                    .map(|path| path.to_string_lossy().into_owned());
                let mut force_cpu = !prefer_quality;
                let fallback_args = llama_server_args(
                    &gguf2_s,
                    GEMMA_FILE,
                    mmproj2.as_deref(),
                    force_cpu,
                    HardwareModelProfile::Fallback12B,
                    opts.context,
                    false,
                );
                let arg_refs: Vec<&str> = fallback_args.iter().map(String::as_str).collect();
                bail_if_cancelled(cancel)?;
                let child2 = launch_hidden(&exe2, &arg_refs)?;
                record_owned_process(&opts.root, LLAMA_PORT, child2.id());
                servers.llama = Some(child2);
                let fallback_ready: Result<()> = servers
                    .llama_ready(GEMMA_FILE, cancel)?
                    .then_some(())
                    .ok_or_else(|| anyhow!("the newly launched 12B fallback did not become ready"));
                if let Err(fallback_error) = fallback_ready {
                    if force_cpu {
                        return Err(fallback_error).context(NOT_READY_RU);
                    }
                    log::warn!(
                        "local-ai: Gemma 12B GPU launch not ready ({fallback_error:#}); retrying on CPU"
                    );
                    on(Progress::Step(
                        "GPU fallback did not start — retrying Gemma 12B on CPU".to_string(),
                    ));
                    bail_if_cancelled(cancel)?;
                    servers.stop_llama();
                    if !stop_listener_on_port(LLAMA_PORT, &opts.root) {
                        return Err(anyhow!(
                            "could not reclaim :8080 after the failed 12B GPU launch"
                        ))
                        .context(NOT_READY_RU);
                    }
                    std::thread::sleep(Duration::from_millis(800));
                    force_cpu = true;
                    let cpu_args = llama_server_args(
                        &gguf2_s,
                        GEMMA_FILE,
                        mmproj2.as_deref(),
                        true,
                        HardwareModelProfile::Fallback12B,
                        opts.context,
                        false,
                    );
                    let cpu_refs: Vec<&str> = cpu_args.iter().map(String::as_str).collect();
                    bail_if_cancelled(cancel)?;
                    let child3 = launch_hidden(&exe2, &cpu_refs)?;
                    record_owned_process(&opts.root, LLAMA_PORT, child3.id());
                    servers.llama = Some(child3);
                    if !servers.llama_ready(GEMMA_FILE, cancel)? {
                        return Err(anyhow!(
                            "the newly launched 12B CPU fallback did not become ready"
                        ))
                        .context(NOT_READY_RU);
                    }
                }
                prefer_quality = false;
                if force_cpu {
                    effective_gpu = GpuKind::None;
                }
            } else {
                return Err(e).context(NOT_READY_RU);
            }
        }
        match effective_gpu {
            GpuKind::Nvidia => {
                let pid = servers
                    .llama
                    .as_ref()
                    .context("missing llama-server child")?
                    .id();
                on_gpu = verify_gpu_offload(pid, cancel)?;
                let verdict = if on_gpu {
                    format!("GPU (CUDA {})", cuda_version.as_deref().unwrap_or("?"))
                } else {
                    "CPU (GPU offload not detected — update the NVIDIA driver)".to_string()
                };
                on(Progress::Gpu(verdict));
            }
            GpuKind::Other => {
                // A successful response alone proves neither Metal nor Vulkan
                // acceleration. The installed build may have fallen back to CPU.
                on(Progress::Gpu(
                    "Hardware acceleration unverified".to_string(),
                ));
            }
            GpuKind::None => on(Progress::Gpu("CPU".to_string())),
        }
    }
    if let Some(whisper) = servers.whisper.as_mut() {
        on(Progress::Step("Waiting for whisper-server".to_string()));
        wait_whisper_ready(whisper, Duration::from_secs(60), cancel)?;
    }
    bail_if_cancelled(cancel)?;
    let selected_model = if prefer_quality {
        GEMMA26_FILE
    } else {
        GEMMA_FILE
    };
    let ai_local_vision =
        !opts.skip_llama && mmproj_for_model(&llama_dir, &llama_dir.join(selected_model)).is_some();
    Ok(LocalAiResult {
        ai_local_model: if prefer_quality {
            GEMMA26_FILE.to_string()
        } else {
            GEMMA_FILE.to_string()
        },
        ai_local_quality: prefer_quality,
        ai_local_vision,
        hardware_profile,
        // Only advertise the GigaAM dir if it actually completed — otherwise STT
        // stays cleanly on Whisper (the default) instead of pointing at a partial
        // GigaAM that would bail at session start.
        stt_gigaam_dir: if gigaam_ok {
            gigaam_dir.to_string_lossy().to_string()
        } else {
            String::new()
        },
        on_gpu,
        cuda_version,
        servers: servers.into_children(),
    })
}

fn curl_exe() -> &'static str {
    if cfg!(windows) {
        "curl.exe"
    } else {
        "curl"
    }
}

fn dev_null() -> &'static str {
    if cfg!(windows) {
        "NUL"
    } else {
        "/dev/null"
    }
}

/// One-shot reachability probe: true if the URL answers anything (even a 404),
/// i.e. a server is listening. A connection failure returns false.
fn is_reachable(url: &str) -> bool {
    run_capture(
        curl_exe(),
        &["-s", "-o", dev_null(), "--max-time", "2", url],
    )
    .map(|o| o.status.success())
    .unwrap_or(false)
}

fn models_list_expected_model(http_success: bool, body: &str, expected: &str) -> bool {
    http_success
        && serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|json| json.get("data")?.as_array().cloned())
            .is_some_and(|models| {
                models.iter().any(|model| {
                    model.get("id").and_then(serde_json::Value::as_str) == Some(expected)
                })
            })
}

fn curl_success_body(args: &[&str]) -> Option<String> {
    run_capture(curl_exe(), args).ok().and_then(|out| {
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    })
}

/// Readiness belongs to the exact llama child just launched, never to a
/// different child (such as Whisper) returned alongside it.
fn launched_llama_alive(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}

#[cfg(windows)]
fn windows_child_listeners(parent: u32, listeners: &[&str]) -> bool {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
    };
    if listeners.is_empty() {
        return false;
    }
    let mut parents = HashMap::new();
    // SAFETY: the snapshot is live throughout enumeration and closed exactly once.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more.is_ok() {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }
    parents.contains_key(&parent)
        && listeners.iter().all(|p| {
            let Ok(mut current) = p.parse::<u32>() else {
                return false;
            };
            for _ in 0..32 {
                if current == parent {
                    return true;
                }
                let Some(&next) = parents.get(&current) else {
                    return false;
                };
                current = next;
            }
            false
        })
}

/// True when `pid` (or a descendant in its process group/tree) is the SOLE
/// TCP listener on `port`. Rejects foreign listeners and unknown platforms.
#[must_use]
pub(crate) fn pid_solely_owns_port(pid: u32, port: u16) -> bool {
    let port_s = port.to_string();
    #[cfg(windows)]
    {
        let Ok(out) = run_capture("netstat", &["-ano", "-p", "tcp"]) else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let pid_s = pid.to_string();
        let pids = listener_pids_on_port(&text, &port_s);
        listener_pids_solely_match(&pids, &pid_s.as_str()) || windows_child_listeners(pid, &pids)
    }
    #[cfg(target_os = "linux")]
    {
        linux_pid_or_pgroup_solely_owns_port(pid, &port_s)
    }
    #[cfg(target_os = "macos")]
    {
        macos_listener_pids_for_port(&port_s).is_some_and(|pids| {
            !pids.is_empty()
                && pids.iter().all(|p| {
                    *p == pid || (unsafe { libc::getpgid(*p as libc::pid_t) }) == pid as libc::pid_t
                })
        })
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (pid, port_s);
        false
    }
}

/// True when any process is currently listening on loopback `port`.
/// Fails closed if the OS listener table reports a bound socket OR a loopback
/// TCP connect succeeds.
#[must_use]
pub(crate) fn port_has_any_listener(port: u16) -> bool {
    let timeout = Duration::from_millis(200);
    let addrs = [
        std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::net::SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ];
    if addrs
        .iter()
        .any(|addr| std::net::TcpStream::connect_timeout(addr, timeout).is_ok())
    {
        return true;
    }
    let port_s = port.to_string();
    #[cfg(target_os = "linux")]
    {
        !linux_listener_inodes_for_port(&port_s).is_empty()
    }
    #[cfg(windows)]
    {
        run_capture("netstat", &["-ano", "-p", "tcp"])
            .ok()
            .filter(|out| out.status.success())
            .is_some_and(|out| {
                let text = String::from_utf8_lossy(&out.stdout);
                !listener_pids_on_port(&text, &port_s).is_empty()
            })
    }
    #[cfg(target_os = "macos")]
    {
        macos_listener_pids_for_port(&port_s).is_none_or(|pids| !pids.is_empty())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = port_s;
        false
    }
}

#[cfg(any(test, windows, target_os = "macos"))]
fn listener_pids_solely_match<T: PartialEq>(pids: &[T], expected: &T) -> bool {
    pids.len() == 1 && &pids[0] == expected
}

#[cfg(windows)]
fn launched_llama_owns_listener(child: &mut Child, port: &str) -> bool {
    if !launched_llama_alive(child) {
        return false;
    }
    let Ok(out) = run_capture("netstat", &["-ano", "-p", "tcp"]) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let child_pid = child.id().to_string();
    let pids = listener_pids_on_port(&text, port);
    listener_pids_solely_match(&pids, &child_pid.as_str())
}

#[cfg(target_os = "linux")]
fn launched_llama_owns_listener(child: &mut Child, port: &str) -> bool {
    if !launched_llama_alive(child) {
        return false;
    }
    linux_pid_owns_listener_port(child.id(), port)
}

#[cfg(target_os = "macos")]
fn launched_llama_owns_listener(child: &mut Child, port: &str) -> bool {
    if !launched_llama_alive(child) {
        return false;
    }
    macos_listener_pids_for_port(port)
        .is_some_and(|pids| listener_pids_solely_match(&pids, &child.id()))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn launched_llama_owns_listener(child: &mut Child, _port: &str) -> bool {
    launched_llama_alive(child)
}

fn wait_for_expected_llama(expected: &str, budget: Duration, llama: &mut Child) -> bool {
    wait_for_expected_model_at(LLAMA_BASE_URL, expected, budget, llama)
}

/// Strict readiness for a newly launched llama child at an OpenAI-compatible
/// endpoint. Disables reasoning in the probe with an explicit visible-answer
/// budget (`PROBE_INITIAL_MAX_TOKENS`), performs at most one bounded retry on
/// reasoning-only length truncation, rejects pure `reasoning_content` / wrong
/// models, and verifies listener ownership on the actual target port.
fn wait_for_expected_model_at(
    base_url: &str,
    expected: &str,
    budget: Duration,
    llama: &mut Child,
) -> bool {
    wait_for_model_or_cancel(base_url, expected, budget, llama, &AtomicBool::new(false))
}

fn wait_for_model_or_cancel(
    base_url: &str,
    expected: &str,
    budget: Duration,
    llama: &mut Child,
    cancel: &AtomicBool,
) -> bool {
    let base_url = base_url.trim_end_matches('/');
    let port = catalog::port_from_base_url(base_url)
        .map(|p| p.to_string())
        .unwrap_or_else(|| LLAMA_PORT.to_string());
    let models_url = format!("{base_url}/models");
    let completion_url = format!("{base_url}/chat/completions");
    let initial_body =
        catalog::build_probe_request_body(expected, catalog::PROBE_INITIAL_MAX_TOKENS).to_string();
    let retry_body =
        catalog::build_probe_request_body(expected, catalog::PROBE_RETRY_MAX_TOKENS).to_string();
    let started = Instant::now();
    let deadline = started + budget;
    let mut retried_truncated_reasoning = false;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) || !launched_llama_alive(llama) {
            return false;
        }
        let models = curl_success_body(&["-f", "-sS", "--max-time", "3", &models_url]);
        let model_listed = models
            .as_deref()
            .is_some_and(|body| models_list_expected_model(true, body, expected));
        let mut completion = if model_listed && !cancel.load(Ordering::Relaxed) {
            curl_success_body(&[
                "-f",
                "-sS",
                "--max-time",
                "12",
                "-X",
                "POST",
                &completion_url,
                "-H",
                "Content-Type: application/json",
                "-d",
                &initial_body,
            ])
        } else {
            None
        };
        let mut status = catalog::classify_probe_completion(
            completion.is_some(),
            completion.as_deref().unwrap_or_default(),
            Some(expected),
        );
        if status == catalog::ProbeCompletionStatus::TruncatedReasoningOnly
            && !cancel.load(Ordering::Relaxed)
            && !retried_truncated_reasoning
            && Instant::now() < deadline
        {
            retried_truncated_reasoning = true;
            completion = curl_success_body(&[
                "-f",
                "-sS",
                "--max-time",
                "15",
                "-X",
                "POST",
                &completion_url,
                "-H",
                "Content-Type: application/json",
                "-d",
                &retry_body,
            ]);
            status = catalog::classify_probe_completion(
                completion.is_some(),
                completion.as_deref().unwrap_or_default(),
                Some(expected),
            );
            if status == catalog::ProbeCompletionStatus::TruncatedReasoningOnly {
                log::warn!(
                    "local-ai readiness failed: model={expected} truncated in reasoning even after retry"
                );
                return false;
            }
        } else if status == catalog::ProbeCompletionStatus::TruncatedReasoningOnly {
            return false;
        }
        if launched_llama_owns_listener(llama, &port)
            && model_listed
            && status == catalog::ProbeCompletionStatus::Ready
        {
            log::info!(
                "local-ai ready: model={expected}, port={port}, load_ms={}",
                started.elapsed().as_millis()
            );
            log_memory_telemetry("ready", Some(llama.id()), false);
            return true;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct OwnedProcessRecord {
    pid: u32,
    start_time: u64,
}

fn owned_process_records() -> &'static Mutex<HashMap<(PathBuf, String), OwnedProcessRecord>> {
    static RECORDS: OnceLock<Mutex<HashMap<(PathBuf, String), OwnedProcessRecord>>> =
        OnceLock::new();
    RECORDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn owned_record_path(root: &Path, port: &str) -> PathBuf {
    root.join(format!(".suflyor-owned-{port}.json"))
}

#[cfg(any(test, target_os = "linux"))]
fn parse_linux_proc_stat_starttime(content: &str) -> Option<u64> {
    let after_comm = content.rsplit_once(')')?.1;
    // After ") ", field index 0 is state (field 3), so field 22 (starttime) is index 19.
    after_comm.split_whitespace().nth(19)?.parse::<u64>().ok()
}

#[cfg(target_os = "macos")]
fn fnv1a_hash64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn process_start_time_token(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, FILETIME};
        use windows::Win32::System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: Win32 handle opened with limited query rights and always closed.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            let res = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
            let _ = CloseHandle(handle);
            res.ok()?;
            Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
        }
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        parse_linux_proc_stat_starttime(&stat)
    }
    #[cfg(target_os = "macos")]
    {
        let pid_s = pid.to_string();
        let out = run_capture("/bin/ps", &["-p", &pid_s, "-o", "lstart="]).ok()?;
        if !out.status.success() {
            return None;
        }
        let trimmed = String::from_utf8_lossy(&out.stdout);
        let trimmed = trimmed.trim();
        (!trimmed.is_empty()).then(|| fnv1a_hash64(trimmed))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

fn record_owned_process(root: &Path, port: &str, pid: u32) {
    let Some(start_time) = process_start_time_token(pid) else {
        return;
    };
    let rec = OwnedProcessRecord { pid, start_time };
    let key = (root.to_path_buf(), port.to_string());
    if let Ok(mut guard) = owned_process_records().lock() {
        guard.insert(key, rec);
    }
    let path = owned_record_path(root, port);
    if let Ok(bytes) = serde_json::to_vec(&rec) {
        let _ = std::fs::create_dir_all(root);
        let _ = std::fs::write(&path, bytes);
    }
}

fn clear_owned_process(root: &Path, port: &str) {
    let key = (root.to_path_buf(), port.to_string());
    if let Ok(mut guard) = owned_process_records().lock() {
        guard.remove(&key);
    }
    let _ = std::fs::remove_file(owned_record_path(root, port));
}

fn load_owned_process(root: &Path, port: &str) -> Option<OwnedProcessRecord> {
    let key = (root.to_path_buf(), port.to_string());
    if let Ok(guard) = owned_process_records().lock() {
        if let Some(&rec) = guard.get(&key) {
            return Some(rec);
        }
    }
    let bytes = std::fs::read(owned_record_path(root, port)).ok()?;
    serde_json::from_slice::<OwnedProcessRecord>(&bytes).ok()
}

fn pid_matches_owned_record(root: &Path, port: &str, pid: u32) -> bool {
    load_owned_process(root, port)
        .is_some_and(|rec| rec.pid == pid && process_start_time_token(pid) == Some(rec.start_time))
}

/// Identity of one managed server launch, not just a configured URL.
/// The connector revalidates the listener after connecting and before any
/// unconfirmed text can be written. A restart invalidates the old identity.
#[derive(Clone, Copy)]
pub(crate) struct LiveLlama(OwnedProcessRecord);

/// Restrict speculative answers to the local profile exercised with the
/// live recognizer. Never switch models or start a server to qualify.
#[must_use]
pub fn supports_live_preview(cfg: &crate::config::Config) -> bool {
    cfg.ai_provider == "local"
        && cfg.ai_local_base_url == LLAMA_BASE_URL
        && cfg.ai_local_bearer.is_empty()
        && cfg.ai_local_model == GEMMA_FILE
        && cfg.ai_local_custom_gguf.trim().is_empty()
        && is_managed_llama_config(cfg)
}

impl LiveLlama {
    pub(crate) fn recorded() -> Option<Self> {
        load_owned_process(&default_root(), LLAMA_PORT).map(Self)
    }

    pub(crate) fn current(self) -> bool {
        let rec = self.0;
        load_owned_process(&default_root(), LLAMA_PORT) == Some(rec)
            && process_start_time_token(rec.pid) == Some(rec.start_time)
            && pid_solely_owns_port(rec.pid, 8080)
    }
}

/// True only when Suflyor has a confirmed live `llama-server` launch record
/// (matching PID and process creation time) for `:8080`.
#[must_use]
pub fn owns_recorded_llama_process(root: &Path) -> bool {
    load_owned_process(root, LLAMA_PORT).is_some_and(|rec| {
        pid_is_alive(rec.pid) && process_start_time_token(rec.pid) == Some(rec.start_time)
    })
}

/// Stop ONLY a `llama-server` that Suflyor itself launched (verified by
/// recorded PID + creation time). Leaves any user-started server on `:8080`
/// untouched even if its binary lives inside Suflyor's install directory.
pub fn stop_owned_llama_only(root: &Path) -> bool {
    stop_owned_port_only(LLAMA_PORT, root)
}

fn stop_owned_port_only(port: &str, root: &Path) -> bool {
    let Some(rec) = load_owned_process(root, port) else {
        return true;
    };
    if !pid_is_alive(rec.pid) || process_start_time_token(rec.pid) != Some(rec.start_time) {
        clear_owned_process(root, port);
        return true;
    }
    let ok = stop_listener_on_port(port, root);
    if !pid_is_alive(rec.pid) || process_start_time_token(rec.pid) != Some(rec.start_time) {
        clear_owned_process(root, port);
    }
    ok
}

/// Stop local-AI servers that this app owns.
///
/// Child handles cover the normal in-app install / auto-start path. The
/// ownership-verified backstop stops only listeners whose PID and process
/// creation time match Suflyor's own recorded launch — never a user-started
/// server even if its binary lives under `root`.
pub fn stop_managed_servers<I>(root: &Path, servers: I)
where
    I: IntoIterator<Item = Child>,
{
    terminate_servers(servers);
    stop_strata();
    let _ = stop_owned_port_only(LLAMA_PORT, root);
    let _ = stop_owned_port_only(WHISPER_PORT, root);
}

/// Terminate the given managed-server child processes (kill the whole tree)
/// WITHOUT sweeping any port. Used to clean up the children of a relaunch that
/// failed to bind, so a dead/wedged llama is reaped immediately instead of
/// leaking until quit — and without the port sweep that `stop_managed_servers`
/// does, which could kill a HEALTHY server on the other port (whisper :8081).
pub fn terminate_servers<I>(servers: I)
where
    I: IntoIterator<Item = Child>,
{
    for child in servers {
        terminate_child_tree(child);
    }
}

pub(crate) fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let pid_i32 = pid as libc::pid_t;
        if pid_i32 <= 0 {
            return false;
        }
        // Check zombie state on Linux/macOS so an unwaited exited child isn't misread as alive.
        #[cfg(target_os = "linux")]
        if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            if parse_proc_status_is_zombie(&status) {
                return false;
            }
        }
        #[cfg(target_os = "macos")]
        if macos_pid_is_dead_or_zombie(pid) {
            return false;
        }
        let rc = unsafe { libc::kill(pid_i32, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        exe_path_for_pid(&pid.to_string()).is_some()
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

pub(crate) fn terminate_child_tree(mut child: Child) {
    let pid = child.id();
    #[cfg(target_os = "macos")]
    cancel_macos_parent_watcher(pid);
    #[cfg(windows)]
    {
        if !kill_pid_tree(&pid.to_string()) {
            let _ = child.kill();
        }
    }
    #[cfg(unix)]
    {
        let pid_i32 = pid as libc::pid_t;
        if pid_i32 > 0 {
            let pgid = unsafe { libc::getpgid(pid_i32) };
            if pgid == pid_i32 {
                // Child leads its own process group (set in `spawn_owned`):
                // stop the WHOLE process tree gracefully first, and do not stop
                // early when only the parent exits while descendants remain alive.
                unsafe {
                    libc::kill(-pid_i32, libc::SIGTERM);
                }
                let deadline = Instant::now() + Duration::from_millis(1500);
                let mut child_reaped = false;
                while Instant::now() < deadline {
                    if !child_reaped && matches!(child.try_wait(), Ok(Some(_))) {
                        child_reaped = true;
                    }
                    // Process group is completely gone once kill(-pgid, 0) fails with ESRCH.
                    let group_alive = unsafe { libc::kill(-pid_i32, 0) == 0 };
                    if child_reaped && !group_alive {
                        log_memory_telemetry("stopped", Some(pid), true);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                unsafe {
                    libc::kill(-pid_i32, libc::SIGKILL);
                }
                if !child_reaped {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                log_memory_telemetry("stopped", Some(pid), true);
                return;
            }
        }
        let _ = child.kill();
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = child.kill();
    }
    let _ = child.wait();
    log_memory_telemetry("stopped", Some(pid), true);
}

/// Resolve the full exe path of a PID via PowerShell (always present on PATH;
/// `wmic` is deprecated). None when the process is gone or we can't read it
/// (e.g. an elevated/other-user process — in which case we conservatively treat
/// it as NOT ours and never kill it).
#[cfg(windows)]
fn exe_path_for_pid(pid: &str) -> Option<String> {
    let out = run_capture(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            &format!("(Get-Process -Id {pid} -ErrorAction SilentlyContinue).Path"),
        ],
    )
    .ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if p.is_empty() {
        None
    } else {
        Some(p)
    }
}

#[cfg(windows)]
fn is_pid_alive(pid_num: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid_num) else {
            return false;
        };
        let mut exit_code = 0u32;
        let running = GetExitCodeProcess(handle, &mut exit_code).is_ok() && exit_code == 259;
        let _ = CloseHandle(handle);
        running
    }
}

#[cfg(windows)]
fn wait_for_pid_exit(pid: &str, budget: Duration) -> bool {
    let pid_num = pid.parse::<u32>().ok();
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        let alive = match pid_num {
            Some(n) => is_pid_alive(n),
            None => exe_path_for_pid(pid).is_some(),
        };
        if !alive {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Terminate the already selected Windows process and its descendants.
#[cfg(windows)]
fn kill_pid_tree(pid: &str) -> bool {
    run_capture("taskkill", &["/T", "/F", "/PID", pid])
        .map(|out| out.status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn listener_pids_on_port<'a>(netstat: &'a str, port: &str) -> Vec<&'a str> {
    let suffix = format!(":{port}");
    let mut pids = Vec::new();
    for line in netstat.lines() {
        // Columns: Proto  LocalAddr  ForeignAddr  State  PID
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 5
            && cols[3].eq_ignore_ascii_case("LISTENING")
            && cols[1].ends_with(suffix.as_str())
        {
            let pid = cols[4];
            if pid != "0" && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    pids
}

#[cfg(windows)]
fn path_is_under_root(path: &str, root_lc: &str) -> bool {
    let root = root_lc.trim_end_matches(['\\', '/']);
    if root.is_empty() {
        return false;
    }
    let path_lc = path.to_lowercase();
    path_lc == root
        || path_lc.starts_with(&format!("{root}\\"))
        || path_lc.starts_with(&format!("{root}/"))
}

/// Identify listeners with netstat and reclaim a stale managed server before
/// launching a replacement. An unknown or foreign owner leaves the port busy.
#[cfg(windows)]
fn stop_listener_on_port(port: &str, root: &Path) -> bool {
    let Ok(out) = run_capture("netstat", &["-ano", "-p", "tcp"]) else {
        log::warn!("port {port}: netstat failed; cannot safely reclaim the listener");
        return false;
    };
    if !out.status.success() {
        log::warn!(
            "port {port}: netstat exited unsuccessfully; cannot safely reclaim the listener"
        );
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let suffix = format!(":{port}");
    let root_lc = root.to_string_lossy().to_lowercase();
    let mut killed: Vec<String> = Vec::new();
    let mut free_of_strangers = true;
    for line in text.lines() {
        // Columns: Proto  LocalAddr  ForeignAddr  State  PID
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 5
            && cols[3].eq_ignore_ascii_case("LISTENING")
            && cols[1].ends_with(suffix.as_str())
        {
            let pid = cols[4];
            if pid == "0" || killed.iter().any(|k| k == pid) {
                continue;
            }
            let numeric_pid = pid.parse::<u32>().ok();
            let owned_by_app = numeric_pid.is_some_and(|p| pid_matches_owned_record(root, port, p));
            match exe_path_for_pid(pid) {
                Some(p) if owned_by_app && path_is_under_root(&p, &root_lc) => {
                    log_memory_telemetry("before-stop", numeric_pid, false);
                    if kill_pid_tree(pid) {
                        let exited = wait_for_pid_exit(pid, Duration::from_secs(5));
                        log_memory_telemetry("stopped", numeric_pid, exited);
                        if exited {
                            killed.push(pid.to_string());
                            clear_owned_process(root, port);
                        } else {
                            log::warn!("port {port}: managed listener PID {pid} did not exit");
                            free_of_strangers = false;
                        }
                    } else {
                        log::warn!("port {port}: could not stop managed listener PID {pid}");
                        free_of_strangers = false;
                    }
                }
                _ => {
                    log::warn!(
                        "port {port}: PID {pid} is not owned by this app — leaving it alive"
                    );
                    free_of_strangers = false;
                }
            }
        }
    }
    free_of_strangers
}

#[cfg(target_os = "linux")]
fn stop_listener_on_port(port: &str, root: &Path) -> bool {
    linux_stop_listener_on_port(port, root)
}

#[cfg(any(test, target_os = "macos"))]
fn parse_lsof_pids(stdout: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Ok(pid) = trimmed.parse::<u32>() {
            if pid != 0 && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    pids
}

#[cfg(any(test, target_os = "macos", not(any(windows, target_os = "linux"))))]
fn tcp_port_is_listening(port: &str) -> bool {
    let Ok(port_num) = port.parse::<u16>() else {
        // Fail closed on malformed port strings rather than claiming the port is free.
        return true;
    };
    let timeout = Duration::from_millis(200);
    let addrs = [
        std::net::SocketAddr::from(([127, 0, 0, 1], port_num)),
        std::net::SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port_num)),
    ];
    addrs
        .iter()
        .any(|addr| std::net::TcpStream::connect_timeout(addr, timeout).is_ok())
}

#[cfg(target_os = "macos")]
fn macos_listener_pids_for_port(port: &str) -> Option<Vec<u32>> {
    let filter = format!("-iTCP:{port}");
    let out = run_capture("/usr/sbin/lsof", &["-nP", &filter, "-sTCP:LISTEN", "-t"]).ok()?;
    if out.status.success() {
        return Some(parse_lsof_pids(&String::from_utf8_lossy(&out.stdout)));
    }
    // `lsof` exits 1 when no socket matches; confirm the port is actually closed
    // before treating that as an empty listener list.
    if out.stdout.is_empty() && !tcp_port_is_listening(port) {
        Some(Vec::new())
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn macos_exe_path_for_pid(pid: u32) -> Option<PathBuf> {
    let pid_s = pid.to_string();
    let out = run_capture("/bin/ps", &["-ww", "-p", &pid_s, "-o", "comm="]).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

#[cfg(any(test, target_os = "macos"))]
fn parse_ps_stat_is_dead_or_zombie(stdout: &str) -> bool {
    let state = stdout.trim();
    state.is_empty() || state.starts_with('Z') || state.starts_with('X')
}

#[cfg(target_os = "macos")]
fn macos_pid_is_dead_or_zombie(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return true;
    }
    let pid_s = pid.to_string();
    match run_capture("/bin/ps", &["-p", &pid_s, "-o", "stat="]) {
        Ok(out) if out.status.success() => {
            parse_ps_stat_is_dead_or_zombie(&String::from_utf8_lossy(&out.stdout))
        }
        Ok(out) if out.stdout.is_empty() => {
            let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
            rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        }
        _ => false,
    }
}

#[cfg(target_os = "macos")]
fn stop_listener_on_port(port: &str, root: &Path) -> bool {
    let Some(listener_pids) = macos_listener_pids_for_port(port) else {
        log::warn!("port {port}: lsof could not inspect listener on macOS — leaving port alone");
        return false;
    };
    if listener_pids.is_empty() {
        return !tcp_port_is_listening(port);
    }

    let my_pid = std::process::id();
    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut pids_to_kill = Vec::new();
    for pid in listener_pids {
        if pid == my_pid {
            log::warn!("port {port}: listener PID {pid} is this process — cannot reclaim");
            return false;
        }
        let Some(exe_path) = macos_exe_path_for_pid(pid) else {
            log::warn!("port {port}: PID {pid} exe cannot be read on macOS — leaving it alive");
            return false;
        };
        let exe_canonical = std::fs::canonicalize(&exe_path).unwrap_or_else(|_| exe_path.clone());
        if pid_matches_owned_record(root, port, pid) && exe_canonical.starts_with(&root_canonical) {
            pids_to_kill.push(pid);
        } else {
            log::warn!("port {port}: PID {pid} is not owned by this app — leaving it alive");
            return false;
        }
    }

    for pid in pids_to_kill {
        let pid_i32 = pid as libc::pid_t;
        log_memory_telemetry("before-stop", Some(pid), false);
        unsafe {
            libc::kill(pid_i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exited = false;
        while Instant::now() < deadline {
            if macos_pid_is_dead_or_zombie(pid) {
                exited = true;
                break;
            }
            if Instant::now() > deadline - Duration::from_millis(3500) {
                unsafe {
                    libc::kill(pid_i32, libc::SIGKILL);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        log_memory_telemetry("stopped", Some(pid), exited);
        if !exited {
            log::warn!("port {port}: managed listener PID {pid} did not exit");
            return false;
        }
    }

    !tcp_port_is_listening(port)
        && macos_listener_pids_for_port(port).is_some_and(|pids| pids.is_empty())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn stop_listener_on_port(port: &str, _root: &Path) -> bool {
    // Fail closed if anything is bound on this port on unsupported platforms.
    !tcp_port_is_listening(port)
}

#[cfg(target_os = "linux")]
fn linux_listener_inodes_for_port(port: &str) -> std::collections::HashSet<String> {
    let mut inodes = std::collections::HashSet::new();
    let Ok(port_num) = port.parse::<u16>() else {
        return inodes;
    };
    let hex_port = format!("{port_num:04X}");
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in content.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 10 {
                let local_addr = cols[1];
                let state = cols[3];
                if state == "0A" {
                    if let Some(p) = local_addr.split(':').nth(1) {
                        if p.eq_ignore_ascii_case(&hex_port) {
                            let inode = cols[9];
                            if inode != "0" {
                                inodes.insert(inode.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    inodes
}

#[cfg(any(test, target_os = "linux"))]
fn parse_proc_status_is_zombie(status: &str) -> bool {
    status.lines().any(|line| {
        line.strip_prefix("State:")
            .map(str::trim_start)
            .is_some_and(|rest| rest.starts_with('Z') || rest.starts_with('X'))
    })
}

#[cfg(target_os = "linux")]
fn linux_pid_is_dead_or_zombie(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return true;
    }
    match std::fs::read_to_string(format!("/proc/{pid}/status")) {
        Ok(status) => parse_proc_status_is_zombie(&status),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

#[cfg(target_os = "linux")]
fn linux_pid_or_pgroup_solely_owns_port(pid: u32, port: &str) -> bool {
    let inodes = linux_listener_inodes_for_port(port);
    if inodes.is_empty() {
        return false;
    }
    let target_pgid = unsafe { libc::getpgid(pid as libc::pid_t) };
    let mut owned_inodes = std::collections::HashSet::new();
    let Ok(proc_entries) = std::fs::read_dir("/proc") else {
        return linux_pid_owns_listener_port(pid, port);
    };
    for entry in proc_entries.flatten() {
        let Ok(candidate_pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let same_tree = candidate_pid == pid
            || (target_pgid == pid as libc::pid_t
                && unsafe { libc::getpgid(candidate_pid as libc::pid_t) } == target_pgid);
        let fd_dir = format!("/proc/{candidate_pid}/fd");
        let Ok(fd_entries) = std::fs::read_dir(&fd_dir) else {
            continue;
        };
        for fd in fd_entries.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let link_s = link.to_string_lossy();
            if let Some(inode) = link_s
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
            {
                if inodes.contains(inode) {
                    if !same_tree {
                        return false;
                    }
                    owned_inodes.insert(inode.to_string());
                }
            }
        }
    }
    owned_inodes.len() == inodes.len()
}

#[cfg(target_os = "linux")]
fn linux_pid_owns_listener_port(pid: u32, port: &str) -> bool {
    let inodes = linux_listener_inodes_for_port(port);
    if inodes.is_empty() {
        return false;
    }
    let fd_dir = format!("/proc/{pid}/fd");
    let Ok(entries) = std::fs::read_dir(&fd_dir) else {
        return false;
    };
    let mut matched = std::collections::HashSet::new();
    for entry in entries.flatten() {
        if let Ok(target) = std::fs::read_link(entry.path()) {
            let target_str = target.to_string_lossy();
            if let Some(rest) = target_str.strip_prefix("socket:[") {
                if let Some(inode) = rest.strip_suffix(']') {
                    if inodes.contains(inode) {
                        matched.insert(inode.to_string());
                    }
                }
            }
        }
    }
    matched.len() == inodes.len()
}

#[cfg(target_os = "linux")]
fn linux_stop_listener_on_port(port: &str, root: &Path) -> bool {
    let target_inodes = linux_listener_inodes_for_port(port);
    if target_inodes.is_empty() {
        return true;
    }

    let my_pid = std::process::id();
    let Ok(proc_entries) = std::fs::read_dir("/proc") else {
        log::warn!("port {port}: cannot read /proc; cannot safely reclaim listener");
        return false;
    };

    let mut matched_inodes = std::collections::HashSet::new();
    let mut listener_pids: Vec<u32> = Vec::new();

    for entry in proc_entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == my_pid || pid == 0 {
            continue;
        }
        let fd_dir = format!("/proc/{pid}/fd");
        let Ok(fd_entries) = std::fs::read_dir(&fd_dir) else {
            continue;
        };
        for fd in fd_entries.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let link_s = link.to_string_lossy();
            if let Some(rest) = link_s.strip_prefix("socket:[") {
                if let Some(inode) = rest.strip_suffix(']') {
                    if target_inodes.contains(inode) {
                        matched_inodes.insert(inode.to_string());
                        if !listener_pids.contains(&pid) {
                            listener_pids.push(pid);
                        }
                    }
                }
            }
        }
    }

    if matched_inodes.len() < target_inodes.len() {
        log::warn!(
            "port {port}: some listener sockets could not be mapped to accessible PIDs — leaving alone"
        );
        return false;
    }

    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());

    let mut pids_to_kill: Vec<u32> = Vec::new();
    for pid in listener_pids {
        let exe_link = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
        let Some(exe_path) = exe_link else {
            log::warn!("port {port}: PID {pid} exe cannot be read — leaving it alive");
            return false;
        };
        let exe_str = exe_path.to_string_lossy();
        let cleaned = exe_str.strip_suffix(" (deleted)").unwrap_or(&exe_str);
        let cleaned_path = Path::new(cleaned);
        let exe_canonical =
            std::fs::canonicalize(cleaned_path).unwrap_or_else(|_| cleaned_path.to_path_buf());

        if pid_matches_owned_record(root, port, pid) && exe_canonical.starts_with(&root_canonical) {
            pids_to_kill.push(pid);
        } else {
            log::warn!("port {port}: PID {pid} is not owned by this app — leaving it alive");
            return false;
        }
    }

    for pid in pids_to_kill {
        let pid_i32 = pid as libc::pid_t;
        log_memory_telemetry("before-stop", Some(pid), false);
        unsafe {
            libc::kill(pid_i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exited = false;
        while Instant::now() < deadline {
            if linux_pid_is_dead_or_zombie(pid) {
                exited = true;
                break;
            }
            if Instant::now() > deadline - Duration::from_millis(3500) {
                unsafe {
                    libc::kill(pid_i32, libc::SIGKILL);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        log_memory_telemetry("stopped", Some(pid), exited);
        if !exited {
            log::warn!("port {port}: managed listener PID {pid} did not exit");
            return false;
        }
    }

    let drain_deadline = Instant::now() + Duration::from_millis(500);
    while !linux_listener_inodes_for_port(port).is_empty() && Instant::now() < drain_deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    linux_listener_inodes_for_port(port).is_empty()
}

/// Free the llama port (:8080) owner-aware so a model switch can relaunch the
/// server with the OTHER GGUF — covers a server we manage AND one an external
/// `setup-local-ai.ps1` started (same exe under `root`), which `ensure_servers`
/// would otherwise see still answering and skip. Whisper (:8081) is untouched,
/// so switching the LLM never disturbs local STT. Returns true if the port is
/// free of FOREIGN listeners afterwards (one we can't/won't kill → false).
pub fn free_llama_port(root: &Path) -> bool {
    stop_listener_on_port(LLAMA_PORT, root)
}

/// Honest outcome of a [`switch_local_model`] so the UI never claims success
/// when the new server didn't actually come up (review v0.18.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSwitch {
    /// :8080 now answers with the requested GGUF loaded.
    Switched,
    /// The requested profile failed strict readiness, but the previous profile
    /// was restored and its child handles are returned.
    RolledBack,
    /// The requested or previous model was unavailable. A different managed
    /// model passed readiness. Callers must persist the actual selection.
    FallbackStarted,
    /// A FOREIGN process holds :8080 (started outside our `root`) we won't
    /// force-kill — the OLD model keeps serving, so the switch did NOT happen.
    PortBusy,
    /// The requested 26B file is absent, has the wrong size, or fails its
    /// pinned SHA-256 review; the serving model is not stopped.
    TargetUnavailable,
    /// The requested primary is outside the owner's confirmed VRAM/RAM matrix.
    HardwareUnsupported,
    /// Freed + relaunched but the server never became reachable in time
    /// (missing binary/GGUF, failed bind, or still cold-loading past the wait).
    FailedToStart,
}

#[must_use]
pub const fn switch_commits_choice(outcome: ModelSwitch) -> bool {
    matches!(outcome, ModelSwitch::Switched)
}

/// Whether a switch outcome leaves a confirmed-ready managed server running.
#[must_use]
pub const fn switch_has_ready_server(outcome: ModelSwitch) -> bool {
    matches!(
        outcome,
        ModelSwitch::Switched | ModelSwitch::RolledBack | ModelSwitch::FallbackStarted
    )
}

/// Transactionally switch between the managed 4B, 12B, and 26B models. A target is
/// accepted only after `/models` advertises its exact alias and a minimal chat
/// completion succeeds. On failure the previous model is relaunched.
#[must_use]
pub fn switch_local_model(
    root: &Path,
    previous: ManagedLlamaChoice,
    target: ManagedLlamaChoice,
    want_whisper: bool,
) -> (ModelSwitch, Vec<Child>) {
    let (outcome, children, _) =
        switch_local_model_with_choice(root, previous, target, want_whisper);
    (outcome, children)
}

/// Return the exact choice that passed readiness, including its context. A
/// file may disappear before rollback, so re-reading the config is insufficient.
#[must_use]
pub fn switch_local_model_with_choice(
    root: &Path,
    previous: ManagedLlamaChoice,
    target: ManagedLlamaChoice,
    want_whisper: bool,
) -> (ModelSwitch, Vec<Child>, Option<ManagedLlamaChoice>) {
    if !crate::deep_lock::lifecycle_launch_allowed(crate::deep_lock::deep_lock_active(), false) {
        log::info!("local AI: model switch skipped while deep-locked");
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    // This is a worker-only launch boundary. A UI presence query is deliberately
    // stat-only, but loading the primary always performs (or reuses) an exact
    // SHA-256 review before we stop the currently serving fallback.
    if target.is_custom() {
        if valid_custom_choice_path(&target).is_none() {
            return (ModelSwitch::TargetUnavailable, Vec::new(), None);
        }
    } else if target.model == ManagedModel::Primary26B {
        if !quality_model_verified(root) {
            return (ModelSwitch::TargetUnavailable, Vec::new(), None);
        }
    } else if !managed_model_present(root, target.model) {
        return (ModelSwitch::TargetUnavailable, Vec::new(), None);
    }
    let had_llama = llama_reachable();
    let used_vram = had_llama.then(|| llama_vram_before_stop(root)).flatten();
    // A foreign owner we can't kill means the old model stays up — don't lie.
    if !free_llama_port(root) {
        return (ModelSwitch::PortBusy, Vec::new(), None);
    }
    if had_llama && !wait_for_nvidia_vram_release(used_vram, Duration::from_secs(10)) {
        log::warn!("local AI: VRAM did not release before model switch");
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    let baseline_vram = detect_nvidia_memory_mib().map(|(used, _)| used);
    // Let the OS release the port before the relaunch binds it.
    std::thread::sleep(Duration::from_millis(800));
    let expected = llama_choice_name(root, &target);
    let mut started = ensure_servers(root, true, want_whisper, target.clone());
    if started
        .first_mut()
        .is_some_and(|llama| wait_for_expected_llama(&expected, STRICT_LLAMA_READY_BUDGET, llama))
    {
        return (ModelSwitch::Switched, started, Some(target));
    }
    terminate_servers(started);
    if !wait_for_nvidia_vram_baseline(baseline_vram, Duration::from_secs(10)) {
        log::warn!("local AI: VRAM did not release before model rollback");
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    if !free_llama_port(root) {
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    std::thread::sleep(Duration::from_millis(800));
    let rollback_choice = effective_llama_choice(root, &previous);
    let rollback_expected = llama_choice_name(root, &rollback_choice);
    let mut rollback = ensure_servers(root, true, want_whisper, rollback_choice.clone());
    if rollback.first_mut().is_some_and(|llama| {
        wait_for_expected_llama(&rollback_expected, STRICT_LLAMA_READY_BUDGET, llama)
    }) {
        (
            rollback_outcome(&previous, &rollback_choice),
            rollback,
            Some(rollback_choice),
        )
    } else {
        terminate_servers(rollback);
        (ModelSwitch::FailedToStart, Vec::new(), None)
    }
}

fn rollback_outcome(previous: &ManagedLlamaChoice, actual: &ManagedLlamaChoice) -> ModelSwitch {
    if previous == actual {
        ModelSwitch::RolledBack
    } else {
        ModelSwitch::FallbackStarted
    }
}

fn http_success(code: &str) -> bool {
    code.trim()
        .parse::<u16>()
        .is_ok_and(|status| (200..300).contains(&status))
}

fn llama_response_is_live(response: &str) -> bool {
    let Some((body, code)) = response.rsplit_once('\n') else {
        return false;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    if code.trim() == "503" {
        return json
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .is_some_and(|message| message.to_ascii_lowercase().contains("loading"));
    }
    http_success(code)
        && json
            .get("data")
            .and_then(|v| v.as_array())
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("id")
                        .and_then(|v| v.as_str())
                        .is_some_and(|id| !id.trim().is_empty())
                })
            })
}

/// Recognise a model catalog or llama.cpp's loading response. An unrelated
/// HTTP service on :8080 must not reset the watchdog's failure count.
#[must_use]
pub fn llama_reachable() -> bool {
    curl_success_body(&[
        "-s",
        "--max-time",
        "2",
        "-w",
        "\n%{http_code}",
        &format!("{LLAMA_BASE_URL}/models"),
    ])
    .as_deref()
    .is_some_and(llama_response_is_live)
}

/// Reuse an answering or warming model so in-flight requests survive. Otherwise
/// call [`restart_llama_server`] to free the managed listener and relaunch.
/// The launch and fallback may each spend 120 s checking readiness in addition
/// to stopping the old server and waiting for VRAM. Run on a worker thread.
/// Whisper is managed separately.
#[must_use]
pub fn ensure_llama_serving(root: &Path, choice: ManagedLlamaChoice) -> (ModelSwitch, Vec<Child>) {
    let (outcome, children, _) = ensure_llama_serving_with_choice(root, choice);
    (outcome, children)
}

/// A running server is left alone. Only our own verified launch returns a choice.
#[must_use]
pub fn ensure_llama_serving_with_choice(
    root: &Path,
    choice: ManagedLlamaChoice,
) -> (ModelSwitch, Vec<Child>, Option<ManagedLlamaChoice>) {
    if !crate::deep_lock::lifecycle_launch_allowed(crate::deep_lock::deep_lock_active(), false) {
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    if llama_reachable() {
        return (ModelSwitch::Switched, Vec::new(), None);
    }
    restart_llama_with_choice(root, choice, false, false)
}

/// Cold-start or reinstall recovery: reclaim only a managed listener, launch
/// the effective persisted choice, and require exact-model readiness.
#[must_use]
pub fn restart_llama_server(root: &Path, choice: ManagedLlamaChoice) -> (ModelSwitch, Vec<Child>) {
    restart_llama_server_for_route_inner(root, choice, false, false)
}

/// Explicit deep-lock release path. The caller must keep the persisted/runtime
/// lock set until this returns a strictly-ready server, then clear it only after
/// saving the unlocked state. All ordinary lifecycle paths use the guarded
/// wrappers above and cannot bypass the lock.
#[must_use]
pub fn restart_llama_server_for_unlock(
    root: &Path,
    choice: ManagedLlamaChoice,
) -> (ModelSwitch, Vec<Child>) {
    restart_llama_server_for_route_inner(root, choice, false, true)
}

/// Restart the managed server with the measured live/prep context profile.
/// The caller owns [`lifecycle_lock`] and must quiesce AI requests first.
#[must_use]
pub fn restart_llama_server_for_route(
    root: &Path,
    choice: ManagedLlamaChoice,
    prep: bool,
) -> (ModelSwitch, Vec<Child>) {
    restart_llama_server_for_route_inner(root, choice, prep, false)
}

pub(crate) fn restart_llama_server_for_route_inner(
    root: &Path,
    choice: ManagedLlamaChoice,
    prep: bool,
    allow_deep_locked_launch: bool,
) -> (ModelSwitch, Vec<Child>) {
    let (outcome, children, _) =
        restart_llama_with_choice(root, choice, prep, allow_deep_locked_launch);
    (outcome, children)
}

/// Return the exact model that passed readiness, even if the requested file
/// is valid but the server could not load it. Only explicit unlock may start
/// a server while deep lock is still active.
#[must_use]
pub fn restart_llama_with_choice(
    root: &Path,
    choice: ManagedLlamaChoice,
    prep: bool,
    allow_deep_locked_launch: bool,
) -> (ModelSwitch, Vec<Child>, Option<ManagedLlamaChoice>) {
    if !crate::deep_lock::lifecycle_launch_allowed(
        crate::deep_lock::deep_lock_active(),
        allow_deep_locked_launch,
    ) {
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    let had_llama = llama_reachable();
    let used_vram = had_llama.then(|| llama_vram_before_stop(root)).flatten();
    if !free_llama_port(root) {
        return (ModelSwitch::PortBusy, Vec::new(), None);
    }
    if had_llama && !wait_for_nvidia_vram_release(used_vram, Duration::from_secs(10)) {
        log::warn!("local AI: VRAM did not release after stopping llama-server");
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    let baseline_vram = detect_nvidia_memory_mib().map(|(used, _)| used);
    std::thread::sleep(Duration::from_millis(800));
    let effective_choice = effective_llama_choice(root, &choice);
    let expected = llama_choice_name(root, &effective_choice);
    let mut started = ensure_servers_for_route(
        root,
        true,
        false,
        effective_choice.clone(),
        prep,
        allow_deep_locked_launch,
    );
    if started
        .first_mut()
        .is_some_and(|llama| wait_for_expected_llama(&expected, STRICT_LLAMA_READY_BUDGET, llama))
    {
        return (
            if choice != effective_choice {
                ModelSwitch::FallbackStarted
            } else {
                ModelSwitch::Switched
            },
            started,
            Some(effective_choice),
        );
    }
    terminate_servers(started);
    if !wait_for_nvidia_vram_baseline(baseline_vram, Duration::from_secs(10)) {
        log::warn!("local AI: VRAM did not return to baseline before fallback");
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    if (!effective_choice.is_custom() && effective_choice.model != ManagedModel::Primary26B)
        || !free_llama_port(root)
    {
        return (ModelSwitch::FailedToStart, Vec::new(), None);
    }
    std::thread::sleep(Duration::from_millis(800));
    let fallback_model = effective_verified_managed_model(root, ManagedModel::Fallback12B);
    let fallback_expected = active_local_model_name(root, fallback_model);
    let fallback_choice = ManagedLlamaChoice::for_model(fallback_model, choice.context);
    let mut fallback = ensure_servers_for_route(
        root,
        true,
        false,
        fallback_choice.clone(),
        prep,
        allow_deep_locked_launch,
    );
    if fallback.first_mut().is_some_and(|llama| {
        wait_for_expected_llama(&fallback_expected, STRICT_LLAMA_READY_BUDGET, llama)
    }) {
        (
            ModelSwitch::FallbackStarted,
            fallback,
            Some(fallback_choice),
        )
    } else {
        terminate_servers(fallback);
        (ModelSwitch::FailedToStart, Vec::new(), None)
    }
}

// ---- engine auto-update (keep llama.cpp fresh) -----------------------------

/// How long between unattended boot-time "is there a newer llama.cpp?" checks.
/// llama.cpp tags builds almost daily; a weekly cadence keeps the engine current
/// (so the 12B's gemma4uv vision + perf fixes land) without re-pulling ~160 MB
/// every launch. The manual Settings button bypasses this throttle.
const ENGINE_UPDATE_THROTTLE_SECS: u64 = 7 * 24 * 60 * 60;

/// Scratch port the verify-before-swap launch binds (never the live :8080).
const ENGINE_VERIFY_PORT: &str = "8077";

/// Outcome of an engine-update run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineUpdate {
    /// Already on the latest build (or newer) — nothing downloaded.
    UpToDate { build: u32 },
    /// Swapped the engine from `from` (None if the old build was unstamped) to
    /// the new `to` build. The caller should (re)start the server to pick it up.
    Updated { from: Option<u32>, to: u32 },
    /// A newer build exists but we did NOT swap (verify failed, download failed,
    /// or no engine installed). The live engine is UNCHANGED. `reason` is a short
    /// English log string — never surface it verbatim to the user.
    Skipped { reason: String },
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Whether boot should run an engine-update check now: only when an engine is
/// already installed AND the weekly throttle has elapsed (a missing stamp =
/// never checked = yes). Keeps boot from hitting GitHub on every launch.
#[must_use]
pub fn should_check_engine_update(root: &Path) -> bool {
    let llama_dir = root.join("llama.cpp");
    if find_exe(&llama_dir, "llama-server.exe").is_none() {
        return false; // first install is install()'s job, not the updater's.
    }
    match std::fs::read_to_string(llama_dir.join(".update-check"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        Some(last) => now_unix().saturating_sub(last) >= ENGINE_UPDATE_THROTTLE_SECS,
        None => true,
    }
}

/// Record that an engine-update check ran now (regardless of outcome), so the
/// throttle holds until the next interval. Best-effort.
pub fn mark_engine_update_checked(root: &Path) {
    let stamp = root.join("llama.cpp").join(".update-check");
    let _ = std::fs::write(stamp, now_unix().to_string());
}

/// Stat-only: the managed llama.cpp server binary is on disk.
#[must_use]
pub fn llama_engine_installed(root: &Path) -> bool {
    find_exe(&root.join("llama.cpp"), "llama-server.exe").is_some()
}

/// Installed llama.cpp build number, or None for an unstamped engine.
#[must_use]
pub fn installed_engine_build(root: &Path) -> Option<u32> {
    installed_llama_build(&root.join("llama.cpp"))
}

pub fn has_local_gpu() -> bool {
    detect_gpu() != GpuKind::None
}

/// Download estimate for the official engine build selected for this PC.
pub fn gguf_engine_download_bytes(root: &Path) -> Result<u64> {
    if llama_engine_installed(root) {
        return Ok(0);
    }
    let gpu = detect_gpu();
    let max_cuda = (gpu == GpuKind::Nvidia)
        .then(catalog::detect_nvidia_driver_cuda_max)
        .flatten();
    let release = github_llama_release_for_cuda(gpu, max_cuda)?;
    let pick = pick_llama_with_cuda(&release.assets, gpu, max_cuda)?;
    Ok(pick.build_size.saturating_add(pick.cudart_size))
}

/// Install the engine for a downloaded or user-supplied GGUF, independently of any bundled weights.
pub fn install_gguf_engine(root: &Path, cancel: &AtomicBool, on: &dyn Fn(Progress)) -> Result<()> {
    ensure_llama_engine(root, detect_gpu(), cancel, on).map(|_| ())
}

fn ensure_llama_engine(
    root: &Path,
    gpu: GpuKind,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<Option<String>> {
    bail_if_cancelled(cancel)?;
    let dir = root.join("llama.cpp");
    if find_exe(&dir, "llama-server.exe").is_some() {
        return Ok(None);
    }
    std::fs::create_dir_all(root)?;
    let max_cuda = (gpu == GpuKind::Nvidia)
        .then(catalog::detect_nvidia_driver_cuda_max)
        .flatten();
    let release = github_llama_release_for_cuda(gpu, max_cuda)?;
    let result = install_engine_build(root, &dir, gpu, max_cuda, &release, cancel, on);
    if result.is_err() && gpu != GpuKind::None && !cancel.load(Ordering::Acquire) {
        on(Progress::Step("Trying the CPU engine".into()));
        return install_engine_build(root, &dir, GpuKind::None, None, &release, cancel, on);
    }
    result
}

fn install_engine_build(
    root: &Path,
    dir: &Path,
    gpu: GpuKind,
    max_cuda: Option<(u16, u16)>,
    release: &GhRelease,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<Option<String>> {
    let pick = pick_llama_with_cuda(&release.assets, gpu, max_cuda)?;
    ensure_disk_space(
        root,
        (pick.build_size + pick.cudart_size).saturating_mul(3),
        on,
    )?;
    let staging = tempfile::Builder::new()
        .prefix(".llama-install-")
        .tempdir_in(root)?;
    let binaries = staging.path().join("binaries");
    std::fs::create_dir(&binaries)?;
    download_and_extract(
        &pick.build_url,
        pick.build_size,
        "llama.cpp",
        &binaries,
        cancel,
        on,
    )?;
    if let Some(runtime) = &pick.cudart_url {
        download_and_extract(
            runtime,
            pick.cudart_size,
            "CUDA runtime",
            &binaries,
            cancel,
            on,
        )?;
    }
    // Publish a complete image, including CUDA libraries, as a unit. Existing weights
    // and interrupted older layouts in the parent directory stay in place.
    let prepared = staging.path().join("ready");
    prepare_engine_candidate(&binaries, &prepared)?;
    let exe = find_exe(&prepared, "llama-server.exe").context("missing llama.cpp server")?;
    anyhow::ensure!(
        run_capture(&exe.to_string_lossy(), &["--version"])?
            .status
            .success(),
        "llama.cpp build could not start"
    );
    bail_if_cancelled(cancel)?;
    std::fs::create_dir_all(dir)?;
    std::fs::rename(prepared, dir.join(format!("engine-{}", release.tag_name)))?;
    write_build_stamp(dir, &release.tag_name);
    Ok(pick.version)
}

/// True when the existing llama.cpp install directory holds CUDA runtime
/// libraries (indicating a working CUDA installation that must not be blindly
/// overwritten when the NVIDIA driver's CUDA ceiling cannot be read).
fn has_installed_cuda_runtime(llama_dir: &Path) -> bool {
    let mut stack = vec![llama_dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                let lower = name.to_ascii_lowercase();
                if lower.contains("cudart") || lower.contains("ggml-cuda") {
                    return true;
                }
            }
        }
    }
    false
}

/// Pure guard: do not blindly replace or downgrade a working CUDA installation
/// when NVIDIA detection fails (`gpu != Nvidia`) or the driver's CUDA ceiling
/// is unknown (`max_cuda.is_none()`).
#[must_use]
fn should_skip_blind_cuda_update(
    gpu: GpuKind,
    has_cuda_runtime: bool,
    max_cuda: Option<(u16, u16)>,
) -> bool {
    has_cuda_runtime && (gpu != GpuKind::Nvidia || max_cuda.is_none())
}

/// True when `pick` is a real paired CUDA build (never CPU or Vulkan fallback).
#[must_use]
fn pick_is_compatible_cuda(pick: &LlamaPick) -> bool {
    pick.cudart_url.is_some()
        && pick
            .version
            .as_deref()
            .is_some_and(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

/// Backwards-compatible wrapper using the 12B fallback choice. Production
/// callers pass the user's actual [`ManagedLlamaChoice`] through
/// [`update_llama_engine_with_choice`].
pub fn update_llama_engine(
    root: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<EngineUpdate> {
    let choice = ManagedLlamaChoice::for_model(ManagedModel::Fallback12B, LocalContextPreset::Auto);
    let (outcome, _children) = update_llama_engine_with_choice(root, choice, cancel, on)?;
    Ok(outcome)
}

/// Update the installed llama.cpp engine to the latest compatible ggml-org
/// release **if newer**, verifying the candidate with the user's actual
/// [`ManagedLlamaChoice`] (same GGUF, alias, context, `--jinja`, and
/// candidate-build `--mmproj`) AFTER stopping the live server so VRAM never
/// double-allocates. On ANY failure or post-stop cancellation, the previous
/// engine binaries, `.llama-build` stamp, and live server are restored; any
/// rollback or live-restore failure is returned as `Err` with the backup kept.
///
/// Returns `(outcome, live_children)` so callers own any live/restored server
/// handles without a redundant restart.
pub fn update_llama_engine_with_choice(
    root: &Path,
    choice: ManagedLlamaChoice,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<(EngineUpdate, Vec<Child>)> {
    if crate::deep_lock::deep_lock_active() {
        bail!(crate::deep_lock::BLOCKED_ERROR);
    }
    let llama_dir = root.join("llama.cpp");
    if find_exe(&llama_dir, "llama-server.exe").is_none() {
        return Ok((
            EngineUpdate::Skipped {
                reason: "no engine installed".into(),
            },
            Vec::new(),
        ));
    }
    let installed = installed_llama_build(&llama_dir);
    let installed_stamp_raw = std::fs::read_to_string(llama_dir.join(".llama-build")).ok();
    let existing_cuda = has_installed_cuda_runtime(&llama_dir);

    on(Progress::Step("Checking for a newer llama.cpp".into()));
    let gpu = detect_gpu();
    let max_cuda = (gpu == GpuKind::Nvidia)
        .then(catalog::detect_nvidia_driver_cuda_max)
        .flatten();
    if should_skip_blind_cuda_update(gpu, existing_cuda, max_cuda) {
        return Ok((
            EngineUpdate::Skipped {
                reason: "NVIDIA GPU or driver CUDA version unknown — kept the current CUDA engine"
                    .into(),
            },
            Vec::new(),
        ));
    }
    let rel = github_llama_release_for_cuda(gpu, max_cuda)?;
    let latest =
        parse_build_tag(&rel.tag_name).context("latest llama.cpp release has no build tag")?;
    if let Some(build) = installed.filter(|cur| *cur >= latest) {
        return Ok((EngineUpdate::UpToDate { build }, Vec::new()));
    }
    bail_if_cancelled(cancel)?;

    // Download and unpack into a clean sibling staging dir BEFORE stopping the
    // running server so network/digest failures never interrupt the user.
    let pick = pick_llama_with_cuda(&rel.assets, gpu, max_cuda)?;
    if existing_cuda && !pick_is_compatible_cuda(&pick) {
        return Ok((
            EngineUpdate::Skipped {
                reason:
                    "no compatible CUDA build pair in latest release — kept the current CUDA engine"
                        .into(),
            },
            Vec::new(),
        ));
    }
    let staging = root.join(".llama-staging-update");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).context("create engine staging dir")?;
    let blabel = format!("llama.cpp {} (update)", rel.tag_name);
    download_and_extract(
        &pick.build_url,
        pick.build_size,
        &blabel,
        &staging,
        cancel,
        on,
    )?;
    if let Some(cu) = &pick.cudart_url {
        download_and_extract(cu, pick.cudart_size, "CUDA runtime", &staging, cancel, on)?;
    }
    bail_if_cancelled(cancel)?;

    // Normalize staged binaries into a clean candidate directory before
    // stopping the live server, rejecting missing server images or duplicates.
    let candidate_dir = staging.join(".candidate-ready");
    if let Err(err) = prepare_engine_candidate(&staging, &candidate_dir) {
        let _ = std::fs::remove_dir_all(&staging);
        return Ok((
            EngineUpdate::Skipped {
                reason: format!("staged build invalid ({err:#}) — kept the current engine"),
            },
            Vec::new(),
        ));
    }
    let staged_exe = match find_exe(&candidate_dir, "llama-server.exe") {
        Some(e) => e,
        None => {
            let _ = std::fs::remove_dir_all(&staging);
            return Ok((
                EngineUpdate::Skipped {
                    reason: "staged build missing llama-server.exe".into(),
                },
                Vec::new(),
            ));
        }
    };

    // Remember the exact active choice and live binary dir BEFORE stopping.
    // Deliberately keep the caller's exact `choice` (do NOT pre-downgrade via
    // `effective_llama_choice`), so `restart_llama_server` still reports
    // `ModelSwitch::FallbackStarted` instead of `ModelSwitch::Switched` if a
    // fallback model starts during live confirmation or rollback restore.
    let live_bin_dir = find_exe(&llama_dir, "llama-server.exe")
        .and_then(|path| path.parent().map(Path::to_owned))
        .unwrap_or_else(|| llama_dir.clone());
    let had_live_llama = llama_reachable();
    let used_vram = had_live_llama
        .then(|| llama_vram_before_stop(root))
        .flatten();
    if !free_llama_port(root) {
        let _ = std::fs::remove_dir_all(&staging);
        return Ok((
            EngineUpdate::Skipped {
                reason: "port 8080 is owned by another process — kept the current engine".into(),
            },
            Vec::new(),
        ));
    }

    let restore_previous_live =
        |root: &Path, had_live: bool, prev_choice: &ManagedLlamaChoice| -> Result<Vec<Child>> {
            if !had_live {
                return Ok(Vec::new());
            }
            let (outcome, children) = restart_llama_server(root, prev_choice.clone());
            if restore_outcome_is_exact(outcome) {
                Ok(children)
            } else {
                terminate_servers(children);
                let _ = free_llama_port(root);
                bail!("previous local AI model failed to restore ({outcome:?})");
            }
        };

    // If VRAM did not release after stopping :8080, do NOT launch a candidate
    // into crowded VRAM — restore the previous server cleanly instead.
    if had_live_llama && !wait_for_nvidia_vram_release(used_vram, Duration::from_secs(10)) {
        let _ = std::fs::remove_dir_all(&staging);
        let restored = restore_previous_live(root, had_live_llama, &choice)?;
        return Ok((
            EngineUpdate::Skipped {
                reason: "VRAM did not release in time — kept the current engine".into(),
            },
            restored,
        ));
    }

    let backup_slot: std::cell::RefCell<Option<EngineBackupSnapshot>> =
        std::cell::RefCell::new(None);

    let (tx_outcome, live_children) = execute_post_stop_engine_update(
        cancel,
        had_live_llama,
        || {
            on(Progress::Step("Verifying the new engine".into()));
            verify_engine_runs_for_choice(
                &staged_exe,
                &llama_dir,
                &choice,
                latest,
                gpu != GpuKind::None,
                cancel,
            )
        },
        || {
            on(Progress::Step("Installing the new engine".into()));
            // Create ONE complete unique snapshot BEFORE the first write so
            // retries never clobber the original files with newly written ones.
            let snapshot = create_unique_engine_backup(root, &live_bin_dir, installed)?;
            *backup_slot.borrow_mut() = Some(snapshot);

            let mut swap_res = copy_engine_files_only(&candidate_dir, &live_bin_dir);
            for attempt in 1..=7u32 {
                if swap_res.is_ok() {
                    break;
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(anyhow!("{CANCEL_SENTINEL}"));
                }
                on(Progress::Step(format!(
                    "Waiting for the old engine to close… ({attempt}/7)"
                )));
                std::thread::sleep(Duration::from_millis(750));
                swap_res = copy_engine_files_only(&candidate_dir, &live_bin_dir);
            }
            swap_res?;
            if find_exe(&llama_dir, "llama-server.exe").is_none() {
                bail!("engine install produced no llama-server.exe");
            }
            write_build_stamp_checked(&llama_dir, &rel.tag_name)?;
            Ok(())
        },
        || {
            on(Progress::Step(
                "Confirming updated engine on live port".into(),
            ));
            let (outcome, started) = restart_llama_server(root, choice.clone());
            if outcome == ModelSwitch::Switched {
                Some(started)
            } else {
                terminate_servers(started);
                let _ = free_llama_port(root);
                None
            }
        },
        |confirmed_children| {
            terminate_servers(confirmed_children);
            let _ = free_llama_port(root);
        },
        || {
            let guard = backup_slot.borrow();
            let Some(snapshot) = guard.as_ref() else {
                return Ok(());
            };
            restore_engine_backup(
                snapshot,
                &live_bin_dir,
                &llama_dir,
                installed_stamp_raw.as_deref(),
            )
        },
        || restore_previous_live(root, had_live_llama, &choice),
    )?;

    let _ = std::fs::remove_dir_all(&staging);
    match tx_outcome {
        PostStopUpdateResult::Updated => {
            let _ = prune_engine_backups(root, 1);
            Ok((
                EngineUpdate::Updated {
                    from: installed,
                    to: latest,
                },
                live_children,
            ))
        }
        PostStopUpdateResult::Skipped(reason) => {
            Ok((EngineUpdate::Skipped { reason }, live_children))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PostStopUpdateResult {
    Updated,
    Skipped(String),
}

/// Transactional state machine executed after stopping the live server for an
/// engine update. Guarantees:
/// - post-stop cancel at ANY stage (before/after verify, after swap, or during
///   live confirmation) rolls back binaries if touched and restores the previous server
/// - failed verification never touches live binaries and restores the previous server
/// - failed swap or failed live confirmation (`!= ModelSwitch::Switched`) rolls
///   back binaries/stamp AND restores the previous server
/// - any rollback or live-restore error is propagated as `Err` (never masked as success)
#[allow(clippy::too_many_arguments)]
fn execute_post_stop_engine_update<T>(
    cancel: &AtomicBool,
    had_live: bool,
    verify: impl FnOnce() -> bool,
    swap_and_stamp: impl FnOnce() -> Result<()>,
    confirm_live: impl FnOnce() -> Option<Vec<T>>,
    stop_confirmed: impl FnOnce(Vec<T>),
    rollback_binaries: impl FnOnce() -> Result<()>,
    restore_live: impl FnOnce() -> Result<Vec<T>>,
) -> Result<(PostStopUpdateResult, Vec<T>)> {
    if cancel.load(Ordering::Relaxed) {
        let restored = if had_live {
            restore_live().context("restore previous server after cancellation")?
        } else {
            Vec::new()
        };
        return Ok((
            PostStopUpdateResult::Skipped("update cancelled — restored previous engine".into()),
            restored,
        ));
    }
    let verified = verify();
    if cancel.load(Ordering::Relaxed) {
        let restored = if had_live {
            restore_live().context("restore previous server after verify cancellation")?
        } else {
            Vec::new()
        };
        return Ok((
            PostStopUpdateResult::Skipped(
                "update cancelled during verify — restored previous engine".into(),
            ),
            restored,
        ));
    }
    if !verified {
        let restored = if had_live {
            restore_live().context("restore previous server after failed verification")?
        } else {
            Vec::new()
        };
        return Ok((
            PostStopUpdateResult::Skipped(
                "new build failed verification — kept the current engine".into(),
            ),
            restored,
        ));
    }
    if let Err(err) = swap_and_stamp() {
        rollback_binaries().context("rollback engine binaries after swap failure")?;
        let restored = if had_live {
            restore_live().context("restore previous server after swap rollback")?
        } else {
            Vec::new()
        };
        return Ok((
            PostStopUpdateResult::Skipped(format!(
                "swap failed ({err:#}) — restored previous engine"
            )),
            restored,
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        rollback_binaries().context("rollback engine binaries after post-swap cancellation")?;
        let restored = if had_live {
            restore_live().context("restore previous server after post-swap cancellation")?
        } else {
            Vec::new()
        };
        return Ok((
            PostStopUpdateResult::Skipped(
                "update cancelled after install — rolled back to previous engine".into(),
            ),
            restored,
        ));
    }
    if had_live {
        if let Some(children) = confirm_live() {
            if cancel.load(Ordering::Relaxed) {
                stop_confirmed(children);
                rollback_binaries()
                    .context("rollback engine binaries after confirmation cancellation")?;
                let restored = restore_live()
                    .context("restore previous server after confirmation cancellation")?;
                return Ok((
                    PostStopUpdateResult::Skipped(
                        "update cancelled during confirmation — rolled back to previous engine"
                            .into(),
                    ),
                    restored,
                ));
            }
            return Ok((PostStopUpdateResult::Updated, children));
        }
        rollback_binaries().context("rollback engine binaries after failed live confirmation")?;
        let restored =
            restore_live().context("restore previous server after live confirmation rollback")?;
        return Ok((
            PostStopUpdateResult::Skipped(
                "updated engine failed live confirmation — rolled back to previous engine".into(),
            ),
            restored,
        ));
    }
    Ok((PostStopUpdateResult::Updated, Vec::new()))
}

#[derive(Debug, Clone)]
struct EngineBackupSnapshot {
    backup_dir: PathBuf,
    original_files: std::collections::BTreeSet<std::ffi::OsString>,
}

/// Only an exact `ModelSwitch::Switched` confirms the user's previous model is
/// running again; `FallbackStarted` means a different fallback model started
/// and must never be reported as restoring the previous model.
fn restore_outcome_is_exact(outcome: ModelSwitch) -> bool {
    outcome == ModelSwitch::Switched
}

fn is_engine_binary_file(p: &Path) -> bool {
    #[cfg(windows)]
    {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("dll"))
    }
    #[cfg(target_os = "linux")]
    {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| is_known_executable_basename(name) || is_so_library(name))
    }
    #[cfg(target_os = "macos")]
    {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| is_known_executable_basename(name) || name.ends_with(".dylib"))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("dll"))
    }
}

/// Snapshot ALL existing engine files in `live_bin_dir` into a brand-new unique
/// backup directory BEFORE any replacement write occurs.
fn create_unique_engine_backup(
    root: &Path,
    live_bin_dir: &Path,
    installed: Option<u32>,
) -> Result<EngineBackupSnapshot> {
    let base = installed
        .map(|b| format!("llama.cpp.backup-b{b}"))
        .unwrap_or_else(|| "llama.cpp.backup-prev".into());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut backup_dir = root.join(format!("{base}-{stamp}"));
    let mut seq = 0u32;
    while backup_dir.exists() {
        seq = seq.saturating_add(1);
        backup_dir = root.join(format!("{base}-{stamp}-{seq}"));
    }
    std::fs::create_dir_all(&backup_dir).context("create unique engine backup dir")?;

    let mut original_files = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    let entries = std::fs::read_dir(live_bin_dir).with_context(|| {
        format!(
            "read live engine dir {} before backup",
            live_bin_dir.display()
        )
    })?;
    for entry in entries {
        let entry = entry.with_context(|| {
            format!(
                "read entry in live engine dir {} before backup",
                live_bin_dir.display()
            )
        })?;
        let p = entry.path();
        if p.is_file() && is_engine_binary_file(&p) {
            if let Some(name) = p.file_name().map(|n| n.to_os_string()) {
                files.push(p);
                original_files.insert(name);
            }
        }
    }
    let has_server = original_files.iter().any(|n| {
        n.to_str().is_some_and(|s| {
            let lower = s.to_ascii_lowercase();
            lower == "llama-server.exe" || lower == "llama-server"
        })
    });
    if !has_server {
        let _ = std::fs::remove_dir_all(&backup_dir);
        bail!(
            "live engine dir {} has no llama-server binary to back up",
            live_bin_dir.display()
        );
    }
    copy_engine_image(&files, &backup_dir).context("snapshot existing engine files")?;
    Ok(EngineBackupSnapshot {
        backup_dir,
        original_files,
    })
}

/// Restore backed-up engine binaries, delete any newly introduced engine files
/// not present in the original snapshot, and restore `.llama-build`.
fn restore_engine_backup(
    snapshot: &EngineBackupSnapshot,
    live: &Path,
    llama_dir: &Path,
    previous_stamp: Option<&str>,
) -> Result<()> {
    if !snapshot.backup_dir.is_dir() || snapshot.original_files.is_empty() {
        bail!(
            "refusing rollback from incomplete engine backup {}",
            snapshot.backup_dir.display()
        );
    }
    let has_server = snapshot.original_files.iter().any(|n| {
        n.to_str().is_some_and(|s| {
            let lower = s.to_ascii_lowercase();
            lower == "llama-server.exe" || lower == "llama-server"
        })
    });
    if !has_server {
        bail!(
            "refusing rollback: backup {} snapshot has no llama-server entry",
            snapshot.backup_dir.display()
        );
    }
    for name in &snapshot.original_files {
        let backed_up = snapshot.backup_dir.join(name);
        if !backed_up.is_file() {
            bail!(
                "refusing rollback: backup {} is missing original engine file {}",
                snapshot.backup_dir.display(),
                name.to_string_lossy()
            );
        }
    }
    copy_engine_files_only(&snapshot.backup_dir, live)?;
    // Remove newly added engine files that were NOT part of the original install.
    let entries = std::fs::read_dir(live)
        .with_context(|| format!("read live engine dir {} during rollback", live.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| {
            format!(
                "read entry in live engine dir {} during rollback",
                live.display()
            )
        })?;
        let p = entry.path();
        if p.is_file() && is_engine_binary_file(&p) {
            if let Some(name) = p.file_name() {
                if !snapshot.original_files.contains(name) {
                    std::fs::remove_file(&p).with_context(|| {
                        format!(
                            "remove newly added engine file {} during rollback",
                            name.to_string_lossy()
                        )
                    })?;
                }
            }
        }
    }
    let stamp_path = llama_dir.join(".llama-build");
    match previous_stamp {
        Some(tag) if !tag.trim().is_empty() => write_build_stamp_checked(llama_dir, tag)?,
        _ if stamp_path.exists() => {
            std::fs::remove_file(&stamp_path)
                .context("remove .llama-build stamp during rollback")?;
        }
        _ => {}
    }
    Ok(())
}

/// Build the exact launch arguments for verifying a staged candidate engine on
/// `ENGINE_VERIFY_PORT`, using the candidate build number to decide `--mmproj`.
#[allow(clippy::too_many_arguments)]
fn candidate_verify_launch_args(
    llama_dir: &Path,
    choice: &ManagedLlamaChoice,
    candidate_build: u32,
    use_gpu: bool,
    detected_profile: HardwareModelProfile,
) -> Option<(String, Vec<String>)> {
    let custom_gguf = valid_custom_choice_path(choice);
    let gguf = match custom_gguf.clone() {
        Some(path) => path,
        None => {
            let selected = selected_llama_gguf(llama_dir, choice.model);
            if selected.is_file() {
                selected
            } else {
                complete_fallback_llama_gguf(llama_dir)?
            }
        }
    };
    if !gguf.is_file() {
        return None;
    }
    let mmproj_s = if custom_gguf.is_some() {
        None
    } else {
        mmproj_for_model_with_build(llama_dir, &gguf, Some(candidate_build))
            .map(|p| p.to_string_lossy().into_owned())
    };
    let gguf_s = gguf.to_string_lossy().into_owned();
    let alias = gguf
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let profile = if custom_gguf.is_some() {
        HardwareModelProfile::Unknown
    } else {
        profile_for_model(detected_profile, choice.model.is_quality())
    };
    let args = llama_server_args_for_port(
        &gguf_s,
        &alias,
        mmproj_s.as_deref(),
        !use_gpu,
        profile,
        choice.context,
        false,
        ENGINE_VERIFY_PORT,
    );
    Some((alias, args))
}

/// Launch a staged candidate engine on `ENGINE_VERIFY_PORT` using the exact
/// live launch arguments (chosen GGUF, alias, context, `--jinja`, and
/// candidate-build `--mmproj`) and require a real completion readiness answer.
/// Falls back to `--version` only when no model weights exist on disk yet.
fn verify_engine_runs_for_choice(
    staged_exe: &Path,
    llama_dir: &Path,
    choice: &ManagedLlamaChoice,
    candidate_build: u32,
    use_gpu: bool,
    cancel: &AtomicBool,
) -> bool {
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let root = llama_dir.parent().unwrap_or(llama_dir);
    let detected = detected_hardware_model_profile(!use_gpu);
    let Some((expected_alias, args)) =
        candidate_verify_launch_args(llama_dir, choice, candidate_build, use_gpu, detected)
    else {
        return run_capture(&staged_exe.to_string_lossy(), &["--version"])
            .map(|o| o.status.success())
            .unwrap_or(false);
    };
    if !stop_listener_on_port(ENGINE_VERIFY_PORT, root) {
        log::warn!(
            "local AI: verification port {ENGINE_VERIFY_PORT} could not be freed — aborting candidate verification"
        );
        return false;
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut child = match launch_hidden(staged_exe, &arg_refs) {
        Ok(c) => {
            record_owned_process(root, ENGINE_VERIFY_PORT, c.id());
            c
        }
        Err(_) => return false,
    };
    let verify_base = format!("http://127.0.0.1:{ENGINE_VERIFY_PORT}/v1");
    let ok = !cancel.load(Ordering::Relaxed)
        && wait_for_expected_model_at(
            &verify_base,
            &expected_alias,
            STRICT_LLAMA_READY_BUDGET,
            &mut child,
        );
    terminate_child_tree(child);
    let freed = stop_listener_on_port(ENGINE_VERIFY_PORT, root);
    clear_owned_process(root, ENGINE_VERIFY_PORT);
    if !freed {
        log::warn!(
            "local AI: verification port {ENGINE_VERIFY_PORT} remained occupied after candidate shutdown — rejecting verification"
        );
        return false;
    }
    ok
}

/// Validate the entire extracted tree before creating a candidate or replacing
/// any files. Library aliases may point at files, never traverse linked dirs.
fn staged_engine_files(staging: &Path) -> Result<Vec<PathBuf>> {
    let mut by_name: std::collections::BTreeMap<std::ffi::OsString, PathBuf> = Default::default();
    let mut stack = vec![staging.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = std::fs::read_dir(&d)
            .with_context(|| format!("read staged engine dir {}", d.display()))?;
        for e in rd {
            let e =
                e.with_context(|| format!("read entry in staged engine dir {}", d.display()))?;
            let p = e.path();
            if e.file_type()?.is_dir() {
                stack.push(p);
            } else if is_engine_binary_file(&p) {
                if let Some(name) = p.file_name().map(|n| n.to_os_string()) {
                    if by_name.insert(name.clone(), p).is_some() {
                        bail!(
                            "ambiguous staged engine: duplicate {} in the downloaded archive",
                            name.to_string_lossy()
                        );
                    }
                }
            }
        }
    }
    let has_server = by_name.keys().any(|n| {
        n.to_str().is_some_and(|s| {
            let lower = s.to_ascii_lowercase();
            lower == "llama-server.exe" || lower == "llama-server"
        })
    });
    if !has_server {
        bail!("staged build has no llama-server to install");
    }
    let mut files: Vec<PathBuf> = by_name.into_values().collect();
    files.sort_by_key(|p| {
        // Executables sort first so a locked live exe on Windows bails early.
        let is_exec = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.ends_with(".exe") || is_known_executable_basename(name));
        !is_exec
    });
    Ok(files)
}

/// Both paths are private to the current download. Share the already extracted
/// bytes until publication or cleanup. Never link a live file to a backup.
fn prepare_engine_candidate(staging: &Path, candidate: &Path) -> Result<()> {
    let files = staged_engine_files(staging)?;
    let root = staging.canonicalize()?;
    std::fs::create_dir(candidate).context("create candidate engine dir")?;
    for src in files {
        let name = src.file_name().context("missing staged engine filename")?;
        let dst = candidate.join(name);
        let file = src.canonicalize()?;
        anyhow::ensure!(
            file.starts_with(&root) && file.is_file(),
            "invalid staged engine file"
        );
        anyhow::ensure!(!dst.try_exists()?, "duplicate candidate filename");
        // Linux replaces individual paths by rename. On systems that update in
        // place, a library alias needs independent storage for future updates.
        if (!cfg!(target_os = "linux") && src.is_symlink())
            || std::fs::hard_link(&file, &dst).is_err()
        {
            std::fs::copy(&file, &dst)
                .with_context(|| format!("stage engine file {}", name.to_string_lossy()))?;
        }
        #[cfg(unix)]
        ensure_engine_permissions(&dst, name);
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_engine_permissions(path: &Path, name: &std::ffi::OsStr) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        let mode = perms.mode();
        if (is_known_executable_basename(&name.to_string_lossy()) || mode & 0o111 != 0)
            && mode & 0o755 != 0o755
        {
            perms.set_mode(mode | 0o755);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

/// Preserve aliases within the new image only. Snapshot, live engine and
/// candidate stay independent even if a launch or a subsequent retry fails.
fn copy_engine_image(files: &[PathBuf], target: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    let mut copies = HashMap::<(u64, u64), PathBuf>::new();
    #[cfg(target_os = "linux")]
    let pending = tempfile::tempdir_in(target)?;
    for src in files {
        let name = src.file_name().context("missing engine filename")?;
        let dst = target.join(name);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(src)?;
            let id = (meta.dev(), meta.ino());
            let next = pending.path().join("next");
            if !copies
                .get(&id)
                .is_some_and(|first| std::fs::hard_link(first, &next).is_ok())
            {
                std::fs::copy(src, &next).context("stage native engine replacement")?;
            }
            std::fs::rename(&next, &dst).context("replace native engine image")?;
            copies.insert(id, dst);
        }
        #[cfg(not(target_os = "linux"))]
        std::fs::copy(src, &dst)
            .with_context(|| format!("install engine file {}", name.to_string_lossy()))?;
    }
    Ok(())
}

fn copy_engine_files_only(staging: &Path, live: &Path) -> Result<()> {
    let files = staged_engine_files(staging)?;
    copy_engine_image(&files, live)?;
    #[cfg(unix)]
    for src in files {
        if let Some(name) = src.file_name() {
            ensure_engine_permissions(&live.join(name), name);
        }
    }
    Ok(())
}

fn is_known_executable_basename(name: &str) -> bool {
    const KNOWN: &[&str] = &[
        "llama-server",
        "llama-cli",
        "llama-bench",
        "llama-quantize",
        "llama-perplexity",
        "llama-embedding",
        "llama-tokenize",
        "llama-imatrix",
        "llama-speculative",
        "llama-lookup",
        "llama-parallel",
        "llama-passkey",
        "llama-cvector-generator",
        "llama-export-lora",
        "llama-gguf-split",
        "llama-infill",
        "llama-run",
        "llama-simple",
        "llama-simple-chat",
        "llama-vsession",
        "llama-batched",
        "llama-batched-bench",
        "llama-baby-llama",
        "llama-convert-llama2c-to-ggml",
        "llama-finetune",
        "llama-gguf-hash",
    ];
    let bare = name.strip_suffix(".exe").unwrap_or(name);
    KNOWN.contains(&bare)
}

#[cfg(target_os = "linux")]
fn is_so_library(name: &str) -> bool {
    if !name.starts_with("lib") {
        return false;
    }
    if name.ends_with(".so") {
        return true;
    }
    if let Some(pos) = name.find(".so.") {
        let suffix = &name[pos + 4..];
        !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit() || c == '.')
    } else {
        false
    }
}

/// Keep the newest `keep` engine rollback backups, removing older ones. The
/// updater names each backup after the PREVIOUS build (`llama.cpp.backup-b<N>`,
/// or `llama.cpp.backup-prev` when the old build had no stamp), so they are
/// uniquely named and accumulated forever before this. Only the updater's OWN
/// naming is pruned — a hand-made `llama.cpp.backup-*` that doesn't match
/// `-b<N>` / `-prev` (e.g. a manual `-may` snapshot) is deliberately left alone.
/// Best-effort; returns the number of backup dirs removed.
fn prune_engine_backups(root: &Path, keep: usize) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut backups: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let name = p.file_name()?.to_str()?;
            // Match ONLY the updater's own scheme: `llama.cpp.backup-b<digits>(-<digits>)*`
            // or `llama.cpp.backup-prev(-<digits>)*`. Hand-made snapshots (e.g.
            // `llama.cpp.backup-baseline` / `-may`) are deliberately left alone.
            let is_numeric_segments = |s: &str| {
                !s.is_empty()
                    && s.split('-')
                        .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
            };
            let ours = name == "llama.cpp.backup-prev"
                || name
                    .strip_prefix("llama.cpp.backup-prev-")
                    .is_some_and(is_numeric_segments)
                || name
                    .strip_prefix("llama.cpp.backup-b")
                    .is_some_and(is_numeric_segments);
            if !ours {
                return None;
            }
            let mtime = e.metadata().ok()?.modified().ok()?;
            Some((mtime, p))
        })
        .collect();
    if backups.len() <= keep {
        return 0;
    }
    backups.sort_by_key(|b| std::cmp::Reverse(b.0)); // newest first
    let mut removed = 0usize;
    for (_, p) in backups.into_iter().skip(keep) {
        match std::fs::remove_dir_all(&p) {
            Ok(()) => {
                removed += 1;
                log::info!("local AI: pruned old engine backup {}", p.display());
            }
            Err(e) => log::warn!("local AI: cannot prune engine backup {}: {e}", p.display()),
        }
    }
    removed
}

/// Idempotent boot-time GC of orphaned engine-update artifacts: a
/// `.llama-staging-update` dir left by a crashed/killed mid-update (the updater
/// otherwise only reclaims it on the NEXT attempt — which may never come if the
/// user stops updating or switches to cloud AI), plus stale rollback backups
/// beyond the newest one. Safe to call unconditionally at boot: a live update
/// holds `local_ai_lock`, so any staging dir present here is by definition
/// orphaned. Best-effort. (fs-audit #1.)
pub fn sweep_orphaned_engine_artifacts(root: &Path) {
    let staging = root.join(".llama-staging-update");
    if staging.exists() {
        match std::fs::remove_dir_all(&staging) {
            Ok(()) => log::info!("local AI: swept orphaned engine staging dir"),
            Err(e) => log::warn!("local AI: cannot sweep engine staging dir: {e}"),
        }
    }
    let pruned = prune_engine_backups(root, 1);
    if pruned > 0 {
        log::info!("local AI: swept {pruned} stale engine backup(s) at boot");
    }
}

/// On launch, start the local servers the config points at but that aren't
/// already running (the app kills its servers on quit, so after a restart
/// following an in-app install they'd be down). Uses the binaries + models
/// under `root` (the installer/script layout); skips a server whose port
/// already answers. Best-effort — a missing binary just means that
/// server is not started. Returns the launched child handles for kill-on-quit.
#[must_use]
pub fn ensure_servers(
    root: &Path,
    want_llama: bool,
    want_whisper: bool,
    choice: ManagedLlamaChoice,
) -> Vec<Child> {
    ensure_servers_for_route(root, want_llama, want_whisper, choice, false, false)
}

fn ensure_servers_for_route(
    root: &Path,
    want_llama: bool,
    want_whisper: bool,
    choice: ManagedLlamaChoice,
    prep: bool,
    allow_deep_locked_launch: bool,
) -> Vec<Child> {
    let mut started = Vec::new();
    let want_llama = want_llama
        && crate::deep_lock::lifecycle_launch_allowed(
            crate::deep_lock::deep_lock_active(),
            allow_deep_locked_launch,
        );
    // NOTE: deliberately launch-only — do NOT kill+relaunch a server that is
    // already answering. Live smoke showed that relaunching the (warm) server on
    // startup defeats the model warm-up (the warm-up then hits a cold-loading
    // server → HTTP 503) — and an orphan launched WITH --mmproj already has the
    // projector, so the relaunch is usually needless. The rare projector-less
    // orphan (old install force-killed) is accepted; install()'s owner-aware
    // stop_listener_on_port still frees :8080 for a fresh install.
    if want_llama && !llama_reachable() {
        let llama_dir = root.join("llama.cpp");
        let custom_gguf = valid_custom_choice_path(&choice);
        let gguf = custom_gguf
            .clone()
            .unwrap_or_else(|| selected_llama_gguf(&llama_dir, choice.model));
        // The MATCHING vision projector for the selected model, if downloaded
        // (12B QAT ↔ mmproj-12b-F16). A mismatched projector
        // crashes llama-server on model load; a missing one → the model runs
        // text-only (F8 vision then prompts to download the right projector).
        let mmproj_s = if custom_gguf.is_some() {
            None
        } else {
            mmproj_for_model(&llama_dir, &gguf).map(|p| p.to_string_lossy().into_owned())
        };
        if let Some(exe) = find_exe(&llama_dir, "llama-server.exe") {
            // Leave the previous engine alone when the installation is incomplete.
            // A busy engine must not block an independent Whisper launch below.
            if gguf.is_file() && catalog::desktop::stop_before_launch_locked().is_ok() {
                warn_if_nvidia_vram_busy(None);
                let use_gpu = detect_gpu() != GpuKind::None;
                let gguf_s = gguf.to_string_lossy().into_owned();
                let alias = gguf
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let profile = if custom_gguf.is_some() {
                    HardwareModelProfile::Unknown
                } else {
                    let detected = detected_hardware_model_profile(!use_gpu);
                    profile_for_model(detected, choice.model.is_quality())
                };
                let args = llama_server_args(
                    &gguf_s,
                    &alias,
                    mmproj_s.as_deref(),
                    !use_gpu,
                    profile,
                    choice.context,
                    prep,
                );
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                if let Ok(child) = launch_hidden(&exe, &arg_refs) {
                    record_owned_process(root, LLAMA_PORT, child.id());
                    started.push(child);
                }
            }
        }
    }
    if want_whisper && !is_reachable(&format!("{WHISPER_BASE_URL}/models")) {
        let whisper_dir = root.join("whisper.cpp");
        let bin = whisper_dir.join(WHISPER_FILE);
        let exe = find_exe(&whisper_dir, "whisper-server.exe")
            .or_else(|| find_exe(&whisper_dir, "server.exe"));
        if let Some(exe) = exe {
            if bin.exists() {
                if let Ok(child) = launch_whisper(&exe, &bin) {
                    record_owned_process(root, WHISPER_PORT, child.id());
                    started.push(child);
                }
            }
        }
    }
    started
}

fn launch_whisper(exe: &Path, model: &Path) -> Result<Child> {
    launch_hidden(
        exe,
        &[
            "-m",
            &model.to_string_lossy(),
            "--host",
            "127.0.0.1",
            "--port",
            WHISPER_PORT,
            "--inference-path",
            "/v1/audio/transcriptions",
        ],
    )
}

/// Native launcher arguments shared by install, boot, watchdog, switching, and
/// staged candidate verification.
fn llama_server_args(
    model: &str,
    alias: &str,
    mmproj: Option<&str>,
    force_cpu: bool,
    profile: HardwareModelProfile,
    context: LocalContextPreset,
    prep: bool,
) -> Vec<String> {
    llama_server_args_for_port(
        model, alias, mmproj, force_cpu, profile, context, prep, LLAMA_PORT,
    )
}

#[allow(clippy::too_many_arguments)]
fn llama_server_args_for_port(
    model: &str,
    alias: &str,
    mmproj: Option<&str>,
    force_cpu: bool,
    profile: HardwareModelProfile,
    context: LocalContextPreset,
    prep: bool,
    port: &str,
) -> Vec<String> {
    let mut args = vec![
        "-m".to_string(),
        model.to_string(),
        "--alias".to_string(),
        alias.to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "-c".to_string(),
        context.context_tokens(profile, prep).to_string(),
        "--jinja".to_string(),
    ];
    if force_cpu {
        args.push("-ngl".to_string());
        args.push("0".to_string());
    } else if profile != HardwareModelProfile::Unknown || cfg!(target_os = "macos") {
        let ngl_val = match profile {
            HardwareModelProfile::Fallback12B => "34",
            HardwareModelProfile::Primary26Vram8
            | HardwareModelProfile::Primary26Vram12
            | HardwareModelProfile::Primary26Vram16
            | HardwareModelProfile::Unknown => "99",
        };
        args.extend([
            "-ngl".to_string(),
            ngl_val.to_string(),
            "--no-mmap".to_string(),
            "-np".to_string(),
            "1".to_string(),
        ]);
    }
    match profile {
        HardwareModelProfile::Primary26Vram8 => {
            args.extend(["-ncmoe".to_string(), "20".to_string()]);
        }
        HardwareModelProfile::Primary26Vram12 => {
            args.extend(["-ncmoe".to_string(), "8".to_string()]);
        }
        HardwareModelProfile::Unknown
        | HardwareModelProfile::Fallback12B
        | HardwareModelProfile::Primary26Vram16 => {}
    }
    if prep
        && matches!(
            profile,
            HardwareModelProfile::Primary26Vram8 | HardwareModelProfile::Primary26Vram12
        )
    {
        args.extend([
            "-ctk".to_string(),
            "q8_0".to_string(),
            "-ctv".to_string(),
            "q8_0".to_string(),
        ]);
    }
    if let Some(projector) = mmproj {
        args.push("--mmproj".to_string());
        args.push(projector.to_string());
    }
    log::info!(
        "local-ai launch: profile={profile:?}, route={}, context_tokens={}, model={alias}",
        if prep { "prep" } else { "live" },
        context.context_tokens(profile, prep)
    );
    args
}

// ---- GitHub release asset selection ---------------------------------------

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    /// The release tag, e.g. `b9626` for a llama.cpp build. Used as the
    /// `.llama-build` stamp so we can later compare installed vs latest and
    /// gate gemma4uv (12B vision) on a new-enough engine.
    #[serde(default)]
    tag_name: String,
    assets: Vec<GhAsset>,
}

#[derive(Debug, Clone)]
struct LlamaPick {
    build_url: String,
    build_size: u64,
    cudart_url: Option<String>,
    cudart_size: u64,
    version: Option<String>,
}

/// Newest release of `repo` whose assets hold a build this PC can use.
/// Since October 2026 llama.cpp and whisper.cpp publish their binary builds
/// (`bNNNN`) as prereleases, and their "latest" release is a version tag
/// with no binaries, so `releases/latest` alone finds nothing to install.
/// A build is uploaded platform by platform over several minutes, so the
/// check is for the asset the picker needs, not for any binary.
fn github_build_release(repo: &str, usable: impl Fn(&[GhAsset]) -> bool) -> Result<GhRelease> {
    newest_with_assets(github_releases(repo)?, usable)
        .ok_or_else(|| anyhow!("no {repo} release with a build for this PC"))
}

fn github_llama_release_for_cuda(gpu: GpuKind, max_cuda: Option<(u16, u16)>) -> Result<GhRelease> {
    newest_llama_release_for_cuda(github_releases(LLAMA_REPO)?, gpu, max_cuda)
        .ok_or_else(|| anyhow!("no llama.cpp release with a build for this PC"))
}

/// Prefer a complete GPU release over a newer CPU-first partial upload. Keep
/// CPU fallback only when none of the recent releases has a matching GPU build.
#[allow(dead_code)]
fn newest_llama_release(releases: Vec<GhRelease>, gpu: GpuKind) -> Option<GhRelease> {
    newest_llama_release_for_cuda(releases, gpu, None)
}

fn newest_llama_release_for_cuda(
    mut releases: Vec<GhRelease>,
    gpu: GpuKind,
    max_cuda: Option<(u16, u16)>,
) -> Option<GhRelease> {
    let index = releases
        .iter()
        .position(|r| {
            pick_llama_with_cuda(&r.assets, gpu, max_cuda)
                .is_ok_and(|pick| gpu == GpuKind::None || pick.version.is_some())
        })
        .or_else(|| {
            releases
                .iter()
                .position(|r| pick_llama_with_cuda(&r.assets, gpu, max_cuda).is_ok())
        })?;
    Some(releases.swap_remove(index))
}

fn github_releases(repo: &str) -> Result<Vec<GhRelease>> {
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
    let out = run_capture(
        curl_exe(),
        &[
            "-sL",
            "--retry",
            "6",
            "--retry-all-errors",
            "--max-time",
            "40",
            &url,
        ],
    )
    .with_context(|| format!("fetch releases for {repo}"))?;
    if !out.status.success() {
        bail!("GitHub API request for {repo} failed");
    }
    serde_json::from_slice(&out.stdout).with_context(|| format!("parse releases JSON for {repo}"))
}

/// Pure: the first (newest) release whose assets pass `usable`.
fn newest_with_assets(
    releases: Vec<GhRelease>,
    usable: impl Fn(&[GhAsset]) -> bool,
) -> Option<GhRelease> {
    releases.into_iter().find(|r| usable(&r.assets))
}

/// Parse the CUDA version out of a llama.cpp build asset name, e.g.
/// `llama-b9410-bin-win-cuda-13.3-x64.zip` -> (13, 3).
#[allow(dead_code)]
fn cuda_version_of(name: &str) -> Option<(u32, u32)> {
    let after = name.split("-bin-win-cuda-").nth(1)?; // "13.3-x64.zip"
    let ver = after.strip_suffix("-x64.zip")?; // "13.3"
    let mut it = ver.split('.');
    let maj: u32 = it.next()?.parse().ok()?;
    let min: u32 = it.next()?.parse().ok()?;
    Some((maj, min))
}

/// Pick the llama.cpp build for the detected GPU (unbounded CUDA ceiling).
#[allow(dead_code)]
fn pick_llama(assets: &[GhAsset], gpu: GpuKind) -> Result<LlamaPick> {
    pick_llama_with_cuda(assets, gpu, None)
}

/// Pick the llama.cpp build for the detected GPU, respecting `max_cuda`
/// (maximum CUDA version supported by the installed NVIDIA driver) and always
/// filtering to complete `(build, cudart)` pairs before choosing the highest
/// compatible version.
fn pick_llama_with_cuda(
    assets: &[GhAsset],
    gpu: GpuKind,
    max_cuda: Option<(u16, u16)>,
) -> Result<LlamaPick> {
    #[cfg(target_os = "linux")]
    {
        let arch = native_archive_arch()?;
        pick_llama_linux_with_cuda(assets, gpu, arch, max_cuda)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (assets, gpu, max_cuda);
        Err(anyhow!(
            "managed llama.cpp installation is unsupported on this platform"
        ))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (gpu, max_cuda);
        let mac_asset = macos_archive(assets, "llama-", native_archive_arch()?)?;
        Ok(LlamaPick {
            build_url: mac_asset.browser_download_url.clone(),
            build_size: mac_asset.size,
            cudart_url: None,
            cudart_size: 0,
            version: Some("Metal".to_string()),
        })
    }
    #[cfg(windows)]
    {
        pick_llama_windows_with_cuda(assets, gpu, max_cuda)
    }
}

#[cfg(any(windows, test))]
fn pick_llama_windows_with_cuda(
    assets: &[GhAsset],
    gpu: GpuKind,
    max_cuda: Option<(u16, u16)>,
) -> Result<LlamaPick> {
    if gpu == GpuKind::Nvidia {
        let mut cuda_picks: Vec<((u32, u32), &GhAsset, &GhAsset)> = Vec::new();
        for build in assets {
            if !build.name.starts_with("llama-") {
                continue;
            }
            let Some((maj, min)) = cuda_version_of(&build.name) else {
                continue;
            };
            if let Some((max_maj, max_min)) = max_cuda {
                if (maj, min) > (u32::from(max_maj), u32::from(max_min)) {
                    continue;
                }
            }
            let needle = format!("-cuda-{maj}.{min}-x64.zip");
            if let Some(cudart) = assets
                .iter()
                .find(|a| a.name.starts_with("cudart-") && a.name.ends_with(&needle))
            {
                cuda_picks.push(((maj, min), build, cudart));
            }
        }
        if let Some(((maj, min), build, cudart)) = cuda_picks.into_iter().max_by_key(|(v, _, _)| *v)
        {
            return Ok(LlamaPick {
                build_url: build.browser_download_url.clone(),
                build_size: build.size,
                cudart_url: Some(cudart.browser_download_url.clone()),
                cudart_size: cudart.size,
                version: Some(format!("{maj}.{min}")),
            });
        }
        // No compatible CUDA pair in this release → fall through to CPU build.
    }
    if gpu == GpuKind::Other {
        if let Some(vk) = assets
            .iter()
            .find(|a| a.name.starts_with("llama-") && a.name.ends_with("-bin-win-vulkan-x64.zip"))
        {
            return Ok(LlamaPick {
                build_url: vk.browser_download_url.clone(),
                build_size: vk.size,
                cudart_url: None,
                cudart_size: 0,
                version: Some("Vulkan".to_string()),
            });
        }
        // No Vulkan asset in this release → fall through to the CPU build.
    }
    let cpu = assets
        .iter()
        .find(|a| a.name.starts_with("llama-") && a.name.ends_with("-bin-win-cpu-x64.zip"))
        .ok_or_else(|| anyhow!("no llama CPU build asset"))?;
    Ok(LlamaPick {
        build_url: cpu.browser_download_url.clone(),
        build_size: cpu.size,
        cudart_url: None,
        cudart_size: 0,
        version: None,
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn native_archive_arch() -> Result<&'static str> {
    if cfg!(target_arch = "x86_64") {
        Ok("x64")
    } else if cfg!(target_arch = "aarch64") {
        Ok("arm64")
    } else {
        bail!("unsupported archive architecture")
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_cuda_version(name: &str, arch: &str) -> Option<(u32, u32)> {
    let prefix = "-bin-ubuntu-cuda-";
    let suffix = format!("-{arch}.tar.gz");
    let after = name.split(prefix).nth(1)?;
    let ver = after.strip_suffix(&suffix)?;
    let mut it = ver.split('.');
    let maj: u32 = it.next()?.parse().ok()?;
    let min: u32 = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((maj, min))
}

#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
fn pick_llama_linux(assets: &[GhAsset], gpu: GpuKind, arch: &str) -> Result<LlamaPick> {
    pick_llama_linux_with_cuda(assets, gpu, arch, None)
}

#[cfg(any(target_os = "linux", test))]
fn pick_llama_linux_with_cuda(
    assets: &[GhAsset],
    gpu: GpuKind,
    arch: &str,
    max_cuda: Option<(u16, u16)>,
) -> Result<LlamaPick> {
    if gpu == GpuKind::Nvidia {
        let mut cuda_picks: Vec<((u32, u32), &GhAsset, &GhAsset)> = Vec::new();
        for build in assets {
            if !build.name.starts_with("llama-") {
                continue;
            }
            if let Some((maj, min)) = parse_linux_cuda_version(&build.name, arch) {
                if let Some((max_maj, max_min)) = max_cuda {
                    if (maj, min) > (u32::from(max_maj), u32::from(max_min)) {
                        continue;
                    }
                }
                let needle = format!("-cuda-{maj}.{min}-{arch}.tar.gz");
                let cudart_name = format!("cudart-{}", build.name);
                if let Some(cudart) = assets.iter().find(|a| {
                    a.name.starts_with("cudart-")
                        && (a.name == cudart_name || a.name.ends_with(&needle))
                }) {
                    cuda_picks.push(((maj, min), build, cudart));
                }
            }
        }
        if let Some(((maj, min), build, cudart)) = cuda_picks.into_iter().max_by_key(|(v, _, _)| *v)
        {
            return Ok(LlamaPick {
                build_url: build.browser_download_url.clone(),
                build_size: build.size,
                cudart_url: Some(cudart.browser_download_url.clone()),
                cudart_size: cudart.size,
                version: Some(format!("{maj}.{min}")),
            });
        }
    }

    if gpu == GpuKind::Other {
        let vk_suffix = format!("-bin-ubuntu-vulkan-{arch}.tar.gz");
        if let Some(vk) = assets
            .iter()
            .find(|a| a.name.starts_with("llama-") && a.name.ends_with(&vk_suffix))
        {
            return Ok(LlamaPick {
                build_url: vk.browser_download_url.clone(),
                build_size: vk.size,
                cudart_url: None,
                cudart_size: 0,
                version: Some("Vulkan".to_string()),
            });
        }
    }

    let cpu_suffix = format!("-bin-ubuntu-{arch}.tar.gz");
    let cpu_suffix_explicit = format!("-bin-ubuntu-cpu-{arch}.tar.gz");
    let cpu = assets
        .iter()
        .find(|a| {
            a.name.starts_with("llama-")
                && (a.name.ends_with(&cpu_suffix) || a.name.ends_with(&cpu_suffix_explicit))
        })
        .ok_or_else(|| anyhow!("no llama Linux CPU build asset for {arch}"))?;

    Ok(LlamaPick {
        build_url: cpu.browser_download_url.clone(),
        build_size: cpu.size,
        cudart_url: None,
        cudart_size: 0,
        version: None,
    })
}

/// Parse the CUDA version from a whisper cuBLAS asset name, e.g.
/// `whisper-cublas-12.4.0-bin-x64.zip` -> `(12, 4, 0)`.
#[cfg(any(not(any(target_os = "linux", target_os = "macos")), test))]
fn whisper_cublas_version_of(name: &str) -> Option<(u32, u32, u32)> {
    // Old name "whisper-cublas-12.4.0-bin-x64.zip"; since October 2026
    // "whisper-bin-win-cuda-12.4.0-x64.zip". Both are x64 builds with the CUDA
    // runtime inside.
    let ver = name
        .strip_prefix("whisper-cublas-")
        .and_then(|after| after.strip_suffix("-bin-x64.zip"))
        .or_else(|| {
            name.strip_prefix("whisper-bin-win-cuda-")
                .and_then(|after| after.strip_suffix("-x64.zip"))
        })?;
    let mut it = ver.split('.');
    let maj: u32 = it.next()?.parse().ok()?;
    let min: u32 = it.next()?.parse().ok()?;
    let patch: u32 = it.next().map_or(Some(0), |p| p.parse().ok())?;
    if it.next().is_some() {
        return None;
    }
    Some((maj, min, patch))
}

#[cfg(any(target_os = "macos", test))]
fn macos_archive<'a>(assets: &'a [GhAsset], prefix: &str, arch: &str) -> Result<&'a GhAsset> {
    for target in [arch, "universal", "universal2"] {
        for os in ["macos", "darwin"] {
            let suffix = format!("-{os}-{target}.zip");
            if let Some(asset) = assets
                .iter()
                .find(|a| a.name.starts_with(prefix) && a.name.ends_with(&suffix))
            {
                return Ok(asset);
            }
        }
    }
    bail!("no {prefix} archive for macOS {arch}")
}

/// Pick the whisper.cpp Windows build: the highest-version cuBLAS (GPU) build when
/// a GPU is available, else the plain CPU build (`whisper-bin-x64.zip`). Unlike
/// llama.cpp the cuBLAS zip BUNDLES the CUDA runtime DLLs, so there is no separate
/// cudart download. Verified on an RTX 5060 Ti (Blackwell, sm_120): cublas-12.4
/// GPU-accelerates via PTX JIT (whisper_init: use gpu = 1, model loads into VRAM).
/// Returns (url, size).
fn pick_whisper(assets: &[GhAsset], force_cpu: bool) -> Result<(String, u64)> {
    #[cfg(target_os = "linux")]
    {
        let _ = force_cpu;
        let arch = native_archive_arch()?;
        return pick_whisper_linux(assets, arch);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = force_cpu;
        let a = macos_archive(assets, "whisper-", native_archive_arch()?)?;
        Ok((a.browser_download_url.clone(), a.size))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        if !force_cpu {
            let best = assets
                .iter()
                .filter_map(|a| whisper_cublas_version_of(&a.name).map(|v| (v, a)))
                .max_by_key(|(v, _)| *v);
            if let Some((_, build)) = best {
                return Ok((build.browser_download_url.clone(), build.size));
            }
        }
        assets
            .iter()
            .find(|a| a.name == "whisper-bin-x64.zip")
            .map(|a| (a.browser_download_url.clone(), a.size))
            .ok_or_else(|| anyhow!("no whisper-bin-x64.zip asset"))
    }
}

#[cfg(any(target_os = "linux", test))]
fn pick_whisper_linux(assets: &[GhAsset], arch: &str) -> Result<(String, u64)> {
    let expected = format!("whisper-bin-ubuntu-{arch}.tar.gz");
    assets
        .iter()
        .find(|a| a.name == expected)
        .map(|a| (a.browser_download_url.clone(), a.size))
        .ok_or_else(|| anyhow!("no {expected} asset"))
}

// ---- downloads + extraction (curl.exe + tar.exe) ---------------------------

/// Download (resumable) + SHA-verify EXACTLY the requested bundled model into
/// `root`, on demand from a Settings model button. Mirrors the installer's
/// download→verify discipline (P1.5: a tampered byte-stream fails the pinned
/// hash and the partial file is left for a clean re-pull, never launched).
/// Hardware is never consulted to block or redirect the choice — any machine
/// may pull any model; the 26B keeps only its advisory VRAM warning. Does NOT
/// restart the server — the caller switches models afterwards so a background
/// download can't swap the model mid-call.
///
/// # Errors
/// Network/disk failure, cancellation, or a SHA-256 mismatch after download.
pub fn download_managed_model(
    root: &Path,
    model: ManagedModel,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    bail_if_cancelled(cancel)?;
    let spec = model.spec();
    if model == ManagedModel::Primary26B && !primary_26b_allowed_on_current_hardware() {
        log::warn!(
            "local-ai: hardware outside the confirmed matrix — 26B may exceed VRAM, \
             spill into system RAM, run slowly, or fail; user accepted the risk"
        );
    }
    let llama_dir = root.join("llama.cpp");
    std::fs::create_dir_all(&llama_dir)
        .with_context(|| format!("create llama dir {}", llama_dir.display()))?;
    let dest = llama_dir.join(spec.file);
    // A previous-release 4B file is complete and launchable at its own size.
    // Never resume into it (curl -C - would append new-spec bytes and corrupt
    // it) and never re-download it — treat it as already installed.
    if model == ManagedModel::Legacy4B && file_len(&dest) == LEGACY_GEMMA_SIZE_PREV {
        on(Progress::Step(format!("{}: файл уже загружен", spec.label)));
        return Ok(());
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if reuse_if_available(
        &dest,
        spec.size,
        spec.sha256,
        &[home.join("llama.cpp").join(spec.file)],
    ) {
        on(Progress::Step(format!("{}: файл уже загружен", spec.label)));
    } else {
        ensure_disk_space(root, remaining_bytes(&dest, spec.size), on)?;
        curl_resumable(spec.url, &dest, spec.size, spec.label, cancel, on)?;
    }
    verify_sha256(&dest, spec.sha256, spec.label)?;
    bail_if_cancelled(cancel)?;
    if model == ManagedModel::Primary26B {
        cache_quality_model_verification(&dest, true);
    }
    Ok(())
}

/// Download (resumable) + SHA-verify the optional 26B model into `root`, on
/// demand from Settings. Thin wrapper over [`download_managed_model`] kept for
/// the 26B-specific callers/tests.
///
/// # Errors
/// Network/disk failure, cancellation, or a SHA-256 mismatch after download.
pub fn download_quality_model(
    root: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    download_managed_model(root, ManagedModel::Primary26B, cancel, on)
}

/// Download and verify the projector that belongs to the pinned 26B model.
pub fn download_quality_vision(
    root: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    let llama_dir = root.join("llama.cpp");
    std::fs::create_dir_all(&llama_dir)
        .with_context(|| format!("create llama dir {}", llama_dir.display()))?;
    let dest = llama_dir.join(MMPROJ26_FILE);
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    if reuse_if_available(
        &dest,
        MMPROJ26_SIZE,
        MMPROJ26_SHA256,
        &[home.join("llama.cpp").join(MMPROJ26_FILE)],
    ) {
        on(Progress::Step(
            "Reusing existing Gemma 26B vision projector".to_string(),
        ));
    } else {
        curl_resumable(
            MMPROJ26_URL,
            &dest,
            MMPROJ26_SIZE,
            "Gemma 26B vision projector",
            cancel,
            on,
        )?;
    }
    verify_sha256(&dest, MMPROJ26_SHA256, "Gemma 26B vision projector")
}

/// Allow-list for release-asset downloads (mirrors update::is_trusted_download).
/// GitHub serves release zips from github.com (302 → the *.githubusercontent
/// hosts). Defends against a tampered GitHub-API response pointing the download
/// elsewhere. ggml-org release zips are unsigned, so Authenticode isn't an
/// option — this host pin is the available mitigation (audit: only the updater
/// had it before).
fn is_trusted_release_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

fn download_and_extract(
    url: &str,
    size: u64,
    label: &str,
    dest_dir: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    if !is_trusted_release_url(url) {
        bail!("refusing to download server binary from untrusted URL");
    }
    let name = url.rsplit('/').next().unwrap_or("download.zip");
    let zip = dest_dir.join(name);
    // Download the zip with LIVE byte progress + cancel support (was a silent
    // blocking curl before, so the bar sat empty during the binary downloads).
    curl_resumable(url, &zip, size, label, cancel, on)?;
    if cfg!(target_os = "linux")
        || url.starts_with("https://github.com/ggml-org/llama.cpp/releases/download/")
    {
        let digest = github_asset_digest(url)?;
        verify_sha256(&zip, &digest, label)?;
    }
    extract_zip(&zip, dest_dir)?;
    let _ = std::fs::remove_file(&zip);
    Ok(())
}

fn github_asset_digest(url: &str) -> Result<String> {
    let path = url
        .strip_prefix("https://github.com/")
        .ok_or_else(|| anyhow!("release asset host is not supported"))?;
    let (repository, release) = path
        .split_once("/releases/download/")
        .ok_or_else(|| anyhow!("invalid release asset URL"))?;
    if !matches!(repository, LLAMA_REPO | WHISPER_REPO) {
        bail!("unrecognized engine repository");
    }
    let (tag, name) = release
        .split_once('/')
        .ok_or_else(|| anyhow!("invalid release asset path"))?;
    let api = format!("https://api.github.com/repos/{repository}/releases/tags/{tag}");
    let out = run_capture(curl_exe(), &["--fail", "-sL", "--max-time", "30", &api])?;
    if !out.status.success() {
        bail!("cannot verify engine release manifest");
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let digest = value["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some(name)))
        .and_then(|a| a["digest"].as_str())
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow!("engine release has no SHA-256 digest"))?;
    Ok(digest.to_owned())
}

/// Full path to the libarchive `tar.exe` under System32 (Win10 1803+), so PATH
/// order can't substitute a different `tar` for archive extraction (P1-1). Falls
/// back to a bare `tar.exe` only if System32's copy is somehow absent. (Mirrors
/// the TTS/OCR installers' system_bsdtar.)
fn system_tar() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("SystemRoot")
            .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("tar.exe"))
    }
    #[cfg(target_os = "linux")]
    {
        let bsdtar = Path::new("/usr/bin/bsdtar");
        if bsdtar.is_file() {
            bsdtar.to_path_buf()
        } else {
            PathBuf::from("tar")
        }
    }
    #[cfg(all(not(windows), not(target_os = "linux")))]
    {
        PathBuf::from("tar")
    }
}

/// SECURITY (P1-1): true iff an archive entry path stays inside the extraction
/// dir. Rejects absolute paths, a leading `/` or `\` (incl. UNC), a drive prefix
/// (`C:`), and any `..` component or traversal alias — the zip-slip vectors a
/// poisoned release asset could use. Empty lines (tar -tf trailing newline) are
/// ignored (safe).
fn archive_entry_is_safe(entry: &str) -> bool {
    let e = entry.trim().replace('\\', "/");
    if e.is_empty() {
        return true;
    }
    if e.starts_with('/') {
        return false; // posix-absolute or (normalised) UNC / leading backslash
    }
    let b = e.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return false; // drive-qualified (C:\...)
    }
    // Reject any `..` traversal component or traversal aliases. Windows strips
    // trailing dots and spaces from path components, so components like ".. ",
    // ".. .", "...", "....", ". ." resolve to traversal aliases or "..".
    // A bare "." is the harmless current-dir, and tar may emit "./"-prefixed entries.
    !e.split('/')
        .any(|c| !c.is_empty() && c != "." && c.chars().all(|ch| ch == '.' || ch == ' '))
}

pub(crate) fn extract_zip(zip: &Path, dest_dir: &Path) -> Result<()> {
    // System32-pinned bsdtar (P1-1) so a `tar.exe` earlier on PATH can't be run.
    let tar = system_tar();
    let tar_s = tar.to_string_lossy().to_string();

    #[cfg(target_os = "linux")]
    {
        let listing = run_capture(&tar_s, &["-tf", &zip.to_string_lossy()])
            .with_context(|| format!("list archive {}", zip.display()))?;
        if !listing.status.success() {
            bail!("could not list archive: {}", zip.display());
        }
        for entry in String::from_utf8_lossy(&listing.stdout).lines() {
            if !archive_entry_is_safe(entry) {
                bail!("refusing unsafe archive entry: {entry}");
            }
        }

        let vlisting = run_capture(&tar_s, &["-tvf", &zip.to_string_lossy()])
            .with_context(|| format!("verbose list archive {}", zip.display()))?;
        if !vlisting.status.success() {
            bail!("could not verbose list archive: {}", zip.display());
        }
        validate_tar_links(&String::from_utf8_lossy(&vlisting.stdout))?;
    }

    #[cfg(not(target_os = "linux"))]
    {
        let listing = run_capture(&tar_s, &["-tf", &zip.to_string_lossy()])
            .with_context(|| format!("list archive {}", zip.display()))?;
        if !listing.status.success() {
            bail!("could not list archive: {}", zip.display());
        }
        for entry in String::from_utf8_lossy(&listing.stdout).lines() {
            if !archive_entry_is_safe(entry) {
                bail!("refusing unsafe archive entry: {entry}");
            }
        }
    }

    // bsdtar (tar.exe) on Windows 10 1803+ extracts zip archives.
    let status = launch_hidden_wait(
        &tar_s,
        &[
            "-xf",
            &zip.to_string_lossy(),
            "-C",
            &dest_dir.to_string_lossy(),
        ],
    )?;
    if !status.success() {
        bail!("extract failed: {}", zip.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(entries) = std::fs::read_dir(dest_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn validate_tar_links(listing: &str) -> Result<()> {
    for line in listing.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('l')
            || trimmed.starts_with('h')
            || trimmed.contains(" -> ")
            || trimmed.contains(" link to ")
        {
            let (left, target) = if let Some((l, r)) = trimmed.split_once(" -> ") {
                (l, r)
            } else if let Some((l, r)) = trimmed.split_once(" link to ") {
                (l, r)
            } else {
                bail!("refusing unvalidatable link entry in archive: {trimmed}");
            };
            let link_path = left
                .split_whitespace()
                .last()
                .ok_or_else(|| anyhow!("malformed link entry: {trimmed}"))?;
            let link_path = link_path.strip_prefix("./").unwrap_or(link_path);
            if !archive_entry_is_safe(link_path) {
                bail!("unsafe link path: {link_path}");
            }
            let target_base = if trimmed.contains(" link to ") {
                "root-link"
            } else {
                link_path
            };
            if !archive_link_target_is_safe(target_base, target) {
                bail!("refusing unsafe archive link target: {link_path} -> {target}");
            }
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn archive_link_target_is_safe(link_path: &str, target: &str) -> bool {
    let t = target.trim().replace('\\', "/");
    let lp = link_path.trim().replace('\\', "/");
    if t.is_empty() {
        return false;
    }
    if t.starts_with('/') {
        return false;
    }
    let b = t.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return false;
    }
    let parent = Path::new(&lp).parent().unwrap_or_else(|| Path::new(""));
    let mut stack: Vec<&str> = Vec::new();
    for comp in parent.iter() {
        let s = comp.to_string_lossy();
        if s != "." && !s.is_empty() {
            stack.push(comp.to_str().unwrap_or(""));
        }
    }
    for comp in t.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        let is_dots_spaces = comp.chars().all(|ch| ch == '.' || ch == ' ');
        if is_dots_spaces {
            if comp == ".." {
                if stack.pop().is_none() {
                    return false;
                }
            } else {
                return false;
            }
        } else {
            stack.push(comp);
        }
    }
    true
}

/// Resilient resumable download to a known size. Re-runs `curl -C -` (which
/// resumes from the current file length) until the file reaches `expected`,
/// polling the file size meanwhile for live progress. Mirrors the script's
/// `Save-Model` loop (the HuggingFace Xet CDN resets open-ended GETs).
pub(crate) fn curl_resumable(
    url: &str,
    out: &Path,
    expected: u64,
    label: &str,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    for _ in 0..60 {
        bail_if_cancelled(cancel)?;
        let cur = file_len(out);
        if cur >= expected {
            break;
        }
        let mut child = spawn_hidden(
            curl_exe(),
            &[
                "-L",
                "--retry",
                "10",
                "--retry-all-errors",
                "--retry-delay",
                "2",
                "-C",
                "-",
                "-o",
                &out.to_string_lossy(),
                url,
            ],
        )?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("{CANCEL_SENTINEL}");
            }
            match child.try_wait().context("poll curl")? {
                Some(_) => break,
                None => {
                    on(Progress::Bytes {
                        label: label.to_string(),
                        done: file_len(out),
                        total: expected,
                    });
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }
    let cur = file_len(out);
    if cur < expected {
        bail!(
            "download incomplete: {} ({cur}/{expected} bytes)",
            out.display()
        );
    }
    on(Progress::Bytes {
        label: label.to_string(),
        done: expected,
        total: expected,
    });
    Ok(())
}

/// Download a SMALL artifact (e.g. the GigaAM `vocab.txt`) with retries.
///
/// Two failure modes are handled, because they bit a tester (2026-06-05: HF
/// served an HTML error page for `vocab.txt`, leaving the install with no usable
/// vocab → STT dead, fixed only by hand-copying a good file):
///  - `-f` makes curl treat an HTTP 4xx/5xx as an ERROR, so its own
///    `--retry-all-errors` actually re-fetches a 404/503/rate-limit (without
///    `-f`, curl downloads the error BODY at exit 0 and never retries);
///  - a 200-with-HTML-body soft-error (not an HTTP error, so `-f` can't catch
///    it) is detected by the leading-`<` guard and re-attempted at the APP level
///    a few times with a short delay (transient HF hiccups usually clear).
///
/// A real model/vocab artifact never begins with `<`, so the content check is a
/// cheap, size-pin-free sanity guard. The bad/partial file is removed between
/// attempts and on final failure.
fn curl_small(url: &str, out: &Path) -> Result<()> {
    const ATTEMPTS: u32 = 3;
    let mut last_err = format!("download failed: {}", out.display());
    for attempt in 1..=ATTEMPTS {
        let status = launch_hidden_wait(
            curl_exe(),
            &[
                "-fsL",
                "--retry",
                "8",
                "--retry-all-errors",
                "-o",
                &out.to_string_lossy(),
                url,
            ],
        )?;
        if status.success() && file_len(out) > 0 {
            // Reject a CDN/HTTP error page that landed with a 200 body.
            let looks_html = std::fs::read(out).ok().and_then(|b| b.first().copied()) == Some(b'<');
            if !looks_html {
                return Ok(());
            }
            last_err = format!("download looks like an HTML error page: {}", out.display());
        }
        // Clean up the partial/bad file before the next attempt (or before bail).
        let _ = std::fs::remove_file(out);
        if attempt < ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    bail!("{last_err} (after {ATTEMPTS} attempts)");
}

// ---- GPU verification + readiness ------------------------------------------

fn compute_app_active(stdout: &str, pid: u32) -> Option<bool> {
    let mut found = false;
    for line in stdout.lines().map(str::trim).filter(|s| !s.is_empty()) {
        found |= line.parse::<u32>().ok()? == pid;
    }
    Some(found)
}

fn nvidia_compute_active(pid: u32) -> Option<bool> {
    let out = run_capture(
        "nvidia-smi",
        &["--query-compute-apps=pid", "--format=csv,noheader,nounits"],
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    compute_app_active(&String::from_utf8_lossy(&out.stdout), pid)
}

fn verify_gpu_offload(pid: u32, cancel: &AtomicBool) -> Result<bool> {
    for _ in 0..24 {
        bail_if_cancelled(cancel)?;
        if nvidia_compute_active(pid) == Some(true) {
            return Ok(true);
        }
        for _ in 0..20 {
            bail_if_cancelled(cancel)?;
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    Ok(false)
}

/// whisper.cpp serves its built-in page at /, not an OpenAI model catalog.
/// A successful response must come from the child that loaded the chosen file.
fn wait_whisper_ready(whisper: &mut Child, budget: Duration, cancel: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + budget;
    let url = format!("http://127.0.0.1:{WHISPER_PORT}/");
    while Instant::now() < deadline {
        bail_if_cancelled(cancel)?;
        if !launched_llama_alive(whisper) {
            bail!("whisper-server exited before becoming ready");
        }
        if launched_llama_owns_listener(whisper, WHISPER_PORT)
            && curl_success_body(&[
                "-s",
                "-o",
                dev_null(),
                "-w",
                "%{http_code}",
                "--max-time",
                "2",
                &url,
            ])
            .is_some_and(|code| http_success(&code))
            && launched_llama_owns_listener(whisper, WHISPER_PORT)
        {
            return bail_if_cancelled(cancel);
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    bail!("whisper-server did not become ready in time")
}

// ---- process + fs helpers --------------------------------------------------

fn preflight() -> Result<()> {
    if run_capture(curl_exe(), &["--version"]).is_err() {
        bail!("curl not found");
    }
    if run_capture(&system_tar().to_string_lossy(), &["--version"]).is_err() {
        bail!("tar not found");
    }
    Ok(())
}

fn remaining_bytes(path: &Path, expected: u64) -> u64 {
    expected.saturating_sub(file_len(path))
}

pub(super) fn file_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

pub(super) fn file_has_expected_size(path: &Path, expected_size: u64) -> bool {
    file_len(path) == expected_size
}

/// True when `path` holds a complete legacy 4B model — either the current
/// pinned size or the previous release's size. Both are launchable; the old
/// size is never re-downloaded or resumed into.
pub(super) fn legacy_gguf_complete(path: &Path) -> bool {
    let len = file_len(path);
    len == LEGACY_GEMMA_SIZE || len == LEGACY_GEMMA_SIZE_PREV
}

/// Exact pinned-file verification. Size is only a fast rejection; a same-sized
/// corrupted or replaced model must never be launched.
fn pinned_file_matches(path: &Path, expected_size: u64, expected_sha256: &str) -> bool {
    file_has_expected_size(path, expected_size)
        && sha256_hex_of(path).is_some_and(|hash| hash.eq_ignore_ascii_case(expected_sha256))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Debug, Clone)]
struct PinnedFileVerification {
    stamp: FileStamp,
    digest: String,
    matches: bool,
}

/// Hashing a 10.5-GB primary is valid only outside the UI path. Cache its
/// exact result by file metadata so a switch's preflight and its subsequent
/// launch select do not stream the model twice. A changed size or mtime forces
/// a new SHA-256 review before the file can be loaded.
static PINNED_FILE_VERIFICATIONS: OnceLock<Mutex<HashMap<PathBuf, PinnedFileVerification>>> =
    OnceLock::new();

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

pub(super) fn cached_pinned_file_matches(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> bool {
    let Some(stamp) = file_stamp(path) else {
        return false;
    };
    if stamp.len != expected_size {
        return false;
    }
    let cache = PINNED_FILE_VERIFICATIONS.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let cached = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(result) = cached.get(path) {
            if result.stamp == stamp && result.digest.eq_ignore_ascii_case(expected_sha256) {
                return result.matches;
            }
        }
    }
    let matches = pinned_file_matches(path, expected_size, expected_sha256);
    // Do not cache a result for bytes that changed while they were being read.
    if file_stamp(path).as_ref() != Some(&stamp) {
        return false;
    }
    let mut cached = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cached.insert(
        path.to_path_buf(),
        PinnedFileVerification {
            stamp,
            matches,
            digest: expected_sha256.to_owned(),
        },
    );
    matches
}

/// Record a completed download/install SHA check for later worker-side launch
/// selection. This is never consulted by the UI presence query.
fn cache_quality_model_verification(path: &Path, matches: bool) {
    cache_pinned_verification(path, GEMMA26_SHA256, matches)
}
fn cache_pinned_verification(path: &Path, digest: &str, matches: bool) {
    let Some(stamp) = file_stamp(path) else {
        return;
    };
    let cache = PINNED_FILE_VERIFICATIONS.get_or_init(|| Mutex::new(HashMap::new()));
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(
            path.to_path_buf(),
            PinnedFileVerification {
                stamp,
                matches,
                digest: digest.to_owned(),
            },
        );
}

/// Remove an exact-size file that has already failed a worker-side SHA review.
///
/// This deliberately does no hashing itself: callers must first establish that
/// the bytes are invalid. Keeping a same-size rejected primary makes the
/// Settings presence check hide the download action and strands the user with
/// no recovery path. Forget the cache too, so a fresh download is always
/// reviewed as new bytes even on a coarse-mtime filesystem.
fn discard_rejected_pinned_file(path: &Path, expected_size: u64) {
    if !file_has_expected_size(path, expected_size) {
        return;
    }
    if std::fs::remove_file(path).is_ok() {
        if let Some(cache) = PINNED_FILE_VERIFICATIONS.get() {
            cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(path);
        }
        log::warn!("local AI: removed primary model after failed pinned SHA-256 review");
    }
}

pub(super) fn quality_model_verified(root: &Path) -> bool {
    if !llama_build_supports_26b(&root.join("llama.cpp")) {
        log::warn!("local AI: Gemma 26B requires llama.cpp build b{GEMMA26_MIN_BUILD}+");
        return false;
    }
    let path = quality_gguf_path(root);
    let verified = cached_pinned_file_matches(&path, GEMMA26_SIZE, GEMMA26_SHA256);
    if !verified {
        // Settings deliberately uses a cheap size-only presence check. Once a
        // worker-side SHA review rejects a same-size file, remove it so that
        // presence check exposes the normal re-download control. Keeping this
        // here covers both an explicit profile switch and cold-start fallback.
        discard_rejected_pinned_file(&path, GEMMA26_SIZE);
    }
    verified
}

/// Bail with the cancel sentinel if the user requested cancellation.
fn bail_if_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("{CANCEL_SENTINEL}");
    }
    Ok(())
}

/// If `dest` already holds the full file, keep it. Otherwise look through
/// `candidates` for a complete copy and hard-link it into `dest` (instant on
/// the same volume; falls back to a byte copy). Returns true if `dest` now has
/// the full file, so the caller can skip the download — lets the installer
/// reuse a model the user already has elsewhere instead of re-fetching it.
///
/// A candidate is adopted ONLY when its SHA-256 matches `expected_sha256` (P1.5
/// regression fix): matching by size alone would hard-link a wrong-but-right-
/// sized file into `dest`, which then fails the post-download verify, gets
/// deleted, and is re-adopted from the same candidate on the NEXT run — a
/// permanent, retry-proof install dead-end. Hashing the candidate first means a
/// bad one is skipped and the installer falls through to a fresh download. A
/// bad `dest` (adopted on size at the top) is still caught + deleted by the
/// caller's `verify_sha256`, so a re-run re-downloads it.
fn reuse_if_available(
    dest: &Path,
    expected: u64,
    expected_sha256: &str,
    candidates: &[PathBuf],
) -> bool {
    if file_len(dest) >= expected {
        return true;
    }
    for cand in candidates {
        if cand.as_path() != dest
            && file_len(cand) >= expected
            && sha256_hex_of(cand)
                .map(|h| h.eq_ignore_ascii_case(expected_sha256))
                .unwrap_or(false)
        {
            let _ = std::fs::remove_file(dest);
            if std::fs::hard_link(cand, dest).is_ok() || std::fs::copy(cand, dest).is_ok() {
                return file_len(dest) >= expected;
            }
        }
    }
    false
}

pub(super) const GIB: u64 = 1_073_741_824;
/// Flat disk allowance for the llama.cpp build zip + cudart + their extraction
/// (exact size isn't known until the GitHub API call). Whisper's cuBLAS zip
/// bundles its runtime so it needs a little less.
const LLAMA_BINARIES_ALLOWANCE: u64 = 1_500_000_000;
const WHISPER_BINARIES_ALLOWANCE: u64 = 1_000_000_000;

/// Stream a file through SHA-256, returning lowercase hex. None on an open/read
/// error (the caller decides whether that's fatal). Shared by `verify_sha256`
/// (the post-download gate) and `reuse_if_available` (the candidate check).
pub(crate) fn sha256_hex_of(path: &Path) -> Option<String> {
    sha256_hex_with_progress(path, |_| Ok(())).ok()
}

fn sha256_hex_with_progress(
    path: &Path,
    mut progress: impl FnMut(u64) -> Result<()>,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut done = 0;
    progress(done)?;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done)?;
    }
    Ok(crate::download::hex(&hasher.finalize()))
}

/// P1.5 — verify a downloaded OR size-reused model against its pinned SHA-256
/// (the HuggingFace LFS object id). On mismatch the file at `path` is DELETED and
/// the install fails. `reuse_if_available` independently hash-verifies a reuse
/// CANDIDATE before adopting it, so a wrong candidate is never linked in here —
/// together they guarantee a re-run either re-downloads or fails cleanly, and
/// never silently accepts bad bytes.
pub(crate) fn verify_sha256(path: &Path, expected_hex: &str, label: &str) -> Result<()> {
    let got = sha256_hex_of(path).with_context(|| format!("open {} to verify", path.display()))?;
    if !got.eq_ignore_ascii_case(expected_hex) {
        let _ = std::fs::remove_file(path);
        bail!(
            "{label} failed its SHA-256 integrity check — the file was corrupt or tampered and has been removed; retry the local-AI install"
        );
    }
    log::info!("{label} sha256 verified");
    Ok(())
}

/// Best-effort free bytes on the volume backing `path`. Shells out (consistent
/// with this module's nvidia-smi / netstat / curl calls) to PowerShell for a
/// culture-invariant integer — fsutil / dir print localized grouped numbers that
/// break parsing on a non-English Windows. None when the query fails, so the
/// caller skips the pre-check rather than blocking a possibly-valid install.
pub fn free_bytes_on_volume(_path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        let root = _path.ancestors().last().unwrap_or(_path);
        let script = format!(
            "[System.IO.DriveInfo]::new([string]'{}').AvailableFreeSpace",
            root.to_string_lossy()
        );
        let out = run_capture(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
        )
        .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .ok()
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let existing = _path
            .ancestors()
            .find(|a| a.exists())
            .unwrap_or_else(|| Path::new("/"));
        let c_path = CString::new(existing.as_os_str().as_bytes()).ok()?;
        unsafe {
            let mut stat: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c_path.as_ptr(), &mut stat) == 0 {
                let bsize = if stat.f_frsize > 0 {
                    stat.f_frsize as u64
                } else {
                    stat.f_bsize as u64
                };
                Some((stat.f_bavail as u64).saturating_mul(bsize))
            } else {
                None
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// P1.5 — bail before downloading if the volume can't hold `need` bytes (+10%
/// headroom for extraction temp + slack). Reports the expected vs available
/// figures via `on`. A failed free-space query is non-fatal (the per-download
/// completion check still guards a truly full disk).
pub(crate) fn ensure_disk_space(root: &Path, need: u64, on: &dyn Fn(Progress)) -> Result<()> {
    if need == 0 {
        return Ok(());
    }
    let want = need.saturating_add(need / 10);
    let Some(free) = free_bytes_on_volume(root) else {
        return Ok(());
    };
    on(Progress::Step(format!(
        "Disk check: ~{} GB required, {} GB free",
        want.div_ceil(GIB),
        free / GIB
    )));
    if free < want {
        return Err(DiskSpaceError {
            need_gib: want.div_ceil(GIB),
            free_gib: free / GIB,
            root: root.to_path_buf(),
        }
        .into());
    }
    Ok(())
}

/// The local-AI volume is too small for a download; Settings names both sizes.
#[derive(Debug)]
pub struct DiskSpaceError {
    pub need_gib: u64,
    pub free_gib: u64,
    pub root: PathBuf,
}

impl std::fmt::Display for DiskSpaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "not enough free disk space — the local AI needs about {} GB on the drive holding {}, but only {} GB is free; free up space and retry",
            self.need_gib,
            self.root.display(),
            self.free_gib
        )
    }
}

impl std::error::Error for DiskSpaceError {}

pub(crate) fn find_exe(dir: &Path, name: &str) -> Option<PathBuf> {
    let want = name.to_ascii_lowercase();
    let want_bare = want.strip_suffix(".exe").unwrap_or(&want);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if !p.is_symlink() {
                    stack.push(p);
                }
            } else if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                let n_lower = n.to_ascii_lowercase();
                let n_bare = n_lower.strip_suffix(".exe").unwrap_or(&n_lower);
                if n_bare == want_bare {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Build a windowless `Command` (no console flash for the spawned servers/tools).
fn hidden_command(exe: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(args);
    crate::download::no_window(&mut cmd);
    cmd
}

/// Spawn a long-lived hidden child (server / streaming curl) and return it.
fn spawn_hidden(exe: &str, args: &[&str]) -> Result<Child> {
    hidden_command(exe, args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("spawn {exe}"))
}

/// Spawn a prepared command without a console window and tie it to the app's
/// lifetime job (Windows: confirmed Job Object; Unix: dedicated process group
/// and Linux `PR_SET_PDEATHSIG`). Child modules build their own command lines,
/// while spawning and ownership confirmation stay centralized here.
pub(crate) fn spawn_owned(cmd: &mut Command) -> Result<Child> {
    crate::download::no_window(cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent_pid = std::process::id() as libc::pid_t;
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(
                    libc::PR_SET_PDEATHSIG,
                    libc::SIGTERM as libc::c_ulong,
                    0,
                    0,
                    0,
                ) != 0
                {
                    libc::_exit(1);
                }
                if libc::getppid() != parent_pid {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
    }
    // `no_window` was applied at the top of `spawn_owned`; placeholder Command is never spawned.
    #[cfg(target_os = "linux")]
    let child = spawn_linux_owned(std::mem::replace(cmd, Command::new("true")))?;
    #[cfg(not(target_os = "linux"))]
    let child = cmd.spawn().context("spawn a local AI process")?;
    #[cfg(windows)]
    if let Err(err) = assign_to_lifetime_job_checked(&child) {
        terminate_child_tree(child);
        return Err(err);
    }
    #[cfg(target_os = "macos")]
    if let Err(err) = attach_macos_parent_watcher(&child) {
        terminate_child_tree(child);
        return Err(err);
    }
    Ok(child)
}

#[cfg(target_os = "macos")]
fn macos_lstart_for_pid(pid: u32) -> Option<String> {
    let pid_s = pid.to_string();
    let out = run_capture("/bin/ps", &["-p", &pid_s, "-o", "lstart="]).ok()?;
    if !out.status.success() {
        return None;
    }
    let normalized = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!normalized.is_empty()).then_some(normalized)
}

#[cfg(target_os = "macos")]
struct MacosParentWatcher {
    stdin: std::process::ChildStdin,
    child: Child,
}

#[cfg(target_os = "macos")]
fn macos_watchers(
) -> &'static parking_lot::Mutex<std::collections::HashMap<u32, MacosParentWatcher>> {
    static WATCHERS: OnceLock<
        parking_lot::Mutex<std::collections::HashMap<u32, MacosParentWatcher>>,
    > = OnceLock::new();
    WATCHERS.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(target_os = "macos")]
fn reap_macos_watcher(mut watcher: MacosParentWatcher, cancel: bool) {
    use std::io::Write;
    if cancel {
        let _ = watcher.stdin.write_all(b"C\n");
        let _ = watcher.stdin.flush();
    }
    drop(watcher.stdin);
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if matches!(watcher.child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = watcher.child.kill();
    let _ = watcher.child.wait();
}

#[cfg(target_os = "macos")]
fn cancel_macos_parent_watcher(pid: u32) {
    let watcher = macos_watchers().lock().remove(&pid);
    if let Some(watcher) = watcher {
        reap_macos_watcher(watcher, true);
    }
}

/// Spawn a lightweight macOS parent-death supervisor tied to `child` via a
/// per-child stdin pipe. When this process exits — including a hard `SIGKILL` —
/// the kernel closes the pipe write end, waking `zselect` immediately on EOF.
/// The watcher verifies both `lstart` and `pgid == pid` (preventing PID-reuse
/// kills) before sending `SIGTERM` then `SIGKILL` to the child's process group.
/// Normal shutdown via `terminate_child_tree` writes `"C\n"` so the watcher
/// exits cleanly without touching any process.
#[cfg(target_os = "macos")]
fn attach_macos_parent_watcher(child: &Child) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let pid = child.id();
    let Some(lstart) = macos_lstart_for_pid(pid) else {
        // Child exited immediately before we could snapshot its start time.
        return Ok(());
    };
    let pid_s = pid.to_string();
    const SCRIPT: &str = r#"
zmodload zsh/zselect || exit 0
pid="$1"
want_start="$2"
while true; do
  if zselect -t 200 -r 0; then
    if IFS= read -r _; then
      exit 0
    fi
    break
  fi
  cur_start=$(/bin/ps -p "$pid" -o lstart= 2>/dev/null | /usr/bin/tr -s ' ' | /usr/bin/sed 's/^ *//;s/ *$//')
  if [ -z "$cur_start" ] || [ "$cur_start" != "$want_start" ]; then
    exit 0
  fi
done
cur_start=$(/bin/ps -p "$pid" -o lstart= 2>/dev/null | /usr/bin/tr -s ' ' | /usr/bin/sed 's/^ *//;s/ *$//')
cur_pgid=$(/bin/ps -p "$pid" -o pgid= 2>/dev/null | /usr/bin/tr -d ' ')
if [ "$cur_start" = "$want_start" ] && [ "$cur_pgid" = "$pid" ]; then
  /bin/kill -TERM -- "-$pid" 2>/dev/null || /bin/kill -TERM "$pid" 2>/dev/null || true
  i=0
  while [ "$i" -lt 15 ]; do
    if ! /bin/kill -0 -- "-$pid" 2>/dev/null; then
      exit 0
    fi
    /bin/sleep 0.1
    i=$((i + 1))
  done
  /bin/kill -KILL -- "-$pid" 2>/dev/null || /bin/kill -KILL "$pid" 2>/dev/null || true
fi
"#;
    let mut cmd = hidden_command("/bin/zsh", &["-c", SCRIPT, "_", &pid_s, &lstart]);
    cmd.process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut watcher = cmd.spawn().context("spawn macOS parent-death supervisor")?;
    let Some(stdin) = watcher.stdin.take() else {
        let _ = watcher.kill();
        let _ = watcher.wait();
        bail!("macOS parent-death supervisor stdin unavailable");
    };
    let mut stale = Vec::new();
    {
        let mut map = macos_watchers().lock();
        let dead_pids: Vec<u32> = map
            .iter_mut()
            .filter_map(|(&old_pid, entry)| {
                let exited = matches!(entry.child.try_wait(), Ok(Some(_)));
                (exited || !pid_is_alive(old_pid)).then_some(old_pid)
            })
            .collect();
        for old_pid in dead_pids {
            if let Some(entry) = map.remove(&old_pid) {
                stale.push(entry);
            }
        }
        if let Some(prev) = map.insert(
            pid,
            MacosParentWatcher {
                stdin,
                child: watcher,
            },
        ) {
            stale.push(prev);
        }
    }
    for entry in stale {
        reap_macos_watcher(entry, true);
    }
    Ok(())
}

/// Launch a hidden server process (kept alive; returned to the caller) with
/// confirmed Windows Job Object ownership and Unix process-group isolation.
fn launch_hidden(exe: &Path, args: &[&str]) -> Result<Child> {
    let exe_s = exe.to_string_lossy().to_string();
    let mut cmd = hidden_command(&exe_s, args);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let port = args
        .windows(2)
        .find(|pair| pair[0] == "--port")
        .and_then(|pair| pair[1].parse().ok())
        .context("missing managed server port")?;
    port_auth::spawn_server(&mut cmd, port)
}

#[cfg(target_os = "linux")]
fn spawn_linux_owned(command: Command) -> Result<Child> {
    // PR_SET_PDEATHSIG follows the spawning THREAD, not just the process. Keep
    // the native spawn owner alive beyond short-lived installer/activation threads.
    type Request = (Command, std::sync::mpsc::SyncSender<std::io::Result<Child>>);
    static OWNER: OnceLock<std::sync::mpsc::Sender<Request>> = OnceLock::new();
    let owner = OWNER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Request>();
        let _ = std::thread::Builder::new()
            .name("local-ai-process-owner".into())
            .spawn(move || {
                while let Ok((mut command, result)) = rx.recv() {
                    let _ = result.send(command.spawn());
                }
            });
        tx
    });
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    owner
        .send((command, tx))
        .map_err(|_| anyhow!("local AI process owner unavailable"))?;
    rx.recv()
        .map_err(|_| anyhow!("local AI process owner stopped"))?
        .context("spawn a local AI process")
}

/// Assign a spawned child to a process-wide Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The job handle is created once and held
/// for the whole process lifetime, so when this process exits — INCLUDING a hard
/// `TerminateProcess` (Task Manager, or an in-place upgrade that replaces the
/// exe) — the OS closes our last handle to the job and terminates every server
/// we put in it.
///
/// Without this, a force-killed/upgraded app orphans `llama-server` still
/// squatting :8080; the next launch's `ensure_servers` then sees the port
/// "reachable" and never relaunches, so local AI looks dead until the user hits
/// Settings → "Install local AI" (the only path that force-frees the port).
/// Best-effort: any Win32 failure is logged and the child behaves as before.
#[cfg(windows)]
pub(crate) fn assign_to_lifetime_job_checked(child: &Child) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // Raw handle stored as usize so the OnceLock is Send+Sync. 0 = unavailable.
    static JOB: OnceLock<usize> = OnceLock::new();
    let raw = *JOB.get_or_init(|| unsafe {
        let handle = match CreateJobObjectW(None, windows::core::PCWSTR::null()) {
            Ok(h) => h,
            Err(e) => {
                log::warn!("CreateJobObject failed: {e}; local-AI servers may orphan on kill");
                return 0;
            }
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Err(e) = SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of!(info).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) {
            log::warn!("SetInformationJobObject failed: {e}; local-AI servers may orphan on kill");
            return 0;
        }
        handle.0 as usize
    });
    if raw == 0 {
        bail!("Windows lifetime Job Object is unavailable");
    }
    let job = HANDLE(raw as *mut std::ffi::c_void);
    let proc = HANDLE(child.as_raw_handle());
    unsafe {
        AssignProcessToJobObject(job, proc)
            .map_err(|e| anyhow!("AssignProcessToJobObject failed: {e}"))?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn assign_to_lifetime_job(child: &Child) {
    if let Err(err) = assign_to_lifetime_job_checked(child) {
        log::warn!("{err:#}");
    }
}

/// Run a hidden command to completion, returning its exit status.
fn launch_hidden_wait(exe: &str, args: &[&str]) -> Result<std::process::ExitStatus> {
    spawn_hidden(exe, args)?
        .wait()
        .with_context(|| format!("wait {exe}"))
}

/// Run a command and capture its output (used for short queries: nvidia-smi,
/// curl version/JSON, readiness probes).
pub(super) fn run_capture(exe: &str, args: &[&str]) -> Result<std::process::Output> {
    hidden_command(exe, args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("run {exe}"))
}

#[cfg(test)]
fn completion_has_choice(http_success: bool, body: &str) -> bool {
    http_success && llama_reply_has_text_content(body)
}

#[cfg(test)]
fn expected_model_is_ready(
    models_http_success: bool,
    models_body: &str,
    expected: &str,
    completion_http_success: bool,
    completion_body: &str,
) -> bool {
    models_list_expected_model(models_http_success, models_body, expected)
        && completion_has_choice(completion_http_success, completion_body)
}

#[cfg(test)]
fn llama_reply_has_text_content(body: &str) -> bool {
    let Ok(reply) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let Some(content) = reply
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    !content.trim().is_empty()
}

#[cfg(test)]
fn github_assets(repo: &str) -> Result<Vec<GhAsset>> {
    let prefix = if repo == WHISPER_REPO {
        "whisper-"
    } else {
        "llama-"
    };
    Ok(github_build_release(repo, |assets| {
        assets.iter().any(|a| a.name.starts_with(prefix))
    })?
    .assets)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod linux_asset_picker_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn mock_asset(name: &str) -> GhAsset {
        GhAsset {
            name: name.to_string(),
            browser_download_url: format!(
                "https://github.com/ggml-org/llama.cpp/releases/download/b11793/{name}"
            ),
            size: 1_000_000,
        }
    }

    #[test]
    fn test_linux_pick_llama_cpu_when_no_gpu() {
        let assets = vec![
            mock_asset("llama-b11793-bin-ubuntu-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-arm64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-vulkan-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"),
            mock_asset("cudart-llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"),
        ];

        let pick_x64 = pick_llama_linux(&assets, GpuKind::None, "x64").unwrap();
        assert_eq!(pick_x64.version, None);
        assert!(pick_x64
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-x64.tar.gz"));
        assert!(pick_x64.cudart_url.is_none());

        let pick_arm64 = pick_llama_linux(&assets, GpuKind::None, "arm64").unwrap();
        assert_eq!(pick_arm64.version, None);
        assert!(pick_arm64
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-arm64.tar.gz"));
        assert!(pick_arm64.cudart_url.is_none());
    }

    #[test]
    fn test_linux_pick_llama_cuda_highest_version_with_matching_cudart() {
        let assets = vec![
            mock_asset("llama-b11793-bin-ubuntu-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-cuda-12.8-x64.tar.gz"),
            mock_asset("cudart-llama-b11793-bin-ubuntu-cuda-12.8-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"),
            mock_asset("cudart-llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"),
        ];

        let pick = pick_llama_linux(&assets, GpuKind::Nvidia, "x64").unwrap();
        assert_eq!(pick.version.as_deref(), Some("13.4"));
        assert!(pick
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"));
        assert!(pick
            .cudart_url
            .unwrap()
            .ends_with("cudart-llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"));
    }

    #[test]
    fn test_linux_pick_llama_cuda_skips_when_cudart_missing() {
        let assets = vec![
            mock_asset("llama-b11793-bin-ubuntu-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-cuda-12.8-x64.tar.gz"),
            mock_asset("cudart-llama-b11793-bin-ubuntu-cuda-12.8-x64.tar.gz"),
            // 13.4 has NO matching cudart
            mock_asset("llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"),
        ];

        let pick = pick_llama_linux(&assets, GpuKind::Nvidia, "x64").unwrap();
        assert_eq!(pick.version.as_deref(), Some("12.8"));
        assert!(pick
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-cuda-12.8-x64.tar.gz"));
    }

    #[test]
    fn test_linux_pick_llama_cuda_falls_to_cpu_when_no_cudart_matches() {
        let assets = vec![
            mock_asset("llama-b11793-bin-ubuntu-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-cuda-13.4-x64.tar.gz"),
        ];

        let pick = pick_llama_linux(&assets, GpuKind::Nvidia, "x64").unwrap();
        assert_eq!(pick.version, None);
        assert!(pick
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-x64.tar.gz"));
    }

    #[test]
    fn test_linux_pick_llama_vulkan_for_other() {
        let assets = vec![
            mock_asset("llama-b11793-bin-ubuntu-x64.tar.gz"),
            mock_asset("llama-b11793-bin-ubuntu-vulkan-x64.tar.gz"),
        ];

        let pick = pick_llama_linux(&assets, GpuKind::Other, "x64").unwrap();
        assert_eq!(pick.version.as_deref(), Some("Vulkan"));
        assert!(pick
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-vulkan-x64.tar.gz"));
        assert!(pick.cudart_url.is_none());
    }

    #[test]
    fn test_linux_pick_llama_vulkan_falls_to_cpu_when_missing() {
        let assets = vec![mock_asset("llama-b11793-bin-ubuntu-arm64.tar.gz")];

        let pick = pick_llama_linux(&assets, GpuKind::Other, "arm64").unwrap();
        assert_eq!(pick.version, None);
        assert!(pick
            .build_url
            .ends_with("llama-b11793-bin-ubuntu-arm64.tar.gz"));
    }

    #[test]
    fn test_linux_pick_whisper_native_cpu() {
        let assets = vec![
            mock_asset("whisper-bin-ubuntu-x64.tar.gz"),
            mock_asset("whisper-bin-ubuntu-arm64.tar.gz"),
        ];

        let (url_x64, _) = pick_whisper_linux(&assets, "x64").unwrap();
        assert!(url_x64.ends_with("whisper-bin-ubuntu-x64.tar.gz"));

        let (url_arm64, _) = pick_whisper_linux(&assets, "arm64").unwrap();
        assert!(url_arm64.ends_with("whisper-bin-ubuntu-arm64.tar.gz"));
    }

    #[test]
    fn test_linux_archive_link_target_safety() {
        assert!(archive_link_target_is_safe("libllama.so", "libllama.so.0"));
        assert!(archive_link_target_is_safe(
            "lib/libllama.so",
            "libllama.so.0"
        ));
        assert!(archive_link_target_is_safe(
            "lib/libllama.so",
            "../lib/libllama.so.0"
        ));

        assert!(!archive_link_target_is_safe("libllama.so", "../escape"));
        assert!(!archive_link_target_is_safe(
            "lib/libllama.so",
            "../../escape"
        ));
        assert!(!archive_link_target_is_safe("libllama.so", "/etc/passwd"));
        assert!(!archive_link_target_is_safe("libllama.so", "C:\\escape"));

        assert!(!archive_link_target_is_safe("libllama.so", ".. "));
        assert!(!archive_link_target_is_safe("libllama.so", "..."));
    }

    #[test]
    fn test_linux_tar_verbose_listing_validation() {
        let valid_listing = "\
-rwxr-xr-x 0/0 12345 2024-01-01 00:00 llama-server
-rw-r--r-- 0/0  5432 2024-01-01 00:00 libllama.so.0.0.1
lrwxrwxrwx 0/0     0 2024-01-01 00:00 libllama.so.0 -> libllama.so.0.0.1
lrwxrwxrwx 0/0     0 2024-01-01 00:00 libllama.so -> libllama.so.0
";
        assert!(validate_tar_links(valid_listing).is_ok());

        let invalid_symlink_listing = "\
-rwxr-xr-x 0/0 12345 2024-01-01 00:00 llama-server
lrwxrwxrwx 0/0     0 2024-01-01 00:00 libllama.so -> ../../etc/shadow
";
        assert!(validate_tar_links(invalid_symlink_listing).is_err());

        let unparseable_link = "\
lrwxrwxrwx 0/0     0 2024-01-01 00:00 mysterious-link-entry
";
        assert!(validate_tar_links(unparseable_link).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_parent_watcher_terminates_process_group_on_pipe_eof() {
        let mut cmd = hidden_command("/bin/sh", &["-c", "/bin/sleep 60 & /bin/sleep 60"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = spawn_owned(&mut cmd).unwrap();
        let pid = child.id();
        assert!(pid_is_alive(pid));

        // Simulate kernel closing the parent's pipe write-end on SIGKILL
        // without sending the normal shutdown cancel token.
        let watcher = macos_watchers().lock().remove(&pid).unwrap();
        drop(watcher.stdin);

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut child_exited = false;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                child_exited = true;
            }
            let pgid_alive = unsafe { libc::kill(-(pid as libc::pid_t), 0) == 0 };
            if child_exited && !pgid_alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut watcher_child = watcher.child;
        let _ = watcher_child.wait();
        if !child_exited {
            let _ = child.kill();
        }
        let _ = child.wait();
        assert!(
            child_exited,
            "child must exit promptly when parent watcher pipe hits EOF"
        );
        assert_ne!(
            unsafe { libc::kill(-(pid as libc::pid_t), 0) },
            0,
            "entire child process group must be terminated on parent death"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_parent_watcher_exits_cleanly_on_normal_terminate() {
        let mut cmd = hidden_command("/bin/sleep", &["60"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = spawn_owned(&mut cmd).unwrap();
        let pid = child.id();
        assert!(macos_watchers().lock().contains_key(&pid));
        terminate_child_tree(child);
        assert!(!macos_watchers().lock().contains_key(&pid));
        assert!(!pid_is_alive(pid));
    }
}
