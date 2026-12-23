//! Local ZONOS3-Mini `nini-work` voice: on-demand download, verified install,
//! and isolated synthesis through the `zonos3` executable.
//!
//! Model assets live in `<speech_model_dir("tts")>/zonos3-mini-nini-work`.
//! Installation stages into a sibling dir, verifies every pinned SHA-256,
//! probes synthesis without audio output, writes the publish marker last, and
//! atomically renames the directory into place. Synthesis passes text only on
//! the child's stdin (UTF-8, closed at EOF); arguments are fixed ASCII and the
//! child runs with this model directory as its working directory.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};

pub const ENGINE: &str = "zonos";
pub const VOICE: &str = "zonos:nini-work";

const BASE_URL: &str = "https://github.com/PavelLizunov/suflyor/releases/download/tts-nini-work-v1";
const DIR_NAME: &str = "zonos3-mini-nini-work";
const MARKER: &str = ".suflyor-zonos-nini-work-v1";
const MARKER_CONTENT: &str = "engine=zonos\nvoice=zonos:nini-work\n";
const PROBE_TEXT: &str = "Проверка.";
const WAV_HEADER_LEN: usize = 44;
const WAV_SAMPLE_RATE: u32 = 44_100;
const MAX_WAV_BYTES: usize = 64 * 1024 * 1024;
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(120);
const SYNTH_TIMEOUT: Duration = Duration::from_secs(180);

const CHILD_ARGS: &[&str] = &[
    "nini-work.gguf",
    "--cpu",
    "--tts",
    "-",
    "-.wav",
    "--zac",
    "zac-keep2.gguf",
    "--speaker-embedding",
    "nini-work.npy",
    "--seed",
    "421",
    "--max",
    "800",
];

type DownloadFn<'a> = dyn Fn(&str, &Path, u64, &AtomicBool, &dyn Fn(u64)) -> Result<()> + 'a;
type ProbeFn<'a> = dyn Fn(&Path, &AtomicBool) -> Result<()> + 'a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AssetPin {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

const MODEL_ASSETS: &[AssetPin] = &[
    AssetPin {
        name: "nini-work.gguf",
        size: 663_150_432,
        sha256: "166f661c4b40e0b74d2c1aadf3861f4b3bc149adeeff1d67011f1f812470004c",
    },
    AssetPin {
        name: "nini-work.npy",
        size: 896,
        sha256: "859bf1064250c39a95e13435cfe433cfff74c822d489487a7d43fc695d2eeeed",
    },
    AssetPin {
        name: "zac-keep2.gguf",
        size: 452_325_440,
        sha256: "834e5b70b88294afc3c702a478487e0664dcc6b574c16fc6167d72444aabeafd",
    },
    AssetPin {
        name: "LICENSES.txt",
        size: 53_269,
        sha256: "7472995e66665c365b1b82d3420a8ec786981d7d6061c0a059240693c9052ced",
    },
];

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const EXECUTABLE: AssetPin = AssetPin {
    name: "zonos3-windows-x86_64.exe",
    size: 29_736_960,
    sha256: "be2848a6c1fcb42987f80d4e57dace6b4cb371e9a445be15777d3b544c911ac9",
};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const EXECUTABLE: AssetPin = AssetPin {
    name: "zonos3-linux-x86_64",
    size: 36_680_336,
    sha256: "44a88a0d4ea1118f7283fbe62abaa04ca7e8909c2f8f195b92afe8ffeac2ea39",
};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const EXECUTABLE: AssetPin = AssetPin {
    name: "zonos3-macos-arm64",
    size: 28_388_480,
    sha256: "5ff7a2db160f5a192325786640686f9350b8623673096a378091368546494606",
};

#[cfg(not(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
const EXECUTABLE: AssetPin = AssetPin {
    name: "",
    size: 0,
    sha256: "",
};

fn production_assets() -> [AssetPin; 5] {
    [
        MODEL_ASSETS[0],
        MODEL_ASSETS[1],
        MODEL_ASSETS[2],
        MODEL_ASSETS[3],
        EXECUTABLE,
    ]
}

fn validate_pin(pin: &AssetPin) -> Result<()> {
    if pin.name.is_empty()
        || !pin.name.is_ascii()
        || pin.name.contains('/')
        || pin.name.contains('\\')
        || pin.name.contains("..")
    {
        bail!("zonos asset name is missing or unsafe");
    }
    if pin.size == 0 {
        bail!("{}: pinned size is missing", pin.name);
    }
    let sha = pin.sha256.trim();
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("{}: pinned SHA-256 is missing or invalid", pin.name);
    }
    Ok(())
}

fn validate_asset_pins(assets: &[AssetPin]) -> Result<()> {
    if assets.is_empty() {
        bail!("zonos asset list is empty");
    }
    for pin in assets {
        validate_pin(pin)?;
    }
    Ok(())
}

fn ensure_supported_platform() -> Result<()> {
    if EXECUTABLE.name.is_empty() {
        bail!("ZONOS3 is not available for this platform");
    }
    Ok(())
}

fn installed_in(dir: &Path, assets: &[AssetPin]) -> bool {
    if validate_asset_pins(assets).is_err() {
        return false;
    }
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_dir() => {}
        _ => return false,
    }
    let Ok(marker) = std::fs::read_to_string(dir.join(MARKER)) else {
        return false;
    };
    marker == MARKER_CONTENT
        && assets.iter().all(|pin| {
            std::fs::symlink_metadata(dir.join(pin.name))
                .is_ok_and(|meta| meta.file_type().is_file() && meta.len() == pin.size)
        })
}

/// Quick installed check: publish marker plus pinned file sizes only.
#[must_use]
pub fn installed() -> bool {
    if ensure_supported_platform().is_err() {
        return false;
    }
    let assets = production_assets();
    let Some(dir) = crate::paths::speech_model_dir("tts").map(|root| root.join(DIR_NAME)) else {
        return false;
    };
    installed_in(&dir, &assets)
}

fn installed_dir() -> Result<PathBuf> {
    ensure_supported_platform()?;
    let assets = production_assets();
    validate_asset_pins(&assets)?;
    let dir = crate::paths::speech_model_dir("tts")
        .context("ZONOS3 model directory is unavailable")?
        .join(DIR_NAME);
    if !installed_in(&dir, &assets) {
        bail!("ZONOS3 nini-work не установлен");
    }
    Ok(dir)
}

fn sha256_file(
    path: &Path,
    cancel: Option<&AtomicBool>,
    deadline: Option<Instant>,
) -> Result<String> {
    let file = std::fs::File::open(path).with_context(|| "open zonos asset")?;
    let mut reader = std::io::BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            bail!("отменено");
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            bail!("превышено время ожидания");
        }
        let read = reader.read(&mut buf).context("read zonos asset")?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(crate::download::hex(&hasher.finalize()))
}

fn verify_asset(
    path: &Path,
    pin: &AssetPin,
    cancel: Option<&AtomicBool>,
    deadline: Option<Instant>,
) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("stat {}", pin.name))?;
    if !meta.file_type().is_file() {
        bail!("{}: not a regular file", pin.name);
    }
    if meta.len() != pin.size {
        bail!("{}: size {} != pinned {}", pin.name, meta.len(), pin.size);
    }
    let got = sha256_file(path, cancel, deadline)?;
    if !got.eq_ignore_ascii_case(pin.sha256.trim()) {
        bail!("{}: SHA-256 mismatch", pin.name);
    }
    Ok(())
}

fn invalidate_marker(dir: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return;
    }
    let marker = dir.join(MARKER);
    if std::fs::symlink_metadata(&marker)
        .is_ok_and(|meta| meta.file_type().is_file() && !meta.file_type().is_symlink())
    {
        match std::fs::remove_file(&marker) {
            Ok(()) => log::warn!("zonos: marked installed model invalid"),
            Err(error) => log::warn!("zonos: failed to invalidate install marker: {error}"),
        }
    }
}

fn invalidate_if_corrupt(dir: &Path, cancel: Option<&AtomicBool>, deadline: Option<Instant>) {
    let cancelled = cancel.is_some_and(|flag| flag.load(Ordering::Acquire));
    let timed_out = deadline.is_some_and(|at| Instant::now() >= at);
    if !cancelled && !timed_out {
        invalidate_marker(dir);
    }
}

fn deadline_after(timeout: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(timeout)
        .unwrap_or_else(|| now + Duration::from_secs(24 * 60 * 60))
}

fn reject_unsafe_final(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
            bail!("refusing to replace unsafe zonos model path");
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("inspect zonos model directory"),
    }
}

fn download_file(
    url: &str,
    dest: &Path,
    max_size: u64,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(u64),
) -> Result<()> {
    let url = url.trim();
    if !url.starts_with("https://") {
        bail!("refusing to download from a non-HTTPS URL");
    }
    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).context("create zonos download directory")?;
    }
    let _ = std::fs::remove_file(dest);

    let mut cmd = Command::new(crate::download::system_curl());
    crate::download::no_window(&mut cmd);
    cmd.args([
        "-q",
        "-L",
        "--fail",
        "--silent",
        "--show-error",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "5",
        "--max-time",
        "3600",
        "--retry-max-time",
        "3600",
        "--max-filesize",
    ])
    .arg(max_size.to_string())
    .args([
        "--retry",
        "5",
        "--retry-delay",
        "2",
        "--retry-all-errors",
        "--connect-timeout",
        "30",
        "-o",
    ])
    .arg(dest)
    .arg(url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let mut child = cmd.spawn().context("spawn curl for zonos asset")?;

    let result = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            break Err(anyhow!("отменено"));
        }
        let len = dest.metadata().map_or(0, |meta| meta.len());
        if len > max_size {
            let _ = child.kill();
            let _ = child.wait();
            break Err(anyhow!("zonos asset download exceeds pinned size"));
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                on_progress(len);
                break Ok(());
            }
            Ok(Some(status)) => {
                break Err(anyhow!("zonos asset download failed ({status})"));
            }
            Ok(None) => {
                on_progress(len);
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(error).context("monitor zonos asset download");
            }
        }
    };
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn publish_directory(
    staging_path: &Path,
    final_dir: &Path,
    tts_root: &Path,
    assets: &[AssetPin],
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    let mut displaced: Option<(tempfile::TempDir, PathBuf)> = None;
    match std::fs::symlink_metadata(final_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                bail!("refusing to replace unsafe zonos model path");
            }
            let container = tempfile::Builder::new()
                .prefix(".zonos-displaced-")
                .tempdir_in(tts_root)
                .context("create zonos displaced directory")?;
            let old = container.path().join("old");
            rename(final_dir, &old).context("displace previous zonos directory")?;
            displaced = Some((container, old));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("inspect zonos model directory"),
    }

    if let Err(error) = rename(staging_path, final_dir) {
        if let Some((container, old)) = displaced.take() {
            if let Err(restore_error) = rename(&old, final_dir) {
                let _ = container.keep();
                log::warn!(
                    "zonos: publish failed ({error}); restore failed ({restore_error}); preserved directory at {}",
                    old.display()
                );
            }
        }
        return Err(error).context("publish zonos model directory");
    }

    if let Some((container, old)) = displaced {
        // Only remove byte-identical copies of published assets. A different
        // file with a familiar name may belong to the user. Never recursively
        // delete the displaced directory, even when cleanup fails.
        let parent = container.keep();
        for pin in assets {
            let path = old.join(pin.name);
            if verify_asset(&path, pin, None, None).is_ok() {
                let _ = std::fs::remove_file(path);
            }
        }
        let marker = old.join(MARKER);
        if marker
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == MARKER_CONTENT.len() as u64)
            && std::fs::read_to_string(&marker).is_ok_and(|s| s == MARKER_CONTENT)
        {
            let _ = std::fs::remove_file(marker);
        }
        if std::fs::remove_dir(&old).is_ok() {
            let _ = std::fs::remove_dir(parent);
        } else {
            log::warn!("zonos: preserved unrecognized files from previous install");
        }
    }
    Ok(())
}

fn install_in(
    tts_root: &Path,
    assets: &[AssetPin],
    exe_name: &str,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64, u64),
    download: &DownloadFn<'_>,
    probe: &ProbeFn<'_>,
) -> Result<()> {
    validate_asset_pins(assets)?;
    let exe_pin = assets
        .iter()
        .find(|pin| pin.name == exe_name)
        .context("zonos executable asset is missing")?;
    let final_dir = tts_root.join(DIR_NAME);
    reject_unsafe_final(&final_dir)?;
    let total = assets.iter().try_fold(0u64, |sum, pin| {
        sum.checked_add(pin.size)
            .context("zonos asset size overflow")
    })?;
    if installed_in(&final_dir, assets) {
        let mut hashes_ok = true;
        for asset in assets {
            if cancel.load(Ordering::Acquire) {
                bail!("отменено");
            }
            if let Err(error) = verify_asset(&final_dir.join(asset.name), asset, Some(cancel), None)
            {
                if cancel.load(Ordering::Acquire) {
                    return Err(error);
                }
                invalidate_marker(&final_dir);
                log::warn!(
                    "zonos: installed {} failed verification; repairing",
                    asset.name
                );
                hashes_ok = false;
                break;
            }
        }
        if hashes_ok {
            if cancel.load(Ordering::Acquire) {
                bail!("отменено");
            }
            probe(&final_dir, cancel).context("zonos installed model probe failed")?;
            progress(total, total);
            return Ok(());
        }
    }
    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }
    std::fs::create_dir_all(tts_root).context("create zonos tts root")?;
    crate::local_ai::ensure_disk_space(tts_root, total, &|_| {})
        .context("check disk space for zonos model")?;
    let staging = tempfile::Builder::new()
        .prefix(".zonos-staging-")
        .tempdir_in(tts_root)
        .context("create private zonos staging directory")?;
    let staging_path = staging.path().to_path_buf();

    let mut done = 0u64;
    progress(0, total);
    for asset in assets {
        if cancel.load(Ordering::Acquire) {
            bail!("отменено");
        }
        let staged = staging_path.join(asset.name);
        let partial = staging_path.join(format!("{}.part", asset.name));
        let url = format!("{BASE_URL}/{}", asset.name);
        let report_partial = |bytes: u64| {
            progress(done.saturating_add(bytes.min(asset.size)).min(total), total);
        };
        download(&url, &partial, asset.size, cancel, &report_partial)
            .and_then(|()| verify_asset(&partial, asset, Some(cancel), None))
            .and_then(|()| {
                if cancel.load(Ordering::Acquire) {
                    bail!("отменено");
                }
                std::fs::rename(&partial, &staged).with_context(|| format!("stage {}", asset.name))
            })?;
        done = done.saturating_add(asset.size);
        progress(done.min(total), total);
    }

    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }

    let exe_path = staging_path.join(exe_pin.name);
    if !exe_path.is_file() {
        bail!("zonos executable is missing after download");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&exe_path)
            .with_context(|| format!("stat staged {}", exe_pin.name))?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&exe_path, permissions)
            .with_context(|| format!("chmod staged {}", exe_pin.name))?;
    }

    probe(&staging_path, cancel).context("zonos synthesis probe failed")?;
    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }
    std::fs::write(staging_path.join(MARKER), MARKER_CONTENT)
        .context("write zonos publish marker")?;
    publish_directory(&staging_path, &final_dir, tts_root, assets, &|from, to| {
        std::fs::rename(from, to)
    })?;
    let _ = staging.keep();
    progress(total, total);
    log::info!("zonos: installed nini-work model");
    Ok(())
}

static INSTALL_BUSY: AtomicBool = AtomicBool::new(false);

struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALL_BUSY.store(false, Ordering::Release);
    }
}

fn try_acquire_install() -> Result<InstallGuard> {
    if INSTALL_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        bail!("установка ZONOS3 уже выполняется");
    }
    Ok(InstallGuard)
}

fn probe_in(dir: &Path, cancel: &AtomicBool, timeout: Duration) -> Result<()> {
    let deadline = deadline_after(timeout);
    let exe = launch_executable(dir, cancel, deadline)?;
    verify_production_models(dir, cancel, deadline)?;
    let wav = run_child(dir, &exe, PROBE_TEXT, cancel, deadline)?;
    validate_canonical_wav(&wav)?;
    log::info!("zonos: synthesis probe passed");
    Ok(())
}

/// Run a synthesis probe with no audio output. The current install must be
/// complete; `cancel` and `timeout` bound both verification and child runtime.
pub fn probe(cancel: &AtomicBool, timeout: Duration) -> Result<()> {
    let dir = installed_dir()?;
    probe_in(&dir, cancel, timeout)
}

/// Returns `true` if dropping the guard requests cancellation.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn validate_canonical_wav(bytes: &[u8]) -> Result<()> {
    if bytes.len() <= WAV_HEADER_LEN {
        bail!("zonos output is not a non-empty WAV");
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at =
        |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    if &bytes[0..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
        || &bytes[12..16] != b"fmt "
        || &bytes[36..40] != b"data"
    {
        bail!("zonos output WAV header is not canonical");
    }
    if u32_at(16) != 16
        || u16_at(20) != 1
        || u16_at(22) != 1
        || u32_at(24) != WAV_SAMPLE_RATE
        || u32_at(28) != WAV_SAMPLE_RATE * 2
        || u16_at(32) != 2
        || u16_at(34) != 16
    {
        bail!("zonos output WAV must be mono 44100 Hz PCM16");
    }
    let len = u64::try_from(bytes.len()).context("zonos WAV length overflow")?;
    let riff = u64::from(u32_at(4));
    let data = u64::from(u32_at(40));
    if riff + 8 != len || data + WAV_HEADER_LEN as u64 != len {
        bail!("zonos output WAV lengths do not match its data");
    }
    if data == 0 || !data.is_multiple_of(2) {
        bail!("zonos output WAV has invalid PCM data");
    }
    Ok(())
}

fn launch_executable(dir: &Path, cancel: &AtomicBool, deadline: Instant) -> Result<PathBuf> {
    ensure_supported_platform()?;
    let pin = EXECUTABLE;
    validate_pin(&pin)?;
    let path = dir.join(pin.name);
    if let Err(error) = verify_asset(&path, &pin, Some(cancel), Some(deadline)) {
        invalidate_if_corrupt(dir, Some(cancel), Some(deadline));
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::symlink_metadata(&path)
            .with_context(|| format!("stat {}", pin.name))?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            bail!("{}: executable flag is missing", pin.name);
        }
    }
    Ok(path)
}

fn verify_production_models(dir: &Path, cancel: &AtomicBool, deadline: Instant) -> Result<()> {
    for asset in MODEL_ASSETS {
        if let Err(error) = verify_asset(&dir.join(asset.name), asset, Some(cancel), Some(deadline))
        {
            invalidate_if_corrupt(dir, Some(cancel), Some(deadline));
            return Err(error);
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
struct ModelFingerprint(Vec<(u64, Option<std::time::SystemTime>)>);

static VERIFIED_MODELS: OnceLock<Mutex<HashMap<PathBuf, ModelFingerprint>>> = OnceLock::new();

fn model_fingerprint(dir: &Path) -> Option<ModelFingerprint> {
    let mut values = Vec::with_capacity(MODEL_ASSETS.len());
    for asset in MODEL_ASSETS {
        let meta = std::fs::symlink_metadata(dir.join(asset.name)).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        values.push((meta.len(), meta.modified().ok()));
    }
    Some(ModelFingerprint(values))
}

fn ensure_models_verified(dir: &Path, cancel: &AtomicBool, deadline: Instant) -> Result<()> {
    let fingerprint = model_fingerprint(dir).context("zonos model files are missing")?;
    let cache = VERIFIED_MODELS.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.get(dir) == Some(&fingerprint) {
            return Ok(());
        }
    }
    if let Err(error) = verify_production_models(dir, cancel, deadline) {
        let mut guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(dir);
        return Err(error);
    }
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.insert(dir.to_path_buf(), fingerprint);
    Ok(())
}

fn run_child(
    dir: &Path,
    exe_path: &Path,
    text: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>> {
    if cancel.load(Ordering::Acquire) {
        bail!("отменено");
    }
    if Instant::now() >= deadline {
        bail!("превышено время ожидания синтеза");
    }
    let mut cmd = Command::new(exe_path);
    cmd.current_dir(dir)
        .args(CHILD_ARGS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::download::no_window(&mut cmd);
    let mut child = crate::local_ai::spawn_owned(&mut cmd).context("spawn zonos")?;

    let Some(mut stdin) = child.stdin.take() else {
        crate::local_ai::terminate_child_tree(child);
        bail!("zonos stdin is unavailable");
    };
    let payload = text.as_bytes().to_vec();
    let writer = match std::thread::Builder::new()
        .name("zonos-stdin".into())
        .spawn(move || stdin.write_all(&payload))
    {
        Ok(handle) => handle,
        Err(error) => {
            crate::local_ai::terminate_child_tree(child);
            return Err(error).context("start zonos input thread");
        }
    };

    let Some(mut stdout) = child.stdout.take() else {
        crate::local_ai::terminate_child_tree(child);
        let _ = writer.join();
        bail!("zonos stdout is unavailable");
    };
    let overflow = Arc::new(AtomicBool::new(false));
    let overflow_reader = overflow.clone();
    let reader = match std::thread::Builder::new()
        .name("zonos-stdout".into())
        .spawn(move || -> std::io::Result<Vec<u8>> {
            let mut output = Vec::new();
            let mut buf = [0u8; 64 * 1024];
            loop {
                let read = stdout.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                if output.len().saturating_add(read) > MAX_WAV_BYTES {
                    overflow_reader.store(true, Ordering::Release);
                    break;
                }
                output.extend_from_slice(&buf[..read]);
            }
            Ok(output)
        }) {
        Ok(handle) => handle,
        Err(error) => {
            crate::local_ai::terminate_child_tree(child);
            let _ = writer.join();
            return Err(error).context("start zonos output thread");
        }
    };

    let mut failure: Option<anyhow::Error> = None;
    let mut status: Option<ExitStatus> = None;
    loop {
        if cancel.load(Ordering::Acquire) {
            failure = Some(anyhow!("отменено"));
            break;
        }
        if overflow.load(Ordering::Acquire) {
            failure = Some(anyhow!("zonos output exceeds size limit"));
            break;
        }
        if Instant::now() >= deadline {
            failure = Some(anyhow!("превышено время ожидания синтеза"));
            break;
        }
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => {
                failure = Some(anyhow!(error).context("monitor zonos synthesis"));
                break;
            }
        }
    }

    if let Some(error) = failure {
        crate::local_ai::terminate_child_tree(child);
        let _ = writer.join();
        let _ = reader.join();
        return Err(error);
    }

    let write_result = match writer.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error).context("write zonos input"),
        Err(_) => Err(anyhow!("zonos input thread failed")),
    };
    let read_result = match reader.join() {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(error)) => Err(error).context("read zonos output"),
        Err(_) => Err(anyhow!("zonos output thread failed")),
    };
    write_result?;
    let bytes = read_result?;
    if overflow.load(Ordering::Acquire) {
        bail!("zonos output exceeds size limit");
    }
    match status {
        Some(exit) if exit.success() => Ok(bytes),
        Some(exit) => bail!("zonos synthesis failed ({exit})"),
        None => bail!("zonos synthesis ended without status"),
    }
}

fn synthesize_blocking(text: &str, cancel: &AtomicBool, timeout: Duration) -> Result<Vec<u8>> {
    if text.trim().is_empty() {
        bail!("пустой текст для озвучки");
    }
    let deadline = deadline_after(timeout);
    let dir = installed_dir()?;
    let exe = launch_executable(&dir, cancel, deadline)?;
    ensure_models_verified(&dir, cancel, deadline)?;
    let bytes = run_child(&dir, &exe, text, cancel, deadline)?;
    validate_canonical_wav(&bytes)?;
    Ok(bytes)
}

/// Synthesize `text` with the local `nini-work` voice. Dropping the future
/// cancels and kills the child process.
pub async fn synthesize(text: &str) -> Result<Vec<u8>> {
    synthesize_with_timeout(text, SYNTH_TIMEOUT).await
}

/// [`synthesize`] with an explicit timeout, including verification time.
pub async fn synthesize_with_timeout(text: &str, timeout: Duration) -> Result<Vec<u8>> {
    let cancel = Arc::new(AtomicBool::new(false));
    let _guard = CancelOnDrop(cancel.clone());
    let task_text = text.to_string();
    let task_cancel = cancel.clone();
    let join =
        tokio::task::spawn_blocking(move || synthesize_blocking(&task_text, &task_cancel, timeout));
    let outer = timeout
        .checked_add(Duration::from_secs(5))
        .unwrap_or(Duration::from_secs(24 * 60 * 60));
    match tokio::time::timeout(outer, join).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(anyhow!("zonos synthesis task failed: {error}")),
        Err(_) => {
            cancel.store(true, Ordering::Release);
            bail!("превышено время ожидания синтеза");
        }
    }
}

/// Download, verify, probe, and atomically install the pinned model.
/// Blocking — call from a worker thread. `progress` receives downloaded and
/// total bytes. Cancellation or failure wipes staging only; an existing valid
/// install is never modified.
pub fn install(cancel: &AtomicBool, progress: &dyn Fn(u64, u64)) -> Result<()> {
    let _guard = try_acquire_install()?;
    ensure_supported_platform()?;
    let assets = production_assets();
    validate_asset_pins(&assets)?;
    let root =
        crate::paths::speech_model_dir("tts").context("ZONOS3 model directory is unavailable")?;
    install_in(
        &root,
        &assets,
        EXECUTABLE.name,
        cancel,
        progress,
        &|url, dest, max_size, cancel, on_progress| {
            download_file(url, dest, max_size, cancel, on_progress)
        },
        &|staging, cancel| probe_in(staging, cancel, PROBE_TIMEOUT),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::atomic::AtomicU32;

    fn entries_with_prefix(root: &Path, prefix: &str) -> Vec<PathBuf> {
        std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(prefix))
            })
            .collect()
    }

    fn canonical_wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_size = (samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * u32::from(channels) * 2;
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&(channels * 2).to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        for sample in samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        wav
    }

    #[test]
    fn pins_match_published_model_files() {
        assert_eq!(ENGINE, "zonos");
        assert_eq!(VOICE, "zonos:nini-work");
        assert_eq!(
            BASE_URL,
            "https://github.com/PavelLizunov/suflyor/releases/download/tts-nini-work-v1"
        );
        assert_eq!(MODEL_ASSETS[0].name, "nini-work.gguf");
        assert_eq!(MODEL_ASSETS[0].size, 663_150_432);
        assert_eq!(
            MODEL_ASSETS[0].sha256,
            "166f661c4b40e0b74d2c1aadf3861f4b3bc149adeeff1d67011f1f812470004c"
        );
        assert_eq!(MODEL_ASSETS[1].name, "nini-work.npy");
        assert_eq!(MODEL_ASSETS[1].size, 896);
        assert_eq!(
            MODEL_ASSETS[1].sha256,
            "859bf1064250c39a95e13435cfe433cfff74c822d489487a7d43fc695d2eeeed"
        );
        assert_eq!(MODEL_ASSETS[2].name, "zac-keep2.gguf");
        assert_eq!(MODEL_ASSETS[2].size, 452_325_440);
        assert_eq!(
            MODEL_ASSETS[2].sha256,
            "834e5b70b88294afc3c702a478487e0664dcc6b574c16fc6167d72444aabeafd"
        );
        if ensure_supported_platform().is_ok() {
            validate_asset_pins(&production_assets()).unwrap();
        }
        assert_eq!(CHILD_ARGS.len(), 13);
        assert_eq!(CHILD_ARGS[0], "nini-work.gguf");
        assert_eq!(CHILD_ARGS[4], "-.wav");
        assert_eq!(
            &CHILD_ARGS[5..],
            &[
                "--zac",
                "zac-keep2.gguf",
                "--speaker-embedding",
                "nini-work.npy",
                "--seed",
                "421",
                "--max",
                "800"
            ][..]
        );
        assert!(CHILD_ARGS.iter().all(|arg| arg.is_ascii()));
    }

    #[test]
    fn wav_validation_accepts_canonical_and_rejects_invalid() {
        let valid = canonical_wav(44_100, 1, &[0, 1, -1, 100]);
        assert!(validate_canonical_wav(&valid).is_ok());

        assert!(validate_canonical_wav(&valid[..43]).is_err());
        assert!(validate_canonical_wav(&canonical_wav(44_100, 2, &[0, 1])).is_err());
        assert!(validate_canonical_wav(&canonical_wav(16_000, 1, &[0, 1])).is_err());
        let mut bad_len = valid.clone();
        bad_len[40..44].copy_from_slice(&0u32.to_le_bytes());
        assert!(validate_canonical_wav(&bad_len).is_err());
        let mut bad_riff = valid;
        bad_riff[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(validate_canonical_wav(&bad_riff).is_err());
    }

    #[test]
    fn install_is_atomic_sets_exec_bit_and_repeats_without_download() {
        const TEST_ASSETS: &[AssetPin] = &[
            AssetPin {
                name: "model.bin",
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
            AssetPin {
                name: "fake-exe",
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
        ];
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let events = Mutex::new(Vec::new());
        let progress = |done: u64, total: u64| {
            events.lock().unwrap().push((done, total));
        };
        let download = |url: &str,
                        dest: &Path,
                        max_size: u64,
                        _cancel: &AtomicBool,
                        on: &dyn Fn(u64)|
         -> Result<()> {
            assert!(url.starts_with("https://github.com/PavelLizunov/suflyor/"));
            assert_eq!(max_size, 3);
            std::fs::write(dest, b"abc").unwrap();
            on(3);
            Ok(())
        };
        let probe = |dir: &Path, _cancel: &AtomicBool| -> Result<()> {
            assert!(dir.join("model.bin").is_file());
            assert!(dir.join("fake-exe").is_file());
            Ok(())
        };
        install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancel,
            &progress,
            &download,
            &probe,
        )
        .unwrap();

        let final_dir = root.path().join(DIR_NAME);
        assert!(installed_in(&final_dir, TEST_ASSETS));
        assert_eq!(
            std::fs::read_to_string(final_dir.join(MARKER)).unwrap(),
            MARKER_CONTENT
        );
        assert!(entries_with_prefix(root.path(), ".zonos-staging-").is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(final_dir.join("fake-exe"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0);
        }
        {
            let events = events.lock().unwrap();
            assert_eq!(events.first(), Some(&(0, 6)));
            assert_eq!(events.last(), Some(&(6, 6)));
        }

        let downloaded = AtomicBool::new(false);
        let download_again = |_url: &str,
                              _dest: &Path,
                              _max: u64,
                              _cancel: &AtomicBool,
                              _on: &dyn Fn(u64)|
         -> Result<()> {
            downloaded.store(true, Ordering::Release);
            Ok(())
        };
        install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancel,
            &progress,
            &download_again,
            &probe,
        )
        .unwrap();
        assert!(!downloaded.load(Ordering::Acquire));
    }

    #[test]
    fn same_size_corruption_is_repaired_and_preserves_personal_files() {
        const TEST_ASSETS: &[AssetPin] = &[
            AssetPin {
                name: "model.bin",
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
            AssetPin {
                name: "fake-exe",
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
        ];
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let download = |_url: &str,
                        dest: &Path,
                        _max: u64,
                        _cancel: &AtomicBool,
                        _on: &dyn Fn(u64)|
         -> Result<()> {
            std::fs::write(dest, b"abc").unwrap();
            Ok(())
        };
        let probe = |_dir: &Path, _cancel: &AtomicBool| -> Result<()> { Ok(()) };
        install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancel,
            &|_, _| {},
            &download,
            &probe,
        )
        .unwrap();

        let final_dir = root.path().join(DIR_NAME);
        std::fs::write(final_dir.join("notes.txt"), b"personal").unwrap();
        std::fs::write(final_dir.join("model.bin"), b"abd").unwrap();
        assert!(installed_in(&final_dir, TEST_ASSETS));

        let downloaded = AtomicBool::new(false);
        let repair_download = |_url: &str,
                               dest: &Path,
                               _max: u64,
                               _cancel: &AtomicBool,
                               _on: &dyn Fn(u64)|
         -> Result<()> {
            downloaded.store(true, Ordering::Release);
            std::fs::write(dest, b"abc").unwrap();
            Ok(())
        };
        install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancel,
            &|_, _| {},
            &repair_download,
            &probe,
        )
        .unwrap();

        assert!(downloaded.load(Ordering::Acquire));
        assert_eq!(std::fs::read(final_dir.join("model.bin")).unwrap(), b"abc");
        assert!(installed_in(&final_dir, TEST_ASSETS));
        assert!(entries_with_prefix(root.path(), ".zonos-staging-").is_empty());
        let displaced = entries_with_prefix(root.path(), ".zonos-displaced-");
        assert_eq!(displaced.len(), 1);
        let old = displaced[0].join("old");
        assert_eq!(std::fs::read(old.join("notes.txt")).unwrap(), b"personal");
        assert_eq!(std::fs::read(old.join("model.bin")).unwrap(), b"abd");
        assert!(!old.join("fake-exe").exists());
        assert!(!old.join(MARKER).exists());
    }

    #[test]
    fn publish_failure_restores_displaced_directory() {
        let root = tempfile::tempdir().unwrap();
        let final_dir = root.path().join(DIR_NAME);
        let staging = root.path().join("staging");
        std::fs::create_dir(&final_dir).unwrap();
        std::fs::write(final_dir.join("keep.txt"), b"personal").unwrap();
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(staging.join("new.txt"), b"new").unwrap();
        let calls = AtomicU32::new(0);
        let rename = |from: &Path, to: &Path| -> std::io::Result<()> {
            if calls.fetch_add(1, Ordering::AcqRel) == 1 {
                return Err(std::io::Error::other("simulated publish failure"));
            }
            std::fs::rename(from, to)
        };
        assert!(publish_directory(&staging, &final_dir, root.path(), &[], &rename).is_err());
        assert_eq!(
            std::fs::read(final_dir.join("keep.txt")).unwrap(),
            b"personal"
        );
        assert!(!final_dir.join("new.txt").exists());
        assert!(entries_with_prefix(root.path(), ".zonos-displaced-").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn publish_rejects_symlink_final_directory() {
        let root = tempfile::tempdir().unwrap();
        let personal = root.path().join("personal");
        std::fs::create_dir(&personal).unwrap();
        std::fs::write(personal.join("keep.txt"), b"personal").unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir(&staging).unwrap();
        let final_dir = root.path().join(DIR_NAME);
        std::os::unix::fs::symlink(&personal, &final_dir).unwrap();
        let result = publish_directory(&staging, &final_dir, root.path(), &[], &|from, to| {
            std::fs::rename(from, to)
        });
        assert!(result.is_err());
        assert_eq!(
            std::fs::read(personal.join("keep.txt")).unwrap(),
            b"personal"
        );
        assert!(std::fs::symlink_metadata(&final_dir)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(entries_with_prefix(root.path(), ".zonos-displaced-").is_empty());
    }

    #[test]
    fn failed_probe_and_hash_mismatch_leave_no_published_install() {
        const TEST_ASSETS: &[AssetPin] = &[AssetPin {
            name: "fake-exe",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }];
        let root = tempfile::tempdir().unwrap();
        let foreign = root.path().join(format!("{DIR_NAME}.broken-user"));
        std::fs::create_dir(&foreign).unwrap();
        std::fs::write(foreign.join("personal.txt"), b"keep").unwrap();
        let cancel = AtomicBool::new(false);
        let good = |_url: &str,
                    dest: &Path,
                    _max: u64,
                    _c: &AtomicBool,
                    _on: &dyn Fn(u64)|
         -> Result<()> {
            std::fs::write(dest, b"abc")?;
            Ok(())
        };
        let failing_probe = |_dir: &Path, _c: &AtomicBool| -> Result<()> { bail!("probe failed") };
        let result = install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancel,
            &|_, _| {},
            &good,
            &failing_probe,
        );
        assert!(result.is_err());
        assert!(!root.path().join(DIR_NAME).exists());
        assert!(entries_with_prefix(root.path(), ".zonos-staging-").is_empty());
        assert_eq!(
            std::fs::read(foreign.join("personal.txt")).unwrap(),
            b"keep"
        );

        let bad = |_url: &str,
                   dest: &Path,
                   _max: u64,
                   _c: &AtomicBool,
                   _on: &dyn Fn(u64)|
         -> Result<()> {
            std::fs::write(dest, b"bad")?;
            Ok(())
        };
        let result = install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancel,
            &|_, _| {},
            &bad,
            &|_, _| Ok(()),
        );
        assert!(result.is_err());
        assert!(!root.path().join(DIR_NAME).exists());
        assert!(entries_with_prefix(root.path(), ".zonos-staging-").is_empty());

        let cancelled = AtomicBool::new(true);
        let result = install_in(
            root.path(),
            TEST_ASSETS,
            "fake-exe",
            &cancelled,
            &|_, _| {},
            &good,
            &|_, _| Ok(()),
        );
        assert!(result.is_err());
        assert!(!root.path().join(DIR_NAME).exists());
        assert_eq!(
            std::fs::read(foreign.join("personal.txt")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn installed_quick_requires_marker_and_exact_sizes() {
        const TEST_ASSETS: &[AssetPin] = &[AssetPin {
            name: "fake-exe",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }];
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("fake-exe"), b"abc").unwrap();
        assert!(!installed_in(root.path(), TEST_ASSETS));
        std::fs::write(root.path().join(MARKER), MARKER_CONTENT).unwrap();
        assert!(installed_in(root.path(), TEST_ASSETS));
        std::fs::write(root.path().join("fake-exe"), b"abcd").unwrap();
        assert!(!installed_in(root.path(), TEST_ASSETS));
    }

    #[test]
    fn drop_guard_requests_cancellation() {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let _guard = CancelOnDrop(cancel.clone());
            assert!(!cancel.load(Ordering::Acquire));
        }
        assert!(cancel.load(Ordering::Acquire));
    }

    #[test]
    fn download_rejects_non_https_before_spawning() {
        let dest = tempfile::tempdir().unwrap().path().join("asset");
        let cancel = AtomicBool::new(false);
        assert!(download_file("http://example.com/a", &dest, 3, &cancel, &|_| {}).is_err());
        assert!(download_file("file:///tmp/a", &dest, 3, &cancel, &|_| {}).is_err());
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn child_reads_utf8_stdin_and_returns_canonical_wav() {
        let dir = tempfile::tempdir().unwrap();
        let wav = canonical_wav(44_100, 1, &[1, 2, 3, 4]);
        std::fs::write(dir.path().join("out.wav"), &wav).unwrap();
        let script = dir.path().join("fake-zonos");
        write_script(
            &script,
            "#!/bin/sh\ngot=$(cat)\n[ \"$got\" = \"hello text\" ] || exit 9\n[ \"$#\" -eq 13 ] || exit 8\n[ \"$1\" = \"nini-work.gguf\" ] || exit 7\ncat out.wav\n",
        );
        let cancel = AtomicBool::new(false);
        let result = run_child(
            dir.path(),
            &script,
            "hello text",
            &cancel,
            deadline_after(Duration::from_secs(10)),
        )
        .unwrap();
        assert_eq!(result, wav);
    }

    #[cfg(unix)]
    #[test]
    fn child_stdin_write_errors_are_not_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-zonos");
        write_script(&script, "#!/bin/sh\nexit 0\n");
        let cancel = AtomicBool::new(false);
        let result = run_child(
            dir.path(),
            &script,
            &"x".repeat(4 * 1024 * 1024),
            &cancel,
            deadline_after(Duration::from_secs(10)),
        );
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn child_cancel_and_timeout_kill_process() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-zonos");
        write_script(&script, "#!/bin/sh\nsleep 30\n");

        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let result = run_child(
            dir.path(),
            &script,
            "text",
            &cancel,
            deadline_after(Duration::from_millis(100)),
        );
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));

        let cancel = Arc::new(AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let task = std::thread::spawn({
            let script = script.clone();
            let dir_path = dir.path().to_path_buf();
            move || {
                run_child(
                    &dir_path,
                    &script,
                    "text",
                    &task_cancel,
                    deadline_after(Duration::from_secs(30)),
                )
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        cancel.store(true, Ordering::Release);
        let started = Instant::now();
        let result = task.join().unwrap();
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
