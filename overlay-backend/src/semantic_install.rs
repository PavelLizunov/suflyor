//! On-demand installation of the text-only semantic classifier.

use crate::local_ai::{self, Progress};
use crate::semantic_engine::{
    gguf_patch::{patch_with_cancel, sidecar_path, Verification},
    models::ModelTier,
};
use anyhow::{bail, ensure, Context, Result};
use parking_lot::Mutex;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MODEL_DIR: &str = "semantic-t-decision";
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct InstalledModel {
    pub model: PathBuf,
    pub patched_sha256: String,
}

#[derive(Debug, Clone)]
pub enum InstallStatus {
    NotInstalled,
    NeedsVerification,
    Installed(InstalledModel),
}

fn tier_dir(root: &Path, tier: ModelTier) -> PathBuf {
    root.join(match tier {
        ModelTier::Small => "0.8b",
        ModelTier::Large => "2b",
    })
}

fn status_at(root: &Path, tier: ModelTier) -> InstallStatus {
    let spec = tier.spec();
    let model = tier_dir(root, tier).join(spec.patched_file);
    if !model.is_file() {
        return InstallStatus::NotInstalled;
    }
    match Verification::load(&model) {
        Some(record)
            if record.model_tier == Some(tier)
                && record.patched_sha256 == spec.patched_sha256
                && record.matches_file(&model) =>
        {
            InstallStatus::Installed(InstalledModel {
                model,
                patched_sha256: record.patched_sha256,
            })
        }
        _ => InstallStatus::NeedsVerification,
    }
}

pub fn status(tier: ModelTier) -> InstallStatus {
    crate::paths::speech_model_dir(MODEL_DIR)
        .map_or(InstallStatus::NotInstalled, |root| status_at(&root, tier))
}

/// Resolve a candidate independent of its receipt. Startup checks the pinned
/// digest before it trusts the candidate, rebuilding a missing or stale receipt.
pub fn installed_model_candidate(tier: ModelTier) -> Option<InstalledModel> {
    let root = crate::paths::speech_model_dir(MODEL_DIR)?;
    let spec = tier.spec();
    let model = tier_dir(&root, tier).join(spec.patched_file);
    let metadata = fs::metadata(&model).ok()?;
    (metadata.is_file() && metadata.len() == spec.patched_size).then(|| InstalledModel {
        model,
        patched_sha256: spec.patched_sha256.into(),
    })
}

pub fn resolve_llama_server() -> Option<PathBuf> {
    local_ai::find_exe(
        &local_ai::default_root().join("llama.cpp"),
        "llama-server.exe",
    )
}

/// Run on a worker thread. The final tier directory only appears after model and receipt are ready.
pub fn install(
    tier: ModelTier,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
) -> Result<InstalledModel> {
    let root = crate::paths::speech_model_dir(MODEL_DIR)
        .context("semantic model directory unavailable")?;
    let _guard = INSTALL_LOCK
        .try_lock()
        .context("semantic model operation already running")?;
    let check_cancel = || {
        ensure!(
            !cancel.load(Ordering::Relaxed),
            "semantic model installation cancelled"
        );
        Ok(())
    };
    check_cancel()?;
    if let InstallStatus::Installed(installed) = status_at(&root, tier) {
        return Ok(installed);
    }

    fs::create_dir_all(&root)?;
    let staging = tempfile::Builder::new()
        .prefix(".semantic-")
        .tempdir_in(&root)?;
    let spec = tier.spec();
    let source = staging.path().join(spec.source_file);
    let ready = staging.path().join("ready");
    fs::create_dir(&ready)?;
    progress(Progress::Step("Downloading semantic model".into()));
    if local_ai::curl_resumable(
        spec.source_url,
        &source,
        spec.source_size,
        "T-Decision",
        cancel,
        progress,
    )
    .is_err()
    {
        check_cancel()?;
        bail!("semantic model download failed");
    }
    ensure!(
        fs::metadata(&source)?.len() == spec.source_size,
        "semantic model download size mismatch"
    );
    progress(Progress::Step(
        "Verifying and preparing semantic model".into(),
    ));
    let patched_sha256 = patch_with_cancel(
        &source,
        &ready.join(spec.patched_file),
        spec.source_sha256,
        check_cancel,
    )?;
    ensure!(
        patched_sha256 == spec.patched_sha256,
        "unexpected patched semantic model checksum"
    );
    fs::remove_file(source)?;
    check_cancel()?;

    let destination = tier_dir(&root, tier);
    remove_tier(&destination, spec.patched_file)?;
    fs::rename(ready, &destination).context("publish verified semantic model")?;
    Ok(InstalledModel {
        model: destination.join(spec.patched_file),
        patched_sha256,
    })
}

pub fn uninstall(tier: ModelTier) -> Result<()> {
    let _guard = INSTALL_LOCK
        .try_lock()
        .context("semantic model operation already running")?;
    if let Some(root) = crate::paths::speech_model_dir(MODEL_DIR) {
        remove_tier(&tier_dir(&root, tier), tier.spec().patched_file)?;
    }
    Ok(())
}

fn remove_tier(directory: &Path, file_name: &str) -> Result<()> {
    match fs::symlink_metadata(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => bail!("semantic model destination is not a regular directory"),
    }
    let model = directory.join(file_name);
    let sidecar = sidecar_path(&model);
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        ensure!(
            path == model || path == sidecar,
            "unexpected file in semantic model directory"
        );
        ensure!(
            entry.file_type()?.is_file(),
            "unexpected semantic model file type"
        );
    }
    for file in [model, sidecar] {
        match fs::remove_file(file) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    fs::remove_dir(directory)?;
    Ok(())
}
