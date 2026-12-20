//! Basalt release layout, existing user packs and resumable, verified installation.
use super::{
    Artifact, BasaltAdapter, EngineAdapter, EngineCatalog, EngineId, HardwareProfile, InstallPlan,
    ModelRecipe, PlanContext,
};
use crate::local_ai::{self as ai, Progress};
use anyhow::{bail, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};

fn bin(dir: &Path) -> PathBuf {
    dir.join("bin").join(if cfg!(windows) {
        "basalt.exe"
    } else {
        "basalt"
    })
}

fn existing_runtime() -> Option<PathBuf> {
    let parent = dirs::home_dir()?.join(".local/opt/basalt");
    ["v0.8.0", "v0.7.3", "v0.7.2", "v0.7.1"]
        .iter()
        .map(|v| parent.join(v))
        .find(|dir| bin(dir).is_file() && dir.join(".venv").is_dir())
}

pub(super) fn runtime_dir(root: &Path) -> PathBuf {
    let managed = root.join("basalt/runtime-v0.8.0");
    if bin(&managed).is_file() {
        return managed;
    }
    let unpacked = root.join("basalt");
    if bin(&unpacked).is_file() {
        return unpacked;
    }
    existing_runtime().unwrap_or(managed)
}

pub(super) fn library_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![dir.join("cuda-libs"), dir.join("bin")];
    // cuBLAS 13 Windows wheels place the two runtime DLLs under bin/<arch>.
    if cfg!(windows) {
        dirs.push(
            dir.join("cuda/nvidia/cu13/bin")
                .join(std::env::consts::ARCH),
        );
    }
    for base in ["nvidia/cu13", "nvidia/cublas"] {
        dirs.push(
            dir.join("cuda")
                .join(base)
                .join(if cfg!(windows) { "bin" } else { "lib" }),
        );
    }
    if let Some(runtime) = existing_runtime() {
        dirs.push(runtime.join("cuda-libs"));
    }
    dirs
}

pub(super) fn library_env(dir: &Path) -> Option<(std::ffi::OsString, std::ffi::OsString)> {
    let key = if cfg!(windows) {
        "PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let mut paths = library_dirs(dir);
    if let Some(old) = std::env::var_os(key) {
        paths.extend(std::env::split_paths(&old));
    }
    Some((key.into(), std::env::join_paths(paths).ok()?))
}

pub fn managed_pack(root: &Path, recipe: &ModelRecipe) -> PathBuf {
    root.join("basalt/models")
        .join(format!("{}.basalt", recipe.id))
}

/// Only discover data files. Never look in a model library for executables.
pub fn user_packs(root: &Path, library: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        library.to_owned(),
        library.join("Basalt"),
        root.join("basalt/models"),
    ];
    if let Some(data) = dirs::data_local_dir() {
        dirs.push(data.join("basalt/models"))
    }
    let mut seen = std::collections::HashSet::new();
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if pack_recipe(&path).is_some()
                && path.is_file()
                && seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone()))
            {
                found.push(path)
            }
        }
    }
    found.sort();
    found
}

pub fn pack_recipe(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if !name.ends_with(".basalt")
        || !name.contains("qwen4-35b-a3b")
        || name.contains("mxfp8")
        || name.starts_with("basalt-")
    {
        return None;
    }
    Some(if name.contains("swift") {
        "basalt-swift-qwen4-35b-a3b"
    } else {
        "basalt-qwen4-35b-a3b"
    })
}

fn download(a: &Artifact, dest: &Path, cancel: &AtomicBool, on: &dyn Fn(Progress)) -> Result<()> {
    ai::bail_if_cancelled(cancel)?;
    let remaining = a.bytes.saturating_sub(ai::file_len(dest));
    ai::ensure_disk_space(
        dest.parent().context("missing download directory")?,
        remaining,
        on,
    )?;
    ai::curl_resumable(&a.url, dest, a.bytes, &a.name, cancel, on)?;
    let hash = ai::sha256_hex_with_progress(dest, |done| {
        ai::bail_if_cancelled(cancel)?;
        if done % (64 << 20) == 0 || done == a.bytes {
            on(Progress::Bytes {
                label: "SHA-256".into(),
                done,
                total: a.bytes,
            });
        }
        Ok(())
    })?;
    if ai::file_len(dest) != a.bytes || !hash.eq_ignore_ascii_case(&a.sha256) {
        fs::remove_file(dest)?;
        bail!("Basalt checksum mismatch");
    }
    Ok(())
}

fn run_uv(tool: &Path, dir: &Path, args: &[&str], cancel: &AtomicBool) -> Result<()> {
    let mut cmd = Command::new(tool);
    crate::download::no_window(&mut cmd);
    cmd.current_dir(dir)
        .args(args)
        .env_remove("UV_PROJECT_ENVIRONMENT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = ai::spawn_owned(&mut cmd).context("Basalt needs uv")?;
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                bail!("Basalt uv setup failed")
            }
            return Ok(());
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || start.elapsed().as_secs() > 600 {
            ai::terminate_child_tree(child);
            ai::bail_if_cancelled(cancel)?;
            bail!("Basalt setup timeout")
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

fn setup_runtime(
    root: &Path,
    artifacts: &[Artifact],
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    let package = artifacts.first().context("missing Basalt release")?;
    let dir = runtime_dir(root);
    if !bin(&dir).is_file() {
        let parent = root.join("basalt");
        let archive = parent.join("runtime-v0.8.0.part");
        download(package, &archive, cancel, on)?;
        let stage = tempfile::tempdir_in(&parent)?;
        ai::extract_zip(&archive, stage.path())?;
        let unpacked = fs::read_dir(stage.path())?
            .flatten()
            .map(|e| e.path())
            .find(|p| bin(p).is_file() && p.join("uv.lock").is_file())
            .context("unexpected Basalt release layout")?;
        ai::bail_if_cancelled(cancel)?;
        fs::rename(unpacked, &dir)?;
        let _ = fs::remove_file(archive);
    }
    let status = super::run_basalt_doctor(root);
    if status.doctor_ok && status.isolated_venv_ready && status.cuda13_libs_available {
        return Ok(());
    }
    // Install tools inside the private runtime only. Never modify an adopted installation.
    if dir != root.join("basalt/runtime-v0.8.0") {
        bail!("Existing Basalt needs uv and CUDA 13 cuBLAS")
    }
    let staging = tempfile::tempdir_in(&dir)?;
    let uv = artifacts
        .iter()
        .find(|p| p.name.starts_with("uv-"))
        .context("missing uv release")?;
    let archive = staging.path().join("uv.archive");
    download(uv, &archive, cancel, on)?;
    ai::extract_zip(&archive, staging.path())?;
    let tool = if cfg!(windows) {
        staging.path().join("uv.exe")
    } else {
        staging
            .path()
            .join(uv.name.trim_end_matches(".tar.gz"))
            .join("uv")
    };
    // The release archive pins every Python dependency and wheel hash in uv.lock.
    run_uv(&tool, &dir, &["sync", "--frozen", "--no-dev"], cancel)?;
    if !status.cuda13_libs_available {
        let wheel = artifacts
            .iter()
            .find(|p| p.name.starts_with("nvidia_cublas-") && p.name.ends_with(".whl"))
            .context("CUDA 13 cuBLAS not available for this platform")?;
        let path = staging.path().join(&wheel.name);
        download(wheel, &path, cancel, on)?;
        run_uv(
            &tool,
            &dir,
            &[
                "pip",
                "install",
                "--no-index",
                "--no-deps",
                "--no-build",
                "--target",
                "cuda",
                path.to_str().context("invalid wheel path")?,
            ],
            cancel,
        )?;
    }
    let status = super::run_basalt_doctor(root);
    if !status.doctor_ok || !status.isolated_venv_ready || !status.cuda13_libs_available {
        bail!("Basalt needs CUDA 13 cuBLAS and uv")
    }
    Ok(())
}

/// Count only bytes that still need downloading, plus setup and extraction space.
pub fn space_needed(root: &Path, recipe: &ModelRecipe, runtime_only: bool) -> u64 {
    let target = managed_pack(root, recipe);
    let bytes = recipe.download_bytes();
    let needed = if runtime_only || ai::file_has_expected_size(&target, bytes) {
        0
    } else {
        bytes.saturating_sub(ai::file_len(&target.with_extension("basalt.part")))
    };
    let extra = if super::basalt_venv_python(root).is_file() {
        0
    } else {
        2_000_000_000
    };
    let raw = needed.saturating_add(extra);
    raw.saturating_add(raw / 10)
}

/// Keep rejected managed downloads out of discovery, without deleting data.
/// Only applies to the catalog's private target, never an imported user pack.
pub(super) fn quarantine(root: &Path, recipe: &ModelRecipe) -> Result<()> {
    let target = managed_pack(root, recipe);
    if target.is_file() {
        let rejected = tempfile::Builder::new()
            .prefix("rejected-")
            .tempdir_in(root.join("basalt/models"))?;
        fs::rename(&target, rejected.path().join("damaged.pack"))?;
        let _ = rejected.keep();
    }
    Ok(())
}

/// Exact candidates shown in the confirmation prompt. Never recursively
/// delete a folder in a model directory that may also contain user imports.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Quarantine(Vec<(PathBuf, u64, std::time::SystemTime)>);

impl Quarantine {
    pub fn bytes(&self) -> u64 {
        self.0
            .iter()
            .fold(0u64, |sum, (_, size, _)| sum.saturating_add(*size))
    }

    pub fn clear(&self, root: &Path) -> Result<u64> {
        if self != &quarantine_snapshot(root) {
            bail!("rejected downloads changed since review");
        }
        let mut freed = 0u64;
        for (file, size, modified) in &self.0 {
            let meta = fs::symlink_metadata(file)?;
            if !meta.is_file() || meta.len() != *size || meta.modified()? != *modified {
                bail!("rejected download changed since review");
            }
            fs::remove_file(file)?;
            freed = freed.saturating_add(*size);
            if let Some(dir) = file.parent() {
                // Nonempty directories belong to the user.
                let _ = fs::remove_dir(dir);
            }
        }
        Ok(freed)
    }
}

pub fn quarantine_snapshot(root: &Path) -> Quarantine {
    let basalt = root.join("basalt");
    let models = basalt.join("models");
    if ![&basalt, &models]
        .iter()
        .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
    {
        return Quarantine::default();
    }
    let Ok(entries) = fs::read_dir(models) else {
        return Quarantine::default();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("rejected-")
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        // quarantine() creates exactly one file with this fixed name.
        let file = entry.path().join("damaged.pack");
        let Ok(meta) = fs::symlink_metadata(&file) else {
            continue;
        };
        if meta.is_file() {
            if let Ok(stamp) = meta.modified() {
                files.push((file, meta.len(), stamp));
            }
        }
    }
    files.sort();
    Quarantine(files)
}

/// Download only. Never switch providers or stop a running engine here.
pub fn install(
    catalog: &EngineCatalog,
    id: &str,
    root: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
    runtime_only: bool,
) -> Result<()> {
    let recipe = catalog.recipe(id).context("unknown Basalt recipe")?;
    let engine = catalog
        .engine(EngineId::Basalt)
        .context("missing Basalt descriptor")?;
    fs::create_dir_all(root.join("basalt/models"))?;
    let hw = HardwareProfile::detect(root);
    let adapter = BasaltAdapter::new(engine.clone());
    let ctx = PlanContext {
        hw: &hw,
        recipe,
        packages: &catalog.manifest().packages,
        install_root: root.to_owned(),
        for_install: true,
    };
    let target = managed_pack(root, recipe);
    let model = recipe.artifacts.first().context("missing Basalt pack")?;
    let needs_pack =
        !runtime_only && !ai::cached_pinned_file_matches(&target, model.bytes, &model.sha256);
    let mut available = hw.clone();
    // The live disk check below accounts for completed bytes on resume.
    available.disk_available = None;
    let InstallPlan::BasaltManagedVenv {
        engine_artifacts, ..
    } = adapter.install_plan(&PlanContext {
        hw: &available,
        ..ctx
    })?
    else {
        bail!("unexpected Basalt plan")
    };

    let partial = target.with_extension("basalt.part");
    let needed = if needs_pack {
        model.bytes.saturating_sub(ai::file_len(&partial))
    } else {
        0
    };
    let extra = if super::basalt_venv_python(root).is_file() {
        0
    } else {
        2_000_000_000
    };
    ai::ensure_disk_space(root, needed.saturating_add(extra), on)?;
    setup_runtime(root, &engine_artifacts, cancel, on)?;
    if needs_pack {
        download(model, &partial, cancel, on)?;
        ai::bail_if_cancelled(cancel)?;
        quarantine(root, recipe)?;
        fs::rename(&partial, &target)?;
        ai::cache_pinned_verification(&target, &model.sha256, true);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_size_and_cleanup_touch_only_rejected_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let models = tmp.path().join("basalt/models");
        fs::create_dir_all(&models).unwrap();

        let live = models.join("basalt-swift-qwen4-35b-a3b.basalt");
        let partial = models.join("basalt-swift-qwen4-35b-a3b.basalt.part");
        let other_dir = models.join("keep-dir");
        fs::create_dir_all(&other_dir).unwrap();
        fs::write(&live, vec![1u8; 64]).unwrap();
        fs::write(&partial, vec![2u8; 32]).unwrap();
        fs::write(other_dir.join("note.txt"), vec![3u8; 16]).unwrap();

        let r1 = models.join("rejected-aaa");
        let r2 = models.join("rejected-bbb");
        fs::create_dir_all(&r1).unwrap();
        fs::create_dir_all(&r2).unwrap();
        fs::write(r1.join("damaged.pack"), vec![9u8; 100]).unwrap();
        fs::write(r2.join("damaged.pack"), vec![8u8; 250]).unwrap();

        assert_eq!(quarantine_snapshot(tmp.path()).bytes(), 350);
        let snapshot = quarantine_snapshot(tmp.path());
        fs::write(r1.join("damaged.pack"), [0; 110]).unwrap();
        assert!(snapshot.clear(tmp.path()).is_err());
        assert!(r2.join("damaged.pack").exists());
        fs::write(r1.join("damaged.pack"), [0; 100]).unwrap();
        fs::write(r2.join("personal.basalt"), b"keep").unwrap();
        let other = models.join("rejected-import");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("notes"), b"keep").unwrap();
        let reviewed = quarantine_snapshot(tmp.path());
        assert_eq!(reviewed.bytes(), 350);
        let freed = reviewed.clear(tmp.path()).unwrap();
        assert_eq!(freed, 350);
        assert_eq!(quarantine_snapshot(tmp.path()).bytes(), 0);
        assert!(!r1.exists());
        assert!(r2.join("personal.basalt").exists());
        assert!(other.join("notes").exists());
        assert!(live.is_file());
        assert!(partial.is_file());
        assert!(other_dir.join("note.txt").is_file());
    }
}
