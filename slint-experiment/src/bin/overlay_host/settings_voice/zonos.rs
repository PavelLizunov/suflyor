//! Local ZONOS3-Mini `nini-work` read-aloud engine UI.
//!
//! Selecting the engine only previews it: the previous read-aloud selection
//! stays active until the download, SHA-256 verification and synthesis probe
//! all succeed (`overlay_backend::zonos::install`). Cancel or failure leaves
//! the saved selection untouched and keeps the panel ready for retry.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use overlay_backend::config::{self, Config, SharedConfig};

use super::super::tile_copy::subscription_tts::SavedSelection;
use super::{ComponentHandle, ModelRc, SettingsWindow, SharedString, VecModel};

struct InstallState {
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<(u64, u64)>,
}

static INSTALL: Mutex<InstallState> = Mutex::new(InstallState {
    generation: 0,
    cancel: None,
    progress: None,
});

static SAMPLE_GENERATION: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static DRAFT: RefCell<bool> = const { RefCell::new(false) };
}

fn install_lock() -> MutexGuard<'static, InstallState> {
    INSTALL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn install_active() -> bool {
    install_lock().cancel.is_some()
}

fn last_progress() -> Option<(u64, u64)> {
    install_lock().progress
}

fn set_draft(active: bool) {
    DRAFT.with_borrow_mut(|draft| *draft = active);
}

pub(crate) fn is_draft() -> bool {
    DRAFT.with_borrow(|draft| *draft)
}

pub(crate) fn clear_draft() {
    set_draft(false);
}

pub(crate) fn invalidate_sample() {
    SAMPLE_GENERATION.fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn sample_generation() -> u64 {
    SAMPLE_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1)
}

pub(crate) fn sample_current(
    weak: &slint::Weak<SettingsWindow>,
    generation: u64,
) -> Option<SettingsWindow> {
    (SAMPLE_GENERATION.load(Ordering::Acquire) == generation)
        .then(|| weak.upgrade())
        .flatten()
        .filter(|win| win.get_active_tab() == super::subscription::TAB && win.window().is_visible())
}

/// Reset transient UI at Settings open. An in-flight install keeps its draft
/// panel and progress so the user can still see or cancel it after reopening.
pub(crate) fn prepare_for_open() {
    invalidate_sample();
    if !install_active() {
        set_draft(false);
    }
}

pub(crate) fn on_close() {
    invalidate_sample();
    if !install_active() {
        set_draft(false);
    }
}

pub(super) fn status_line(installed: bool, ru: bool) -> String {
    match (installed, ru) {
        (true, true) => "Голос ZONOS3-Mini · nini-work установлен".into(),
        (true, false) => "ZONOS3-Mini · nini-work voice installed".into(),
        (false, true) => {
            "Голос не установлен или повреждён — нажмите «Установить голос» (~1,15 ГБ).".into()
        }
        (false, false) => {
            "Voice is not installed or damaged — click Install voice (~1.15 GB).".into()
        }
    }
}

/// Progress label in decimal megabytes, matching the advertised ~1.15 GB size.
pub(super) fn progress_label(downloaded: u64, total: u64, ru: bool) -> String {
    let mb = |bytes: u64| bytes.div_ceil(1_000_000);
    format!(
        "{} / {} {}",
        mb(downloaded),
        mb(total),
        if ru { "МБ" } else { "MB" }
    )
}

fn progress_phase(downloaded: u64, total: u64) -> i32 {
    if total > 0 && downloaded >= total {
        3
    } else {
        2
    }
}

pub(super) fn preview(win: &SettingsWindow, c: &Config) {
    invalidate_sample();
    set_draft(true);
    super::byo::reset();
    super::subscription::reset();
    super::super::settings_controller::populate_tts_voices(win, c);
    win.set_tts_test_status(SharedString::default());
}

pub(super) fn populate(win: &SettingsWindow, c: &Config) {
    let ru = c.ui_is_ru();
    win.set_zonos_engine_active(true);
    if let Some(index) = super::engine_index_by_name(win, super::zonos_engine_label()) {
        win.set_tts_engine_index(index);
    }
    let installed = overlay_backend::zonos::installed();
    let selected = c.tts_engine == overlay_backend::zonos::ENGINE;
    win.set_zonos_installed(installed);
    win.set_tts_available(selected && installed);
    win.set_tts_voice_names(ModelRc::new(VecModel::from(vec![SharedString::from(
        super::zonos_voice_label(),
    )])));
    win.set_tts_voice_index(0);
    win.set_zonos_model_status(SharedString::from(status_line(installed, ru)));
    if win.get_zonos_installing() {
        if let Some((downloaded, total)) = last_progress() {
            win.set_zonos_install_phase(progress_phase(downloaded, total));
            win.set_zonos_install_label(SharedString::from(progress_label(downloaded, total, ru)));
        }
    }
}

fn try_persist(win: &SettingsWindow, cfg: &SharedConfig, before: &SavedSelection) -> bool {
    let mut current = cfg.write();
    if super::reject_locked_edit(win, &current) || !before.is_current(&current) {
        return false;
    }
    if current.tts_engine == overlay_backend::zonos::ENGINE
        && current.tts_voice == overlay_backend::zonos::VOICE
    {
        return true;
    }
    let mut next = current.clone();
    if current.tts_engine != overlay_backend::zonos::ENGINE {
        next.remember_local_voice();
    }
    next.tts_engine = overlay_backend::zonos::ENGINE.into();
    next.tts_voice = overlay_backend::zonos::VOICE.into();
    next.subscription_tts_processor.clear();
    if config::save(&next).is_err() {
        return false;
    }
    *current = next;
    true
}

fn start_install(win: &SettingsWindow, cfg: &SharedConfig) -> bool {
    if install_active() {
        return false;
    }
    let before = {
        let c = cfg.read();
        if super::reject_locked_edit(win, &c) {
            return false;
        }
        let Some(before) = SavedSelection::capture(&c) else {
            return false;
        };
        before
    };
    let (generation, cancel) = {
        let mut state = install_lock();
        state.generation = state.generation.wrapping_add(1);
        let flag = Arc::new(AtomicBool::new(false));
        state.cancel = Some(flag.clone());
        state.progress = None;
        (state.generation, flag)
    };
    set_draft(true);
    win.set_zonos_installing(true);
    win.set_zonos_install_phase(1);
    win.set_zonos_install_label(SharedString::default());
    win.set_tts_test_status(SharedString::default());

    let weak = win.as_weak();
    let cfg_worker = cfg.clone();
    std::thread::spawn(move || {
        let weak_cb = weak.clone();
        let cfg_cb = cfg_worker.clone();
        let on_progress = move |downloaded: u64, total: u64| {
            {
                let mut state = install_lock();
                if state.generation != generation || state.cancel.is_none() {
                    return;
                }
                state.progress = Some((downloaded, total));
            }
            let ru = cfg_cb.read().ui_is_ru();
            let phase = progress_phase(downloaded, total);
            let label = progress_label(downloaded, total, ru);
            let weak_in = weak_cb.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if install_lock().generation != generation {
                    return;
                }
                if let Some(w) = weak_in.upgrade() {
                    w.set_zonos_install_phase(phase);
                    w.set_zonos_install_label(SharedString::from(label));
                }
            });
        };
        let result = overlay_backend::zonos::install(cancel.as_ref(), &on_progress);
        let cancelled = cancel.load(Ordering::Acquire);
        if let Err(error) = &result {
            diag!("[overlay-host] zonos voice install failed: {error:#}");
        }
        let _ = slint::invoke_from_event_loop(move || {
            {
                let mut state = install_lock();
                if state.generation != generation {
                    return;
                }
                state.cancel = None;
                if result.is_err() || cancelled {
                    state.progress = None;
                }
            }
            let Some(w) = weak.upgrade() else {
                return;
            };
            w.set_zonos_installing(false);
            if cancelled {
                w.set_zonos_install_phase(8);
                w.set_zonos_install_label(SharedString::default());
                return;
            }
            match &result {
                Ok(()) => {
                    let saved = try_persist(&w, &cfg_worker, &before);
                    if saved {
                        set_draft(false);
                        super::super::tile_copy::stop_read_aloud();
                        super::super::settings_controller::populate_tts_voices(
                            &w,
                            &cfg_worker.read(),
                        );
                        w.set_tts_test_status(SharedString::default());
                        w.set_zonos_install_phase(6);
                        w.set_zonos_install_label(SharedString::default());
                        super::super::tile_copy::refresh_speak_availability();
                    } else {
                        super::super::settings_controller::populate_tts_voices(
                            &w,
                            &cfg_worker.read(),
                        );
                        w.set_zonos_install_phase(9);
                        w.set_zonos_install_label(SharedString::default());
                    }
                }
                Err(_) => {
                    w.set_zonos_install_phase(9);
                    w.set_zonos_install_label(SharedString::default());
                }
            }
        });
    });
    true
}

pub(super) fn start_from_ui(win: &SettingsWindow, cfg: &SharedConfig) -> bool {
    start_install(win, cfg)
}

#[cfg(all(windows, not(feature = "remote-ui")))]
pub(super) fn install_from_setup(win: &SettingsWindow, cfg: &SharedConfig) -> bool {
    if install_active() {
        return false;
    }
    let c = cfg.read().clone();
    set_draft(true);
    super::byo::reset();
    super::subscription::reset();
    super::super::settings_controller::populate_tts_voices(win, &c);
    start_install(win, cfg)
}

pub(super) fn request_cancel() {
    if let Some(flag) = install_lock().cancel.as_ref() {
        flag.store(true, Ordering::Release);
        diag!("[overlay-host] zonos voice install cancel requested");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn progress_label_uses_decimal_megabytes_and_units() {
        assert_eq!(progress_label(0, 1_115_476_768, true), "0 / 1116 МБ");
        assert_eq!(
            progress_label(512_000_000, 1_115_476_768, false),
            "512 / 1116 MB"
        );
        assert_eq!(progress_phase(1, 10), 2);
        assert_eq!(progress_phase(10, 10), 3);
        assert_eq!(progress_phase(0, 0), 2);
    }

    #[test]
    fn status_lines_are_localized_and_screen_share_safe() {
        for installed in [true, false] {
            for ru in [true, false] {
                let line = status_line(installed, ru);
                assert!(!line.is_empty());
                assert!(!line.contains("http"), "{line}");
                assert!(!line.contains('\\'), "{line}");
                assert!(!line.contains('/'), "{line}");
            }
        }
        assert!(status_line(false, true).contains("не установлен"));
        assert!(status_line(false, false).contains("not installed"));
        assert!(status_line(true, true).contains("установлен"));
        assert!(status_line(true, false).contains("installed"));
    }
}
