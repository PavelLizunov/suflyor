//! Strata: the optional local engine for Inkling 2 Mini (ADR-003, phase P4).
//!
//! Strata is not one binary. Its own `START-HERE.bat` installs Python for the
//! user, a private `.venv`, the engine build that fits the GPU, and the model
//! files (about 11 GB for SQ-10, about 15 GB for SQ-15, plus the DFlash 2
//! drafter). Suflyor pins one source release (size + SHA-256), runs that setup
//! without questions and without starting the server, and then launches the
//! server itself on its own port, so it never collides with the managed
//! llama.cpp on :8080. Only one of the two engines runs at a time: both want
//! the whole GPU.
//!
//! Strata keeps its model files in `Strata-data` next to its folder, or in the
//! data folder an earlier Strata install remembered in
//! `%APPDATA%\Strata\settings.json`, so an existing download is reused.
//!
//! 0.2.23 moved the Terminal's sources below `terminal/`: the venv, the server
//! and the run configs live there now. The profile run configs are named
//! `strata-inkling-2-mini-sq-10.json` / `...-sq-15.json` and name the separate
//! `component:strata-inkling` engine (in the component store, under
//! `shapes/inkling2/engine/`).

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

#[path = "strata_catalogue.rs"]
mod catalogue;
pub use catalogue::*;

#[cfg(any(windows, target_os = "linux"))]
#[path = "strata_tune.rs"]
mod tune;
#[cfg(any(windows, target_os = "linux"))]
pub use tune::tuned_meeting_config;

#[path = "strata_vision.rs"]
mod vision;
pub use vision::*;

#[path = "strata_updates.rs"]
mod updates;
pub use updates::*;

use super::{
    curl_resumable, curl_success_body, ensure_disk_space, extract_zip, free_llama_port,
    is_loopback_v1_on_port, is_reachable, llama_reachable, llama_vram_before_stop,
    pinned_file_matches, spawn_owned, terminate_child_tree, wait_for_nvidia_vram_release, Progress,
    GIB,
};

/// New installs include the official component updater (Strata release 0.2.23).
pub const STRATA_VERSION: &str = "0.2.23";
const STRATA_SOURCE_REV: &str = "4560d03793482ef367294cfbd86a4df8d5679e72";
const STRATA_SOURCE_URL: &str =
    "https://codeload.github.com/Niko1221/Strata/zip/4560d03793482ef367294cfbd86a4df8d5679e72";
/// Size and SHA-256 of the exact codeload archive of `STRATA_SOURCE_REV`; the
/// extracted tree was also compared file-for-file with the release checkout.
const STRATA_SOURCE_SIZE: u64 = 50_747_167;
const STRATA_SOURCE_SHA256: &str =
    "7f830affca28ea0416f719cd7f27605a80573328d6d3f74a34d0a9bdfb32e3f3";

/// Strata's own default is :8080, the managed llama.cpp port (ADR-003, decision 3).
pub const STRATA_PORT: &str = "8090";
pub const STRATA_BASE_URL: &str = "http://127.0.0.1:8090/v1";
const STRATA_HEALTH_URL: &str = "http://127.0.0.1:8090/health";

/// The two fixed Inkling 2 Mini profiles, at 8192 context tokens, one slot, no
/// vision and no thinking. Both are native `.strata` builds of Thinking
/// Machines' model; fine-tunes carry their own licences (ADR-003, decision 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrataSetupProfile {
    Sq10,
    Sq15,
}

impl StrataSetupProfile {
    #[must_use]
    pub const fn model(self) -> &'static str {
        match self {
            Self::Sq10 => "SQ-10",
            Self::Sq15 => "SQ-15",
        }
    }

    /// The run config setup writes below `terminal/`.
    #[must_use]
    pub const fn config_name(self) -> &'static str {
        match self {
            Self::Sq10 => "strata-inkling-2-mini-sq-10.json",
            Self::Sq15 => "strata-inkling-2-mini-sq-15.json",
        }
    }

    /// The model id the server reports on `/v1/models`.
    #[must_use]
    pub const fn model_name(self) -> &'static str {
        match self {
            Self::Sq10 => "inkling-2-mini-sq-10",
            Self::Sq15 => "inkling-2-mini-sq-15",
        }
    }

    /// The `.strata` file `--native` names in this profile's run config.
    #[must_use]
    pub const fn native_file(self) -> &'static str {
        match self {
            Self::Sq10 => "Inkling-2-Mini-SQ-10.strata",
            Self::Sq15 => "Inkling-2-Mini-SQ-15.strata",
        }
    }

    #[must_use]
    pub const fn min_vram_gib(self) -> u64 {
        match self {
            Self::Sq10 => 8,
            Self::Sq15 => 16,
        }
    }

    #[must_use]
    pub const fn min_ram_gib(self) -> u64 {
        match self {
            Self::Sq10 => 32,
            Self::Sq15 => 64,
        }
    }

    /// Conservative first-install budget: the model file, the DFlash 2 drafter,
    /// the tokenizer, the shape engine, the venv and the source tree. Strata's
    /// setup still checks the exact free space for its own downloads.
    #[must_use]
    pub const fn install_disk_bytes(self) -> u64 {
        match self {
            Self::Sq10 => 20 * GIB,
            Self::Sq15 => 26 * GIB,
        }
    }
}

/// A graphics backend Strata's own engine packages use. There is no CPU
/// inference engine for Inkling 2 Mini in 0.2.23: a CPU-only PC is never
/// offered a managed Strata install (it gets the remote option instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrataBackend {
    Cuda,
    Hip,
}

impl StrataBackend {
    #[must_use]
    pub const fn setup_flag(self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Hip => "hip",
        }
    }
}

pub const STRATA_MODEL_LICENSE_URL: &str = "https://huggingface.co/thinkingmachines/Inkling-2-Mini";

/// The two profile floors; the UI warns below them and never claims a CPU
/// machine can run Strata's engine.
pub const STRATA_MIN_RAM_GIB: u64 = 32;
pub const STRATA_MIN_VRAM_GIB: u64 = 8;
/// Source, unpacked tree and private venv live on the Strata folder's drive.
const STRATA_SOURCE_VENV_BYTES: u64 = 2 * GIB;
/// The separately installed `strata-inkling` engine package lives in the
/// per-user component store.
const STRATA_ENGINE_BYTES: u64 = 4 * GIB;
/// Prefix of the error when Strata's own setup stops on a check it prints as
/// `[X] ...` (no usable graphics driver, too little RAM): the UI shows that line.
pub const STRATA_SETUP_STOPPED: &str = "Strata setup stopped: ";
/// Prefix of the error when the installed Inkling engine package has no code
/// for this PC's card (or its driver): the guide says so instead of starting.
pub const STRATA_ENGINE_UNSUPPORTED: &str = "the installed Inkling engine does not fit this PC: ";
/// The first start loads the model; later starts take 30-90 s.
const STRATA_READY_BUDGET: Duration = Duration::from_secs(600);

static STRATA_CHILD: Mutex<Option<Child>> = Mutex::new(None);
/// The run config the running server was started with: choosing another
/// Strata install restarts the server.
static STRATA_CHILD_CONFIG: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The runtime folder the running server was started in.
static STRATA_CHILD_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Set by a Settings switch that is waiting for the lifecycle lock, so a
/// boot or watchdog start of Strata (which holds that lock while the model
/// loads) gives up instead of making the user wait up to ten minutes.
static STRATA_START_ABORT: AtomicUsize = AtomicUsize::new(0);

/// Ask a Strata start that is still loading to stop.
pub fn abort_strata_start() {
    STRATA_START_ABORT.fetch_add(1, Ordering::Relaxed);
}

#[must_use]
pub fn strata_dir(root: &Path) -> PathBuf {
    let base = root.join("strata");
    let current = base.join(format!("Strata-{STRATA_VERSION}"));
    if own_strata_installed_in(&current) {
        return current;
    }
    // Keep a completed older install usable instead of moving its weights.
    let mut older: Vec<PathBuf> = std::fs::read_dir(&base)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .filter(|dir| own_strata_installed_in(dir))
                .collect()
        })
        .unwrap_or_default();
    older.sort_by_key(|dir| {
        std::fs::metadata(dir)
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH)
    });
    older.pop().unwrap_or(current)
}

fn strata_install_dir(root: &Path) -> PathBuf {
    root.join("strata").join(format!("Strata-{STRATA_VERSION}"))
}

/// 0.2.23 keeps the Terminal's sources, venv and run configs below
/// `terminal/`; an installed Terminal uses `terminal/current`. Older source
/// installs keep everything in the folder itself.
fn strata_runtime_dir(dir: &Path) -> PathBuf {
    let terminal = dir.join("terminal");
    let current = terminal.join("current");
    let current = std::fs::read_to_string(current.join("current.txt"))
        .ok()
        .map(|text| PathBuf::from(text.trim()))
        .filter(|path| path.is_absolute())
        .unwrap_or(current);
    if current.join("serve").join("server.py").is_file() {
        return current;
    }
    if terminal.join("serve").join("server.py").is_file()
        || terminal.join("setup.py").is_file()
        || terminal.join("strata.py").is_file()
    {
        return terminal;
    }
    dir.to_path_buf()
}

/// Run configs: next to the Terminal, or the app's `install` folder beside an
/// installed `terminal/current`.
fn strata_configs_dir(dir: &Path) -> PathBuf {
    let runtime = strata_runtime_dir(dir);
    let current = dir.join("terminal").join("current");
    if runtime != dir
        && (current.join("current.txt").is_file()
            || current.join("serve").join("server.py").is_file())
    {
        return dir.join("install");
    }
    runtime
}

fn strata_config_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for folder in [
        strata_configs_dir(dir),
        strata_runtime_dir(dir),
        dir.to_path_buf(),
    ] {
        if !dirs.contains(&folder) {
            dirs.push(folder);
        }
    }
    dirs
}

fn strata_python(dir: &Path) -> PathBuf {
    let runtime = strata_runtime_dir(dir);
    let mut bases = vec![runtime.clone()];
    if runtime != dir {
        bases.push(dir.to_path_buf());
    }
    for base in &bases {
        if cfg!(windows) {
            let bundled = base.join("python").join("python.exe");
            if bundled.is_file() {
                return bundled;
            }
            let venv = base.join(".venv").join("Scripts").join("python.exe");
            if venv.is_file() {
                return venv;
            }
        } else {
            let bundled = base.join("python").join("bin").join("python3");
            if bundled.is_file() {
                return bundled;
            }
            let venv = base.join(".venv").join("bin").join("python");
            if venv.is_file() {
                return venv;
            }
        }
    }
    if cfg!(windows) {
        runtime.join(".venv").join("Scripts").join("python.exe")
    } else {
        runtime.join(".venv").join("bin").join("python")
    }
}

fn components_dir() -> Option<PathBuf> {
    std::env::var_os("STRATA_COMPONENTS_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            dirs::data_local_dir().map(|path| {
                path.join(if cfg!(windows) {
                    "Strata/components"
                } else {
                    "strata/components"
                })
            })
        })
}

fn version_key(text: &str) -> Vec<u64> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .take(4)
        .collect()
}

/// The newest installed package of a model-shape engine (`strata-inkling`
/// lives under `shapes/inkling2/engine/<package>` in 0.2.23).
fn newest_component_package(components: &Path, component: &str) -> Option<PathBuf> {
    let shape = match component {
        "strata-inkling" => "inkling2",
        "strata-hy4" => "hy4",
        _ => return None,
    };
    let engine_dir = components.join("shapes").join(shape).join("engine");
    let mut found: Vec<(Vec<u64>, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(engine_dir).ok()?.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let package = entry.path();
        let Ok(text) = std::fs::read_to_string(package.join("engine-component.json")) else {
            continue;
        };
        let manifest = parse_json_file(&text);
        if manifest["id"].as_str() != Some(component) {
            continue;
        }
        let Some(entrypoint) = manifest["entrypoint"].as_str() else {
            continue;
        };
        let entrypoint = Path::new(entrypoint);
        if !entrypoint
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            continue;
        }
        let exe = package.join(entrypoint);
        if exe.is_file() {
            found.push((
                version_key(manifest["version"].as_str().unwrap_or_default()),
                exe,
            ));
        }
    }
    found
        .into_iter()
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, exe)| exe)
}

// A component reference is a released Strata install, not a literal filename.
// This is a stat-only UI resolver; Strata verifies the package again at launch.
fn strata_engine_path(dir: &Path, cfg: &serde_json::Value) -> Option<PathBuf> {
    let exe = cfg["exe"].as_str()?;
    if let Some(component) = exe.strip_prefix("component:") {
        let components = components_dir()?;
        // Setup can write the general `strata-engine` reference into an
        // Inkling config; Strata's own start path finds the shape engine by
        // the config's `arch`. Do the same for status/update lookups.
        let component =
            if (component.is_empty() || component == "strata-engine") && config_is_inkling(cfg) {
                "strata-inkling"
            } else {
                component
            };
        if component == "strata-engine" {
            let state = parse_json_file(
                &std::fs::read_to_string(components.join(".updates/state.json")).ok()?,
            );
            let active = std::path::Path::new(state["engine"]["active"].as_str()?);
            if active.components().count() != 1
                || !matches!(
                    active.components().next(),
                    Some(std::path::Component::Normal(_))
                )
            {
                return None;
            }
            let package = components.join("engine").join(active);
            let manifest = parse_json_file(
                &std::fs::read_to_string(package.join("engine-component.json")).ok()?,
            );
            let entry = std::path::Path::new(manifest["entrypoint"].as_str()?);
            if !entry
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
            {
                return None;
            }
            return Some(package.join(entry));
        }
        return newest_component_package(&components, component);
    }
    Some(config_path(dir, cfg, exe))
}

fn config_path(dir: &Path, cfg: &serde_json::Value, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        dir.join(cfg["cwd"].as_str().unwrap_or(".")).join(path)
    }
}

/// The newest usable run config of one Strata folder. 0.2.23 names the two
/// Inkling profiles `strata-inkling-2-mini-sq-10.json` / `...-sq-15.json`;
/// older installs keep their `strata-<size>.json`.
fn newest_model_config(folder: &Path) -> Option<PathBuf> {
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| model_config_name(path).is_some())
        .max_by_key(|path| {
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH)
        })
}

fn strata_config(dir: &Path) -> PathBuf {
    for folder in strata_config_dirs(dir) {
        if let Some(path) = newest_model_config(&folder) {
            return path;
        }
    }
    strata_configs_dir(dir).join(StrataSetupProfile::Sq10.config_name())
}

fn profile_config(dir: &Path, profile: StrataSetupProfile) -> PathBuf {
    let primary = strata_configs_dir(dir).join(profile.config_name());
    if primary.is_file() {
        return primary;
    }
    let runtime = strata_runtime_dir(dir).join(profile.config_name());
    if runtime.is_file() {
        return runtime;
    }
    primary
}

fn own_strata_installed_in(dir: &Path) -> bool {
    let runtime = strata_runtime_dir(dir);
    strata_python(&runtime).is_file()
        && runtime.join("serve").join("server.py").is_file()
        && strata_config(dir).is_file()
}

/// The value after `flag` in a run config's `args`.
fn args_value<'a>(cfg: &'a serde_json::Value, flag: &str) -> Option<&'a str> {
    let args = cfg.get("args")?.as_array()?;
    let index = args.iter().position(|arg| arg.as_str() == Some(flag))?;
    args.get(index + 1)?.as_str()
}

/// The `.strata` file a run config starts: the value after `--native`.
fn config_native_file(cfg: &serde_json::Value) -> Option<&str> {
    args_value(cfg, "--native")
}

/// The exact `model_name` a run config asks the server to serve.
#[must_use]
pub fn strata_config_model(config: &Path) -> Option<String> {
    let cfg = parse_json_file(&std::fs::read_to_string(config).ok()?);
    cfg.get("model_name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
}

/// True when this run config starts exactly `profile`: the same model id, the
/// profile's `.strata` file after `--native`, 8192 context and no pictures.
/// A newest, adopted or other profile's config never matches.
fn config_selects_profile(config: &Path, profile: StrataSetupProfile) -> bool {
    let cfg = parse_json_file(&std::fs::read_to_string(config).unwrap_or_default());
    let native = config_native_file(&cfg)
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str());
    cfg["model_name"].as_str() == Some(profile.model_name())
        && native.is_some_and(|name| name.eq_ignore_ascii_case(profile.native_file()))
        && args_value(&cfg, "--max-context") == Some("8192")
        && !cfg["args"]
            .as_array()
            .is_some_and(|args| args.iter().any(|arg| arg.as_str() == Some("--vision")))
}

/// Canonical runtime directory and run config path for a managed Strata profile
/// (matching `profile_location` without requiring files on disk yet).
pub(crate) fn strata_profile_paths(root: &Path, profile: StrataSetupProfile) -> (PathBuf, PathBuf) {
    let install = strata_install_dir(root);
    (
        strata_runtime_dir(&install),
        profile_config(&install, profile),
    )
}

/// Verified runtime folder and run config of one managed profile on disk.
pub(crate) fn strata_profile_location(
    root: &Path,
    profile: StrataSetupProfile,
) -> Option<(PathBuf, PathBuf)> {
    profile_location(root, profile)
}

/// The exact runtime folder and run config of one managed profile. Never the
/// newest config of the folder, an adopted folder or a foreign install.
fn profile_location(root: &Path, profile: StrataSetupProfile) -> Option<(PathBuf, PathBuf)> {
    let install = strata_install_dir(root);
    let dir = strata_runtime_dir(&install);
    let config = profile_config(&install, profile);
    (strata_python(&install).is_file()
        && dir.join("serve").join("server.py").is_file()
        && config.is_file()
        && config_selects_profile(&config, profile))
    .then_some((dir, config))
}

/// Check the interpreter, server script and run config used by a managed start.
#[must_use]
pub fn own_strata_installed(root: &Path) -> bool {
    own_strata_installed_in(&strata_dir(root))
}

/// The Strata that starts: a folder the user installed and chose, while it
/// is still usable, or else Suflyor's own install.
#[must_use]
pub fn strata_installed(root: &Path) -> bool {
    adopted_strata().is_some() || own_strata_installed(root)
}

// ---- a Strata the user installed before ------------------------------------

/// A Strata folder and the model run config in it (`strata-<model>.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundStrata {
    pub dir: PathBuf,
    pub config: PathBuf,
    /// The config's `model_name`, else the tag in its file name.
    pub model: String,
}

impl FoundStrata {
    /// File-backed run configs can outlive a model that was moved or deleted.
    /// Older embedded-model configurations do not carry a native file argument.
    #[must_use]
    pub fn has_configured_weights(&self) -> bool {
        let Ok(text) = std::fs::read_to_string(&self.config) else {
            return false;
        };
        let cfg = parse_json_file(&text);
        let Some(args) = cfg["args"].as_array() else {
            return false;
        };
        args.iter().enumerate().all(|(index, arg)| {
            let Some(flag @ ("--native" | "--engram" | "--pack")) = arg.as_str() else {
                return true;
            };
            let Some(value) = args.get(index + 1).and_then(serde_json::Value::as_str) else {
                return false;
            };
            if value.trim().is_empty() || value.starts_with("--") {
                return false;
            }
            let path = config_path(&self.dir, &cfg, value);
            if flag != "--native" {
                return path.exists();
            }
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
            {
                return path.file_name().is_some_and(|name| {
                    !super::inventory::auxiliary_gguf(&name.to_string_lossy().to_ascii_lowercase())
                }) && super::valid_custom_gguf_path(&path.to_string_lossy()).is_some();
            }
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() > 0)
        })
    }

    /// The venv, the server script and the model config are all in place.
    #[must_use]
    pub fn usable(&self) -> bool {
        strata_python(&self.dir).is_file()
            && self.dir.join("serve").join("server.py").is_file()
            && model_config_name(&self.config).is_some()
    }
}

static ADOPTED: Mutex<Option<FoundStrata>> = Mutex::new(None);

/// Use the user's own Strata (`dir` + `config` from the saved config), or,
/// with an empty `dir`, Suflyor's install. Called at boot and on a choice.
pub fn set_adopted_strata(dir: &str, config: &str) {
    let found = (!dir.trim().is_empty() && !config.trim().is_empty()).then(|| {
        let config = PathBuf::from(config);
        let dir = strata_runtime_dir(Path::new(dir));
        FoundStrata {
            dir,
            model: model_config_name(&config).unwrap_or_default(),
            config,
        }
    });
    *ADOPTED.lock().unwrap_or_else(|p| p.into_inner()) = found;
}

/// The chosen Strata while its folder is still usable. A moved or deleted
/// folder, or paths from another PC's profile, fall back to Suflyor's own.
#[must_use]
pub fn adopted_strata() -> Option<FoundStrata> {
    ADOPTED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .filter(FoundStrata::usable)
}

/// A Strata model run config is a JSON object with `exe` and `args`; the
/// server keeps its chat settings beside it as `*.shared-settings.json`.
/// Returns the model name to show.
fn model_config_name(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_str()?;
    let tag = file.strip_prefix("strata-")?.strip_suffix(".json")?;
    if tag.ends_with(".shared-settings") {
        return None;
    }
    let cfg = parse_json_file(&std::fs::read_to_string(path).ok()?);
    if cfg.get("exe").and_then(serde_json::Value::as_str).is_none()
        || !cfg.get("args").is_some_and(serde_json::Value::is_array)
    {
        return None;
    }
    Some(
        cfg.get("model_name")
            .and_then(serde_json::Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .map_or_else(|| tag.to_ascii_uppercase(), str::to_owned),
    )
}

/// JSON a user may have saved from Notepad (with a UTF-8 BOM); Null when
/// it does not parse.
fn parse_json_file(text: &str) -> serde_json::Value {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or(serde_json::Value::Null)
}

/// The usable model configs of one Strata folder, newest first.
#[must_use]
pub fn strata_in_folder(dir: &Path) -> Vec<FoundStrata> {
    let runtime = strata_runtime_dir(dir);
    let mut found: Vec<(std::time::SystemTime, FoundStrata)> = Vec::new();
    for configs in strata_config_dirs(dir) {
        let Ok(entries) = std::fs::read_dir(configs) else {
            continue;
        };
        for config in entries.flatten().map(|entry| entry.path()) {
            let Some(model) = model_config_name(&config) else {
                continue;
            };
            let at = std::fs::metadata(&config)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            let found_item = FoundStrata {
                dir: runtime.clone(),
                config,
                model,
            };
            if found_item.usable()
                && !found
                    .iter()
                    .any(|(_, existing)| existing.config == found_item.config)
            {
                found.push((at, found_item));
            }
        }
    }
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    found.into_iter().map(|(_, found)| found).collect()
}

/// Strata's per-user file: the folders this user ran Strata from, and where
/// the model files are.
fn strata_settings_file() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .map(|d| d.join("Strata").join("settings.json"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
            .map(|d| d.join("strata").join("settings.json"))
    }
}

/// Fixed drive roots (`C:\`, `D:\`…). Network and removable drives are left
/// out: listing them can hang or wake a disk.
#[cfg(windows)]
fn fixed_drives() -> Vec<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: no arguments; returns a bit mask of drive letters.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", char::from(b'A' + i)))
        .filter(|root| {
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call.
            unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) == DRIVE_FIXED }
        })
        .map(PathBuf::from)
        .collect()
}

#[cfg(not(windows))]
fn fixed_drives() -> Vec<PathBuf> {
    Vec::new()
}

/// A folder that may hold Strata: named `Strata…`, or with Strata's server
/// script inside.
fn looks_like_strata(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.to_ascii_lowercase().starts_with("strata") && !n.eq_ignore_ascii_case("strata-data")
    }) || path.join("serve").join("server.py").is_file()
        || path
            .join("terminal")
            .join("serve")
            .join("server.py")
            .is_file()
        || path.join("terminal").join("setup.py").is_file()
}

/// Strata-looking folders in `base` and, with `depth` 2, one level below
/// (`D:\AI\Strata`). Folders the user does not keep programs in are skipped.
fn strata_folders_under(base: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    // Real folders only: a link or junction may point at a slow or missing
    // network share.
    for path in entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
    {
        if looks_like_strata(&path) {
            out.push(path);
            continue;
        }
        let skip = path.file_name().and_then(|n| n.to_str()).is_none_or(|n| {
            n.starts_with(['$', '.'])
                || [
                    "windows",
                    "programdata",
                    "appdata",
                    "node_modules",
                    "system volume information",
                ]
                .contains(&n.to_ascii_lowercase().as_str())
        });
        if depth > 1 && !skip {
            strata_folders_under(&path, depth - 1, out);
        }
    }
}

/// Where people unpack a downloaded Strata: the drive roots and a folder
/// below them, the home folder, Desktop, Downloads and Documents.
fn usual_strata_folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for drive in fixed_drives() {
        strata_folders_under(&drive, 2, &mut out);
    }
    if let Some(home) = dirs::home_dir() {
        strata_folders_under(&home, 2, &mut out);
    }
    for dir in [
        dirs::desktop_dir(),
        dirs::download_dir(),
        dirs::document_dir(),
    ]
    .into_iter()
    .flatten()
    {
        strata_folders_under(&dir, 2, &mut out);
    }
    out
}

/// Strata installs on this PC other than Suflyor's own: the folders Strata's
/// own setup remembered, `Strata*` folders next to them and next to its data
/// folder, then the usual places on fixed drives (two folder levels deep).
/// Lists a few hundred folders; callers keep it off the UI thread.
#[must_use]
pub fn find_existing_strata(root: &Path) -> Vec<FoundStrata> {
    let settings = strata_settings_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map_or(serde_json::Value::Null, |t| parse_json_file(&t));
    let mut folders: Vec<PathBuf> = settings
        .get("installs")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(PathBuf::from)
        .collect();
    let mut parents: Vec<PathBuf> = folders
        .iter()
        .filter_map(|f| f.parent().map(Path::to_path_buf))
        .collect();
    if let Some(data) = settings.get("data_dir").and_then(serde_json::Value::as_str) {
        if let Some(parent) = Path::new(data).parent() {
            parents.push(parent.to_path_buf());
        }
    }
    for parent in parents {
        if let Ok(entries) = std::fs::read_dir(&parent) {
            folders.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                p.is_dir()
                    && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        n.to_ascii_lowercase().starts_with("strata")
                            && !n.eq_ignore_ascii_case("strata-data")
                    })
            }));
        }
    }
    folders.extend(usual_strata_folders());
    if let Some(data) = dirs::data_local_dir() {
        folders.push(data.join(if cfg!(windows) { "Strata" } else { "strata" }));
    }
    let own = strata_dir(root);
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for folder in folders {
        let key = folder.to_string_lossy().to_ascii_lowercase();
        if seen.contains(&key) || same_dir(&folder, &own) {
            continue;
        }
        seen.push(key);
        found.extend(strata_in_folder(&folder));
    }
    found
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// True only for Suflyor's loopback Strata endpoint.
#[must_use]
pub fn is_managed_strata_endpoint(base_url: &str) -> bool {
    is_loopback_v1_on_port(base_url, STRATA_PORT)
}

/// True when `cfg` points at a Suflyor-managed Strata server on `:8090` and NOT
/// at an externally attached server on the same port.
#[must_use]
pub fn is_managed_strata_config(cfg: &crate::config::Config) -> bool {
    if cfg.ai_local_ownership == crate::config::LocalServerOwnership::External
        || !is_managed_strata_endpoint(&cfg.ai_local_base_url)
    {
        return false;
    }
    if cfg.ai_local_ownership == crate::config::LocalServerOwnership::Managed {
        return true;
    }
    // Legacy `Auto`: require a positive Strata signal so a legacy external
    // OpenAI-compatible server on :8090 with an arbitrary model ID is not
    // misclassified as managed Strata.
    let model_lc = cfg.ai_local_model.trim().to_ascii_lowercase();
    model_lc.is_empty()
        || model_lc.starts_with("inkling")
        || !cfg.ai_strata_dir.trim().is_empty()
        || !cfg.ai_strata_config.trim().is_empty()
        || cfg
            .ai_local_recipe
            .as_deref()
            .and_then(super::catalog::active_catalog_engine_for_recipe)
            == Some(super::catalog::EngineId::Strata)
        || strata_running()
}

/// The oldest NVIDIA compute capability whose code the ready-made CUDA 13
/// engine carries (upstream `CUDA13_MIN_ARCH`). Pascal (6.x) and Volta (7.0)
/// are an experimental CUDA 12 opt-in there, not the guided install.
const NVIDIA_ARCH_FLOOR: u32 = 75;
/// The oldest NVIDIA driver the ready-made CUDA 13 engine runs on. Pinned
/// upstream builds its packages with CUDA 13.0 and a `min_driver` around
/// 580.65; an older driver routes setup to its experimental CUDA 12 engine,
/// which the guide does not treat as a supported install.
const NVIDIA_DRIVER_FLOOR: &str = "580.65";

/// One NVIDIA card as `nvidia-smi` reports it: the number `--gpu` pins, its
/// memory, its compute capability (`86`, `120`) and its driver version.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NvidiaCard {
    index: u32,
    vram_mib: u64,
    arch: u32,
    driver: Option<String>,
}

fn parse_nvidia_cards(text: &str) -> Vec<NvidiaCard> {
    text.lines()
        .filter_map(|line| {
            // index,name,memory.total,compute_cap,driver_version: the name
            // may itself contain a comma, so split from the right.
            let mut tail = line.rsplitn(4, ',');
            let driver = tail.next()?.trim().to_string();
            let arch = tail.next()?.trim().replace('.', "");
            let vram_mib = tail.next()?.trim().parse().ok()?;
            let index = tail.next()?.split(',').next()?.trim().parse().ok()?;
            Some(NvidiaCard {
                index,
                vram_mib,
                arch: arch.parse().ok()?,
                driver: (!driver.is_empty()).then_some(driver),
            })
        })
        .collect()
}

/// Every NVIDIA card, numbered as `nvidia-smi` numbers them.
fn detect_nvidia_cards() -> Vec<NvidiaCard> {
    let Ok(out) = super::run_capture(
        "nvidia-smi",
        &[
            "--query-gpu=index,name,memory.total,compute_cap,driver_version",
            "--format=csv,noheader,nounits",
        ],
    ) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_nvidia_cards(&String::from_utf8_lossy(&out.stdout))
}

/// The largest NVIDIA card the supported engine runs on: RTX 20 or newer and
/// a driver the ready-made CUDA 13 engine accepts. A PC whose only cards are
/// older (Pascal / Volta) or under that driver gets the remote option instead
/// of an install upstream would refuse or route through its experimental build.
fn supported_nvidia_card() -> Option<NvidiaCard> {
    detect_nvidia_cards()
        .into_iter()
        .filter(|card| {
            card.arch >= NVIDIA_ARCH_FLOOR
                && card
                    .driver
                    .as_deref()
                    .is_some_and(|driver| version_key(driver) >= version_key(NVIDIA_DRIVER_FLOOR))
        })
        .max_by_key(|card| card.vram_mib)
}

/// The largest supported AMD card: its architecture and dedicated VRAM, read
/// without ROCm from the kernel's KFD topology and amdgpu sysfs. A card whose
/// architecture Strata does not ship an engine for, or whose size cannot be
/// read, is not offered.
#[cfg(target_os = "linux")]
fn detect_amd_cards() -> Vec<(String, u64)> {
    const SUPPORTED: [&str; 12] = [
        "gfx906", "gfx1030", "gfx1031", "gfx1032", "gfx1100", "gfx1101", "gfx1102", "gfx1103",
        "gfx1150", "gfx1151", "gfx1200", "gfx1201",
    ];
    let nodes = Path::new("/sys/class/kfd/kfd/topology/nodes");
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(nodes) else {
        return found;
    };
    for node in entries.flatten() {
        let Ok(properties) = std::fs::read_to_string(node.path().join("properties")) else {
            continue;
        };
        let mut target = 0_u64;
        let mut simds = 0_u64;
        let mut minor = None;
        for line in properties.lines() {
            let Some((key, value)) = line.split_once(' ') else {
                continue;
            };
            match key {
                "gfx_target_version" => target = value.trim().parse().unwrap_or(0),
                "simd_count" => simds = value.trim().parse().unwrap_or(0),
                "drm_render_minor" => minor = value.trim().parse::<u64>().ok(),
                _ => {}
            }
        }
        if target == 0 || simds == 0 {
            continue;
        }
        let arch = format!(
            "gfx{}{:x}{:x}",
            target / 10000,
            (target / 100) % 100,
            target % 100
        );
        if !SUPPORTED.contains(&arch.as_str()) {
            continue;
        }
        let Some(minor) = minor else {
            continue;
        };
        let device = Path::new("/sys/class/drm")
            .join(format!("renderD{minor}"))
            .join("device");
        let Ok(text) = std::fs::read_to_string(device.join("mem_info_vram_total")) else {
            continue;
        };
        let Ok(bytes) = text.trim().parse::<u64>() else {
            continue;
        };
        if bytes > 0 {
            found.push((arch, bytes));
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn detect_amd_vram_gib() -> Option<u64> {
    detect_amd_cards()
        .into_iter()
        .map(|(_, bytes)| bytes)
        .max()
        .map(|bytes| bytes.div_ceil(GIB))
}

#[cfg(not(target_os = "linux"))]
fn detect_amd_cards() -> Vec<(String, u64)> {
    Vec::new()
}

#[cfg(windows)]
fn detect_amd_vram_gib() -> Option<u64> {
    // AdapterRAM in Win32_VideoController stops at 4 GB; the display-class
    // registry keeps the full 64-bit size. Only the discrete cards 0.2.23 has a
    // Windows HIP engine for are counted (integrated Radeons are not offered).
    const SCRIPT: &str = r#"$ErrorActionPreference='SilentlyContinue'
$k='HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
$ids='VEN_1002&DEV_(744C|7448|745E|747E|7480|7590|7550|7551|73BF|73AF|73A5|73A1|73DF|73FF|73EF|73E3)'
$best=[uint64]0
Get-ChildItem $k | ForEach-Object {
  $p=Get-ItemProperty $_.PSPath
  $d=[string]$p.DriverDesc
  if ($d -match 'AMD|Radeon' -and ([string]$p.MatchingDeviceId -match $ids)) {
    $v=$p.'HardwareInformation.qwMemorySize'
    if ($v -is [byte[]]) { if ($v.Length -ge 8) { $v=[BitConverter]::ToUInt64($v,0) } else { $v=0 } }
    try { $n=[uint64]$v } catch { $n=[uint64]0 }
    if ($n -gt $best) { $best=$n }
  }
}
$best"#;
    let out = super::run_capture(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", SCRIPT],
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let bytes = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()?;
    (bytes > 0).then(|| bytes.div_ceil(GIB))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn detect_amd_vram_gib() -> Option<u64> {
    None
}

/// What this PC has against Strata's needs. Detection runs PowerShell and
/// nvidia-smi, so callers keep it off the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrataHardware {
    pub ram_gib: Option<u64>,
    pub vram_gib: Option<u64>,
    /// `None` means no graphics backend Strata's engine packages can use;
    /// Inkling 2 Mini has no CPU engine, so this PC gets no managed profile.
    pub backend: Option<StrataBackend>,
}

impl StrataHardware {
    #[must_use]
    pub fn detect() -> Self {
        let ram_gib = super::detect_system_ram_gib();
        if let Some(card) = supported_nvidia_card() {
            return Self {
                ram_gib,
                vram_gib: Some(card.vram_mib.div_ceil(1024)),
                backend: Some(StrataBackend::Cuda),
            };
        }
        if let Some(vram_gib) = detect_amd_vram_gib() {
            return Self {
                ram_gib,
                vram_gib: Some(vram_gib),
                backend: Some(StrataBackend::Hip),
            };
        }
        Self {
            ram_gib,
            vram_gib: None,
            backend: None,
        }
    }

    /// Strata 0.2.23 speed estimate at 8K, one slot and no vision. HIP keeps
    /// the KV cache on the GPU, so a desktop Radeon needs one more GiB than
    /// CUDA to keep SQ-15 resident. The wizard supports profiles up to SQ-15.
    #[must_use]
    pub fn setup_profile(self) -> Option<StrataSetupProfile> {
        let sq15_vram = match self.backend? {
            StrataBackend::Cuda => StrataSetupProfile::Sq15.min_vram_gib(),
            StrataBackend::Hip => 17,
        };
        let vram = self.vram_gib?;
        let ram = self.ram_gib?;
        if vram >= sq15_vram && ram >= StrataSetupProfile::Sq15.min_ram_gib() {
            Some(StrataSetupProfile::Sq15)
        } else if vram >= StrataSetupProfile::Sq10.min_vram_gib()
            && ram >= StrataSetupProfile::Sq10.min_ram_gib()
        {
            Some(StrataSetupProfile::Sq10)
        } else {
            None
        }
    }

    #[must_use]
    pub fn meets_recommendation(self) -> bool {
        self.setup_profile().is_some()
    }

    /// Compact Settings caption; call on the hardware-discovery thread.
    #[must_use]
    pub fn describe_short(self, ru: bool) -> String {
        let ram = self
            .ram_gib
            .map_or_else(|| "?".to_string(), |v| v.to_string());
        let name = match self.backend {
            Some(StrataBackend::Cuda) => self.vram_gib.and_then(|_| {
                let out = super::run_capture(
                    "nvidia-smi",
                    &[
                        "--query-gpu=name,memory.total",
                        "--format=csv,noheader,nounits",
                    ],
                )
                .ok()?;
                if !out.status.success() {
                    return None;
                }
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter_map(|line| {
                        let (name, memory) = line.rsplit_once(',')?;
                        Some((name.trim().to_string(), memory.trim().parse::<u64>().ok()?))
                    })
                    .max_by_key(|(_, memory)| *memory)
                    .map(|(name, _)| name)
            }),
            Some(StrataBackend::Hip) | None => None,
        };
        let gpu = match (self.vram_gib, self.backend, ru) {
            (Some(vram), Some(StrataBackend::Hip), true) => {
                format!("видеокарта AMD с {vram} ГБ")
            }
            (Some(vram), Some(StrataBackend::Hip), false) => {
                format!("AMD GPU with {vram} GB")
            }
            (Some(vram), _, true) => format!("{} с {vram} ГБ", name.as_deref().unwrap_or("NVIDIA")),
            (Some(vram), _, false) => {
                format!("{} with {vram} GB", name.as_deref().unwrap_or("NVIDIA GPU"))
            }
            (None, _, true) => "нет поддерживаемой видеокарты".to_string(),
            (None, _, false) => "no supported graphics card".to_string(),
        };
        if ru {
            format!("Этот ПК: {ram} ГБ RAM, {gpu}")
        } else {
            format!("This PC: {ram} GB RAM, {gpu}")
        }
    }

    #[must_use]
    pub fn describe(self, ru: bool) -> String {
        let ram = self
            .ram_gib
            .map_or_else(|| "?".to_string(), |v| v.to_string());
        let gpu = match (self.vram_gib, self.backend, ru) {
            (Some(vram), Some(StrataBackend::Hip), true) => {
                format!("видеокарта AMD {vram} ГБ")
            }
            (Some(vram), Some(StrataBackend::Hip), false) => format!("AMD GPU {vram} GB"),
            (Some(vram), _, true) => format!("видеокарта NVIDIA {vram} ГБ"),
            (Some(vram), _, false) => format!("NVIDIA GPU {vram} GB"),
            (None, _, true) => "поддерживаемая видеокарта не найдена".to_string(),
            (None, _, false) => "no supported GPU found".to_string(),
        };
        match (ru, self.meets_recommendation()) {
            (true, true) => format!("Этот ПК: {ram} ГБ RAM, {gpu} — подходит."),
            (true, false) => format!(
                "Этот ПК: {ram} ГБ RAM, {gpu}. Нужно от {STRATA_MIN_RAM_GIB} ГБ RAM и от {STRATA_MIN_VRAM_GIB} ГБ VRAM: у Inkling 2 Mini нет процессорного движка, поэтому без поддерживаемой видеокарты Strata не запустится."
            ),
            (false, true) => format!("This PC: {ram} GB RAM, {gpu} — fits."),
            (false, false) => format!(
                "This PC: {ram} GB RAM, {gpu}. Strata needs {STRATA_MIN_RAM_GIB} GB RAM and {STRATA_MIN_VRAM_GIB} GB VRAM or more: Inkling 2 Mini has no CPU engine, so without a supported graphics card Strata cannot run."
            ),
        }
    }
}

// ---- install ---------------------------------------------------------------

/// Download the pinned Strata source, check it, and install one fixed Inkling
/// profile without questions and without starting the server. Resumable: a
/// second run reuses the unpacked source, and Strata's setup resumes its own
/// downloads. Older completed Strata folders are left untouched.
pub fn install_strata_profile(
    root: &Path,
    profile: StrataSetupProfile,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    let hardware = StrataHardware::detect();
    install_strata_profile_detected(root, profile, hardware, cancel, on)
}

fn install_strata_profile_detected(
    root: &Path,
    profile: StrataSetupProfile,
    hardware: StrataHardware,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    let Some(backend) = hardware.backend else {
        bail!(
            "Strata needs a supported NVIDIA or AMD graphics card: Inkling 2 Mini has no CPU engine"
        );
    };
    if hardware.vram_gib.unwrap_or(0) < profile.min_vram_gib()
        || hardware.ram_gib.unwrap_or(0) < profile.min_ram_gib()
    {
        bail!(
            "Strata {} needs {} GB VRAM and {} GB RAM; this PC reports {} GB VRAM and {} GB RAM",
            profile.model(),
            profile.min_vram_gib(),
            profile.min_ram_gib(),
            hardware
                .vram_gib
                .map_or_else(|| "?".to_string(), |vram| vram.to_string()),
            hardware
                .ram_gib
                .map_or_else(|| "?".to_string(), |ram| ram.to_string()),
        );
    }
    let dir = prepare_strata_source(root, profile.install_disk_bytes(), cancel, on)?;
    // Pin the card setup installs for. Without it, setup picks the largest
    // card, which may be an unsupported Pascal/Volta one beside a supported
    // RTX card.
    let gpu = (backend == StrataBackend::Cuda)
        .then(supported_nvidia_card)
        .flatten()
        .map(|card| card.index);
    run_setup(&dir, profile, backend, gpu, cancel, on)?;
    let config = profile_config(&dir, profile);
    if !config.is_file() {
        bail!(
            "Strata setup finished without the {} run config",
            profile.model()
        );
    }
    apply_profile_defaults(&config, profile)?;
    if !own_strata_installed_in(&dir) {
        bail!("Strata setup finished without an installed model");
    }
    verify_engine_component(&config, backend)?;
    Ok(())
}

/// Prepare the trusted Terminal and its interpreter for hardware discovery without installing weights.
#[cfg(any(windows, target_os = "linux"))]
pub fn prepare_strata_catalogue(
    root: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<PathBuf> {
    let dir = prepare_strata_source(root, 0, cancel, on)?;
    if !strata_python(&dir).is_file() {
        #[cfg(windows)]
        let mut command = {
            let mut command = std::process::Command::new("cmd.exe");
            command.args(["/d", "/c", "START-HERE.bat", "--help"]);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["setup.sh", "--help"]);
            command
        };
        run_setup_command(&dir, &mut command, cancel, on)?;
    }
    Ok(dir)
}

fn prepare_strata_source(
    root: &Path,
    needed_weights: u64,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<PathBuf> {
    let base = root.join("strata");
    std::fs::create_dir_all(&base).with_context(|| format!("create {}", base.display()))?;
    let dir = strata_install_dir(root);
    if !own_strata_installed_in(&dir) && !dir.join("START-HERE.bat").is_file() {
        // Only a fresh install: a resumed one already holds part of the model
        // files, possibly in a data folder on another drive.
        let data_root = crate::paths::model_storage_root()
            .map(|storage| storage.join("Strata-data"))
            .unwrap_or_else(|| base.join("Strata-data"));
        ensure_disk_space(&base, STRATA_SOURCE_VENV_BYTES, on)?;
        ensure_disk_space(&data_root, needed_weights, on)?;
        if let Some(components) = components_dir() {
            ensure_disk_space(&components, STRATA_ENGINE_BYTES, on)?;
        }
        let zip = base.join(format!("strata-{STRATA_VERSION}.zip"));
        on(Progress::Step(format!(
            "Downloading Strata {STRATA_VERSION}"
        )));
        curl_resumable(
            STRATA_SOURCE_URL,
            &zip,
            STRATA_SOURCE_SIZE,
            "Strata",
            cancel,
            on,
        )?;
        if !pinned_file_matches(&zip, STRATA_SOURCE_SIZE, STRATA_SOURCE_SHA256) {
            let _ = std::fs::remove_file(&zip);
            bail!("the Strata download failed its integrity check");
        }
        extract_zip(&zip, &base)?;
        let unpacked = base.join(format!("Strata-{STRATA_SOURCE_REV}"));
        if !unpacked.is_dir() {
            let _ = std::fs::remove_file(&zip);
            bail!("the Strata archive did not contain its source folder");
        }
        if dir.exists() {
            // Only this version's own folder: an earlier extraction that never
            // reached setup. A completed install of another version is never
            // touched.
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("replace incomplete {}", dir.display()))?;
        }
        std::fs::rename(&unpacked, &dir)
            .with_context(|| format!("unpack into {}", dir.display()))?;
        let _ = std::fs::remove_file(&zip);
        if !dir.join("terminal").join("setup.py").is_file() {
            bail!("the Strata archive did not contain terminal/setup.py");
        }
    }
    Ok(dir)
}

/// The existing install action reuses the hardware selection.
pub fn install_strata(root: &Path, cancel: &AtomicBool, on: &dyn Fn(Progress)) -> Result<()> {
    let hardware = StrataHardware::detect();
    let Some(profile) = hardware.setup_profile() else {
        bail!(
            "this PC has no supported Strata profile: {}",
            hardware.describe(false)
        );
    };
    install_strata_profile_detected(root, profile, hardware, cancel, on)
}

/// The managed profile is text-only, one request, no thinking: check what
/// setup wrote, then put the request default in the run config
/// (`reasoning_effort` is what Strata's server reads for requests that name no
/// level).
fn apply_profile_defaults(config: &Path, profile: StrataSetupProfile) -> Result<()> {
    let mut json = parse_json_file(
        &std::fs::read_to_string(config).with_context(|| format!("read {}", config.display()))?,
    );
    if !json.is_object() {
        bail!("the Strata run config is not a JSON object");
    }
    if json["model_name"].as_str() != Some(profile.model_name()) {
        bail!(
            "Strata setup wrote the wrong model name: {}",
            json["model_name"]
        );
    }
    let args = json["args"]
        .as_array()
        .context("the Strata run config has no args")?;
    let native_ok = args.windows(2).any(|pair| {
        pair[0].as_str() == Some("--native")
            && pair[1]
                .as_str()
                .and_then(|path| Path::new(path).file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(profile.native_file()))
    });
    if !native_ok {
        bail!(
            "Strata setup wrote a model file other than {}",
            profile.native_file()
        );
    }
    let context_ok = args
        .windows(2)
        .any(|pair| pair[0].as_str() == Some("--max-context") && pair[1].as_str() == Some("8192"));
    if !context_ok {
        bail!("Strata setup did not write the 8192-token profile context");
    }
    if args.iter().any(|arg| arg.as_str() == Some("--vision")) {
        bail!("Strata setup wrote a vision encoder for a text-only profile");
    }
    if let Some(args) = json["args"].as_array_mut() {
        if let Some(index) = args
            .iter()
            .position(|arg| arg.as_str() == Some("--parallel"))
        {
            if index + 1 < args.len() {
                args[index + 1] = serde_json::json!("1");
            } else {
                args.push(serde_json::json!("1"));
            }
        }
    }
    json["parallel"] = serde_json::json!(1);
    json["reasoning_effort"] = serde_json::json!("none");
    crate::paths::replace_private(config, &serde_json::to_vec_pretty(&json)?)
        .context("write the Strata profile defaults")
}

/// The installed engine component must actually carry code for this PC's
/// card and accept its driver. Setup already asks the signed feed for a
/// fitting package; this reads the selected package back so the guide never
/// claims an install upstream would refuse at start.
fn cuda_arch_covers(arch: &str, card: u32) -> bool {
    if let Some(number) = arch
        .strip_prefix("sm_")
        .and_then(|number| number.parse::<u32>().ok())
    {
        // CUDA cubin rule: same major, card minor equal or newer.
        return number / 10 == card / 10 && number % 10 <= card % 10;
    }
    arch.strip_prefix("compute_")
        .and_then(|number| number.parse::<u32>().ok())
        .is_some_and(|number| card >= number)
}

fn engine_manifest_fits(
    manifest: &serde_json::Value,
    backend: StrataBackend,
    nvidia: Option<&NvidiaCard>,
    amd_arch: Option<&str>,
) -> bool {
    if manifest["id"].as_str() != Some("strata-inkling")
        || manifest["backend"].as_str() != Some(backend.setup_flag())
    {
        return false;
    }
    let archs: Vec<&str> = manifest["archs"]
        .as_array()
        .map(|items| items.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    if !archs.is_empty() {
        match backend {
            StrataBackend::Cuda => {
                let Some(card) = nvidia else {
                    return false;
                };
                if !archs.iter().any(|arch| cuda_arch_covers(arch, card.arch)) {
                    return false;
                }
            }
            StrataBackend::Hip => {
                if let Some(arch) = amd_arch {
                    if !archs
                        .iter()
                        .any(|built| built.split(':').next() == Some(arch))
                    {
                        return false;
                    }
                }
            }
        }
    }
    if backend == StrataBackend::Cuda {
        let need = manifest["min_driver"]["nvidia"]
            .as_str()
            .unwrap_or_default();
        if nvidia
            .and_then(|card| card.driver.as_deref())
            .is_some_and(|have| version_key(have) < version_key(need))
        {
            return false;
        }
    }
    true
}

/// The newest installed `strata-inkling` package that fits this PC. The
/// server's own resolver ignores packages for another card or driver.
fn compatible_inkling_manifest(backend: StrataBackend) -> Option<serde_json::Value> {
    let components = components_dir()?;
    let engine_dir = components.join("shapes").join("inkling2").join("engine");
    let nvidia = (backend == StrataBackend::Cuda)
        .then(supported_nvidia_card)
        .flatten();
    let amd = detect_amd_cards()
        .into_iter()
        .max_by_key(|(_, bytes)| *bytes)
        .map(|(arch, _)| arch);
    let mut found: Vec<(Vec<u64>, serde_json::Value)> = Vec::new();
    for entry in std::fs::read_dir(engine_dir).ok()?.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path().join("engine-component.json")) else {
            continue;
        };
        let manifest = parse_json_file(&text);
        if !engine_manifest_fits(&manifest, backend, nvidia.as_ref(), amd.as_deref()) {
            continue;
        }
        found.push((
            version_key(manifest["version"].as_str().unwrap_or_default()),
            manifest,
        ));
    }
    found
        .into_iter()
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, manifest)| manifest)
}

fn verify_engine_component(config: &Path, backend: StrataBackend) -> Result<()> {
    let cfg = parse_json_file(&std::fs::read_to_string(config).unwrap_or_default());
    let Some(component) = cfg["exe"]
        .as_str()
        .and_then(|exe| exe.strip_prefix("component:"))
    else {
        bail!("{STRATA_ENGINE_UNSUPPORTED}the run config names no engine component");
    };
    if component != "strata-inkling" && !(component == "strata-engine" && config_is_inkling(&cfg)) {
        bail!("{STRATA_ENGINE_UNSUPPORTED}the run config names {component}");
    }
    if compatible_inkling_manifest(backend).is_none() {
        bail!(
            "{STRATA_ENGINE_UNSUPPORTED}no installed Inkling engine package covers this graphics card and driver"
        );
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
fn run_setup(
    dir: &Path,
    profile: StrataSetupProfile,
    backend: StrataBackend,
    gpu: Option<u32>,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    use std::process::Command;

    #[cfg(windows)]
    let mut cmd = {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "START-HERE.bat"]);
        command
    };
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut command = Command::new("/bin/sh");
        command.arg("setup.sh");
        command
    };
    if let Some(storage) = crate::paths::model_storage_root() {
        cmd.arg("--data-dir").arg(storage.join("Strata-data"));
    }
    cmd.args([
        "--yes",
        "--family",
        "inkling-2-mini",
        "--model",
        profile.model(),
        "--context",
        "8192",
        "--parallel",
        "1",
        "--vision",
        "no",
        "--backend",
        backend.setup_flag(),
    ]);
    if let Some(gpu) = gpu {
        cmd.arg("--gpu").arg(gpu.to_string());
    }
    cmd.args(["--no-start", "--no-browser", "--port", STRATA_PORT]);
    run_setup_command(dir, &mut cmd, cancel, on)
}

#[cfg(any(windows, target_os = "linux"))]
fn run_setup_command(
    dir: &Path,
    cmd: &mut std::process::Command,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    use super::CANCEL_SENTINEL;
    use std::{io::Write, process::Stdio, sync::mpsc};

    cmd.current_dir(dir)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        // A closed stdin makes the batch file's `pause` return at once.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_owned(cmd).context("start Strata setup")?;

    let (tx, rx) = mpsc::channel::<String>();
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || forward_lines(out, &tx)));
    }
    if let Some(err) = child.stderr.take() {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || forward_lines(err, &tx)));
    }
    drop(tx);

    let mut log = create_private_log(&dir.join("suflyor-setup.log")).ok();
    let mut last = String::new();
    let mut stopped_on: Option<String> = None;
    let mut consume = |line: String| {
        if let Some(file) = log.as_mut() {
            let _ = writeln!(file, "{line}");
        }
        if let Some(reason) = setup_stop_reason(&line) {
            stopped_on = Some(reason);
        }
        if !line.trim().is_empty() {
            last.clone_from(&line);
        }
        on(Progress::Step(line));
    };
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            terminate_child_tree(child);
            bail!("{CANCEL_SENTINEL}");
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => consume(line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Closing both pipes does not guarantee process exit. Remain cancellable.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(50))
            }
        }
        if let Some(status) = child.try_wait()? {
            // A reader may still be forwarding the last [X] line. Bound the
            // drain in case a descendant inherited a pipe and keeps it open.
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                super::bail_if_cancelled(cancel)?;
                match rx.recv_timeout(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(100)),
                ) {
                    Ok(line) => consume(line),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            break status;
        }
    };
    // Not joined: a process the setup left behind could hold a pipe open; the
    // readers end when the last writer closes it.
    drop(readers);
    // START-HERE.bat ends with `pause` after a failure, so its exit code can be
    // 0; the `[X]` line is the reliable sign.
    if let Some(reason) = stopped_on {
        bail!("{STRATA_SETUP_STOPPED}{reason}");
    }
    if !status.success() {
        bail!("Strata setup failed ({status}): {last}");
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run_setup(
    _dir: &Path,
    _profile: StrataSetupProfile,
    _backend: StrataBackend,
    _gpu: Option<u32>,
    _cancel: &AtomicBool,
    _on: &dyn Fn(Progress),
) -> Result<()> {
    bail!("Strata installation is available on Windows and Linux")
}

/// Read a pipe and send one cleaned line per `\n` or `\r` (download meters
/// redraw one line with `\r`).
#[cfg_attr(not(windows), allow(dead_code))]
fn forward_lines<R: std::io::Read>(mut pipe: R, tx: &std::sync::mpsc::Sender<String>) {
    let mut splitter = LineSplitter::default();
    let mut buf = [0_u8; 4096];
    loop {
        let n = match pipe.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for line in splitter.push(&buf[..n]) {
            if tx.send(line).is_err() {
                return;
            }
        }
    }
    if let Some(line) = splitter.finish() {
        let _ = tx.send(line);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Default)]
struct LineSplitter {
    pending: Vec<u8>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl LineSplitter {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &b in bytes {
            if b == b'\n' || b == b'\r' {
                if let Some(line) = clean_setup_line(&self.pending) {
                    lines.push(line);
                }
                self.pending.clear();
            } else {
                self.pending.push(b);
            }
        }
        lines
    }

    fn finish(&mut self) -> Option<String> {
        let line = clean_setup_line(&self.pending);
        self.pending.clear();
        line
    }
}

/// Strata's setup prints a failed check as `[X]  <reason>`.
#[cfg_attr(not(windows), allow(dead_code))]
fn setup_stop_reason(line: &str) -> Option<String> {
    line.strip_prefix("[X]")
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned)
}

/// Drop ANSI escape sequences, trim, and cap the length for a status line.
#[cfg_attr(not(windows), allow(dead_code))]
fn clean_setup_line(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if !c.is_control() {
            out.push(c);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    const MAX: usize = 160;
    Some(if trimmed.chars().count() > MAX {
        let mut cut: String = trimmed.chars().take(MAX).collect();
        cut.push('…');
        cut
    } else {
        trimmed.to_string()
    })
}

// ---- server ----------------------------------------------------------------

/// Outcome of starting Strata, so the UI never claims success it did not see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrataStart {
    /// `/health` reports the model loaded and a short completion answered.
    Ready,
    /// The venv or the run config is missing.
    NotInstalled,
    /// Something we did not start already listens on :8090.
    PortBusy,
    /// The server exited or did not become ready in time.
    FailedToStart,
    /// The user cancelled while the model was loading.
    Cancelled,
}

fn health_reports_loaded(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| json.get("loaded").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

fn first_model_id(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()?
        .get("data")?
        .as_array()?
        .iter()
        .filter_map(|item| item.get("id")?.as_str())
        .map(str::trim)
        .find(|id| !id.is_empty())
        .map(str::to_owned)
}

/// True if anything answers on :8090 (even while the model loads).
#[must_use]
pub fn strata_reachable() -> bool {
    is_reachable(STRATA_HEALTH_URL)
}

/// The model id the running server reports, used as `ai_local_model`.
#[must_use]
pub fn served_strata_model() -> Option<String> {
    curl_success_body(&[
        "-f",
        "-sS",
        "--max-time",
        "3",
        &format!("{STRATA_BASE_URL}/models"),
    ])
    .and_then(|body| first_model_id(&body))
}

/// Strip Inkling's protocol markers (`<|...|>`) and collapse the whitespace so
/// a completion that carried only markers is treated as empty.
#[must_use]
pub fn visible_reply_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<|") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start + 2..].find("|>") else {
            rest = &rest[start..];
            break;
        };
        rest = &rest[start + 2 + end + 2..];
    }
    out.push_str(rest);
    out.chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn reply_text(body: &str) -> Option<String> {
    let reply = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let content = reply
        .get("choices")?
        .as_array()?
        .first()?
        .get("message")?
        .get("content")?
        .as_str()?;
    meaningful_reply_text(content)
}

/// A visible, real answer: protocol markers removed, not empty and not one of
/// Strata's synthetic no-answer sentences (a small `max_tokens` or an
/// exhausted thinking budget produces those instead of an answer).
#[must_use]
pub fn meaningful_reply_text(text: &str) -> Option<String> {
    let visible = visible_reply_text(text);
    let lower = visible.to_ascii_lowercase();
    (!visible.is_empty()
        && !lower.starts_with("[no answer")
        && !lower.contains("the model used all of the reply's token limit")
        && !lower.contains("the model ended its reply without writing one")
        && visible.chars().any(char::is_alphanumeric))
    .then_some(visible)
}

/// One short completion addressed to `model`, after `/health` says the model
/// is loaded. Inkling can open a hidden thinking block even at effort "none";
/// a one-token reasoning budget closes it. The answer budget stays in the
/// 192-256 range upstream's hidden-thinking tests need: with 64/128 the reply
/// can be only Strata's synthetic "no answer" text, while 192+ produces the
/// real answer in two passes.
fn strata_completion(model: &str, timeout_secs: &str, max_tokens: u32) -> Option<String> {
    let health = curl_success_body(&["-f", "-sS", "--max-time", "3", STRATA_HEALTH_URL]);
    if !health.as_deref().is_some_and(health_reports_loaded) {
        return None;
    }
    let mut body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "Reply OK."}],
        "max_tokens": max_tokens,
        "chat_template_kwargs": {"enable_thinking": false},
    });
    if model.to_ascii_lowercase().starts_with("inkling-2-mini-") {
        body["reasoning_effort"] = serde_json::json!("none");
        body["reasoning_budget_tokens"] = serde_json::json!(1);
    }
    let body = body.to_string();
    curl_success_body(&[
        "-f",
        "-sS",
        "--max-time",
        timeout_secs,
        "-X",
        "POST",
        &format!("{STRATA_BASE_URL}/chat/completions"),
        "-H",
        "Content-Type: application/json",
        "-d",
        &body,
    ])
    .and_then(|body| reply_text(&body))
}

fn strata_answers_for(model: &str) -> bool {
    strata_completion(model, "60", 256).is_some()
}

/// A real answer addressed to `model`, for verification outside the AI queue
/// (the caller may already hold its exclusive permit).
#[must_use]
pub fn verify_strata_model(model: &str) -> Option<String> {
    strata_completion(model, "120", 256)
}

/// PID of the currently running app-owned Strata child, if alive.
#[must_use]
pub fn running_strata_pid() -> Option<u32> {
    let mut guard = STRATA_CHILD.lock().unwrap_or_else(|p| p.into_inner());
    let child = guard.as_mut()?;
    matches!(child.try_wait(), Ok(None)).then(|| child.id())
}

/// True while the server this process started is alive.
#[must_use]
pub fn strata_running() -> bool {
    STRATA_CHILD
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_mut()
        .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
}

/// Stop the server this process started (the whole tree: setup's Python
/// launcher, the server and the engine). A no-op when none runs.
pub fn stop_strata() {
    let child = STRATA_CHILD
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    STRATA_CHILD_CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    STRATA_CHILD_DIR
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(child) = child {
        terminate_child_tree(child);
    }
}

/// The runtime folder and run config of the server this process started,
/// while it is alive. Exact restore after a failed activation uses this.
#[must_use]
pub fn running_strata_location() -> Option<(PathBuf, PathBuf)> {
    if !strata_running() {
        return None;
    }
    let dir = STRATA_CHILD_DIR
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()?;
    let config = STRATA_CHILD_CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()?;
    Some((dir, config))
}

/// The folder and run config of the Strata that starts.
fn active_location(root: &Path) -> (PathBuf, PathBuf) {
    match adopted_strata() {
        Some(found) => (found.dir, found.config),
        None => {
            let dir = strata_dir(root);
            let config = strata_config(&dir);
            let runtime = strata_runtime_dir(&dir);
            (runtime, config)
        }
    }
}

/// The folder and run config the next generic start would use. Read-only.
#[must_use]
pub fn strata_active_location(root: &Path) -> (PathBuf, PathBuf) {
    active_location(root)
}

fn config_is_inkling(cfg: &serde_json::Value) -> bool {
    if cfg["arch"].as_str() == Some("inkling2_loop") {
        return true;
    }
    if cfg["model_name"]
        .as_str()
        .is_some_and(|name| name.starts_with("inkling-2-mini-"))
    {
        return true;
    }
    cfg["exe"]
        .as_str()
        .is_some_and(|exe| exe == "component:strata-inkling" || exe.contains("strata-inkling"))
}

/// Which engine component a run config starts. Inkling 2 Mini uses its own
/// signed component (`strata-inkling`) in 0.2.23; older configs use the Qwen
/// `strata-engine`.
fn config_engine_component(cfg: &serde_json::Value) -> String {
    if let Some(exe) = cfg["exe"].as_str() {
        if let Some(component) = exe.strip_prefix("component:") {
            if !component.is_empty() && component != "strata-engine" {
                return component.to_string();
            }
        }
        let base = exe
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if base.starts_with("strata-hy4") || cfg["arch"] == "hy4flash" {
            return "strata-hy4".to_owned();
        }
        if base.starts_with("strata-inkling") {
            return "strata-inkling".to_string();
        }
    }
    if config_is_inkling(cfg) {
        return "strata-inkling".to_string();
    }
    "strata-engine".to_string()
}

fn create_private_log(path: &Path) -> std::io::Result<std::fs::File> {
    create_private_log_with(path, |file| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(not(unix))]
        let _ = file;
        Ok(())
    })
}

fn create_private_log_with(
    path: &Path,
    restrict: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.mode(0o600);
    }
    let file = options.open(path)?;
    // Repair an older file before clearing it or exposing a writable handle.
    // A restriction failure must preserve the previous run's diagnostic bytes.
    restrict(&file)?;
    file.set_len(0)?;
    Ok(file)
}

fn launch_strata(dir: &Path, config: &Path) -> Result<Child> {
    use std::process::{Command, Stdio};

    #[cfg(any(windows, all(target_os = "linux", feature = "cuda")))]
    let config = {
        // The automatic expert cache otherwise consumes the VRAM needed by
        // local ASR, diarization and TTS. Preserve the user's source config.
        // Shape-specific engines manage their own memory and image support.
        let mut json = parse_json_file(&std::fs::read_to_string(config)?);
        if config_engine_component(&json) != "strata-engine" {
            config.to_path_buf()
        } else {
            let args = json["args"].as_array_mut().context("Strata args missing")?;
            const RESERVE: &str = "--vram-reserve-mib";
            if let Some(index) = args.iter().position(|arg| arg.as_str() == Some(RESERVE)) {
                let reserve = args
                    .get(index + 1)
                    .and_then(|value| value.as_str())
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
                    .max(4096);
                if index + 1 < args.len() {
                    args[index + 1] = serde_json::json!(reserve.to_string());
                } else {
                    args.push(serde_json::json!(reserve.to_string()));
                }
            } else {
                args.extend([serde_json::json!(RESERVE), serde_json::json!("4096")]);
            }
            // Prefer CUDA for the image helper when the installed package
            // declares it. Strata itself retries the same helper without --gpu
            // on failure.
            if let Some(engine) = strata_engine_path(dir, &json) {
                if let Some(package) = engine.parent() {
                    let build = std::fs::read_to_string(package.join("BUILD.json"))
                        .map(|text| parse_json_file(&text))
                        .unwrap_or_default();
                    if build["vision"]
                        .as_str()
                        .is_some_and(|kind| kind.starts_with("cuda"))
                    {
                        let helper = package.join(if cfg!(windows) {
                            "strata-vision.exe"
                        } else {
                            "strata-vision"
                        });
                        if helper.is_file() && json["vision"].is_object() {
                            json["vision"]["exe"] = serde_json::json!(helper);
                            json["vision"]["cpu_exe"] = serde_json::json!(helper);
                            json["vision"]["gpu"] = serde_json::json!(true);
                        }
                    }
                }
            }
            let runtime = dir.join("suflyor-speech-gpu.json");
            std::fs::write(&runtime, serde_json::to_vec_pretty(&json)?)?;
            runtime
        }
    };
    let log = create_private_log(&dir.join("suflyor-server.log")).context("server log")?;
    let log_err = log.try_clone().context("server log")?;
    // The same command line as Strata's own run-<model>.bat.
    let mut cmd = Command::new(strata_python(dir));
    cmd.arg(dir.join("serve").join("server.py"))
        .args(["--engine", "strata", "--config"])
        .arg(config)
        .args(["--port", STRATA_PORT])
        .current_dir(dir)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    super::port_auth::spawn_server(&mut cmd, STRATA_PORT.parse()?)
        .context("start the Strata server")
}

/// Start Strata and wait until it answers. Stops the managed llama.cpp first,
/// because both engines need the GPU. On any failure the half-started server
/// is stopped; restoring the previous engine is the caller's decision.
pub fn start_strata(root: &Path, cancel: &AtomicBool, on: &dyn Fn(Progress)) -> StrataStart {
    if !strata_installed(root) {
        return StrataStart::NotInstalled;
    }
    let (dir, config) = active_location(root);
    start_strata_at(root, &dir, &config, cancel, on)
}

/// Start exactly this folder and run config, never the newest config of a
/// folder, an adopted folder or a server another process started. The
/// readiness completion names the run config's own `model_name`, so a server
/// that serves something else is not reported ready.
pub fn start_strata_at(
    root: &Path,
    dir: &Path,
    config: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> StrataStart {
    let attempt = STRATA_START_ABORT.load(Ordering::Relaxed);
    let cancelled =
        || cancel.load(Ordering::Relaxed) || STRATA_START_ABORT.load(Ordering::Relaxed) != attempt;
    if cancelled() {
        return StrataStart::Cancelled;
    }
    if !strata_python(dir).is_file()
        || !dir.join("serve").join("server.py").is_file()
        || !config.is_file()
    {
        return StrataStart::NotInstalled;
    }
    let expected = strata_config_model(config).unwrap_or_else(|| "strata".to_string());
    let same_install = STRATA_CHILD_CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_deref()
        == Some(config);
    let already_ready = same_install && strata_running() && strata_answers_for(&expected);
    if cancelled() {
        return StrataStart::Cancelled;
    }
    if already_ready {
        return StrataStart::Ready;
    }
    if super::catalog::desktop::stop_before_launch_locked().is_err() {
        return StrataStart::FailedToStart;
    }
    stop_strata();
    // Our just-stopped child may hold the port for a moment; a foreign
    // listener keeps answering and is reported busy, never adopted.
    for _ in 0..20 {
        if cancelled() {
            return StrataStart::Cancelled;
        }
        if !strata_reachable() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if strata_reachable() {
        return StrataStart::PortBusy;
    }
    let had_llama = llama_reachable();
    let used_vram = had_llama.then(|| llama_vram_before_stop(root)).flatten();
    if cancelled() {
        return StrataStart::Cancelled;
    }
    // Owner-aware: a foreign :8080 listener stays; only ours is stopped.
    let _ = free_llama_port(root);
    if had_llama && !wait_for_nvidia_vram_release(used_vram, Duration::from_secs(10)) {
        log::warn!("strata: VRAM did not release after stopping llama-server");
    }
    if cancelled() {
        return StrataStart::Cancelled;
    }
    on(Progress::Step("Starting Strata".to_string()));
    let child = match launch_strata(dir, config) {
        Ok(child) => child,
        Err(e) => {
            log::warn!("strata: launch failed: {e:#}");
            return StrataStart::FailedToStart;
        }
    };
    *STRATA_CHILD.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
    *STRATA_CHILD_CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(config.to_path_buf());
    *STRATA_CHILD_DIR.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir.to_path_buf());
    let started = Instant::now();
    while started.elapsed() < STRATA_READY_BUDGET {
        if cancelled() {
            stop_strata();
            return StrataStart::Cancelled;
        }
        if !strata_running() {
            log::warn!("strata: the server exited while loading");
            stop_strata();
            return StrataStart::FailedToStart;
        }
        let ready = strata_answers_for(&expected);
        if cancelled() {
            stop_strata();
            return StrataStart::Cancelled;
        }
        if ready {
            log::info!("strata ready: load_ms={}", started.elapsed().as_millis());
            return StrataStart::Ready;
        }
        on(Progress::Step(format!(
            "Loading the model ({} s)",
            started.elapsed().as_secs()
        )));
        std::thread::sleep(Duration::from_secs(2));
    }
    log::warn!("strata: not ready within {STRATA_READY_BUDGET:?}");
    stop_strata();
    StrataStart::FailedToStart
}

/// Install (when needed) and activate exactly one managed profile: start its
/// run config, require `/v1/models` to report this profile's model id, and
/// return a nonempty answer addressed to that id. Never uses the newest config,
/// an adopted folder or a foreign server.
pub fn activate_strata_profile(
    root: &Path,
    profile: StrataSetupProfile,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<String> {
    let (dir, config) = profile_location(root, profile).with_context(|| {
        format!(
            "Strata {} is not installed with its own run config",
            profile.model()
        )
    })?;
    match start_strata_at(root, &dir, &config, cancel, on) {
        StrataStart::Ready => {}
        StrataStart::Cancelled => bail!(super::CANCEL_SENTINEL),
        other => bail!("Strata {} did not start: {other:?}", profile.model()),
    }
    if cancel.load(Ordering::Relaxed) {
        stop_strata();
        bail!(super::CANCEL_SENTINEL);
    }
    let served = served_strata_model().context("the Strata server reports no model")?;
    if served != profile.model_name() {
        stop_strata();
        bail!(
            "the Strata server reports {served}, not {}",
            profile.model_name()
        );
    }
    let answer = strata_completion(profile.model_name(), "120", 256);
    if cancel.load(Ordering::Relaxed) {
        stop_strata();
        bail!(super::CANCEL_SENTINEL);
    }
    let answer = answer.context("the Strata model did not answer")?;
    if answer.trim().is_empty() {
        stop_strata();
        bail!("the Strata model returned an empty answer");
    }
    Ok(answer)
}

/// Check the user's existing Strata on :8090 before freeing our built-in
/// engine. A failed check leaves the previous model running. The
/// readiness completion names the model the server actually reports.
/// Callers hold the lifecycle lock.
#[must_use]
pub fn use_running_strata(root: &Path) -> StrataStart {
    let (_, config) = active_location(root);
    let expected = served_strata_model()
        .or_else(|| strata_config_model(&config))
        .unwrap_or_else(|| "strata".to_string());
    if !strata_answers_for(&expected) {
        return if strata_reachable() {
            StrataStart::PortBusy
        } else {
            StrataStart::FailedToStart
        };
    }
    // Stop ONLY a llama-server that Suflyor itself launched (verified by
    // recorded PID + creation time); a user-started server on :8080 stays alive.
    let _ = super::stop_owned_llama_only(root);
    log::info!("strata: using the server already running on :{STRATA_PORT}");
    StrataStart::Ready
}

/// Point the local provider at Strata after a confirmed start.
pub fn apply_strata_choice(cfg: &mut crate::config::Config, model_id: &str) {
    let vision_available = cfg.ai_local_vision && strata_vision_available(&super::default_root());
    apply_strata_choice_with_vision(cfg, model_id, vision_available);
}

fn apply_strata_choice_with_vision(
    cfg: &mut crate::config::Config,
    model_id: &str,
    vision_available: bool,
) {
    super::model_state::retain_local_vision_token_origin(cfg, STRATA_BASE_URL, true);
    let route_changed = cfg.ai_local_base_url != STRATA_BASE_URL || cfg.ai_local_model != model_id;
    cfg.ai_local_base_url = STRATA_BASE_URL.to_string();
    cfg.ai_local_bearer.clear();
    cfg.ai_local_model = model_id.to_string();
    cfg.ai_local_ownership = crate::config::LocalServerOwnership::Managed;
    cfg.ai_local_prep_model.clear();
    cfg.ai_local_quality = false;
    if route_changed {
        cfg.ai_local_recipe = None;
        cfg.ai_local_thinking_override = None;
    }
    // Preserve an explicitly enabled encoder; merely downloading it never
    // declares image capability or changes the screenshot route.
    cfg.ai_local_vision &= vision_available;
    let local = cfg.vision_local_base_url.trim();
    if !cfg.ai_local_vision
        && (cfg.vision_provider == "same"
            || (cfg.vision_provider == "local"
                && (local.is_empty() || is_managed_strata_endpoint(local))))
    {
        cfg.vision_provider = "off".to_string();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn strata_logs_start_empty_and_replace_each_run() {
        use std::io::Write;

        let tmp = tempfile::tempdir().unwrap();
        for name in ["suflyor-setup.log", "suflyor-server.log"] {
            let path = tmp.path().join(name);
            let mut first = create_private_log(&path).unwrap();
            assert_eq!(first.metadata().unwrap().len(), 0);
            first.write_all(b"a longer previous run\n").unwrap();
            drop(first);

            let mut next = create_private_log(&path).unwrap();
            assert_eq!(next.metadata().unwrap().len(), 0);
            next.write_all(b"new\n").unwrap();
            drop(next);
            assert_eq!(std::fs::read(&path).unwrap(), b"new\n");
        }
    }

    #[cfg(unix)]
    #[test]
    fn strata_logs_create_private_files_and_tighten_existing_modes() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        for name in ["suflyor-setup.log", "suflyor-server.log"] {
            let path = tmp.path().join(name);
            let file = create_private_log(&path).unwrap();
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            drop(file);

            for mode in [0o644, 0o664] {
                std::fs::write(&path, b"previous run\n").unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();

                let file = create_private_log(&path).unwrap();
                assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
                assert_eq!(file.metadata().unwrap().len(), 0);
            }
        }
    }

    #[test]
    fn strata_log_restriction_failure_preserves_previous_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["suflyor-setup.log", "suflyor-server.log"] {
            let path = tmp.path().join(name);
            std::fs::write(&path, b"previous diagnostic run\n").unwrap();

            let error = create_private_log_with(&path, |file| {
                assert_eq!(file.metadata()?.len(), 24);
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "synthetic restriction failure",
                ))
            })
            .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(std::fs::read(&path).unwrap(), b"previous diagnostic run\n");
        }
    }

    #[test]
    fn strata_endpoint_is_loopback_8090_only() {
        assert!(is_managed_strata_endpoint("http://127.0.0.1:8090/v1"));
        assert!(is_managed_strata_endpoint("http://localhost:8090/v1/"));
        assert!(!is_managed_strata_endpoint("http://127.0.0.1:8080/v1"));
        assert!(!is_managed_strata_endpoint("http://192.168.1.5:8090/v1"));
        assert!(!is_managed_strata_endpoint("https://127.0.0.1:8090/v1"));
        assert!(!super::super::is_managed_llama_endpoint(STRATA_BASE_URL));

        let mut cfg = crate::config::Config::defaults();
        cfg.ai_provider = "local".into();
        cfg.ai_local_base_url = STRATA_BASE_URL.into();
        assert!(is_managed_strata_config(&cfg));
        cfg.ai_local_ownership = crate::config::LocalServerOwnership::External;
        assert!(
            !is_managed_strata_config(&cfg),
            "explicit External ownership on :8090 must never be treated as managed Strata"
        );
        cfg.ai_local_base_url = super::super::LLAMA_BASE_URL.into();
        assert!(
            !super::super::is_managed_llama_config(&cfg),
            "explicit External ownership on :8080 must never be treated as managed llama.cpp"
        );
        assert!(
            !crate::deep_lock::cfg_is_managed_local(&cfg),
            "explicit External ownership must stay two-state in deep_lock"
        );
    }

    #[test]
    fn health_needs_loaded_true() {
        assert!(health_reports_loaded(r#"{"status":"ok","loaded":true}"#));
        assert!(!health_reports_loaded(r#"{"status":"ok","loaded":false}"#));
        assert!(!health_reports_loaded(r#"{"status":"ok"}"#));
        assert!(!health_reports_loaded("not json"));
    }

    #[test]
    fn first_model_id_reads_the_openai_list() {
        assert_eq!(
            first_model_id(r#"{"object":"list","data":[{"id":"qwen3.8-flash-next-iq2_xs"}]}"#)
                .as_deref(),
            Some("qwen3.8-flash-next-iq2_xs")
        );
        assert_eq!(first_model_id(r#"{"data":[]}"#), None);
        assert_eq!(
            first_model_id(r#"{"data":[{"id":" "},{"id":" good "}]}"#).as_deref(),
            Some("good")
        );
        assert_eq!(first_model_id(r#"{"data":[{"id":"  "},{}]}"#), None);
    }

    #[test]
    fn setup_output_splits_on_carriage_returns_and_drops_ansi() {
        let mut s = LineSplitter::default();
        let lines = s.push(b"\x1b[32mstep 1\x1b[0m\r\n  12%\r  13%\rpart");
        assert_eq!(lines, vec!["step 1", "12%", "13%"]);
        assert_eq!(s.push(b"ial\n"), vec!["partial"]);
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn setup_stop_reason_reads_the_failed_check() {
        assert_eq!(
            setup_stop_reason("[X]  no NVIDIA GPU found (nvidia-smi did not answer)").as_deref(),
            Some("no NVIDIA GPU found (nvidia-smi did not answer)")
        );
        assert_eq!(setup_stop_reason("=== Step 1: checking your PC ==="), None);
        assert_eq!(setup_stop_reason("[X]"), None);
    }

    #[test]
    fn long_setup_lines_are_capped() {
        let line = clean_setup_line("x".repeat(400).as_bytes()).unwrap();
        assert_eq!(line.chars().count(), 161);
        assert!(line.ends_with('…'));
    }

    #[test]
    fn installed_needs_interpreter_server_and_run_config() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = strata_dir(root);
        assert!(!own_strata_installed(root));
        std::fs::create_dir_all(strata_python(&dir).parent().unwrap()).unwrap();
        std::fs::write(strata_python(&dir), b"").unwrap();
        assert!(!own_strata_installed(root));
        std::fs::write(strata_config(&dir), b"{}").unwrap();
        assert!(!own_strata_installed(root));
        std::fs::create_dir_all(dir.join("serve")).unwrap();
        std::fs::write(dir.join("serve/server.py"), b"").unwrap();
        assert!(own_strata_installed(root));
    }

    #[test]
    fn installed_strata_profiles_require_real_answer_weights() {
        let tmp = tempfile::tempdir().unwrap();
        let found = FoundStrata {
            dir: tmp.path().to_owned(),
            config: tmp.path().join("strata-local.json"),
            model: "local".into(),
        };
        let models = tmp.path().join("models");
        std::fs::create_dir(&models).unwrap();
        let check = |args: &[&str]| {
            let cfg = serde_json::json!({"exe":"strata.exe", "cwd":"models", "args":args});
            std::fs::write(&found.config, cfg.to_string()).unwrap();
            found.has_configured_weights()
        };
        assert!(check(&[])); // Legacy embedded model.
        assert!(!check(&["--native"]));
        assert!(!check(&["--native", ""]));
        assert!(!check(&["--native", "."]));
        assert!(!check(&["--native", "chat.GGUF"]));
        let chat = models.join("chat.GGUF");
        std::fs::write(&chat, b"placeholder").unwrap();
        assert!(!check(&["--native", chat.to_str().unwrap()]));
        std::fs::write(&chat, b"GGUFchat").unwrap();
        assert!(check(&["--native", chat.to_str().unwrap()]));
        assert!(check(&["--native", "chat.GGUF"]));
        assert!(!check(&["--native", "chat.GGUF", "--pack", "missing"]));
        std::fs::write(models.join("nini-work.gguf"), b"GGUFvoice").unwrap();
        assert!(!check(&["--native", "nini-work.gguf"]));
        std::fs::write(models.join("model.strata"), b"").unwrap();
        assert!(!check(&["--native", "model.strata"]));
        std::fs::write(models.join("model.strata"), b"weights").unwrap();
        assert!(check(&["--native", "model.strata"]));
        std::fs::write(&found.config, b"broken").unwrap();
        assert!(!found.has_configured_weights());
    }

    #[test]
    fn finds_model_configs_in_a_strata_folder() {
        let dir = std::env::temp_dir().join(format!("suflyor-found-strata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("serve")).unwrap();
        std::fs::write(dir.join("serve").join("server.py"), b"").unwrap();
        std::fs::write(
            dir.join("strata-iq3_s.json"),
            br#"{"exe":"strata.exe","args":[],"model_name":"swift-1.5"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("strata-iq3_s.shared-settings.json"),
            br#"{"exe":"x","args":[]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("strata-notes.json"), b"{}").unwrap();
        // No venv yet: not usable.
        assert!(strata_in_folder(&dir).is_empty());
        std::fs::create_dir_all(strata_python(&dir).parent().unwrap()).unwrap();
        std::fs::write(strata_python(&dir), b"").unwrap();
        let found = strata_in_folder(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].model, "swift-1.5");
        assert_eq!(found[0].config, dir.join("strata-iq3_s.json"));
        std::fs::write(
            dir.join("strata-iq2_xs.json"),
            "\u{feff}{\"exe\":\"strata.exe\",\"args\":[]}",
        )
        .unwrap();
        assert!(strata_in_folder(&dir).iter().any(|f| f.model == "IQ2_XS"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_files_may_start_with_a_bom() {
        let v = parse_json_file("\u{feff}{\"installs\":[\"C:\\\\S\"]}");
        assert_eq!(v["installs"][0], "C:\\S");
        assert!(parse_json_file("not json").is_null());
    }

    #[test]
    fn hardware_profiles_follow_the_upstream_estimator() {
        let sq10 = StrataHardware {
            ram_gib: Some(32),
            vram_gib: Some(8),
            backend: Some(StrataBackend::Cuda),
        };
        assert_eq!(sq10.setup_profile(), Some(StrataSetupProfile::Sq10));
        assert!(sq10.meets_recommendation());
        let sq15 = StrataHardware {
            ram_gib: Some(64),
            vram_gib: Some(16),
            backend: Some(StrataBackend::Cuda),
        };
        assert_eq!(sq15.setup_profile(), Some(StrataSetupProfile::Sq15));
        assert_eq!(
            StrataHardware {
                ram_gib: Some(64),
                vram_gib: Some(16),
                backend: Some(StrataBackend::Hip),
            }
            .setup_profile(),
            Some(StrataSetupProfile::Sq10)
        );
        assert_eq!(
            StrataHardware {
                ram_gib: Some(64),
                vram_gib: Some(17),
                backend: Some(StrataBackend::Hip),
            }
            .setup_profile(),
            Some(StrataSetupProfile::Sq15)
        );
        // Conservative: 16 GiB with 32 GiB stays on the smaller profile.
        assert_eq!(
            StrataHardware {
                ram_gib: Some(32),
                vram_gib: Some(16),
                backend: Some(StrataBackend::Cuda),
            }
            .setup_profile(),
            Some(StrataSetupProfile::Sq10)
        );
        assert_eq!(
            StrataHardware {
                ram_gib: Some(31),
                vram_gib: Some(8),
                backend: Some(StrataBackend::Cuda),
            }
            .setup_profile(),
            None
        );
        assert_eq!(
            StrataHardware {
                ram_gib: Some(32),
                vram_gib: Some(4),
                backend: Some(StrataBackend::Cuda),
            }
            .setup_profile(),
            None
        );
        // No CPU engine: a large CPU-only PC gets no managed profile.
        assert_eq!(
            StrataHardware {
                ram_gib: Some(128),
                vram_gib: Some(16),
                backend: None,
            }
            .setup_profile(),
            None
        );
        assert_eq!(StrataSetupProfile::Sq10.model(), "SQ-10");
        assert_eq!(
            StrataSetupProfile::Sq10.config_name(),
            "strata-inkling-2-mini-sq-10.json"
        );
        assert_eq!(
            StrataSetupProfile::Sq15.model_name(),
            "inkling-2-mini-sq-15"
        );
    }

    #[test]
    fn hardware_recommendation() {
        let fits = StrataHardware {
            ram_gib: Some(64),
            vram_gib: Some(16),
            backend: Some(StrataBackend::Cuda),
        };
        assert!(fits.meets_recommendation());
        assert_eq!(
            StrataHardware {
                ram_gib: Some(32),
                vram_gib: Some(16),
                backend: Some(StrataBackend::Cuda),
            }
            .setup_profile(),
            Some(StrataSetupProfile::Sq10)
        );
        assert!(!StrataHardware {
            ram_gib: Some(64),
            vram_gib: None,
            backend: None,
        }
        .meets_recommendation());
        let no_gpu = StrataHardware {
            ram_gib: Some(16),
            vram_gib: None,
            backend: None,
        };
        assert_eq!(
            no_gpu.describe_short(false),
            "This PC: 16 GB RAM, no supported graphics card"
        );
        assert_eq!(
            no_gpu.describe_short(true),
            "Этот ПК: 16 ГБ RAM, нет поддерживаемой видеокарты"
        );
        assert!(fits.describe(false).contains("fits"));
        assert!(StrataHardware {
            ram_gib: Some(16),
            vram_gib: None,
            backend: None,
        }
        .describe(false)
        .contains("no supported GPU found"));
    }

    #[test]
    fn new_terminal_layout_is_found_and_started() {
        let dir =
            std::env::temp_dir().join(format!("suflyor-terminal-strata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let terminal = dir.join("terminal");
        std::fs::create_dir_all(terminal.join("serve")).unwrap();
        std::fs::write(terminal.join("serve").join("server.py"), b"").unwrap();
        let python = strata_python(&dir);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"").unwrap();
        let config = terminal.join("strata-inkling-2-mini-sq-10.json");
        std::fs::write(
            &config,
            serde_json::to_vec(&serde_json::json!({
                "exe": "component:strata-inkling",
                "args": ["--native", "Inkling-2-Mini-SQ-10.strata", "--max-context", "8192", "--draft", "off"],
                "model_name": "inkling-2-mini-sq-10",
                "arch": "inkling2_loop",
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(strata_runtime_dir(&dir), terminal);
        assert!(own_strata_installed_in(&dir));
        let found = strata_in_folder(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].model, "inkling-2-mini-sq-10");
        assert_eq!(found[0].config, config);
        assert_eq!(strata_config(&dir), config);
        assert!(config_is_inkling(&parse_json_file(
            &std::fs::read_to_string(&config).unwrap()
        )));
        assert_eq!(
            config_engine_component(&parse_json_file(&std::fs::read_to_string(&config).unwrap())),
            "strata-inkling"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_completed_install_stays_usable() {
        let root = std::env::temp_dir().join(format!("suflyor-old-strata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join("strata").join("Strata-0.2.7");
        std::fs::create_dir_all(old.join("serve")).unwrap();
        std::fs::write(old.join("serve").join("server.py"), b"").unwrap();
        let python = strata_python(&old);
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"").unwrap();
        std::fs::write(
            old.join("strata-iq2_xs.json"),
            br#"{"exe":"strata.exe","args":[],"model_name":"qwen3.8-flash-next-iq2_xs"}"#,
        )
        .unwrap();
        assert_eq!(strata_dir(&root), old);
        assert!(own_strata_installed(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn profile_defaults_are_one_slot_text_only_and_no_thinking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("strata-inkling-2-mini-sq-10.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "exe": "component:strata-inkling",
                "args": ["--native", "Inkling-2-Mini-SQ-10.strata", "--max-context", "8192", "--parallel", "4"],
                "model_name": "inkling-2-mini-sq-10",
            }))
            .unwrap(),
        )
        .unwrap();
        apply_profile_defaults(&path, StrataSetupProfile::Sq10).unwrap();
        let cfg = parse_json_file(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(cfg["parallel"].as_u64(), Some(1));
        assert_eq!(cfg["reasoning_effort"].as_str(), Some("none"));
        assert!(cfg["vision"].is_null());
        assert_eq!(
            cfg["args"].as_array().unwrap().last().unwrap().as_str(),
            Some("1")
        );

        let wrong = dir.path().join("strata-inkling-2-mini-sq-15.json");
        std::fs::write(
            &wrong,
            serde_json::to_vec(&serde_json::json!({
                "exe": "component:strata-inkling",
                "args": ["--native", "Inkling-2-Mini-SQ-15.strata", "--max-context", "8192"],
                "model_name": "inkling-2-mini-sq-15",
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(apply_profile_defaults(&wrong, StrataSetupProfile::Sq10).is_err());
    }

    #[test]
    fn separate_vision_routes_survive_a_text_only_strata_switch() {
        for (url, expected) in [
            ("", "off"),
            (STRATA_BASE_URL, "off"),
            ("http://127.0.0.1:12345/v1", "local"),
        ] {
            let mut cfg = crate::config::Config {
                vision_provider: "local".to_string(),
                vision_local_base_url: url.to_string(),
                ai_local_vision: true,
                ..Default::default()
            };
            apply_strata_choice_with_vision(&mut cfg, "strata-model", false);
            assert_eq!(cfg.vision_provider, expected);
            assert_eq!(cfg.vision_local_base_url, url);
        }
    }

    #[test]
    fn applying_strata_turns_off_local_vision() {
        let mut cfg = crate::config::Config {
            ai_local_vision: true,
            vision_provider: "same".to_string(),
            ai_local_quality: true,
            ai_local_prep_model: "x".to_string(),
            ..Default::default()
        };
        apply_strata_choice_with_vision(&mut cfg, "inkling-2-mini-sq-10", false);
        assert_eq!(cfg.ai_local_base_url, STRATA_BASE_URL);
        assert_eq!(cfg.ai_local_model, "inkling-2-mini-sq-10");
        assert!(!cfg.ai_local_vision);
        assert!(!cfg.ai_local_quality);
        assert!(cfg.ai_local_prep_model.is_empty());
        assert_eq!(cfg.vision_provider, "off");
    }
}
