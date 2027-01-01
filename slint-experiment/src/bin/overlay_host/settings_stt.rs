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
use super::{ComponentHandle, SettingsWindow, SharedString};
use overlay_backend::{config::Config, local_ai::GigaamV4Precision};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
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
    let saved = Path::new(saved.trim());
    if !saved.as_os_str().is_empty() && overlay_backend::local_ai::gigaam_model_present(saved) {
        return Some(saved.to_path_buf());
    }
    let managed = managed_gigaam_dir();
    overlay_backend::local_ai::gigaam_model_present(&managed).then_some(managed)
}

/// A model folder other than the managed install. "Check files" verifies the
/// managed copy only, so it stays off for such a folder.
pub(crate) fn is_custom_gigaam_dir(dir: &Path) -> bool {
    dir != managed_gigaam_dir()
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
    match GigaamV4Precision::installed_precision(path) {
        Some(GigaamV4Precision::Int8) => 1,
        Some(GigaamV4Precision::Int4) => 2,
        None => 0,
    }
}

fn selected_v3_folder(current: &Path, fallback: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    if current.as_os_str().is_empty() {
        fallback().unwrap_or_default()
    } else {
        current.to_owned()
    }
}

fn v3_picker_dir(cfg: &overlay_backend::config::Config) -> PathBuf {
    let current = Path::new(cfg.stt_gigaam_dir.trim());
    if gigaam_model_index(current) == 0 {
        // An explicit selection is the path used for recognition. A managed
        // fallback is useful only when there is no selected folder.
        return selected_v3_folder(current, || installed_gigaam_dir(&cfg.stt_gigaam_dir));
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
    if let Some(precision) = selected_v4(selected) {
        let dir = precision.directory(&overlay_backend::local_ai::default_root());
        w.set_stt_gigaam_installed(precision.installed_in(&dir));
        w.set_stt_gigaam_custom(false);
    } else {
        let input = w.get_stt_gigaam_dir_input();
        let dir = Path::new(input.trim());
        let installed =
            !dir.as_os_str().is_empty() && overlay_backend::local_ai::gigaam_model_present(dir);
        w.set_stt_gigaam_installed(installed);
        w.set_stt_gigaam_custom(installed && is_custom_gigaam_dir(dir));
    }
}

pub(crate) fn populate_gigaam_model(w: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    let saved = Path::new(cfg.stt_gigaam_dir.trim());
    w.set_stt_gigaam_model_index(gigaam_model_index(saved));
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

pub(super) fn language_index(language: Option<&str>) -> i32 {
    match language {
        Some("ru") => 1,
        Some("en") => 2,
        _ => 0,
    }
}

fn update_language(
    config: &mut Config,
    index: i32,
    save: impl FnOnce(&Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut next = config.clone();
    next.stt_language = match index {
        0 => None,
        1 => Some("ru".into()),
        2 => Some("en".into()),
        _ => anyhow::bail!("invalid recognition language"),
    };
    save(&next)?;
    *config = next;
    Ok(())
}

fn save_failed(ru: bool) -> SharedString {
    if ru {
        "Не удалось сохранить настройки распознавания. Попробуйте ещё раз."
    } else {
        "Could not save speech recognition settings. Please try again."
    }
    .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WhisperField {
    Address,
    Key,
    Model,
}

// Whisper appends the operation to the configured base path. Never carry a
// saved key to a different port, scheme, host or path, even on loopback.
fn same_whisper_address(left: &str, right: &str) -> bool {
    left.trim().trim_end_matches('/') == right.trim().trim_end_matches('/')
}

fn save_whisper(
    config: &mut Config,
    field: WhisperField,
    address: &str,
    value: &str,
    save: impl FnOnce(&Config) -> anyhow::Result<()>,
) -> Result<bool, SharedString> {
    let ru = config.ui_is_ru();
    if field == WhisperField::Key && !value.is_empty() && value.trim().is_empty() {
        return Err(if ru {
            "Введите ключ или нажмите «Удалить»."
        } else {
            "Enter a token or choose Delete."
        }
        .into());
    }
    let value = value.trim();
    let changed = !same_whisper_address(address, &config.stt_whisper_url);
    if field == WhisperField::Address && address.trim() != value
        || field != WhisperField::Address && changed
    {
        return Err(if ru {
            "Сначала сохраните адрес сервера Whisper."
        } else {
            "Save the Whisper server address first."
        }
        .into());
    }
    if field != WhisperField::Model
        && !value.is_empty()
        && overlay_backend::ai::normalize_compatible_base_url(address).is_err()
    {
        return Err(if ru {
            "Проверьте адрес сервера Whisper."
        } else {
            "Check the Whisper server address."
        }
        .into());
    }
    let mut next = config.clone();
    match field {
        WhisperField::Address => {
            next.stt_whisper_url = value.to_owned();
            if changed {
                next.stt_whisper_bearer.clear();
            }
        }
        WhisperField::Key => next.stt_whisper_bearer = value.to_owned(),
        WhisperField::Model => next.stt_whisper_model = value.to_owned(),
    }
    save(&next).map_err(|_| save_failed(ru))?;
    *config = next;
    Ok(changed)
}

// Only publish the associated address. In particular the remote UI mirrors
// every property and must never receive a previously saved credential.
fn refresh_whisper_key(w: &SettingsWindow, config: &Config) {
    w.set_stt_whisper_bearer_input(SharedString::default());
    w.set_stt_whisper_key_address(if config.stt_whisper_bearer.is_empty() {
        SharedString::default()
    } else {
        config.stt_whisper_url.as_str().into()
    });
}

pub(super) fn populate_whisper(w: &SettingsWindow, config: &Config) {
    w.set_stt_whisper_url_input(config.stt_whisper_url.as_str().into());
    w.set_stt_whisper_model_input(config.stt_whisper_model.as_str().into());
    refresh_whisper_key(w, config);
}

fn test_matches_editor(w: &SettingsWindow, config: &Config) -> bool {
    if w.get_stt_provider_index() != stt_provider_index(&config.stt_provider) {
        return false;
    }
    if w.get_stt_provider_index() == 0 {
        // The probe uses the saved credential. Never present its result as
        // validation of a draft, including edits made during the request.
        return w.get_groq_api_key_input().is_empty();
    }
    if config.stt_provider == "gigaam" && w.get_stt_gigaam_model_index() == 0 {
        return w.get_stt_gigaam_dir_input().trim() == config.stt_gigaam_dir.trim();
    }
    if config.stt_provider != "whisper" {
        return true;
    }
    same_whisper_address(
        w.get_stt_whisper_url_input().as_str(),
        &config.stt_whisper_url,
    ) && w.get_stt_whisper_bearer_input().is_empty()
        && w.get_stt_whisper_model_input().trim() == config.stt_whisper_model.trim()
}

/// Wire the STT tab, sharing a single cancellable job across the wizard and Settings.
pub(crate) fn wire_stt_settings(win: &SettingsWindow, cfg: &overlay_backend::config::SharedConfig) {
    let gigaam_cancel = Arc::new(AtomicBool::new(false));
    {
        let weak = win.as_weak();
        let cfg = cfg.clone();
        win.on_stt_gigaam_model_changed(move |index| {
            if let Some(w) = weak.upgrade() {
                if w.get_stt_gigaam_installing() || !(0..=2).contains(&index) {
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
            let precision = selected_v4(w.get_stt_gigaam_model_index());
            let initial_input = w.get_stt_gigaam_dir_input().to_string();
            // Reuse an installed custom v3 folder through the same validation
            // as Save. The managed installer must never write to that folder.
            let folder = folder.or_else(|| {
                (precision.is_none() && w.get_stt_gigaam_custom())
                    .then(|| w.get_stt_gigaam_dir_input().trim().to_owned())
            });
            let total = precision.map_or_else(
                || "214".into(),
                |value| format_mebibytes(value.download_bytes()),
            );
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
                    (None, None) => {
                        overlay_backend::local_ai::install(&options, &cancel_t, &report)
                            .map(|result| result.stt_gigaam_dir)
                    }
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
                    overlay_backend::stt::validate_gigaam_dir(&dir)?;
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
                    activate_gigaam(&mut c, dir, overlay_backend::config::save)
                });
                let cancelled = result.is_err() && cancel_t.load(Ordering::Acquire);
                if result.is_err() && !cancelled {
                    log::warn!("GigaAM download or activation failed");
                }
                let _ = slint::invoke_from_event_loop(move || {
                    GIGAAM_INSTALL_RUNNING.store(false, Ordering::Release);
                    let Some(w) = weak_done.upgrade() else { return };
                    w.set_stt_gigaam_installing(false);
                    // Another settings surface can change the saved route after
                    // activation but before this event reaches the UI.
                    let current = cfg_state.read();
                    let changed = (
                        current.stt_provider.as_str(),
                        current.stt_gigaam_dir.as_str(),
                    ) != (previous.0.as_str(), previous.1.as_str());
                    w.set_stt_gigaam_install_cancelled(cancelled && !changed);
                    w.set_stt_gigaam_install_failed(result.is_err() && !cancelled && !changed);
                    if result.is_ok() || changed {
                        let draft = w.get_stt_gigaam_dir_input();
                        w.set_stt_provider_index(stt_provider_index(&current.stt_provider));
                        populate_gigaam_model(&w, &current);
                        if draft.as_str() != initial_input {
                            w.set_stt_gigaam_dir_input(draft);
                            show_gigaam_state(&w, &current);
                        }
                    } else {
                        show_gigaam_state(&w, &current);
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
        let weak = win.as_weak();
        win.on_stt_gigaam_gpu_changed(move |on| {
            let Some(w) = weak.upgrade() else { return };
            let mut c = cfg_c.write();
            let previous = std::mem::replace(&mut c.stt_gigaam_gpu, on);
            if overlay_backend::config::save(&c).is_err() {
                c.stt_gigaam_gpu = previous;
                w.set_stt_gigaam_gpu(previous);
                w.set_stt_test_result(save_failed(c.ui_is_ru()));
                return;
            }
            w.set_stt_test_result(SharedString::default());
            // Apply immediately for the next model load. An active live session
            // keeps its current shared handle until that session stops.
            overlay_backend::stt::configure_gigaam_accelerator(on);
            overlay_backend::stt::reset_gigaam_cache();
        });
    }

    // A test is for one saved backend and one editor state. A delayed
    // response must not endorse another address or replace a save error.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let attempts = Arc::new(AtomicU64::new(0));
        win.on_stt_test_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_stt_gigaam_installing()
                || (w.get_stt_provider_index() == 1
                    && w.get_stt_gigaam_active_index() != w.get_stt_gigaam_model_index())
            {
                return;
            }
            let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
            let (ru, backend) = {
                let c = cfg_c.read();
                let ru = c.ui_is_ru();
                if !test_matches_editor(&w, &c) {
                    w.set_stt_test_result(
                        if ru {
                            "Сначала сохраните изменения в настройках распознавания."
                        } else {
                            "Save your speech recognition changes before testing."
                        }
                        .into(),
                    );
                    return;
                }
                (ru, c.stt_backend())
            };
            let checking = if ru {
                "Проверка…"
            } else {
                "Checking…"
            };
            w.set_stt_test_result(checking.into());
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
            let attempts = attempts.clone();
            let shared = cfg_c.clone();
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
                            Err(e) => super::status_copy::speech_connection_failed(ru, &e),
                        }
                    }
                    Err(e) => super::status_copy::check_not_started(ru, &e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_res.upgrade() {
                        if attempts.load(Ordering::Relaxed) != attempt
                            || w.get_stt_test_result().as_str() != checking
                        {
                            return;
                        }
                        let c = shared.read();
                        if backend == c.stt_backend() && test_matches_editor(&w, &c) {
                            w.set_stt_test_result(msg.into());
                        } else {
                            w.set_stt_test_result(SharedString::default());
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
            if !(0..=2).contains(&idx) {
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
                w.set_stt_test_result(save_failed(c.ui_is_ru()));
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
            let Some(w) = weak.upgrade() else { return };
            if update_cloud_model(&mut c, idx, overlay_backend::config::save).is_err() {
                w.set_stt_cloud_model_index(cloud_model_index(&c.stt_model));
                w.set_stt_test_result(save_failed(c.ui_is_ru()));
                return;
            }
            w.set_stt_test_result(SharedString::default());
            diag!("stt_model -> {}", cloud_model_from_index(idx));
        });
    }
    {
        // Recognition language (stt_language): 0=auto, 1=ru, 2=en. None = let the
        // engine auto-detect per phrase (Whisper/Groq); a forced language pins it.
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_stt_language_changed(move |idx| {
            let Some(w) = weak.upgrade() else { return };
            let mut c = cfg_c.write();
            if update_language(&mut c, idx, overlay_backend::config::save).is_err() {
                w.set_stt_language_index(language_index(c.stt_language.as_deref()));
                w.set_stt_test_result(save_failed(c.ui_is_ru()));
                return;
            }
            w.set_stt_test_result(SharedString::default());
            diag!(
                "stt_language -> {}",
                c.stt_language.as_deref().unwrap_or("auto")
            );
        });
    }
    let save_field = |field: WhisperField| {
        let weak = win.as_weak();
        let shared = cfg.clone();
        move |value: SharedString| {
            let Some(w) = weak.upgrade() else { return };
            let address = w.get_stt_whisper_url_input();
            let mut c = shared.write();
            if (field == WhisperField::Key && value != w.get_stt_whisper_bearer_input())
                || (field == WhisperField::Model && value != w.get_stt_whisper_model_input())
            {
                w.set_stt_test_result(save_failed(c.ui_is_ru()));
                return;
            }
            let had_key =
                !c.stt_whisper_bearer.is_empty() || !w.get_stt_whisper_bearer_input().is_empty();
            let changed = match save_whisper(
                &mut c,
                field,
                address.as_str(),
                value.as_str(),
                overlay_backend::config::save,
            ) {
                Ok(changed) => changed,
                Err(message) => {
                    w.set_stt_test_result(message);
                    return;
                }
            };
            match field {
                WhisperField::Address => {
                    w.set_stt_whisper_url_input(c.stt_whisper_url.as_str().into());
                    if changed {
                        refresh_whisper_key(&w, &c);
                    } else if !c.stt_whisper_bearer.is_empty() {
                        w.set_stt_whisper_key_address(c.stt_whisper_url.as_str().into());
                    }
                }
                WhisperField::Key => refresh_whisper_key(&w, &c),
                WhisperField::Model => {
                    w.set_stt_whisper_model_input(c.stt_whisper_model.as_str().into())
                }
            }
            let message = if changed && had_key {
                if c.ui_is_ru() {
                    "Адрес сохранён. Введите ключ нового сервера, если он нужен."
                } else {
                    "Address saved. Enter a token if the new server needs one."
                }
            } else {
                ""
            };
            w.set_stt_test_result(message.into());
        }
    };
    win.on_stt_whisper_url_save(save_field(WhisperField::Address));
    win.on_stt_whisper_bearer_save(save_field(WhisperField::Key));
    win.on_stt_whisper_model_save(save_field(WhisperField::Model));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn cloud_probe_cannot_validate_an_unsaved_edit() -> Result<(), slint::PlatformError> {
        i_slint_backend_testing::init_no_event_loop();
        let editor = SettingsWindow::new()?;
        let config = Config {
            stt_provider: "cloud".into(),
            ..Default::default()
        };
        editor.set_stt_provider_index(0);
        assert!(test_matches_editor(&editor, &config));
        editor.set_groq_api_key_input("draft".into());
        assert!(!test_matches_editor(&editor, &config));
        editor.set_groq_api_key_input(SharedString::default());
        assert!(test_matches_editor(&editor, &config));
        Ok(())
    }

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
    fn a_missing_explicit_speech_folder_does_not_change_to_a_managed_copy() {
        let managed = || Some(PathBuf::from("managed"));
        assert_eq!(
            selected_v3_folder(Path::new(""), managed),
            Path::new("managed")
        );
        let missing = Path::new("example-unavailable-folder");
        assert_eq!(selected_v3_folder(missing, managed), missing);
        let config = Config {
            stt_provider: "gigaam".into(),
            stt_gigaam_dir: "  example-unavailable-folder  ".into(),
            ..Default::default()
        };
        assert_eq!(
            v3_picker_dir(&config),
            Path::new("example-unavailable-folder")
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

    #[test]
    fn rejected_language_cannot_leak_into_a_later_save() {
        let mut config = Config {
            stt_language: Some("ru".into()),
            ..Default::default()
        };
        assert!(update_language(&mut config, 2, |next| {
            assert_eq!(next.stt_language.as_deref(), Some("en"));
            anyhow::bail!("read-only");
        })
        .is_err());
        assert!(update_language(&mut config, -1, |_| panic!("unexpected write")).is_err());
        assert_eq!(language_index(config.stt_language.as_deref()), 1);
        update_cloud_model(&mut config, 1, |next| {
            assert_eq!(next.stt_language.as_deref(), Some("ru"));
            Ok::<(), ()>(())
        })
        .unwrap();
        update_language(&mut config, 0, |_| Ok(())).unwrap();
        assert_eq!(config.stt_language, None);
    }

    const ORIGINAL: &str = "https://speech.invalid:8080/first/v1";

    fn saved_whisper() -> Config {
        Config {
            stt_provider: "whisper".into(),
            stt_whisper_url: ORIGINAL.into(),
            stt_whisper_bearer: "first-fixture".into(),
            stt_whisper_model: "first-model".into(),
            ..Default::default()
        }
    }

    #[test]
    fn whisper_rebind_never_persists_the_previous_key_at_a_new_destination() {
        for address in [
            "http://speech.invalid:8080/first/v1",
            "https://second.invalid:8080/first/v1",
            "https://speech.invalid:8081/first/v1",
            "https://speech.invalid:8080/second/v1",
            "",
        ] {
            let mut c = saved_whisper();
            assert!(
                save_whisper(&mut c, WhisperField::Address, address, address, |next| {
                    assert_eq!(next.stt_whisper_url, address);
                    assert!(next.stt_whisper_bearer.is_empty());
                    Ok(())
                })
                .unwrap()
            );
            assert!(c.stt_whisper_bearer.is_empty());
            assert_eq!(c.stt_whisper_model, "first-model");
            let result = save_whisper(&mut c, WhisperField::Key, address, "second-fixture", |_| {
                Ok(())
            });
            assert_eq!(result.is_ok(), !address.is_empty());
            if !address.is_empty() {
                assert_eq!(c.stt_whisper_bearer, "second-fixture");
                save_whisper(&mut c, WhisperField::Key, address, "", |_| Ok(())).unwrap();
                assert!(c.stt_whisper_bearer.is_empty());
            }
        }
    }

    #[test]
    fn whisper_keeps_the_key_for_a_trailing_slash_and_refuses_ambiguous_edits() {
        let mut c = saved_whisper();
        let slash = format!(" {ORIGINAL}/  ");
        assert!(!save_whisper(&mut c, WhisperField::Address, &slash, &slash, |_| Ok(())).unwrap());
        for (field, address, value) in [
            (WhisperField::Address, "file:///tmp", "file:///tmp"),
            (WhisperField::Address, ORIGINAL, "https://other.invalid"),
            (WhisperField::Key, "https://other.invalid", "new-fixture"),
            (WhisperField::Model, "https://other.invalid", "new-model"),
            (WhisperField::Key, ORIGINAL, "  "),
        ] {
            assert!(save_whisper(&mut c, field, address, value, |_| panic!(
                "unexpected write"
            ))
            .is_err());
        }
        assert_eq!(c.stt_whisper_url, slash.trim());
        assert_eq!(c.stt_whisper_bearer, "first-fixture");
    }

    #[test]
    fn failed_whisper_save_preserves_every_field_in_memory() {
        let mut c = saved_whisper();
        let new_address = "https://second.invalid/v1";
        for (field, address, value) in [
            (WhisperField::Address, new_address, new_address),
            (WhisperField::Key, ORIGINAL, "new-fixture"),
            (WhisperField::Key, ORIGINAL, ""),
            (WhisperField::Model, ORIGINAL, "new-model"),
        ] {
            let error = save_whisper(&mut c, field, address, value, |_| {
                anyhow::bail!("disk full")
            })
            .unwrap_err();
            assert_eq!(error, save_failed(c.ui_is_ru()));
            assert_eq!(c.stt_backend(), saved_whisper().stt_backend());
        }
    }
}
