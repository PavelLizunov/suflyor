use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use overlay_backend::config::{self, SharedConfig};
use overlay_backend::local_ai::Progress;
use overlay_backend::semantic_engine::models::ModelTier;
use overlay_backend::semantic_install::{self, InstallStatus};
use slint::ComponentHandle;

use super::SettingsWindow;

const IDLE: i32 = 0;
const DOWNLOADING: i32 = 1;
const PATCHING: i32 = 2;
const CANCELLING: i32 = 3;
const DELETING: i32 = 4;

fn selected_tier(win: &SettingsWindow) -> ModelTier {
    if win.get_semantic_tier() == 1 {
        ModelTier::Large
    } else {
        ModelTier::Small
    }
}

fn refresh_model(win: &SettingsWindow) {
    let state = match semantic_install::status(selected_tier(win)) {
        InstallStatus::NotInstalled => 0,
        InstallStatus::Installed(_) if semantic_install::resolve_llama_server().is_some() => 1,
        InstallStatus::Installed(_) => 2,
        InstallStatus::NeedsVerification => 3,
    };
    win.set_semantic_model_state(state);
}

pub(super) fn populate(win: &SettingsWindow, cfg: &SharedConfig) {
    win.set_semantic_settings_available(true);
    let cfg = cfg.read();
    win.set_semantic_delivery(i32::from(cfg.semantic_uses_question_queue()));
    if win.get_semantic_job_state() == IDLE {
        win.set_semantic_detector(i32::from(cfg.semantic_uses_local_model()));
        win.set_semantic_tier(i32::from(cfg.semantic_model_tier == "2b"));
    }
    win.set_semantic_accelerator(i32::from(cfg.semantic_gpu_mode == "cpu"));
    drop(cfg);
    refresh_model(win);
}

pub(super) fn wire(win: &SettingsWindow, cfg: &SharedConfig) {
    let weak = win.as_weak();
    let cfg = cfg.clone();
    win.on_semantic_option_selected(move |field, index| {
        let Some(win) = weak.upgrade() else { return };
        if !(0..=1).contains(&index)
            || (matches!(field, 1 | 2) && win.get_semantic_job_state() != IDLE)
        {
            return;
        }
        let mut config = cfg.write();
        let mut candidate = config.clone();
        let second = index == 1;
        let (slot, value) = match field {
            0 => (
                &mut candidate.semantic_output_mode,
                if second {
                    "question_queue"
                } else {
                    "auto_tiles"
                },
            ),
            1 => (
                &mut candidate.semantic_detector_mode,
                if second { "local_model" } else { "rules" },
            ),
            2 => (
                &mut candidate.semantic_model_tier,
                if second { "2b" } else { "0.8b" },
            ),
            3 => (
                &mut candidate.semantic_gpu_mode,
                if second { "cpu" } else { "auto" },
            ),
            _ => return,
        };
        *slot = value.into();
        let saved = config::save(&candidate).is_ok();
        if saved {
            *config = candidate;
        }
        drop(config);
        win.set_semantic_save_failed(!saved);
        win.set_semantic_operation_error(0);
        populate(&win, &cfg);
    });

    let token = Rc::new(RefCell::new(None::<Arc<AtomicBool>>));
    let weak = win.as_weak();
    let install_token = token.clone();
    win.on_semantic_model_install(move || {
        if let Some(win) = weak.upgrade() {
            if win.get_semantic_job_state() == IDLE {
                *install_token.borrow_mut() = Some(start_job(&win, false));
            }
        }
    });
    let weak = win.as_weak();
    win.on_semantic_model_cancel(move || {
        let Some(win) = weak.upgrade() else { return };
        if matches!(win.get_semantic_job_state(), DOWNLOADING | PATCHING) {
            if let Some(token) = token.borrow().as_ref() {
                token.store(true, Ordering::Relaxed);
                win.set_semantic_job_state(CANCELLING);
            }
        }
    });
    let weak = win.as_weak();
    win.on_semantic_model_delete(move || {
        if let Some(win) = weak.upgrade() {
            if win.get_semantic_job_state() == IDLE {
                start_job(&win, true);
            }
        }
    });
}

fn start_job(win: &SettingsWindow, delete: bool) -> Arc<AtomicBool> {
    let tier = selected_tier(win);
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let weak = win.as_weak();
    win.set_semantic_operation_error(0);
    win.set_semantic_download_percent(0);
    win.set_semantic_job_state(if delete { DELETING } else { DOWNLOADING });
    let worker = std::thread::Builder::new().name("semantic-model-install".into());
    if worker
        .spawn(move || {
            let result = if delete {
                semantic_install::uninstall(tier)
            } else {
                semantic_install::install(tier, &worker_cancel, &|progress| {
                    let (phase, percent) = match progress {
                        Progress::Step(step)
                            if step == "Verifying and preparing semantic model" =>
                        {
                            (PATCHING, 100)
                        }
                        Progress::Bytes { done, total, .. } if total > 0 => (
                            DOWNLOADING,
                            (done.saturating_mul(100) / total).min(100) as i32,
                        ),
                        _ => return,
                    };
                    let _ = weak.upgrade_in_event_loop(move |win| {
                        if win.get_semantic_job_state() != CANCELLING {
                            win.set_semantic_job_state(phase);
                            win.set_semantic_download_percent(percent);
                        }
                    });
                })
                .map(|_| ())
            };
            let failed = result.is_err() && !worker_cancel.load(Ordering::Relaxed);
            let _ = weak.upgrade_in_event_loop(move |win| finish_job(&win, delete, failed));
        })
        .is_err()
    {
        finish_job(win, delete, true);
    }
    cancel
}

fn finish_job(win: &SettingsWindow, delete: bool, failed: bool) {
    win.set_semantic_job_state(IDLE);
    win.set_semantic_download_percent(0);
    win.set_semantic_operation_error(if failed {
        if delete {
            2
        } else {
            1
        }
    } else {
        0
    });
    refresh_model(win);
}
