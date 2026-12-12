//! GigaAM v4 E2E RNN-T is a separate GGUF package. Never infer an executable
//! name from configuration or mix these files with the existing ONNX models.
mod manifest;

use super::{
    bail_if_cancelled, curl_resumable, extract_zip, file_len, free_bytes_on_volume,
    sha256_hex_with_progress, Progress,
};
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const DIRECTORY: &str = "gigaam-v4-rnnt-q8";
const RELEASE: &str = "https://github.com/CrispStrobe/CrispASR/releases/download/v0.8.58";
const MODELS: &str =
    "https://huggingface.co/cstr/gigaam-v4-GGUF/resolve/e871032515f71694ac45ee2cc9e1790ec58a718f";
const LABEL: &str = "GigaAM v4 RNN-T";
const MODEL: Asset = Asset {
    name: "gigaam-v4-e2e-rnnt-q8_0.gguf",
    bytes: 263_234_720,
    sha256: "9347ba5afa046e1080f8bed334ac11a5bc1283bfcba81fe4b3cfe79cff59623a",
};

struct Package {
    os: &'static str,
    arch: &'static str,
    folder: &'static str,
    archive: Asset,
    files: &'static [Asset],
}

struct Asset {
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

fn package() -> Option<&'static Package> {
    manifest::PACKAGES
        .iter()
        .find(|p| p.os == std::env::consts::OS && p.arch == std::env::consts::ARCH)
}

fn regular_dir(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
}

fn regular_file(file: &Path) -> bool {
    fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file())
}

// A repair temporarily moves a damaged package aside. Once publication
// succeeds, remove only our manifest files from that exact backup. Leave
// unrelated files, directories and links intact, even inside staging.
fn retire_replaced_package(previous: &Path, pkg: &Package) {
    if !regular_dir(previous) {
        return;
    }
    for asset in pkg.files.iter().chain([&MODEL]) {
        let file = previous.join(asset.name);
        if regular_file(&file) && fs::remove_file(file).is_err() {
            log::warn!("Could not retire a replaced GigaAM RNN-T file");
        }
    }
    if fs::remove_dir(previous).is_ok() {
        if let Some(parent) = previous.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

impl Asset {
    fn present(&self, dir: &Path) -> bool {
        let path = dir.join(self.name);
        regular_file(&path) && file_len(&path) == self.bytes
    }

    fn partial(&self, staging: &Path) -> PathBuf {
        staging.join(format!("{}.part", self.name))
    }

    fn matches(&self, path: &Path, cancel: &AtomicBool) -> Result<bool> {
        Ok(regular_file(path)
            && file_len(path) == self.bytes
            && sha256_hex_with_progress(path, |_| bail_if_cancelled(cancel))? == self.sha256)
    }
}

pub struct GigaamRnnt;

impl GigaamRnnt {
    pub fn supported() -> bool {
        package().is_some()
    }

    pub fn directory(root: &Path) -> PathBuf {
        root.join(DIRECTORY)
    }

    pub fn is_dir(dir: &Path) -> bool {
        dir.file_name().is_some_and(|name| name == DIRECTORY)
    }

    pub fn download_bytes() -> u64 {
        package().map_or(0, |p| MODEL.bytes + p.archive.bytes)
    }

    pub fn installed_in(dir: &Path) -> bool {
        Self::is_dir(dir)
            && regular_dir(dir)
            && MODEL.present(dir)
            && package().is_some_and(|p| p.files.iter().all(|asset| asset.present(dir)))
    }

    fn verify(dir: &Path, pkg: &Package, cancel: &AtomicBool) -> Result<()> {
        Self::verify_runtime(dir, pkg, cancel)?;
        ensure!(
            MODEL.matches(&dir.join(MODEL.name), cancel)?,
            "GigaAM RNN-T model failed SHA-256 verification"
        );
        Ok(())
    }

    fn verify_runtime(dir: &Path, pkg: &Package, cancel: &AtomicBool) -> Result<()> {
        // A plugin or an additional DLL in the executable search path is not
        // part of the pinned runtime. Refuse links and unexpected entries too.
        ensure!(regular_dir(dir), "GigaAM RNN-T directory unavailable");
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            ensure!(
                entry.file_type()?.is_file()
                    && (name == MODEL.name || pkg.files.iter().any(|a| name == a.name)),
                "Unexpected file in GigaAM RNN-T package"
            );
        }
        for asset in pkg.files {
            ensure!(
                asset.matches(&dir.join(asset.name), cancel)?,
                "GigaAM RNN-T package failed SHA-256 verification"
            );
        }
        Ok(())
    }

    pub fn install(
        root: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(Progress),
    ) -> Result<PathBuf> {
        bail_if_cancelled(cancel)?;
        let pkg = package().context("GigaAM RNN-T unavailable on this platform")?;
        fs::create_dir_all(root)?;
        let dir = Self::directory(root);
        let staging = root.join(".gigaam-rnnt-download");
        fs::create_dir_all(&staging)?;
        ensure!(regular_dir(&staging), "Invalid GigaAM staging directory");
        let lock_path = staging.join("install.lock");
        ensure!(!lock_path.is_symlink(), "Invalid GigaAM install lock");
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().context("GigaAM install busy")?;
        let total = Self::download_bytes();
        let report = |done| {
            progress(Progress::Bytes {
                label: LABEL.into(),
                done,
                total,
            })
        };
        if Self::installed_in(&dir) && Self::verify(&dir, pkg, cancel).is_ok() {
            report(total);
            return Ok(dir);
        }
        bail_if_cancelled(cancel)?;
        if dir.exists() || dir.is_symlink() {
            ensure!(regular_dir(&dir), "Invalid GigaAM installation path");
        }
        let assets = [(&pkg.archive, RELEASE), (&MODEL, MODELS)];
        let remaining: u64 = assets
            .iter()
            .map(|(a, _)| a.bytes.saturating_sub(file_len(&a.partial(&staging))))
            .sum();
        let extraction: u64 = pkg.files.iter().map(|a| a.bytes).sum();
        ensure!(
            free_bytes_on_volume(root).is_none_or(|free| free >= remaining + extraction),
            "Insufficient space for GigaAM RNN-T"
        );
        let mut verified = 0;
        for (asset, origin) in assets {
            bail_if_cancelled(cancel)?;
            let part = asset.partial(&staging);
            ensure!(
                !part.is_symlink() && (!part.exists() || regular_file(&part)),
                "Invalid GigaAM download path"
            );
            curl_resumable(
                &format!("{origin}/{}", asset.name),
                &part,
                asset.bytes,
                LABEL,
                cancel,
                &|event| {
                    if let Progress::Bytes { done, .. } = event {
                        report(verified + done.min(asset.bytes));
                    }
                },
            )?;
            if !asset.matches(&part, cancel)? {
                fs::remove_file(&part)?;
                anyhow::bail!("GigaAM RNN-T download failed SHA-256 verification");
            }
            verified += asset.bytes;
            report(verified);
        }
        bail_if_cancelled(cancel)?;
        let stage = tempfile::tempdir_in(&staging)?;
        let archive = pkg.archive.partial(&staging);
        extract_zip(&archive, stage.path())?;
        let candidate = stage.path().join(pkg.folder);
        // The GGUF has just been verified. Move it on the same volume only
        // after checking the unpacked runtime. Verify both again before launch.
        Self::verify_runtime(&candidate, pkg, cancel)?;
        bail_if_cancelled(cancel)?;
        let weight = MODEL.partial(&staging);
        fs::rename(&weight, candidate.join(MODEL.name))?;
        let publish = || -> Result<()> {
            bail_if_cancelled(cancel)?;
            // Keep rollback possible until the new package is in place.
            let previous = if dir.exists() {
                let backup = tempfile::Builder::new()
                    .prefix("previous-")
                    .tempdir_in(&staging)?;
                let path = backup.path().join(DIRECTORY);
                fs::rename(&dir, &path)?;
                Some(backup.keep().join(DIRECTORY))
            } else {
                None
            };
            if let Err(error) = fs::rename(&candidate, &dir) {
                if let Some(previous) = previous {
                    fs::rename(previous, &dir)?;
                }
                return Err(error.into());
            }
            if let Some(previous) = previous {
                retire_replaced_package(&previous, pkg);
            }
            Ok(())
        };
        if let Err(error) = publish() {
            let _ = fs::rename(candidate.join(MODEL.name), weight);
            return Err(error);
        }
        let _ = fs::remove_file(archive);
        Ok(dir)
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub(crate) fn spawn(
        dir: &Path,
        port: u16,
        key: &str,
    ) -> Result<(std::process::Child, String, tempfile::TempDir)> {
        use std::process::Stdio;
        ensure!(Self::is_dir(dir), "Invalid GigaAM RNN-T path");
        let pkg = package().context("GigaAM RNN-T unavailable on this platform")?;
        Self::verify(dir, pkg, &AtomicBool::new(false))?;
        let dir = dir.canonicalize()?;
        // CrispASR reports the literal -m argument in /v1/models. Use a fresh,
        // non-secret path component to distinguish this process from a stale
        // listener serving the same file. No hardlink or model duplication.
        let identity = tempfile::Builder::new()
            .prefix(".rnnt-")
            .rand_bytes(24)
            .tempdir_in(dir.parent().context("Missing model parent")?)?;
        let name = identity
            .path()
            .file_name()
            .and_then(|p| p.to_str())
            .context("Missing engine id")?;
        let model_id = format!("../{name}/../{DIRECTORY}/{}", MODEL.name);
        let executable = dir.join(if cfg!(windows) {
            "crispasr.exe"
        } else {
            "crispasr"
        });
        let mut cmd =
            super::hidden_command(executable.to_str().context("Invalid CrispASR path")?, &[]);
        cmd.current_dir(&dir)
            .args([
                "--server",
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--api-keys",
                key,
                "--gpu-backend",
                "cpu",
                "-ng",
                "-t",
                "4",
                "-nt",
                "-m",
                &model_id,
            ])
            .env_clear()
            .env("OPENBLAS_NUM_THREADS", "1")
            .env("CUDA_VISIBLE_DEVICES", "")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for name in [
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "HOME",
            "USERPROFILE",
        ] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        #[cfg(target_os = "linux")]
        cmd.env("LD_LIBRARY_PATH", &dir);
        Ok((super::spawn_owned(&mut cmd)?, model_id, identity))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn distinct_from_onnx_and_cancelled_before_downloading() {
        let root = tempfile::tempdir().unwrap();
        let dir = GigaamRnnt::directory(root.path());
        assert_ne!(dir, super::super::gigaam_default_dir(root.path()));
        assert_ne!(
            dir,
            super::super::GigaamV4Precision::Int8.directory(root.path())
        );
        assert!(GigaamRnnt::install(root.path(), &AtomicBool::new(true), &|_| {}).is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn bad_download_does_not_replace_existing_files_and_cancel_keeps_part() {
        let Some(pkg) = package() else { return };
        let root = tempfile::tempdir().unwrap();
        let dir = GigaamRnnt::directory(root.path());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("keep"), b"previous").unwrap();
        let staging = root.path().join(".gigaam-rnnt-download");
        fs::create_dir(&staging).unwrap();
        let partial = pkg.archive.partial(&staging);
        fs::File::create(&partial)
            .unwrap()
            .set_len(pkg.archive.bytes)
            .unwrap();
        let cancel = AtomicBool::new(false);
        let first = GigaamRnnt::install(root.path(), &cancel, &|_| {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        });
        assert!(first.is_err() && partial.exists());
        cancel.store(false, std::sync::atomic::Ordering::Release);
        let second = GigaamRnnt::install(root.path(), &cancel, &|_| {});
        assert!(second.unwrap_err().to_string().contains("SHA-256"));
        assert!(!partial.exists());
        assert_eq!(fs::read(dir.join("keep")).unwrap(), b"previous");
    }

    #[test]
    fn repairs_retire_only_managed_files_after_publication() {
        let pkg = &manifest::PACKAGES[0];
        let root = tempfile::tempdir().unwrap();
        let backup = root.path().join("previous-test");
        let dir = backup.join(DIRECTORY);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MODEL.name), b"damaged").unwrap();
        fs::write(dir.join(pkg.files[0].name), b"replaced").unwrap();
        fs::write(dir.join("notes"), b"preserve").unwrap();
        retire_replaced_package(&dir, pkg);
        assert_eq!(fs::read(dir.join("notes")).unwrap(), b"preserve");
        assert!(!dir.join(MODEL.name).exists());
        assert!(!dir.join(pkg.files[0].name).exists());
        fs::remove_file(dir.join("notes")).unwrap();
        retire_replaced_package(&dir, pkg);
        assert!(!backup.exists());
        assert!(root.path().is_dir());
    }

    #[test]
    fn manifest_covers_cpu_executable_and_rejects_same_size_corruption() {
        for pkg in manifest::PACKAGES {
            assert!(pkg
                .files
                .iter()
                .any(|a| a.name == "crispasr" || a.name == "crispasr.exe"));
            let dir = tempfile::tempdir().unwrap();
            for asset in pkg.files.iter().chain([&MODEL]) {
                fs::File::create(dir.path().join(asset.name))
                    .unwrap()
                    .set_len(asset.bytes)
                    .unwrap();
            }
            assert!(GigaamRnnt::verify(dir.path(), pkg, &AtomicBool::new(false)).is_err());
            assert!(MODEL.present(dir.path()));
        }
    }
}
