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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

#[path = "strata_vision.rs"]
mod vision;
pub use vision::*;

#[path = "strata_updates.rs"]
mod updates;
pub use updates::*;

use super::{
    curl_resumable, curl_success_body, detect_nvidia_memory_mib, ensure_disk_space, extract_zip,
    free_llama_port, is_loopback_v1_on_port, is_reachable, llama_reachable,
    llama_reply_has_text_content, pinned_file_matches, spawn_owned, terminate_child_tree,
    wait_for_nvidia_vram_release, Progress, GIB,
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

/// The two fixed Inkling 2 Mini profiles: 8 GiB VRAM + 32 GiB RAM -> SQ-10,
/// 16 GiB VRAM + 64 GiB RAM -> SQ-15, at 8192 context tokens, one slot, no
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
/// Prefix of the error when Strata's own setup stops on a check it prints as
/// `[X] ...` (no NVIDIA driver, too little RAM): the UI shows that line.
pub const STRATA_SETUP_STOPPED: &str = "Strata setup stopped: ";
/// The first start loads 35-55 GB into RAM; later starts take 30-90 s.
const STRATA_READY_BUDGET: Duration = Duration::from_secs(600);

static STRATA_CHILD: Mutex<Option<Child>> = Mutex::new(None);
/// The run config the running server was started with: choosing another
/// Strata install restarts the server.
static STRATA_CHILD_CONFIG: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Set by a Settings switch that is waiting for the lifecycle lock, so a
/// boot or watchdog start of Strata (which holds that lock while the model
/// loads) gives up instead of making the user wait up to ten minutes.
static STRATA_START_ABORT: AtomicBool = AtomicBool::new(false);

/// Ask a Strata start that is still loading to stop.
pub fn abort_strata_start() {
    STRATA_START_ABORT.store(true, Ordering::Relaxed);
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
    if runtime != dir
        && runtime
            .file_name()
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("current"))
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
        if component.is_empty() || component == "strata-engine" {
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
    let path = PathBuf::from(exe);
    let cwd = PathBuf::from(cfg["cwd"].as_str().unwrap_or("."));
    let cwd = if cwd.is_absolute() {
        cwd
    } else {
        dir.join(cwd)
    };
    Some(if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    })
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
    strata_configs_dir(dir).join(profile.config_name())
}

fn own_strata_installed_in(dir: &Path) -> bool {
    strata_python(dir).is_file() && strata_config(dir).is_file()
}

/// Stat-only: Suflyor's own install has the venv and the run config that
/// setup writes last.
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
        FoundStrata {
            dir: PathBuf::from(dir),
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
        if let Some(first) = strata_in_folder(&folder).into_iter().next() {
            found.push(first);
        }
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

/// The largest AMD card's dedicated VRAM, read without ROCm: the kernel's
/// amdgpu sysfs on Linux, the display-class registry on Windows. A card whose
/// size cannot be read is not offered a managed install (conservative).
#[cfg(target_os = "linux")]
fn detect_amd_vram_gib() -> Option<u64> {
    let mut best = 0_u64;
    for entry in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("card") {
            continue;
        }
        let device = entry.path().join("device");
        let Ok(vendor) = std::fs::read_to_string(device.join("vendor")) else {
            continue;
        };
        if !vendor.trim().eq_ignore_ascii_case("0x1002") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(device.join("mem_info_vram_total")) else {
            continue;
        };
        let Ok(bytes) = text.trim().parse::<u64>() else {
            continue;
        };
        best = best.max(bytes);
    }
    (best > 0).then(|| best.div_ceil(GIB))
}

#[cfg(windows)]
fn detect_amd_vram_gib() -> Option<u64> {
    // AdapterRAM in Win32_VideoController stops at 4 GB; the display-class
    // registry keeps the full 64-bit size (the same source Strata's setup uses).
    const SCRIPT: &str = r#"$ErrorActionPreference='SilentlyContinue'
$k='HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
$best=[uint64]0
Get-ChildItem $k | ForEach-Object {
  $p=Get-ItemProperty $_.PSPath
  $d=[string]$p.DriverDesc
  if ($d -match 'AMD|Radeon|Advanced Micro') {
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
        if let Some((_, total)) = detect_nvidia_memory_mib().filter(|(_, total)| *total > 0) {
            return Self {
                ram_gib,
                vram_gib: Some(total.div_ceil(1024)),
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

    /// The fixed profile this PC may install, if any. 0.2.23's estimator picks
    /// SQ-10 at 8 GiB VRAM + 32 GiB RAM and SQ-15 at 16 GiB VRAM + 64 GiB RAM
    /// for 8192 tokens, one slot, pictures off. Never returns a profile for a
    /// CPU-only machine: Strata's Inkling engine is a GPU engine only.
    #[must_use]
    pub fn setup_profile(self) -> Option<StrataSetupProfile> {
        self.backend?;
        let vram = self.vram_gib?;
        let ram = self.ram_gib?;
        if vram >= StrataSetupProfile::Sq15.min_vram_gib()
            && ram >= StrataSetupProfile::Sq15.min_ram_gib()
        {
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
            (None, _, true) => "нет видеокарты NVIDIA".to_string(),
            (None, _, false) => "no NVIDIA graphics card".to_string(),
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
            (None, _, true) => "видеокарта NVIDIA не найдена".to_string(),
            (None, _, false) => "no NVIDIA GPU found".to_string(),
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
    let base = root.join("strata");
    std::fs::create_dir_all(&base).with_context(|| format!("create {}", base.display()))?;
    let dir = strata_install_dir(root);
    if !dir.join("START-HERE.bat").is_file() {
        // Only a fresh install: a resumed one already holds part of the model
        // files, possibly in a data folder on another drive.
        ensure_disk_space(&base, profile.install_disk_bytes(), on)?;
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
    run_setup(&dir, profile, backend, cancel, on)?;
    let config = profile_config(&dir, profile);
    if !config.is_file() {
        bail!(
            "Strata setup finished without the {} run config",
            profile.model()
        );
    }
    apply_profile_defaults(&config)?;
    if !own_strata_installed_in(&dir) {
        bail!("Strata setup finished without an installed model");
    }
    Ok(())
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
    install_strata_profile(root, profile, cancel, on)
}

/// The managed profile is text-only, one request, no thinking: the request
/// default goes in the run config (`reasoning_effort` is what Strata's server
/// reads for requests that name no level). Setup already wrote one slot and no
/// Vision shard.
fn apply_profile_defaults(config: &Path) -> Result<()> {
    let mut json = parse_json_file(
        &std::fs::read_to_string(config).with_context(|| format!("read {}", config.display()))?,
    );
    if !json.is_object() {
        bail!("the Strata run config is not a JSON object");
    }
    json["reasoning_effort"] = serde_json::json!("none");
    crate::paths::replace_private(config, &serde_json::to_vec_pretty(&json)?)
        .context("write the Strata profile defaults")
}

#[cfg(any(windows, target_os = "linux"))]
fn run_setup(
    dir: &Path,
    profile: StrataSetupProfile,
    backend: StrataBackend,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    use super::CANCEL_SENTINEL;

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
        "--no-start",
        "--no-browser",
        "--port",
        STRATA_PORT,
    ])
    .current_dir(dir)
    .env("PYTHONUNBUFFERED", "1")
    .env("PYTHONIOENCODING", "utf-8")
    // A closed stdin makes the batch file's `pause` return at once.
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = spawn_owned(&mut cmd).context("start Strata setup")?;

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

    let mut log = std::fs::File::create(dir.join("suflyor-setup.log")).ok();
    let mut tail: Vec<String> = Vec::new();
    let mut stopped_on: Option<String> = None;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            terminate_child_tree(child);
            bail!("{CANCEL_SENTINEL}");
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(line) => {
                if let Some(file) = log.as_mut() {
                    let _ = writeln!(file, "{line}");
                }
                if let Some(reason) = setup_stop_reason(&line) {
                    stopped_on = Some(reason);
                }
                on(Progress::Step(line.clone()));
                tail.push(line);
                if tail.len() > 6 {
                    tail.remove(0);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both pipes closed: the setup has ended or is about to.
            Err(mpsc::RecvTimeoutError::Disconnected) => break child.wait()?,
        }
        if let Some(status) = child.try_wait()? {
            // Drain what the readers still hold.
            for line in rx.try_iter() {
                if let Some(file) = log.as_mut() {
                    let _ = writeln!(file, "{line}");
                }
                if let Some(reason) = setup_stop_reason(&line) {
                    stopped_on = Some(reason);
                }
                tail.push(line);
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
        let last = tail
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .cloned()
            .unwrap_or_default();
        bail!("Strata setup failed ({status}): {last}");
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run_setup(
    _dir: &Path,
    _profile: StrataSetupProfile,
    _backend: StrataBackend,
    _cancel: &AtomicBool,
    _on: &dyn Fn(Progress),
) -> Result<()> {
    bail!("the Strata engine is installed from the Windows app only")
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
        .first()?
        .get("id")?
        .as_str()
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

fn strata_answers() -> bool {
    let health = curl_success_body(&["-f", "-sS", "--max-time", "3", STRATA_HEALTH_URL]);
    if !health.as_deref().is_some_and(health_reports_loaded) {
        return false;
    }
    let body = serde_json::json!({
        "model": "strata",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 4,
        "reasoning_effort": "none",
        "chat_template_kwargs": {"enable_thinking": false},
    })
    .to_string();
    curl_success_body(&[
        "-f",
        "-sS",
        "--max-time",
        "60",
        "-X",
        "POST",
        &format!("{STRATA_BASE_URL}/chat/completions"),
        "-H",
        "Content-Type: application/json",
        "-d",
        &body,
    ])
    .as_deref()
    .is_some_and(llama_reply_has_text_content)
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
    if let Some(child) = child {
        terminate_child_tree(child);
    }
}

/// The folder and run config of the Strata that starts.
fn active_location(root: &Path) -> (PathBuf, PathBuf) {
    match adopted_strata() {
        Some(found) => (found.dir, found.config),
        None => {
            let dir = strata_dir(root);
            let config = strata_config(&dir);
            (dir, config)
        }
    }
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
        if base.starts_with("strata-inkling") {
            return "strata-inkling".to_string();
        }
    }
    if config_is_inkling(cfg) {
        return "strata-inkling".to_string();
    }
    "strata-engine".to_string()
}

fn launch_strata(root: &Path) -> Result<Child> {
    use std::process::{Command, Stdio};

    let (dir, config) = active_location(root);
    #[cfg(any(windows, all(target_os = "linux", feature = "cuda")))]
    let config = {
        // The automatic expert cache otherwise consumes the VRAM needed by
        // local ASR, diarization and TTS. Preserve the user's source config.
        // Inkling's `strata-inkling` engine has its own flags and must not be
        // given the Qwen engine's VRAM reserve or its image-helper settings.
        let mut json = parse_json_file(&std::fs::read_to_string(&config)?);
        if config_is_inkling(&json) {
            config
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
            if let Some(engine) = strata_engine_path(&dir, &json) {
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
    let log = std::fs::File::create(dir.join("suflyor-server.log")).context("server log")?;
    let log_err = log.try_clone().context("server log")?;
    // The same command line as Strata's own run-<model>.bat.
    let mut cmd = Command::new(strata_python(&dir));
    cmd.arg(dir.join("serve").join("server.py"))
        .args(["--engine", "strata", "--config"])
        .arg(&config)
        .args(["--port", STRATA_PORT])
        .current_dir(&dir)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    spawn_owned(&mut cmd).context("start the Strata server")
}

/// Start Strata and wait until it answers. Stops the managed llama.cpp first,
/// because both engines need the GPU. On any failure the half-started server
/// is stopped; restoring the previous engine is the caller's decision.
pub fn start_strata(root: &Path, cancel: &AtomicBool, on: &dyn Fn(Progress)) -> StrataStart {
    if !strata_installed(root) {
        return StrataStart::NotInstalled;
    }
    let (_, config) = active_location(root);
    let same_install = STRATA_CHILD_CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        == Some(&config);
    if same_install && strata_running() && strata_answers() {
        return StrataStart::Ready;
    }
    stop_strata();
    if strata_reachable() {
        return StrataStart::PortBusy;
    }
    let had_llama = llama_reachable();
    let used_vram = had_llama
        .then(detect_nvidia_memory_mib)
        .flatten()
        .map(|(used, _)| used);
    // Owner-aware: a foreign :8080 listener stays; only ours is stopped.
    let _ = free_llama_port(root);
    if had_llama && !wait_for_nvidia_vram_release(used_vram, Duration::from_secs(10)) {
        log::warn!("strata: VRAM did not release after stopping llama-server");
    }
    STRATA_START_ABORT.store(false, Ordering::Relaxed);
    on(Progress::Step("Starting Strata".to_string()));
    let child = match launch_strata(root) {
        Ok(child) => child,
        Err(e) => {
            log::warn!("strata: launch failed: {e:#}");
            return StrataStart::FailedToStart;
        }
    };
    *STRATA_CHILD.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
    *STRATA_CHILD_CONFIG
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(config);
    let started = Instant::now();
    while started.elapsed() < STRATA_READY_BUDGET {
        if cancel.load(Ordering::Relaxed) || STRATA_START_ABORT.load(Ordering::Relaxed) {
            stop_strata();
            return StrataStart::Cancelled;
        }
        if !strata_running() {
            log::warn!("strata: the server exited while loading");
            stop_strata();
            return StrataStart::FailedToStart;
        }
        if strata_answers() {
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

/// Use a Strata the user started on :8090 instead of starting one: frees
/// the built-in engine (both need the GPU), then checks that it answers.
/// Callers hold the lifecycle lock.
#[must_use]
pub fn use_running_strata(root: &Path) -> StrataStart {
    if !strata_answers() {
        return if strata_reachable() {
            StrataStart::PortBusy
        } else {
            StrataStart::FailedToStart
        };
    }
    // Owner-aware: a foreign :8080 listener stays; only ours is stopped.
    let _ = free_llama_port(root);
    log::info!("strata: using the server already running on :{STRATA_PORT}");
    StrataStart::Ready
}

/// Point the local provider at Strata after a confirmed start.
pub fn apply_strata_choice(cfg: &mut crate::config::Config, model_id: &str) {
    cfg.ai_local_base_url = STRATA_BASE_URL.to_string();
    cfg.ai_local_model = model_id.to_string();
    cfg.ai_local_prep_model.clear();
    cfg.ai_local_quality = false;
    // Preserve an explicitly enabled encoder; merely downloading it never
    // declares image capability or changes the screenshot route.
    cfg.ai_local_vision &= strata_vision_available(&super::default_root());
    if !cfg.ai_local_vision && cfg.vision_provider == "same" {
        cfg.vision_provider = "off".to_string();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn strata_endpoint_is_loopback_8090_only() {
        assert!(is_managed_strata_endpoint("http://127.0.0.1:8090/v1"));
        assert!(is_managed_strata_endpoint("http://localhost:8090/v1/"));
        assert!(!is_managed_strata_endpoint("http://127.0.0.1:8080/v1"));
        assert!(!is_managed_strata_endpoint("http://192.168.1.5:8090/v1"));
        assert!(!is_managed_strata_endpoint("https://127.0.0.1:8090/v1"));
        assert!(!super::super::is_managed_llama_endpoint(STRATA_BASE_URL));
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
    fn installed_needs_venv_and_run_config() {
        let root = std::env::temp_dir().join(format!("suflyor-strata-test-{}", std::process::id()));
        let dir = strata_dir(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert!(!own_strata_installed(&root));
        std::fs::create_dir_all(strata_python(&dir).parent().unwrap()).unwrap();
        std::fs::write(strata_python(&dir), b"").unwrap();
        assert!(!own_strata_installed(&root));
        std::fs::write(strata_config(&dir), b"{}").unwrap();
        assert!(own_strata_installed(&root));
        let _ = std::fs::remove_dir_all(&root);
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
        assert!(!StrataHardware {
            ram_gib: Some(32),
            vram_gib: Some(16),
            backend: Some(StrataBackend::Cuda),
        }
        .setup_profile()
        .is_some_and(|profile| profile == StrataSetupProfile::Sq15));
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
            "This PC: 16 GB RAM, no NVIDIA graphics card"
        );
        assert_eq!(
            no_gpu.describe_short(true),
            "Этот ПК: 16 ГБ RAM, нет видеокарты NVIDIA"
        );
        assert!(fits.describe(false).contains("fits"));
        assert!(StrataHardware {
            ram_gib: Some(16),
            vram_gib: None,
            backend: None,
        }
        .describe(false)
        .contains("no NVIDIA GPU found"));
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
    fn applying_strata_turns_off_local_vision() {
        let mut cfg = crate::config::Config {
            ai_local_vision: true,
            vision_provider: "same".to_string(),
            ai_local_quality: true,
            ai_local_prep_model: "x".to_string(),
            ..Default::default()
        };
        apply_strata_choice(&mut cfg, "inkling-2-mini-sq-10");
        assert_eq!(cfg.ai_local_base_url, STRATA_BASE_URL);
        assert_eq!(cfg.ai_local_model, "inkling-2-mini-sq-10");
        assert!(!cfg.ai_local_vision);
        assert!(!cfg.ai_local_quality);
        assert!(cfg.ai_local_prep_model.is_empty());
        assert_eq!(cfg.vision_provider, "off");
    }
}
