//! File logging for overlay-host. The lock owner rotates the diagnostic log
//! on startup. Windows release redirects stderr to that file because there is
//! no console. Other builds append timestamped records directly and mirror
//! them to stderr. The panic hook always goes straight to the file.
//!
//! Do not log API keys, bearer tokens or meeting content.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOG_FILE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

/// Forward Info and higher records from both the host and backend.
struct FacadeLogger;

impl log::Log for FacadeLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            line(&format!(
                "[{}] {}: {}",
                record.level(),
                record.target(),
                record.args()
            ));
        }
    }
    fn flush(&self) {}
}

static FACADE_LOGGER: FacadeLogger = FacadeLogger;

/// `%APPDATA%\suflyor\overlay-host.log` (legacy `overlay-mvp` until migrated) —
/// same dir as `config.json`, resolved via the shared data-root so it follows
/// the one-time rename. NOTE: `main()` runs `paths::migrate_data_root()` BEFORE
/// `logging::init()`, so by the time this opens the log the dir is already the
/// brand name.
fn log_path() -> Option<PathBuf> {
    overlay_backend::paths::data_root().map(|r| r.join("overlay-host.log"))
}

/// Open the log file (append), rotate it if large, and install a panic
/// hook. Idempotent-ish: safe to call once at startup. Silent on any
/// filesystem error — logging must never take the app down.
pub fn init() {
    let Some(path) = log_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Rotate when the log passes ~2 MiB so it can't grow without bound.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let _ = std::fs::rename(&path, path.with_extension("log.old"));
        }
    }
    if let Ok(file) = overlay_backend::paths::open_private_append(&path) {
        let _ = overlay_backend::paths::restrict_to_owner(&path);
        // RELEASE is built `windows_subsystem="windows"` → NO console, so the
        // process stderr is invalid and EVERY `eprintln!` (~170 of them across
        // the binary) is silently discarded — testers ended up with an almost
        // empty log. Redirect stderr to the log file so all of them land in
        // `overlay-host.log`. DEBUG keeps its console untouched (the terminal
        // still prints), and `line()` writes its own entries via `LOG_FILE`.
        // The file is kept alive in `LOG_FILE` below, so the handle backing
        // stderr stays valid for the whole process; a failure here is non-fatal
        // (logging must never take the app down).
        #[cfg(all(windows, not(debug_assertions)))]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
            unsafe {
                let _ = SetStdHandle(STD_ERROR_HANDLE, HANDLE(file.as_raw_handle()));
            }
        }
        let _ = LOG_FILE.set(Mutex::new(file));
    }

    // Wire the `log` facade to this sink (see FacadeLogger above). Must run
    // AFTER the stderr redirect so the very first forwarded record already
    // lands in the file. A second init() call would fail set_logger — ignored.
    if log::set_logger(&FACADE_LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }

    // Crashes are the single most valuable thing to capture for a tester
    // build with no console. Chain to the previous hook so debug-build
    // behaviour (backtrace to stderr) is preserved.
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Never route panic reporting back through stderr in release: if its
        // redirected handle is closing, stdio can panic again and mask the
        // original failure. The direct write is deliberately best-effort.
        write_file_line(&format!("PANIC: {info}"));
        if cfg!(debug_assertions) {
            prev(info);
        }
    }));

    line(&format!(
        "=== suflyor overlay-host v{} start ===",
        env!("CARGO_PKG_VERSION")
    ));
}

/// Append one timestamped line to the log file (if open) and mirror it to
/// stderr. The timestamp is UTC `HH:MM:SS` — enough to correlate events
/// without pulling in a date/time crate.
pub fn line(msg: &str) {
    let stamped = stamped_line(msg);
    // Only Windows release redirects stderr to the file.
    #[cfg(any(debug_assertions, not(windows)))]
    write_file_stamped(&stamped);
    eprintln!("{stamped}");
}

fn stamped_line(msg: &str) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stamp = format!(
        "{:02}:{:02}:{:02}Z",
        (secs / 3600) % 24,
        (secs / 60) % 60,
        secs % 60
    );
    format!("[{stamp}] {msg}")
}

fn write_file_line(msg: &str) {
    write_file_stamped(&stamped_line(msg));
}

fn write_file_stamped(stamped: &str) {
    if let Some(lock) = LOG_FILE.get() {
        if let Ok(mut f) = lock.lock() {
            use std::io::Write;
            let _ = writeln!(f, "{stamped}");
            let _ = f.flush();
        }
    }
}
