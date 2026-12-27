//! Host application preflight and bootstrap helpers.

use overlay_backend::paths::DataMigration;
use std::path::PathBuf;
use std::time::Duration;

/// Explicit wizard completion marker. First-run detection must not depend on
/// `config.json`: choosing a mode creates that file while setup is still
/// unfinished (D-107).
const SETUP_COMPLETE_MARKER: &str = "setup-wizard.complete";
/// Present from the first launch until the wizard is explicitly finished, so a
/// restart during setup opens the wizard again and can restore its step.
const SETUP_PENDING_MARKER: &str = "setup-wizard.pending";

#[cfg(windows)]
static NEW_PROFILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
pub(crate) fn new_profile() -> bool {
    NEW_PROFILE.load(std::sync::atomic::Ordering::Acquire)
}

fn marker_path(name: &str) -> Option<PathBuf> {
    overlay_backend::paths::data_root().map(|root| root.join(name))
}

fn marker_exists(name: &str) -> bool {
    marker_path(name).is_some_and(|path| path.exists())
}

pub(crate) fn setup_completed() -> bool {
    marker_exists(SETUP_COMPLETE_MARKER)
}

/// Pure first-run decision (D-107): a config file alone is not proof that setup
/// finished, and an existing install without the new markers is not sent
/// through onboarding after an upgrade.
fn first_run_for(config_exists: bool, completed: bool, pending: bool) -> bool {
    !completed && (!config_exists || pending)
}

pub(crate) fn mark_setup_pending() {
    let Some(path) = marker_path(SETUP_PENDING_MARKER) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = overlay_backend::paths::replace_private(&path, b"1") {
        log::warn!("[overlay-host] could not record the unfinished setup: {error}");
    }
}

/// Called only by the wizard's explicit Finish action. Cancelling or closing
/// the wizard never sets this marker.
pub(crate) fn mark_setup_completed() {
    if let Some(pending) = marker_path(SETUP_PENDING_MARKER) {
        let _ = std::fs::remove_file(pending);
    }
    if let Some(progress) =
        overlay_backend::paths::data_root().map(|root| root.join("setup-wizard.progress.json"))
    {
        let _ = std::fs::remove_file(progress);
    }
    let Some(path) = marker_path(SETUP_COMPLETE_MARKER) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = overlay_backend::paths::replace_private(&path, b"1") {
        log::warn!("[overlay-host] could not record the finished setup: {error}");
    }
}

pub struct AppBootstrap {
    pub singleton: slint_replay::native::lifecycle::SingletonGuard,
    pub tokio_rt: tokio::runtime::Runtime,
    pub first_run: bool,
}

pub fn run_preflight() -> Result<Option<AppBootstrap>, slint::PlatformError> {
    let data_migration = overlay_backend::paths::migrate_data_root();
    let is_relaunch = std::env::args().any(|a| a == "--relaunch");
    let wait_ms = if is_relaunch { 8_000 } else { 0 };
    let singleton = match slint_replay::native::lifecycle::acquire_singleton(wait_ms) {
        Ok(Some(g)) => g,
        Err(_) => {
            return Err(slint::PlatformError::Other(
                "Could not acquire the application lock. Check access to the data directory."
                    .into(),
            ));
        }
        Ok(None) => {
            eprintln!("[overlay-host] another instance is already running");
            #[cfg(target_os = "linux")]
            let _ = slint_replay::native::desktop::send_command("show");
            return Ok(None);
        }
    };

    // Only the owner may rotate the log. A second launch must leave the
    // running process writing to the same file diagnostics will export.
    slint_replay::logging::init();
    match &data_migration {
        DataMigration::Migrated => {
            log::info!("[overlay-host] data dir migrated: overlay-mvp -> suflyor");
        }
        DataMigration::Failed(e) => {
            log::warn!("[overlay-host] data dir migration failed (staying on overlay-mvp): {e}");
        }
        _ => {}
    }
    if is_relaunch {
        log::info!("[overlay-host] relaunch: parent exited, singleton acquired");
    }

    match overlay_backend::recorder::recordings_dir()
        .and_then(|root| overlay_backend::recorder::repair_unfinalized_in(&root, Duration::ZERO))
    {
        Ok(0) => {}
        Ok(count) => log::info!("[overlay-host] repaired {count} crash-truncated recording(s)"),
        Err(error) => log::warn!("[overlay-host] startup recording repair failed: {error:#}"),
    }

    let tokio_rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log::error!("[overlay-host] tokio runtime init failed: {e}. Exiting.");
            return Err(slint::PlatformError::Other(format!("tokio init: {e}")));
        }
    };

    let config_exists = overlay_backend::config::config_path()
        .map(|p| p.exists())
        .unwrap_or(false);
    // First run survives the config file that mode selection creates. An
    // existing install without the new markers keeps its current behavior and
    // is not sent through onboarding after an upgrade.
    let first_run = first_run_for(
        config_exists,
        setup_completed(),
        marker_exists(SETUP_PENDING_MARKER),
    );
    #[cfg(windows)]
    NEW_PROFILE.store(
        !config_exists && !setup_completed(),
        std::sync::atomic::Ordering::Release,
    );
    if first_run && !setup_completed() && !marker_exists(SETUP_PENDING_MARKER) {
        mark_setup_pending();
    }

    Ok(Some(AppBootstrap {
        singleton,
        tokio_rt,
        first_run,
    }))
}

/// Winit may initialize OpenGL during the first RedrawRequested event. Its
/// error reaches main after the host releases the singleton and native resources.
pub fn recover_renderer_initialization(
    error: slint::PlatformError,
) -> Result<(), slint::PlatformError> {
    #[cfg(windows)]
    {
        let detail = error.to_string().to_ascii_lowercase();
        if std::env::var_os("SLINT_BACKEND").is_none()
            && (detail.contains("failed to initialize opengl")
                || detail.contains("could not create gl context"))
        {
            let Ok(exe) = std::env::current_exe() else {
                return Err(error);
            };
            log::warn!("OpenGL unavailable; reopening the first window with the software renderer");
            std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .arg("--relaunch")
                .env("SLINT_BACKEND", "winit-software")
                .spawn()
                .map_err(|io| {
                    slint::PlatformError::Other(format!("software renderer launch: {io}"))
                })?;
            return Ok(());
        }
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    #[test]
    fn first_run_survives_config_creation_until_explicit_completion() {
        use super::first_run_for;

        // Fresh profile.
        assert!(first_run_for(false, false, false));
        // Choosing a mode created config.json, but setup is still pending.
        assert!(first_run_for(true, false, true));
        // An upgraded install has a config but no markers: stay out of onboarding.
        assert!(!first_run_for(true, false, false));
        // Explicit completion wins even if an old pending marker survived.
        assert!(!first_run_for(true, true, true));
        assert!(!first_run_for(true, true, false));
        assert!(!first_run_for(false, true, true));
        assert!(!first_run_for(false, true, false));
    }
}

// Exercise the real bar through the same library as the host. Remote windows
// use the shell's translations and do not provide this Slint component.
#[cfg(all(test, not(feature = "remote-ui")))]
mod ui_tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use crate::ui;
    use i_slint_backend_testing::ElementHandle;
    use slint::{ComponentHandle, LogicalSize};
    use std::cell::Cell;
    use std::rc::Rc;

    fn assert_bootstrap(bar: &ui::OverlayBarWindow, message: &str, quit_label: &str) {
        bar.set_bootstrap_mode(true);
        bar.window().set_size(LogicalSize::new(560.0, 64.0));

        let message = ElementHandle::find_by_accessible_label(bar, message)
            .next()
            .expect("find bootstrap status");
        let quit = ElementHandle::find_by_accessible_label(bar, quit_label)
            .next()
            .expect("find bootstrap Quit");
        for (name, item) in [("message", &message), ("quit", &quit)] {
            let pos = item.absolute_position();
            let size = item.size();
            assert!(
                pos.x >= 0.0 && pos.x + size.width <= 560.0,
                "{name} escaped"
            );
            assert!(
                pos.y >= 0.0 && pos.y + size.height <= 64.0,
                "{name} escaped"
            );
        }
        assert!(
            ElementHandle::find_by_accessible_label(bar, "System audio capture")
                .next()
                .is_none(),
            "bootstrap mode must hide unconnected product controls"
        );

        let quit_called = Rc::new(Cell::new(false));
        let quit_called_in_callback = quit_called.clone();
        bar.on_quit_confirm(move || quit_called_in_callback.set(true));
        quit.invoke_accessible_default_action();
        assert!(
            quit_called.get(),
            "bootstrap Quit must reach the host callback"
        );
    }

    #[test]
    fn macos_bootstrap_is_honest_bounded_and_localized() {
        i_slint_backend_testing::init_no_event_loop();

        let english = ui::OverlayBarWindow::new().expect("create English bar");
        assert_bootstrap(
            &english,
            "Suflyor for macOS. Native overlay ready; product features are being connected.",
            "Quit",
        );

        slint::select_bundled_translation("ru").expect("select Russian translation");
        let russian = ui::OverlayBarWindow::new().expect("create Russian bar");
        assert_bootstrap(
            &russian,
            "Suflyor для macOS. Окна Суфлёра готовы; функции продукта подключаются.",
            "Выйти",
        );
        slint::select_bundled_translation("en").expect("restore English translation");
    }
}
