use super::{strata_dir, strata_python, strata_runtime_dir, STRATA_VERSION};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StrataVariant {
    pub id: String,
    pub title: String,
    pub family: String,
    pub model: String,
    pub gb: f64,
    pub fit: String,
    pub compatible: bool,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub hub_files: Vec<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct StrataCatalogue {
    pub feed: String,
    pub rows: Vec<StrataVariant>,
    // Only the trusted, currently installed Terminal can authorize an action.
    #[serde(skip)]
    pub runtime: Option<PathBuf>,
}

pub(super) fn supported_runtime(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("strata_cli/__init__.py")).is_ok_and(|source| {
        source
            .lines()
            .any(|line| line == format!("PRODUCT_VERSION = \"{STRATA_VERSION}\""))
    }) && dir.join("tools/strata_mcp.py").is_file()
        && strata_python(dir).is_file()
}

fn catalogue_command(dir: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(strata_python(dir));
    cmd.current_dir(dir)
        .args(["-I", "-B", "-u", "-c", include_str!("strata_catalogue.py")])
        .env("PYTHONIOENCODING", "utf-8");
    cmd
}

fn command_json<T: serde::de::DeserializeOwned>(
    command: &mut std::process::Command,
    cancel: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<T> {
    command_json_with_timeout(command, cancel, std::time::Duration::from_secs(45))
}

pub(super) fn command_json_with_timeout<T: serde::de::DeserializeOwned>(
    command: &mut std::process::Command,
    cancel: &std::sync::atomic::AtomicBool,
    timeout: std::time::Duration,
) -> anyhow::Result<T> {
    use std::io::{Read, Seek};
    use std::process::Stdio;
    let mut output = tempfile::tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null());
    let mut child = super::spawn_owned(command)?;
    let started = std::time::Instant::now();
    loop {
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                super::terminate_child_tree(child);
                return Err(error.into());
            }
        };
        if let Some(status) = status {
            anyhow::ensure!(status.success(), "Strata command failed");
            break;
        }
        if cancel.load(std::sync::atomic::Ordering::Acquire) || started.elapsed() > timeout {
            super::terminate_child_tree(child);
            anyhow::bail!("Strata check interrupted");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    output.rewind()?;
    Ok(serde_json::from_reader(output.take(4 * 1024 * 1024))?)
}

/// Ask the installed upstream tuner for its budget without starting a tuning run.
pub fn tuning_minutes(
    model: &super::FoundStrata,
    cancel: &std::sync::atomic::AtomicBool,
) -> Option<u64> {
    let id = model.model.to_ascii_lowercase();
    if !id.contains("qwen") || !supported_runtime(&model.dir) {
        return None;
    }
    let mut command = std::process::Command::new(strata_python(&model.dir));
    command
        .current_dir(&model.dir)
        .arg(model.dir.join("strata.py"))
        .args(["tune", "auto"])
        .arg(&model.config)
        .args([
            "--plan",
            "--mode",
            "quick",
            "--goal",
            "room",
            "--leave-ram",
            "20",
            "--output",
            "json",
        ]);
    let result: serde_json::Value = command_json(&mut command, cancel).ok()?;
    result.pointer("/plan/budget_minutes")?.as_u64()
}

fn read_catalogue(
    dir: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<StrataCatalogue> {
    let mut command = catalogue_command(dir);
    command.arg("list");
    let mut result: StrataCatalogue = command_json(&mut command, cancel)?;
    anyhow::ensure!(
        !result.rows.is_empty(),
        "Strata returned an empty catalogue"
    );
    result.runtime = Some(dir.to_owned());
    Ok(result)
}

fn cache_name(source: &Path) -> String {
    use sha2::{Digest, Sha256};
    let key = crate::download::hex(&Sha256::digest(source.as_os_str().as_encoded_bytes()));
    format!("strata-catalogue-hub-{STRATA_VERSION}-{key}.json")
}

// A catalogue-only installation has no run configuration. Keep the active
// server on its selected version and use the managed tools for checks only.
fn catalogue_source(root: &Path, selected: Option<&Path>) -> PathBuf {
    let source = selected
        .map(Path::to_owned)
        .unwrap_or_else(|| strata_dir(root));
    let managed = super::strata_install_dir(root);
    if source != managed
        && !supported_runtime(&strata_runtime_dir(&source))
        && supported_runtime(&strata_runtime_dir(&managed))
    {
        return managed;
    }
    source
}

/// Only a selected or managed Terminal is executed. Storage selection is
/// independent, and scanning a disk for run configs cannot authorize code.
pub fn strata_catalogue(root: &Path, selected: Option<&Path>, force: bool) -> StrataCatalogue {
    strata_catalogue_cancellable(
        root,
        selected,
        force,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub fn strata_catalogue_cancellable(
    root: &Path,
    selected: Option<&Path>,
    force: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> StrataCatalogue {
    use std::io::Read;
    use std::time::Duration;
    // Opening a source page while Settings is still discovering it must not
    // launch simultaneous copies of the signed-feed and hardware checks.
    static READ_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _read_guard = READ_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return StrataCatalogue::default();
    }
    let source = catalogue_source(root, selected);
    let runtime = strata_runtime_dir(&source);
    let cache = crate::paths::data_root().map(|data| data.join(cache_name(&source)));
    let mut cached = cache
        .as_ref()
        .and_then(|path| std::fs::File::open(path).ok())
        .and_then(|file| {
            let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
            let list =
                serde_json::from_reader::<_, StrataCatalogue>(file.take(4 * 1024 * 1024)).ok()?;
            (!list.rows.is_empty()).then_some((age, list))
        });
    if supported_runtime(&runtime) {
        if !force
            && cached
                .as_ref()
                .is_some_and(|(age, _)| *age < Duration::from_secs(900))
        {
            if let Some((_, mut list)) = cached.take() {
                list.runtime = Some(runtime);
                return list;
            }
        }
        if let Ok(result) = read_catalogue(&runtime, cancel) {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return StrataCatalogue::default();
            }
            if let Some((path, bytes)) = cache.as_ref().zip(serde_json::to_vec(&result).ok()) {
                let _ = crate::paths::replace_private(path, &bytes);
            }
            return result;
        }
    }
    if let Some((_, mut list)) = cached {
        list.feed = "cache".to_owned();
        return list;
    }
    // Generated from model_table(None) at STRATA_SOURCE_REV, with no machine
    // fit or install authorization. A first, offline launch can browse it.
    serde_json::from_str(include_str!("strata-0.2.23-catalogue.json")).unwrap_or_default()
}

#[cfg(any(windows, target_os = "linux"))]
pub fn install_strata_variant(
    dir: &Path,
    variant: &StrataVariant,
    cancel: &std::sync::atomic::AtomicBool,
    on: &dyn Fn(super::Progress),
) -> anyhow::Result<()> {
    anyhow::ensure!(
        supported_runtime(dir),
        "The selected Strata version has changed"
    );
    let mut command = catalogue_command(dir);
    command
        .args(["install", &variant.family, &variant.model])
        .arg(
            crate::paths::model_storage_root()
                .map(|root| root.join("Strata-data"))
                .unwrap_or_default(),
        );
    super::run_setup_command(dir, &mut command, cancel, on)?;
    anyhow::ensure!(
        super::strata_in_folder(dir).iter().any(|entry| entry
            .config
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("strata-"))
            == Some(variant.id.as_str())),
        "Strata setup did not produce the selected run configuration"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(clippy::unwrap_used)]
    fn prepared_tools_do_not_replace_an_older_selected_server() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let selected = root.join("old");
        assert_eq!(catalogue_source(root, Some(&selected)), selected);
        let managed = super::super::strata_install_dir(root);
        let runtime = managed.join("terminal");
        for file in [
            "setup.py",
            "tools/strata_mcp.py",
            "strata_cli/__init__.py",
            if cfg!(windows) {
                ".venv/Scripts/python.exe"
            } else {
                ".venv/bin/python"
            },
        ] {
            let path = runtime.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("PRODUCT_VERSION = \"{STRATA_VERSION}\"")).unwrap();
        }
        assert_eq!(catalogue_source(root, Some(&selected)), managed);
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        let list = strata_catalogue_cancellable(root, Some(&selected), true, &cancelled);
        assert!(list.rows.is_empty() && list.runtime.is_none());
    }

    #[test]
    fn cached_catalogues_are_specific_to_the_terminal_and_release() {
        let first = cache_name(Path::new("drive-one/Strata"));
        let second = cache_name(Path::new("drive-two/Strata"));
        assert_ne!(first, second);
        assert!(first.contains(STRATA_VERSION));
    }

    #[test]
    fn release_metadata_is_browseable_offline_without_authorizing_downloads() {
        let fallback = strata_catalogue(
            Path::new("absent-test-root"),
            Some(Path::new("absent-test-terminal")),
            false,
        );
        assert_eq!(fallback.feed, "release");
        assert!(fallback.runtime.is_none());
        assert!(fallback
            .rows
            .iter()
            .all(|v| !v.compatible && v.fit.is_empty()));
        assert!(fallback.rows.iter().any(|v| v.family == "inkling-2-mini"));
        assert!(fallback.rows.iter().any(|v| v.family == "qwen"));
    }
}
