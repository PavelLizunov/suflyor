//! Tune a scratch configuration with the official Terminal. The caller verifies
//! ASR and meeting latency before making the resulting file persistent.
use super::{catalogue, config_engine_component, parse_json_file, strata_python, FoundStrata};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub fn tuned_meeting_config(
    model: &FoundStrata,
    cancel: &AtomicBool,
) -> Result<Option<tempfile::TempPath>> {
    ensure!(
        catalogue::supported_runtime(&model.dir) && model.model.to_lowercase().contains("qwen"),
        "unsupported Strata tuner"
    );
    let source = std::fs::read_to_string(&model.config)?;
    let config = parse_json_file(&source);
    ensure!(
        config_engine_component(&config) == "strata-engine" && !cancel.load(Ordering::Acquire),
        "unsupported or cancelled tune"
    );
    let parent = model
        .config
        .parent()
        .context("missing Strata config directory")?;
    let scratch = tempfile::tempdir()?;
    let mut command = Command::new(strata_python(&model.dir));
    command
        .current_dir(&model.dir)
        .arg(model.dir.join("strata.py"))
        .args(["tune", "auto"])
        .arg(&model.config)
        .args([
            "--mode",
            "quick",
            "--goal",
            "room",
            "--leave-ram",
            "20",
            "--no-save",
            "--output",
            "json",
            "--work-dir",
        ])
        .arg(scratch.path())
        .env("STRATA_PRESET_DIR", scratch.path().join("presets"))
        .env("PYTHONIOENCODING", "utf-8");
    let reply: Value =
        catalogue::command_json_with_timeout(&mut command, cancel, Duration::from_secs(30 * 60))?;
    ensure!(
        reply["schema_version"] == 1 && reply["ok"] == true,
        "invalid tuner result"
    );
    let result = &reply["result"];
    match result["outcome"].as_str() {
        Some("default_confirmed") => return Ok(None),
        Some("improved") => {}
        _ => anyhow::bail!("no verified improvement"),
    }
    ensure!(
        result["settings"].is_object() && !cancel.load(Ordering::Acquire),
        "no measured settings"
    );
    let changes = scratch.path().join("settings.json");
    std::fs::write(&changes, serde_json::to_vec(&result["settings"])?)?;
    // Pass paths as separate process arguments, including paths containing spaces.
    let mut apply = Command::new(strata_python(&model.dir));
    apply
        .current_dir(&model.dir)
        .args(["-I", "-B", "-c", include_str!("strata_tune.py")])
        .arg(&model.config)
        .arg(changes)
        .arg(&model.model)
        .env("PYTHONIOENCODING", "utf-8");
    let winner: Value =
        catalogue::command_json_with_timeout(&mut apply, cancel, Duration::from_secs(30))?;
    ensure!(
        winner["model_name"] == model.model
            && winner["exe"] == config["exe"]
            && winner["cwd"] == config["cwd"]
            && std::fs::read_to_string(&model.config)? == source
            && !cancel.load(Ordering::Acquire),
        "Strata configuration changed during tuning"
    );
    let mut path = tempfile::Builder::new()
        .prefix("strata-suflyor-tuned-")
        .suffix(".json")
        .tempfile_in(parent)?;
    serde_json::to_writer(path.as_file_mut(), &winner)?;
    path.as_file().sync_all()?;
    Ok(Some(path.into_temp_path()))
}
