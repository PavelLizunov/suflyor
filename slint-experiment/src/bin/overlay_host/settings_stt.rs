//! STT (speech-to-text) Settings tab: provider switch + GigaAM/Whisper field
//! saves + the live connection test (P1 of `docs/overlay-host-gaps-and-next-checks.md`
//! — splitting the `settings_controller.rs` god-function by domain, the same way
//! Phase 2's `diagnostics.rs` and Wave 1's `settings_vision.rs` were extracted).
//!
//! A local model is only selected after verification, load and configuration
//! save. Keep model loading off the UI thread, including custom folders.
//!
//! Audio device selection and microphone tests are wired separately from STT.
//!
//! SECURITY: the STT test-result tile keeps generic messages so
//! no `base_url` / LAN IP leaks into a screen-shared Settings window. The endpoint
//! resolves via `cfg.stt_backend()` exactly as before.
//!
//! NOTE: this extraction imports the parent crate-root via `use super::*;`
//! (reaching `SettingsWindow` / `SharedString` / the `diag!` macro / the
//! `overlay_backend` config + stt helpers). That is intentional for the move;
//! imports narrow in a later pass.
use super::{ComponentHandle, SettingsWindow, SharedString};
use overlay_backend::local_ai::{GigaamRnnt, GigaamV4Precision};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

/// The two Groq cloud model ids exposed in the STT tab combobox.
/// Index 0 = turbo (fast, recommended), index 1 = large-v3 (more accurate).
pub(crate) const CLOUD_MODELS: [&str; 2] = ["whisper-large-v3-turbo", "whisper-large-v3"];

/// Map a cloud-model combobox index to the Groq model id.
/// Unknown indices fall back to the recommended turbo model.
pub(crate) fn cloud_model_from_index(idx: i32) -> &'static str {
    match idx {
        1 => CLOUD_MODELS[1],
        _ => CLOUD_MODELS[0],
    }
}

/// Map a persisted Groq model id back to the combobox index.
/// Only the two supported values are matched; anything else (empty,
/// legacy, hand-edited) maps to 0 so the UI shows a valid selection.
pub(crate) fn cloud_model_index(model: &str) -> i32 {
    match model {
        "whisper-large-v3" => 1,
        _ => 0,
    }
}

/// Map the persisted provider to the shared dropdown index.
pub(crate) fn stt_provider_index(provider: &str) -> i32 {
    match provider {
        "gigaam" => 1,
        "whisper" => 2,
        "subscription" => -1,
        _ => 0,
    }
}

/// Map the platform-specific dropdown index back to a persisted provider.
pub(crate) fn stt_provider_from_index(idx: i32) -> &'static str {
    match idx {
        1 => "gigaam",
        2 => "whisper",
        _ => "cloud",
    }
}

fn managed_gigaam_dir() -> PathBuf {
    overlay_backend::local_ai::gigaam_default_dir(&overlay_backend::local_ai::default_root())
}

pub(crate) fn installed_gigaam_dir(saved: &str) -> Option<PathBuf> {
    overlay_backend::local_ai::available_gigaam_dir(
        &overlay_backend::local_ai::default_root(),
        saved,
    )
}

const RNNT: i32 = 3;

/// A model folder other than the managed install. "Check files" verifies the
/// managed copy only, so it stays off for such a folder.
pub(crate) fn is_custom_gigaam_dir(dir: &Path) -> bool {
    dir != managed_gigaam_dir()
        && !GigaamRnnt::is_dir(dir)
        && GigaamV4Precision::installed_precision(dir).is_none_or(|precision| {
            dir != precision.directory(&overlay_backend::local_ai::default_root())
        })
}

fn selected_v4(index: i32) -> Option<GigaamV4Precision> {
    match index {
        1 => Some(GigaamV4Precision::Int8),
        2 => Some(GigaamV4Precision::Int4),
        _ => None,
    }
}

fn gigaam_model_index(path: &Path) -> i32 {
    if GigaamRnnt::is_dir(path) && GigaamRnnt::supported() {
        return RNNT;
    }
    match GigaamV4Precision::installed_precision(path) {
        Some(GigaamV4Precision::Int8) => 1,
        Some(GigaamV4Precision::Int4) => 2,
        None => 0,
    }
}

fn v3_picker_dir(cfg: &overlay_backend::config::Config) -> PathBuf {
    let current = Path::new(cfg.stt_gigaam_dir.trim());
    if gigaam_model_index(current) == 0 {
        return installed_gigaam_dir(&cfg.stt_gigaam_dir)
            .filter(|dir| gigaam_model_index(dir) == 0)
            .unwrap_or_else(|| current.to_owned());
    }
    installed_gigaam_dir(&cfg.stt_gigaam_v3_custom_dir)
        .filter(|dir| gigaam_model_index(dir) == 0)
        .unwrap_or_else(managed_gigaam_dir)
}

fn show_gigaam_state(w: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    let saved = Path::new(cfg.stt_gigaam_dir.trim());
    let active_index = if cfg.stt_provider == "gigaam"
        && !saved.as_os_str().is_empty()
        && overlay_backend::local_ai::gigaam_model_present(saved)
    {
        gigaam_model_index(saved)
    } else {
        -1
    };
    w.set_stt_gigaam_active_index(active_index);
    let selected = w.get_stt_gigaam_model_index();
    if selected == RNNT {
        let dir = GigaamRnnt::directory(&overlay_backend::local_ai::default_root());
        w.set_stt_gigaam_installed(GigaamRnnt::installed_in(&dir));
        w.set_stt_gigaam_custom(false);
    } else if let Some(precision) = selected_v4(selected) {
        let dir = precision.directory(&overlay_backend::local_ai::default_root());
        w.set_stt_gigaam_installed(precision.installed_in(&dir));
        w.set_stt_gigaam_custom(false);
    } else {
        let dir = v3_picker_dir(cfg);
        let installed =
            !dir.as_os_str().is_empty() && overlay_backend::local_ai::gigaam_model_present(&dir);
        w.set_stt_gigaam_installed(installed);
        w.set_stt_gigaam_custom(installed && is_custom_gigaam_dir(&dir));
    }
}

fn suggested_model(root: &Path, saved: &str) -> i32 {
    if let Some(dir) = overlay_backend::local_ai::available_gigaam_dir(root, saved) {
        return gigaam_model_index(&dir);
    }
    if GigaamRnnt::supported() {
        RNNT
    } else {
        0
    }
}

pub(crate) fn populate_gigaam_model(w: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    w.set_stt_gigaam_rnnt_mib(((GigaamRnnt::download_bytes() + 524_288) / 1_048_576) as i32);
    w.set_stt_gigaam_model_index(suggested_model(
        &overlay_backend::local_ai::default_root(),
        &cfg.stt_gigaam_dir,
    ));
    w.set_stt_gigaam_dir_input(SharedString::from(
        v3_picker_dir(cfg).to_string_lossy().into_owned(),
    ));
    show_gigaam_state(w, cfg);
}

fn activate_gigaam(
    config: &mut overlay_backend::config::Config,
    dir: String,
    save: impl FnOnce(&overlay_backend::config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut next = config.clone();
    let old = Path::new(config.stt_gigaam_dir.trim());
    if gigaam_model_index(Path::new(&dir)) == 0 {
        next.stt_gigaam_v3_custom_dir.clear();
    } else if gigaam_model_index(old) == 0
        && is_custom_gigaam_dir(old)
        && !old.as_os_str().is_empty()
        && overlay_backend::local_ai::gigaam_model_present(old)
    {
        next.stt_gigaam_v3_custom_dir
            .clone_from(&config.stt_gigaam_dir);
    }
    next.stt_provider = "gigaam".into();
    next.stt_gigaam_dir = dir;
    save(&next)?;
    *config = next;
    Ok(())
}

fn format_mebibytes(bytes: u64) -> String {
    format!("{:.0}", bytes as f64 / 1_048_576.0)
}

/// True while a GigaAM download/verification job runs, across Settings-window
/// recreations. A second request would race the same files, so it is ignored.
static GIGAAM_INSTALL_RUNNING: AtomicBool = AtomicBool::new(false);

fn update_cloud_model<E>(
    config: &mut overlay_backend::config::Config,
    idx: i32,
    save: impl FnOnce(&overlay_backend::config::Config) -> Result<(), E>,
) -> Result<(), E> {
    let previous = std::mem::replace(
        &mut config.stt_model,
        cloud_model_from_index(idx).to_string(),
    );
    if let Err(error) = save(config) {
        config.stt_model = previous;
        return Err(error);
    }
    Ok(())
}

/// Wire the STT tab, sharing a single cancellable job across the wizard and Settings.
pub(crate) fn wire_stt_settings(win: &SettingsWindow, cfg: &overlay_backend::config::SharedConfig) {
    let gigaam_cancel = Arc::new(AtomicBool::new(false));
    {
        let weak = win.as_weak();
        let cfg = cfg.clone();
        win.on_stt_gigaam_model_changed(move |index| {
            if let Some(w) = weak.upgrade() {
                if w.get_stt_gigaam_installing()
                    || !((0..=2).contains(&index) || (index == RNNT && GigaamRnnt::supported()))
                {
                    return;
                }
                w.set_stt_test_result(SharedString::default());
                w.set_stt_gigaam_model_index(index);
                w.set_stt_gigaam_install_failed(false);
                w.set_stt_gigaam_install_cancelled(false);
                show_gigaam_state(&w, &cfg.read());
            }
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        let cancel = gigaam_cancel.clone();
        let start = std::rc::Rc::new(move |folder: Option<String>| {
            let Some(w) = weak.upgrade() else { return };
            if GIGAAM_INSTALL_RUNNING
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return;
            }
            cancel.store(false, Ordering::Release);
            w.set_stt_test_result(SharedString::default());
            w.set_stt_gigaam_installing(true);
            w.set_stt_gigaam_install_failed(false);
            w.set_stt_gigaam_install_cancelled(false);
            w.set_stt_gigaam_install_progress(0.0);
            w.set_stt_gigaam_install_done(SharedString::from("0"));
            let selected = w.get_stt_gigaam_model_index();
            let precision = selected_v4(selected);
            // Reuse an installed custom v3 folder through the same validation
            // as Save. The managed installer must never write to that folder.
            let folder = folder.or_else(|| {
                (selected == 0 && w.get_stt_gigaam_custom())
                    .then(|| w.get_stt_gigaam_dir_input().trim().to_owned())
            });
            let total = match precision {
                Some(value) => format_mebibytes(value.download_bytes()),
                None if selected == RNNT => format_mebibytes(GigaamRnnt::download_bytes()),
                None => "214".into(),
            };
            w.set_stt_gigaam_install_total(SharedString::from(total));
            let weak_done = w.as_weak();
            let cfg_t = cfg_c.clone();
            let cfg_state = cfg_c.clone();
            let cancel_t = cancel.clone();
            let previous = {
                let config = cfg_c.read();
                (config.stt_provider.clone(), config.stt_gigaam_dir.clone())
            };
            std::thread::spawn(move || {
                let options = overlay_backend::local_ai::InstallOptions {
                    skip_llama: true,
                    skip_whisper: true,
                    // The picker advertises INT8 for v3 even on a CUDA build.
                    force_cpu: true,
                    ..Default::default()
                };
                let weak_progress = weak_done.clone();
                let report = move |progress| {
                    let overlay_backend::local_ai::Progress::Bytes { done, total, .. } = progress
                    else {
                        return;
                    };
                    let weak = weak_progress.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak.upgrade() {
                            w.set_stt_gigaam_install_progress(done as f32 / total.max(1) as f32);
                            w.set_stt_gigaam_install_done(SharedString::from(format_mebibytes(
                                done,
                            )));
                            w.set_stt_gigaam_install_total(SharedString::from(format_mebibytes(
                                total,
                            )));
                        }
                    });
                };
                let download = match (folder, precision) {
                    (Some(dir), _)
                        if overlay_backend::local_ai::gigaam_model_present(Path::new(&dir)) =>
                    {
                        Ok(dir)
                    }
                    (Some(_), _) => Err(anyhow::anyhow!("Incomplete GigaAM folder")),
                    (None, Some(precision)) => precision
                        .install(&options.root, &cancel_t, &report)
                        .map(|dir| dir.to_string_lossy().into_owned()),
                    (None, None) if selected == RNNT => {
                        GigaamRnnt::install(&options.root, &cancel_t, &report)
                            .map(|dir| dir.to_string_lossy().into_owned())
                    }
                    (None, None) if selected == 0 => {
                        overlay_backend::local_ai::install(&options, &cancel_t, &report)
                            .map(|result| result.stt_gigaam_dir)
                    }
                    _ => Err(anyhow::anyhow!("Unsupported GigaAM selection")),
                };
                let result = download.and_then(|dir| {
                    anyhow::ensure!(
                        !dir.is_empty(),
                        "managed GigaAM install did not produce a ready model"
                    );
                    anyhow::ensure!(
                        !cancel_t.load(Ordering::Acquire),
                        "GigaAM install cancelled"
                    );
                    let prepared = overlay_backend::stt::prepare_gigaam_dir(&dir)?;
                    let mut c = cfg_t.write();
                    anyhow::ensure!(
                        !cancel_t.load(Ordering::Acquire),
                        "GigaAM install cancelled"
                    );
                    anyhow::ensure!(
                        (c.stt_provider.as_str(), c.stt_gigaam_dir.as_str())
                            == (previous.0.as_str(), previous.1.as_str()),
                        "STT selection changed during GigaAM install"
                    );
                    activate_gigaam(&mut c, dir, overlay_backend::config::save)?;
                    prepared.activate();
                    Ok(())
                });
                let cancelled = result.is_err() && cancel_t.load(Ordering::Acquire);
                if result.is_err() && !cancelled {
                    log::warn!("GigaAM download or activation failed");
                }
                let _ = slint::invoke_from_event_loop(move || {
                    GIGAAM_INSTALL_RUNNING.store(false, Ordering::Release);
                    let Some(w) = weak_done.upgrade() else { return };
                    w.set_stt_gigaam_installing(false);
                    w.set_stt_gigaam_install_cancelled(cancelled);
                    w.set_stt_gigaam_install_failed(result.is_err() && !cancelled);
                    if result.is_ok() {
                        w.set_stt_provider_index(1);
                        populate_gigaam_model(&w, &cfg_state.read());
                    } else {
                        show_gigaam_state(&w, &cfg_state.read());
                    }
                });
            });
        });
        let save_folder = start.clone();
        win.on_stt_gigaam_dir_save(move |v| save_folder(Some(v.trim().to_owned())));
        win.on_stt_gigaam_install(move || start(None));
    }
    {
        let cancel = gigaam_cancel;
        win.on_stt_gigaam_install_cancel(move || cancel.store(true, Ordering::Release));
    }
    {
        let cfg_c = cfg.clone();
        win.on_stt_gigaam_gpu_changed(move |on| {
            let mut c = cfg_c.write();
            c.stt_gigaam_gpu = on;
            let _ = overlay_backend::config::save(&c);
            // Apply immediately for the next model load. An active live session
            // keeps its current shared handle until that session stops.
            overlay_backend::stt::configure_gigaam_accelerator(on);
            overlay_backend::stt::reset_gigaam_cache();
        });
    }

    // Phase E6 v27 — STT (Groq) connection test. Same off-thread
    // pattern; hits the Groq /models endpoint with the saved key.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_stt_test_clicked(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            if w.get_stt_gigaam_installing()
                || (w.get_stt_provider_index() == 1
                    && w.get_stt_gigaam_active_index() != w.get_stt_gigaam_model_index())
            {
                return;
            }
            let checking = if ru {
                "Проверка…"
            } else {
                "Checking…"
            };
            w.set_stt_test_result(SharedString::from(checking));
            let backend = cfg_c.read().stt_backend();
            let local_model = matches!(
                backend,
                overlay_backend::config::SttBackendCfg::Gigaam { .. }
            );
            // Name the button the tab shows for this folder in the failure text.
            let action = match installed_gigaam_dir(&cfg_c.read().stt_gigaam_dir) {
                Some(dir) if is_custom_gigaam_dir(&dir) => {
                    super::status_copy::GigaamAction::OwnFolder
                }
                Some(_) => super::status_copy::GigaamAction::CheckFiles,
                None => super::status_copy::GigaamAction::Download,
            };
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                let msg = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::stt::test_connection_backend(&backend)) {
                            Ok(_) if local_model => if ru {
                                "Модель загружена, распознавание готово"
                            } else {
                                "The model loaded; recognition is ready"
                            }
                            .to_string(),
                            Ok(_) => {
                                if ru {
                                    "Подключение работает".to_string()
                                } else {
                                    "Connection works".to_string()
                                }
                            }
                            Err(e) if local_model => super::status_copy::gigaam_check_failed(
                                ru,
                                &format!("{e:#}"),
                                action,
                            ),
                            Err(e) => super::status_copy::connection_failed(ru, &format!("{e:#}")),
                        }
                    }
                    Err(e) => super::status_copy::check_not_started(ru, &e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_res.upgrade() {
                        // Changing the provider or browsing a different model
                        // clears this field while a check may still be running.
                        if w.get_stt_test_result().as_str() == checking {
                            w.set_stt_test_result(SharedString::from(msg));
                        }
                    }
                });
            });
        });
    }

    // Phase E10 — STT provider selector + local-engine fields.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_stt_provider_changed(move |idx| {
            if idx < 0 {
                return;
            }
            let provider = stt_provider_from_index(idx);
            let Some(w) = weak.upgrade() else { return };
            if w.get_stt_gigaam_installing() {
                return;
            }
            w.set_stt_test_result(SharedString::default());
            w.set_stt_gigaam_install_failed(false);
            w.set_stt_gigaam_install_cancelled(false);
            let mut c = cfg_c.write();
            // Browsing local models must not replace a working cloud route.
            // Use this model or a successful download commits a managed choice.
            if provider == "gigaam" {
                populate_gigaam_model(&w, &c);
                return;
            }
            let previous = std::mem::replace(&mut c.stt_provider, provider.to_string());
            if overlay_backend::config::save(&c).is_err() {
                c.stt_provider = previous;
                w.set_stt_provider_index(stt_provider_index(&c.stt_provider));
                log::warn!("Could not save STT provider");
                return;
            }
            populate_gigaam_model(&w, &c);
            overlay_backend::stt::reset_gigaam_cache();
            diag!("stt_provider -> {provider}");
        });
    }
    // Cloud recognition model (stt_model): 0=turbo (fast), 1=large-v3 (accurate).
    // Handy-style rollback: on save failure the in-memory config value AND the
    // visible combobox selection revert to the previous state.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_stt_cloud_model_changed(move |idx| {
            let mut c = cfg_c.write();
            if let Err(e) = update_cloud_model(&mut c, idx, overlay_backend::config::save) {
                let prev_idx = cloud_model_index(&c.stt_model);
                drop(c);
                eprintln!("[overlay-host] stt_model save failed: {e:#}");
                if let Some(w) = weak.upgrade() {
                    w.set_stt_cloud_model_index(prev_idx);
                }
                return;
            }
            diag!("stt_model -> {}", cloud_model_from_index(idx));
        });
    }
    {
        // Recognition language (stt_language): 0=auto, 1=ru, 2=en. None = let the
        // engine auto-detect per phrase (Whisper/Groq); a forced language pins it.
        let cfg_c = cfg.clone();
        win.on_stt_language_changed(move |idx| {
            let lang = match idx {
                1 => Some("ru".to_string()),
                2 => Some("en".to_string()),
                _ => None,
            };
            let mut c = cfg_c.write();
            c.stt_language = lang.clone();
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] stt_language save failed: {e:#}");
                return;
            }
            diag!("stt_language -> {}", lang.as_deref().unwrap_or("auto"));
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_stt_whisper_url_save(move |v| {
            let trimmed = v.trim().to_string();
            let mut c = cfg_c.write();
            c.stt_whisper_url = trimmed.clone();
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] stt_whisper_url save failed: {e:#}");
                return;
            }
            diag!("stt_whisper_url saved ({} chars)", trimmed.len());
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_stt_whisper_bearer_save(move |v| {
            let trimmed = v.trim().to_string();
            let mut c = cfg_c.write();
            c.stt_whisper_bearer = trimmed.clone();
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] stt_whisper_bearer save failed: {e:#}");
                return;
            }
            diag!("stt_whisper_bearer saved ({} chars)", trimmed.len());
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_stt_whisper_model_save(move |v| {
            let trimmed = v.trim().to_string();
            let mut c = cfg_c.write();
            c.stt_whisper_model = trimmed.clone();
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] stt_whisper_model save failed: {e:#}");
                return;
            }
            diag!("stt_whisper_model saved ({} chars)", trimmed.len());
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn cloud_model_mapping_is_bounded() {
        for (idx, model) in CLOUD_MODELS.iter().enumerate() {
            assert_eq!(cloud_model_from_index(idx as i32), *model);
            assert_eq!(cloud_model_index(model), idx as i32);
        }
        assert_eq!(cloud_model_from_index(-1), "whisper-large-v3-turbo");
        assert_eq!(cloud_model_from_index(2), "whisper-large-v3-turbo");
        assert_eq!(cloud_model_index(""), 0);
        assert_eq!(cloud_model_index("bogus"), 0);
    }

    #[test]
    fn provider_mapping_is_shared_by_windows_and_macos() {
        assert_eq!(stt_provider_index("cloud"), 0);
        assert_eq!(stt_provider_index("gigaam"), 1);
        assert_eq!(stt_provider_index("whisper"), 2);
        assert_eq!(stt_provider_index("retired-provider"), 0);
        assert_eq!(stt_provider_from_index(0), "cloud");
        assert_eq!(stt_provider_from_index(1), "gigaam");
        assert_eq!(stt_provider_from_index(2), "whisper");
    }

    #[test]
    fn clean_picker_prefers_rnnt_on_supported_targets() {
        let root = Path::new("missing-rnnt-test-root");
        let default = if GigaamRnnt::supported() { RNNT } else { 0 };
        assert_eq!(suggested_model(root, ""), default);
        assert_eq!(
            suggested_model(root, "missing-rnnt-test-root/gigaam-v3"),
            default
        );
        assert_eq!(gigaam_model_index(&GigaamRnnt::directory(root)), default);
        assert_eq!(gigaam_model_index(&root.join("gigaam-v3")), 0);
    }

    #[test]
    fn gigaam_progress_matches_the_windows_megabyte_display() {
        assert_eq!(format_mebibytes(0), "0");
        assert_eq!(format_mebibytes(224_893_347), "214");
        assert_eq!(selected_v4(0), None);
        assert_eq!(selected_v4(1), Some(GigaamV4Precision::Int8));
        assert_eq!(selected_v4(2), Some(GigaamV4Precision::Int4));
        assert_eq!(
            format_mebibytes(GigaamV4Precision::Int8.download_bytes()),
            "231"
        );
        assert_eq!(
            format_mebibytes(GigaamV4Precision::Int4.download_bytes()),
            "145"
        );
    }

    #[test]
    fn failed_gigaam_activation_keeps_the_previous_provider_and_folder() {
        let mut config = overlay_backend::config::Config {
            stt_provider: "whisper".into(),
            stt_gigaam_dir: "gigaam-v3".into(),
            ..Default::default()
        };
        let result = activate_gigaam(&mut config, "gigaam-v4-int4".into(), |new_config| {
            assert_eq!(new_config.stt_provider, "gigaam");
            assert_eq!(new_config.stt_gigaam_dir, "gigaam-v4-int4");
            anyhow::bail!("disk full");
        });
        assert!(result.is_err());
        assert_eq!(config.stt_provider, "whisper");
        assert_eq!(config.stt_gigaam_dir, "gigaam-v3");
    }

    #[test]
    fn failed_cloud_model_save_rolls_back() {
        let mut config = overlay_backend::config::Config {
            stt_model: "whisper-large-v3-turbo".into(),
            ..Default::default()
        };

        let result = update_cloud_model(&mut config, 1, |_| Err("disk full"));

        assert_eq!(result, Err("disk full"));
        assert_eq!(config.stt_model, "whisper-large-v3-turbo");
    }
}
