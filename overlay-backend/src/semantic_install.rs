//! On-demand installation of the text-only semantic classifier.

use crate::local_ai::{self, Progress};
use crate::semantic_engine::{
    gguf_patch::{patch_download, sidecar_path, Verification},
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
    let source = tempfile::NamedTempFile::new_in(staging.path())?;
    let ready = staging.path().join("ready");
    fs::create_dir(&ready)?;
    progress(Progress::Step("Downloading semantic model".into()));
    if local_ai::curl_resumable(
        spec.source_url,
        source.path(),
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
        source.as_file().metadata()?.len() == spec.source_size,
        "semantic model download size mismatch"
    );
    progress(Progress::Step(
        "Verifying and preparing semantic model".into(),
    ));
    let output = ready.join(spec.patched_file);
    let patched_sha256 = patch_download(
        source,
        &output,
        spec.source_sha256,
        spec.patched_sha256,
        check_cancel,
    )?;
    ensure!(
        fs::metadata(&output)?.len() == spec.patched_size,
        "unexpected patched semantic model size"
    );
    check_cancel()?;

    let destination = tier_dir(&root, tier);
    publish_tier(staging, &destination, spec.patched_file)?;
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

fn managed_tier_exists(directory: &Path, file_name: &str) -> Result<bool> {
    match fs::symlink_metadata(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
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
    Ok(true)
}

/// Keep the previous model and receipt together until the replacement has
/// actually been published. All renames are within the same filesystem.
fn publish_tier(staging: tempfile::TempDir, destination: &Path, file_name: &str) -> Result<()> {
    let previous = staging.path().join("previous");
    let had_previous = managed_tier_exists(destination, file_name)?;
    if had_previous {
        fs::rename(destination, &previous).context("stage previous semantic model")?;
    }
    if let Err(error) = fs::rename(staging.path().join("ready"), destination) {
        if had_previous && fs::rename(&previous, destination).is_err() {
            let _ = staging.keep();
            bail!("semantic model rollback failed, previous model retained in staging");
        }
        return Err(error).context("publish verified semantic model");
    }
    Ok(())
}

fn remove_tier(directory: &Path, file_name: &str) -> Result<()> {
    if !managed_tier_exists(directory, file_name)? {
        return Ok(());
    }
    let model = directory.join(file_name);
    let sidecar = sidecar_path(&model);
    for file in [model, sidecar] {
        match fs::remove_file(file) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    fs::remove_dir(directory)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn failed_publication_restores_model_and_receipt_and_rejects_unmanaged_files() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("tier");
        let name = "model.gguf";
        let model = live.join(name);
        fs::create_dir(&live).unwrap();
        fs::write(&model, b"previous").unwrap();
        fs::write(sidecar_path(&model), b"receipt").unwrap();

        // Missing ready directory simulates a failed final rename.
        let staging = tempfile::tempdir_in(root.path()).unwrap();
        assert!(publish_tier(staging, &live, name).is_err());
        assert_eq!(fs::read(&model).unwrap(), b"previous");
        assert_eq!(fs::read(sidecar_path(&model)).unwrap(), b"receipt");

        let staging = tempfile::tempdir_in(root.path()).unwrap();
        fs::create_dir(staging.path().join("ready")).unwrap();
        fs::write(live.join("keep"), b"external").unwrap();
        assert!(publish_tier(staging, &live, name).is_err());
        assert_eq!(fs::read(&model).unwrap(), b"previous");
        assert_eq!(fs::read(live.join("keep")).unwrap(), b"external");
    }
}
