//! Engine-only updates through Strata's signed component updater.
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use super::{
    active_location, config_engine_component, parse_json_file, spawn_owned, start_strata,
    stop_strata, strata_engine_path, strata_python, strata_reachable, strata_running,
    terminate_child_tree, Progress, StrataStart,
};

#[must_use]
pub fn strata_update_available(root: &Path) -> bool {
    let (dir, _) = active_location(root);
    dir.join("strata.py").is_file() && dir.join("strata_cli/update_cmd.py").is_file()
}

#[must_use]
pub fn strata_engine_version(root: &Path) -> Option<String> {
    let (dir, config) = active_location(root);
    let cfg = parse_json_file(&std::fs::read_to_string(config).ok()?);
    let engine = strata_engine_path(&dir, &cfg)?;
    let manifest = parse_json_file(
        &std::fs::read_to_string(engine.parent()?.join("engine-component.json")).ok()?,
    );
    manifest["version"].as_str().map(str::to_owned)
}

pub struct StrataUpdate {
    pub version: String,
    pub release_version: Option<String>,
    pub update_available: bool,
}

/// Callers serialize engine work with the shared lifecycle lock. No model
/// installer is called, and the official signature and test-start checks stay on.
pub fn update_strata_engine(
    root: &Path,
    check_only: bool,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<StrataUpdate> {
    if !strata_update_available(root) {
        bail!("This Strata installation has no component updater");
    }
    if cancel.load(Ordering::Relaxed) {
        bail!("Strata update cancelled");
    }
    let component = active_engine_component(root);
    // 0.2.23's `strata update --check` reports the Qwen engine, Control and
    // the app only; installed shape engines are updated by the real update.
    // Never present the Qwen engine's offer as an Inkling update.
    if check_only && component != "strata-engine" {
        let version = strata_engine_version(root).unwrap_or_else(|| "unknown".to_string());
        on(Progress::Step(
            "Inkling engine updates are checked by Update Strata engine".to_string(),
        ));
        return Ok(StrataUpdate {
            version,
            release_version: None,
            update_available: false,
        });
    }
    let owned = !check_only && strata_running();
    if !check_only && !owned && strata_reachable() {
        bail!("Stop the externally started Strata before updating its engine");
    }
    if owned {
        on(Progress::Step("Stopping Strata server for update".into()));
        stop_strata();
    }
    let (dir, config) = active_location(root);
    let result = run_updater(&dir, &config, &component, check_only, cancel, on);
    // Restore a previously running server after success, failure or cancellation.
    // A lock activated during the update still takes precedence over restart.
    if owned && !crate::deep_lock::deep_lock_active() {
        let restart = start_strata(root, &AtomicBool::new(false), on);
        if restart != StrataStart::Ready {
            log::warn!("Strata update: restart failed: {restart:?}");
            bail!("Strata engine update finished but the server could not restart");
        }
    }
    result
}

fn active_engine_component(root: &Path) -> String {
    let (_, config) = active_location(root);
    let cfg = parse_json_file(&std::fs::read_to_string(config).unwrap_or_default());
    config_engine_component(&cfg)
}

fn stop_updater(child: Child) {
    #[cfg(unix)]
    let mut child = child;
    #[cfg(unix)]
    {
        // Python's KeyboardInterrupt runs the official updater's finally block,
        // which stops its isolated test server before removing the staging tree.
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGINT);
        }
        let deadline = Instant::now() + Duration::from_secs(65);
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break,
            }
        }
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
    }
    terminate_child_tree(child);
}

fn run_updater(
    dir: &Path,
    config: &Path,
    component: &str,
    check_only: bool,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<StrataUpdate> {
    on(Progress::Step(
        if check_only {
            "Checking Strata engine updates"
        } else {
            "Updating Strata engine"
        }
        .into(),
    ));
    let output = dir.join(format!("suflyor-update-{}.json", std::process::id()));
    let mut cmd = Command::new(strata_python(dir));
    cmd.arg(dir.join("strata.py"))
        // A remembered release-specific feed would pin checks to that old release.
        // Suflyor's official update action always follows the latest signed feed.
        .args([
            "update",
            "--no-control",
            "--feed",
            "https://github.com/Niko1221/Strata/releases/latest/download/strata-feed.json",
            "--model-config",
        ])
        .arg(config)
        .args(["--output", "json"]);
    if check_only {
        cmd.arg("--check");
    }
    cmd.current_dir(dir)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&output).context("updater output")?)
        .stderr(std::fs::File::create(dir.join("suflyor-update.log")).context("updater log")?);
    let mut child = spawn_owned(&mut cmd)?;
    let started = Instant::now();
    let budget = Duration::from_secs(if check_only { 60 } else { 900 });
    let result = loop {
        if cancel.load(Ordering::Relaxed) || started.elapsed() > budget {
            stop_updater(child);
            break Err(anyhow::anyhow!("Strata update cancelled or timed out"));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let json = std::fs::read_to_string(&output)
                    .map(|text| parse_json_file(&text))
                    .unwrap_or_default();
                break parse_report(status.success(), &json, check_only, component);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(error) => {
                stop_updater(child);
                break Err(error.into());
            }
        }
    };
    let _ = std::fs::remove_file(output);
    result
}

fn report_version(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .or_else(|| value.get("version")?.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn parse_report(
    success: bool,
    report: &serde_json::Value,
    check: bool,
    component: &str,
) -> Result<StrataUpdate> {
    if check {
        if !success || report["ok"].as_bool() != Some(true) {
            log::warn!("Strata updater failed: {}", report["error"]);
            bail!("Strata engine update failed; see suflyor-update.log");
        }
        if component != "strata-engine" {
            bail!("this Strata release checks only the Qwen engine");
        }
        let engine = &report["engine"];
        let status = engine["status"].as_str().unwrap_or_default();
        if !matches!(status, "available" | "install" | "current" | "updated") {
            bail!("Strata update has no compatible engine: {status}");
        }
        let version = engine
            .pointer(if status == "current" {
                "/installed/version"
            } else {
                "/offered/version"
            })
            .and_then(report_version)
            .context("Strata engine version missing")?;
        return Ok(StrataUpdate {
            version,
            release_version: report
                .pointer("/app/offered")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            update_available: matches!(status, "available" | "install"),
        });
    }
    // A failed sibling step (the Qwen base engine, Control) gives the whole
    // update a non-zero exit code; the component we asked about still counts
    // when its own row says it was installed, updated or is current.
    let result_component = if component == "strata-engine" {
        "engine"
    } else {
        component
    };
    let engine = report["results"].as_array().and_then(|rows| {
        rows.iter()
            .find(|row| row["component"].as_str() == Some(result_component))
    });
    let Some(engine) = engine else {
        if !success || report["ok"].as_bool() != Some(true) {
            log::warn!("Strata updater failed: {}", report["error"]);
            bail!("Strata engine update failed; see suflyor-update.log");
        }
        bail!("Strata updater returned no {component} result");
    };
    let status = engine["status"].as_str().unwrap_or_default();
    if !matches!(status, "installed" | "updated" | "current") {
        let note = engine["note"].as_str().or_else(|| engine["error"].as_str());
        bail!(
            "Strata update did not install the {component} engine: {status}{}",
            note.map_or_else(String::new, |text| format!(" ({text})"))
        );
    }
    let version = report_version(&engine["installed_after"])
        .or_else(|| {
            (status == "current")
                .then(|| report_version(&engine["installed_before"]))
                .flatten()
        })
        .context("Strata engine version missing")?;
    Ok(StrataUpdate {
        version,
        release_version: report
            .pointer("/app/offered")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        update_available: matches!(status, "installed" | "updated"),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn shape_engine_result_uses_its_own_component_row() {
        let report = serde_json::json!({
            "schema_version": 1,
            "ok": true,
            "results": [
                {"component": "engine", "status": "failed", "error": "no base engine"},
                {"component": "strata-inkling", "status": "updated",
                 "installed_before": "0.1.69", "installed_after": "0.1.70"},
            ],
        });
        let update = parse_report(true, &report, false, "strata-inkling").unwrap();
        assert_eq!(update.version, "0.1.70");
        assert!(update.update_available);
    }

    #[test]
    fn qwen_engine_result_keeps_its_engine_row_and_object_version() {
        let report = serde_json::json!({
            "schema_version": 1,
            "ok": true,
            "results": [
                {"component": "engine", "status": "current",
                 "installed_before": {"version": "0.2.1"}},
            ],
        });
        let update = parse_report(true, &report, false, "strata-engine").unwrap();
        assert_eq!(update.version, "0.2.1");
        assert!(!update.update_available);
    }

    #[test]
    fn an_upgrade_cannot_report_the_previous_version_as_newly_installed() {
        for status in ["available", "installed", "updated"] {
            let report = serde_json::json!({
                "ok": true, "results": [{"component":"engine", "status":status,
                "installed_before":"0.1.69","installed_after":" "}]
            });
            assert!(parse_report(true, &report, false, "strata-engine").is_err());
        }
    }

    #[test]
    fn check_report_reads_the_offered_or_installed_version() {
        let current = serde_json::json!({
            "schema_version": 1,
            "ok": true,
            "engine": {"status": "current", "installed": {"version": "0.2.1"}},
        });
        assert_eq!(
            parse_report(true, &current, true, "strata-engine")
                .unwrap()
                .version,
            "0.2.1"
        );
        let offered = serde_json::json!({
            "schema_version": 1,
            "ok": true,
            "engine": {"status": "available", "offered": {"version": "0.2.2"}},
        });
        let update = parse_report(true, &offered, true, "strata-engine").unwrap();
        assert_eq!(update.version, "0.2.2");
        assert!(update.update_available);
    }
}
