//! Windows and Linux x86_64 NeMo-Speech.cpp V3 diarization runner.
//! Spawns the native CLI out-of-process without linking runtime code into the host.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::persistence::DiarSegment;

pub const MODEL_ID: &str = "nemotron-3-diarization/q8_0@f667ed73aee57d40cc39428eb768b4fd87a0a29e";
pub const MODEL_SIZE: u64 = 107_012_128;
pub const MODEL_SHA256: &str = "08456d9e22cd9a323c0364d98375f3746d6e68507ebb705cd46438c534c7a3a1";
pub const MODEL_URL: &str = "https://huggingface.co/nvidia/Nemotron-3-Diarization/resolve/f667ed73aee57d40cc39428eb768b4fd87a0a29e/Nemotron-3-Diarization.q8_0.gguf";
pub const MAX_RTTM_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_RUN_TIME: Duration = Duration::from_secs(3 * 60 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MODEL_LABEL: &str = "Nemotron-3-Diarization";
#[cfg(windows)]
const RUNTIME_LABEL: &str = "Nemotron runtime";
#[cfg(any(windows, test))]
pub const WINDOWS_RUNTIME_URL: &str = "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.2.0/nemo-speech-0.2.0-windows-x86_64-cuda.zip";
#[cfg(any(windows, test))]
pub const WINDOWS_RUNTIME_SIZE: u64 = 102_183_465;
#[cfg(any(windows, test))]
pub const WINDOWS_RUNTIME_SHA256: &str =
    "9ffe5e842c39a7d3211f3b2c3b3aa1bca8c0b2455d96d961ed5f22ec5108f98d";
#[cfg(windows)]
const WINDOWS_RUNTIME_ARCHIVE_ROOT: &str = "nemo-speech-0.2.0-windows-x86_64-cuda";

static INSTALL_BUSY: AtomicBool = AtomicBool::new(false);

// UI availability must stay cheap. Remember a rejected GGUF until it is
// replaced or an explicit reinstall verifies it. Never remove user files on
// a read error or while another worker may be publishing a replacement.
static REJECTED_MODEL: std::sync::Mutex<Option<(PathBuf, Option<std::time::SystemTime>)>> =
    std::sync::Mutex::new(None);

fn model_present(path: &Path, size: u64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file()
        && meta.len() == size
        && !REJECTED_MODEL
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|(rejected, modified)| {
                rejected == path && *modified == meta.modified().ok()
            })
}

/// Native runtime packages are available on Windows and Linux x86_64.
#[must_use]
pub fn supported() -> bool {
    cfg!(all(
        any(windows, target_os = "linux"),
        target_arch = "x86_64"
    ))
}

/// Expected path to the downloaded Nemotron GGUF model.
#[must_use]
pub fn model_path() -> Option<PathBuf> {
    crate::paths::speech_model_dir("diar").map(|d| {
        d.join("nemotron-v3")
            .join("Nemotron-3-Diarization.q8_0.gguf")
    })
}

/// Directory for the on-demand Nemotron runtime under selected speech model storage.
#[must_use]
pub fn managed_runtime_dir() -> Option<PathBuf> {
    crate::paths::speech_model_dir("diar").map(|d| d.join("nemotron-v3").join("runtime"))
}

fn runtime_exe_name() -> &'static str {
    if cfg!(windows) {
        "nemo-speech.exe"
    } else {
        "nemo-speech"
    }
}

fn runtime_complete(exe: &Path) -> bool {
    if !exe.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        let Some(bin_dir) = exe.parent() else {
            return false;
        };
        if !bin_dir.join("ggml-cpu.dll").is_file() || !bin_dir.join("ggml-cuda.dll").is_file() {
            return false;
        }
    }
    true
}

fn resolve_runtime_path(managed_dir: Option<&Path>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    let name = runtime_exe_name();
    let managed = managed_dir.map(|d| d.join("bin").join(name));
    if let Some(ref path) = managed {
        if runtime_complete(path) {
            return Some(path.clone());
        }
    }
    if let Some(parent) = exe_dir {
        let bundled = parent.join("nemotron").join("bin").join(name);
        if runtime_complete(&bundled) {
            return Some(bundled);
        }
        if cfg!(windows) {
            let legacy = parent.join(name);
            if runtime_complete(&legacy) {
                return Some(legacy);
            }
        }
        if !cfg!(windows) {
            return Some(bundled);
        }
    }
    managed
}

/// Path to the on-demand managed runtime, falling back to an existing staged
/// runtime sibling to `current_exe` (for Linux/Omarchy or pre-0.41.0 upgrades).
#[must_use]
pub fn runtime_path() -> Option<PathBuf> {
    let managed = managed_runtime_dir();
    let exe = std::env::current_exe().ok();
    let exe_dir = exe.as_deref().and_then(Path::parent);
    resolve_runtime_path(managed.as_deref(), exe_dir)
}

/// Fast presence check. The worker validates the actual digest before use.
#[must_use]
pub fn installed() -> bool {
    let Some(path) = model_path() else {
        return false;
    };
    if !model_present(&path, MODEL_SIZE) {
        return false;
    }
    let Some(runtime) = runtime_path() else {
        return false;
    };
    runtime_complete(&runtime)
}

/// Verify exact file size and SHA-256 digest without removing the file.
fn verify_model_file(path: &Path) -> Result<()> {
    verify_model_pin(path, MODEL_SIZE, MODEL_SHA256)
}

fn verify_model_pin(path: &Path, size: u64, digest: &str) -> Result<()> {
    let meta = std::fs::metadata(path).context("read model metadata")?;
    if !meta.is_file() || meta.len() != size {
        bail!(
            "Nemotron model size mismatch: expected {size}, got {}",
            meta.len()
        );
    }
    let got = crate::local_ai::sha256_hex_of(path).context("read model to verify digest")?;
    let mut rejected = REJECTED_MODEL.lock().unwrap_or_else(|p| p.into_inner());
    if !got.eq_ignore_ascii_case(digest) {
        *rejected = Some((path.to_owned(), meta.modified().ok()));
        bail!("Nemotron model digest mismatch; reinstall the model");
    }
    *rejected = None;
    Ok(())
}

#[cfg(any(windows, test))]
fn prune_unneeded_runtime_dirs(root: &Path) {
    for rel in ["include", "lib", "share/doc"] {
        let dir = root.join(rel);
        if dir.is_dir() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(windows)]
fn ensure_runtime_installed(
    dest_dir: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(crate::diar_install::DiarProgress),
) -> Result<()> {
    if runtime_path().is_some_and(|p| runtime_complete(&p)) {
        return Ok(());
    }
    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }
    let runtime_dir = managed_runtime_dir().context("Nemotron runtime path unavailable")?;
    std::fs::create_dir_all(dest_dir).with_context(|| format!("create {}", dest_dir.display()))?;

    let zip = dest_dir.join("nemo-speech-windows-cuda.zip.download");
    let _ = std::fs::remove_file(&zip);

    on(crate::diar_install::DiarProgress::Downloading(
        RUNTIME_LABEL.to_string(),
    ));
    if let Err(err) = crate::download::curl_download(WINDOWS_RUNTIME_URL, &zip) {
        on(crate::diar_install::DiarProgress::ModelFailed(
            RUNTIME_LABEL.to_string(),
        ));
        return Err(err).context("download Nemotron runtime");
    }

    if cancel.load(Ordering::Acquire) {
        let _ = std::fs::remove_file(&zip);
        bail!("отменено");
    }

    on(crate::diar_install::DiarProgress::Verifying(
        RUNTIME_LABEL.to_string(),
    ));
    let meta = match std::fs::metadata(&zip) {
        Ok(m) => m,
        Err(e) => {
            let _ = std::fs::remove_file(&zip);
            on(crate::diar_install::DiarProgress::ModelFailed(
                RUNTIME_LABEL.to_string(),
            ));
            return Err(e).context("read metadata of downloaded Nemotron runtime");
        }
    };
    if meta.len() != WINDOWS_RUNTIME_SIZE {
        let _ = std::fs::remove_file(&zip);
        on(crate::diar_install::DiarProgress::ModelFailed(
            RUNTIME_LABEL.to_string(),
        ));
        bail!(
            "размер рантайма Nemotron не совпал: ожидался {WINDOWS_RUNTIME_SIZE}, получен {}",
            meta.len()
        );
    }

    if let Err(err) = crate::download::verify_sha256(&zip, WINDOWS_RUNTIME_SHA256, RUNTIME_LABEL) {
        on(crate::diar_install::DiarProgress::ModelFailed(
            RUNTIME_LABEL.to_string(),
        ));
        return Err(err);
    }

    let stage = tempfile::Builder::new()
        .prefix("nemotron-runtime-stage-")
        .tempdir_in(dest_dir)
        .context("create Nemotron runtime staging directory")?;
    let extract_res = crate::local_ai::extract_zip(&zip, stage.path());
    let _ = std::fs::remove_file(&zip);
    if let Err(err) = extract_res {
        on(crate::diar_install::DiarProgress::ModelFailed(
            RUNTIME_LABEL.to_string(),
        ));
        return Err(err).context("extract Nemotron runtime");
    }

    let unpacked = stage.path().join(WINDOWS_RUNTIME_ARCHIVE_ROOT);
    for required in [
        "bin/nemo-speech.exe",
        "bin/ggml-cpu.dll",
        "bin/ggml-cuda.dll",
        "share/licenses/nemo-speech/LICENSE",
    ] {
        if !unpacked.join(required).is_file() {
            on(crate::diar_install::DiarProgress::ModelFailed(
                RUNTIME_LABEL.to_string(),
            ));
            bail!("Nemotron runtime archive is missing {required}");
        }
    }
    prune_unneeded_runtime_dirs(&unpacked);

    if runtime_dir.exists() {
        std::fs::remove_dir_all(&runtime_dir)
            .with_context(|| format!("replace {}", runtime_dir.display()))?;
    }
    std::fs::rename(&unpacked, &runtime_dir).context("commit Nemotron runtime")?;
    Ok(())
}

/// Install the Nemotron diarization model (and on Windows, download the pinned
/// runtime on demand if it is not already present).
/// Verifies size and SHA-256 before committing and reuses verified existing files.
pub fn install(cancel: &AtomicBool, on: &dyn Fn(crate::diar_install::DiarProgress)) -> Result<()> {
    let _guard = crate::diar_install::try_acquire_install(&INSTALL_BUSY)?;

    let dest = model_path().context("Nemotron model path unavailable")?;
    let dest_dir = dest.parent().context("model directory unavailable")?;
    std::fs::create_dir_all(dest_dir).with_context(|| format!("create {}", dest_dir.display()))?;

    #[cfg(windows)]
    ensure_runtime_installed(dest_dir, cancel, on)?;

    #[cfg(not(windows))]
    {
        let Some(runtime) = runtime_path() else {
            bail!("Nemotron runtime unavailable");
        };
        if !runtime_complete(&runtime) {
            bail!("Nemotron runtime unavailable");
        }
    }

    if dest.is_file() && verify_model_file(&dest).is_ok() {
        on(crate::diar_install::DiarProgress::AlreadyInstalled(
            MODEL_LABEL.to_string(),
        ));
        on(crate::diar_install::DiarProgress::AllInstalled);
        return Ok(());
    }

    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }

    let tmp = dest_dir.join("Nemotron-3-Diarization.q8_0.gguf.download");
    let _ = std::fs::remove_file(&tmp);

    on(crate::diar_install::DiarProgress::Downloading(
        MODEL_LABEL.to_string(),
    ));
    if let Err(err) = crate::download::curl_download(MODEL_URL, &tmp) {
        on(crate::diar_install::DiarProgress::ModelFailed(
            MODEL_LABEL.to_string(),
        ));
        return Err(err).context("download Nemotron model");
    }

    if cancel.load(Ordering::Acquire) {
        let _ = std::fs::remove_file(&tmp);
        bail!("отменено");
    }

    on(crate::diar_install::DiarProgress::Verifying(
        MODEL_LABEL.to_string(),
    ));
    let meta = match std::fs::metadata(&tmp) {
        Ok(m) => m,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            on(crate::diar_install::DiarProgress::ModelFailed(
                MODEL_LABEL.to_string(),
            ));
            return Err(e).context("read metadata of downloaded model");
        }
    };
    if meta.len() != MODEL_SIZE {
        let _ = std::fs::remove_file(&tmp);
        on(crate::diar_install::DiarProgress::ModelFailed(
            MODEL_LABEL.to_string(),
        ));
        bail!(
            "размер модели Nemotron не совпал: ожидался {MODEL_SIZE}, получен {}",
            meta.len()
        );
    }

    if let Err(err) = crate::download::verify_sha256(&tmp, MODEL_SHA256, MODEL_LABEL) {
        on(crate::diar_install::DiarProgress::ModelFailed(
            MODEL_LABEL.to_string(),
        ));
        return Err(err);
    }

    #[cfg(windows)]
    if dest.exists() {
        std::fs::remove_file(&dest)?;
    }
    std::fs::rename(&tmp, &dest)
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
        .with_context(|| "commit Nemotron model")?;
    *REJECTED_MODEL.lock().unwrap_or_else(|p| p.into_inner()) = None;

    on(crate::diar_install::DiarProgress::AllInstalled);
    Ok(())
}

struct ChildGuard {
    child: std::process::Child,
    reaped: bool,
}

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self {
            child,
            reaped: false,
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        if self.reaped {
            return Ok(None);
        }
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            #[cfg(target_os = "linux")]
            {
                let pid = self.child.id() as libc::pid_t;
                if pid > 1 {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
                let _ = self.child.kill();
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = self.child.kill();
            }
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

enum PassOutcome {
    Success,
    Failed(std::process::ExitStatus),
    Canceled,
    TimedOut,
}

fn run_pass(
    exe: &Path,
    wav: &Path,
    model: &Path,
    rttm: &Path,
    device: &str,
    cancel: &AtomicBool,
) -> Result<PassOutcome> {
    let data_dir = crate::paths::data_root().context("data root unavailable")?;
    let _ = crate::paths::ensure_private_dir(&data_dir);
    let log_path = data_dir.join("nemotron-diar.log");
    let err_file = crate::paths::open_private_append(&log_path)
        .with_context(|| format!("open {}", log_path.display()))?;

    let mut cmd = Command::new(exe);
    cmd.arg("diarize")
        .arg(wav)
        .arg("--verbose")
        .arg("--device")
        .arg(device)
        .args([
            "--preset",
            "v3-offline",
            "--format",
            "rttm",
            "--recording-id",
            "suflyor",
            "--output",
        ])
        .arg(rttm)
        .arg("--model")
        .arg(model)
        .env(
            "GGML_BACKEND_DL_PATH",
            if cfg!(windows) {
                exe.parent().unwrap_or(Path::new(".")).to_path_buf()
            } else {
                exe.parent().unwrap_or(Path::new(".")).join("../lib")
            },
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(err_file));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    crate::download::no_window(&mut cmd);

    let child = cmd.spawn().context("spawn Nemotron runtime")?;
    #[cfg(windows)]
    crate::local_ai::assign_to_lifetime_job(&child);
    let mut guard = ChildGuard::new(child);
    let started = Instant::now();

    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(PassOutcome::Canceled);
        }
        if let Some(status) = guard.try_wait().context("wait for Nemotron")? {
            if status.success() {
                return Ok(PassOutcome::Success);
            }
            return Ok(PassOutcome::Failed(status));
        }
        if started.elapsed() > MAX_RUN_TIME {
            return Ok(PassOutcome::TimedOut);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Diarize the given audio WAV using the native NeMo-Speech CLI.
/// Checks model size/digest before execution, attempts CUDA with CPU fallback on failure,
/// enforces execution timeout and cancellation polling, and parses output RTTM.
pub fn diarize(
    wav: &Path,
    duration_ms: i64,
    cancel: &AtomicBool,
) -> Result<(Vec<DiarSegment>, i64, String)> {
    if !wav.is_file() {
        bail!("audio recording unavailable");
    }

    let model = model_path().context("Nemotron model path unavailable")?;
    if !installed() {
        bail!("Nemotron model unavailable");
    }
    verify_model_file(&model)?;

    let exe = runtime_path().context("resolve Nemotron runtime path")?;
    if !exe.is_file() {
        bail!("Nemotron runtime unavailable");
    }

    let work = tempfile::tempdir().context("create private diarization workspace")?;
    let rttm = work.path().join("result.rttm");

    let first = run_pass(&exe, wav, &model, &rttm, "cuda:0", cancel)?;
    match first {
        PassOutcome::Success => {}
        PassOutcome::Canceled => {
            bail!("Nemotron canceled");
        }
        PassOutcome::TimedOut => {
            bail!("Nemotron timed out");
        }
        PassOutcome::Failed(status) => {
            if cancel.load(Ordering::Acquire) {
                bail!("Nemotron canceled");
            }
            log::warn!("Nemotron CUDA execution failed ({status}); retrying on CPU");
            let _ = std::fs::remove_file(&rttm);
            let second = run_pass(&exe, wav, &model, &rttm, "cpu", cancel)?;
            match second {
                PassOutcome::Success => {}
                PassOutcome::Canceled => bail!("Nemotron canceled"),
                PassOutcome::TimedOut => bail!("Nemotron timed out"),
                PassOutcome::Failed(cpu_status) => {
                    bail!("Nemotron CPU retry failed: {cpu_status}");
                }
            }
        }
    }

    let file = std::fs::File::open(&rttm).context("open Nemotron RTTM")?;
    let meta = file.metadata().context("read RTTM size")?;
    if meta.len() > MAX_RTTM_BYTES {
        bail!("RTTM too large");
    }

    let parsed = parse_rttm(BufReader::new(file), duration_ms)?;
    Ok((parsed.0, parsed.1, MODEL_ID.to_string()))
}

fn parse_rttm(reader: impl BufRead, duration_ms: i64) -> Result<(Vec<DiarSegment>, i64)> {
    if duration_ms <= 0 {
        bail!("invalid audio length");
    }
    let mut raw: Vec<(i64, i64, String)> = Vec::new();
    for line in reader.lines() {
        let line = line.context("read RTTM")?;
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() != 10 || fields[0] != "SPEAKER" || fields[1] != "suflyor" {
            bail!("invalid RTTM record");
        }
        let start: f64 = fields[3].parse().context("RTTM start")?;
        let length: f64 = fields[4].parse().context("RTTM duration")?;
        if !start.is_finite()
            || !length.is_finite()
            || start < 0.0
            || length <= 0.0
            || (start + length) * 1000.0 > duration_ms as f64 + 20.0
        {
            bail!("invalid RTTM segment");
        }
        let s = (start * 1000.0).round() as i64;
        let mut e = ((start + length) * 1000.0).round() as i64;
        if e > duration_ms {
            e = duration_ms;
        }
        if s >= e {
            bail!("RTTM segment too short");
        }
        raw.push((s, e, fields[7].to_string()));
    }
    if raw.is_empty() {
        bail!("no speakers detected");
    }
    raw.sort_by_key(|(start, end, _)| (*start, *end));
    let ids: BTreeSet<&str> = raw.iter().map(|(_, _, id)| id.as_str()).collect();
    if ids.len() > 8 {
        bail!("too many Nemotron speakers");
    }
    let mut map: BTreeMap<String, i32> = BTreeMap::new();
    let segments = raw
        .into_iter()
        .map(|(start_ms, end_ms, name)| {
            let next = map.len() as i32;
            let speaker = *map.entry(name).or_insert(next);
            DiarSegment {
                start_ms,
                end_ms,
                speaker,
            }
        })
        .collect();
    Ok((segments, map.len() as i64))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn same_size_digest_failure_enables_reinstall_without_removing_the_file() {
        let root = tempfile::tempdir().unwrap();
        let model = root.path().join("test.gguf");
        std::fs::write(&model, b"abc").unwrap();
        let expected = crate::local_ai::sha256_hex_of(&model).unwrap();
        std::fs::write(&model, b"abd").unwrap();
        assert!(model_present(&model, 3));
        assert!(verify_model_pin(&model, 3, &expected).is_err());
        assert!(!model_present(&model, 3));
        assert!(model.is_file());
        std::fs::write(&model, b"abc").unwrap();
        verify_model_pin(&model, 3, &expected).unwrap();
        assert!(model_present(&model, 3));
    }

    fn create_fake_runtime(bin_dir: &Path) -> PathBuf {
        std::fs::create_dir_all(bin_dir).unwrap();
        let exe = bin_dir.join(runtime_exe_name());
        std::fs::write(&exe, b"stub").unwrap();
        #[cfg(windows)]
        {
            std::fs::write(bin_dir.join("ggml-cpu.dll"), b"stub").unwrap();
            std::fs::write(bin_dir.join("ggml-cuda.dll"), b"stub").unwrap();
        }
        exe
    }

    #[test]
    fn runtime_resolution_prefers_managed_over_bundled_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let exe_dir = dir.path().join("install");
        let bundled = create_fake_runtime(&exe_dir.join("nemotron").join("bin"));

        assert_eq!(
            resolve_runtime_path(Some(&managed), Some(&exe_dir)),
            Some(bundled.clone())
        );

        let managed_exe = create_fake_runtime(&managed.join("bin"));
        assert_eq!(
            resolve_runtime_path(Some(&managed), Some(&exe_dir)),
            Some(managed_exe)
        );
    }

    #[test]
    fn prune_unneeded_runtime_dirs_keeps_bin_and_licenses() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("include/nemo_speech")).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::create_dir_all(root.join("share/doc/nemo-speech")).unwrap();
        std::fs::create_dir_all(root.join("share/licenses/nemo-speech")).unwrap();
        std::fs::write(root.join("bin/nemo-speech.exe"), b"exe").unwrap();
        std::fs::write(root.join("lib/nemo_speech_tts.lib"), b"lib").unwrap();
        std::fs::write(root.join("share/licenses/nemo-speech/LICENSE"), b"mit").unwrap();

        prune_unneeded_runtime_dirs(root);

        assert!(root.join("bin/nemo-speech.exe").is_file());
        assert!(root.join("share/licenses/nemo-speech/LICENSE").is_file());
        assert!(!root.join("include").exists());
        assert!(!root.join("lib").exists());
        assert!(!root.join("share/doc").exists());
    }
}
