//! First-run guided setup wizard (Phase 4 of the `overlay_host.rs`
//! modularization — see `docs/overlay-host-modularization-plan.md` §5.4).
//!
//! This module owns the 7-step setup wizard: `open_wizard` (created on demand
//! like `open_text_ask` — centred + WDA-stealthed via
//! `present_window_stealth_aware`), `wire_wizard_steps` (the per-step nav +
//! live AI/STT/mic/sys checks, the "Open diagnostics" shortcut, and the
//! in-window stealth toggle routed through the shared `WindowRegistry`), and
//! the wizard-only `refill_wizard_summary` (the step-7 summary refill —
//! secret-free, never the `ReadinessItem.detail`).
//!
//! The per-step live checks REUSE the backend test fns directly
//! (`ai::test_connection` via the resolver, `stt::test_connection_backend`,
//! `audio::record_mic_blocking` / `play_tone_and_capture`) on throwaway threads;
//! they do NOT pull in the Diagnostics-tab internals. `WindowRegistry` +
//! `apply_scheme_wizard` + `global_scheme` / `global_stealth` /
//! `set_global_stealth` are `pub(crate)` in `window_lifecycle.rs` and reach this
//! module through the parent glob, as do the shared `try_acquire_mic` /
//! `release_mic` mic-guard pair (which stays in `overlay_host.rs` — it is used
//! by a dozen non-wizard sites too).
//!
//! Callers that STAY in `overlay_host.rs` — `main`'s 2200 ms Timer that calls
//! `open_wizard` on first run, and `open_settings`' "Run setup wizard" button —
//! resolve through the `use wizard::*;` re-export at crate root.
//!
//! NOTE (§7): the parent crate-root symbols this module references are imported
//! explicitly below.
use super::{
    apply_bar_stealth, apply_scheme_wizard, config, drag_begin, drag_update, focus_window,
    global_scheme, global_stealth, grab_hwnd, present_window_stealth_aware, set_global_stealth,
    try_acquire_mic, ComponentHandle, OverlayBarWindow, Rc, RefCell, SettingsWindow, SharedString,
    WindowRegistry, WizardWindow,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

#[cfg(any(not(target_os = "macos"), not(feature = "remote-ui")))]
#[path = "wizard/guided.rs"]
mod guided;

#[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
thread_local! {
    static RETURN_FROM_SETTINGS: RefCell<Option<slint::Weak<WizardWindow>>> = const { RefCell::new(None) };
}

#[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
pub(super) fn return_from_setup_settings() {
    if let Some(w) = RETURN_FROM_SETTINGS
        .with_borrow_mut(Option::take)
        .and_then(|handle| handle.upgrade())
    {
        present_window_stealth_aware(&w, |hwnd| {
            let _ = slint_replay::win32::set_skip_taskbar(hwnd, true);
            focus_window(hwnd);
        });
    }
}

/// Refill the step-7 summary rows. Renders ONLY secret-free values: the live
/// check detail a step already painted (plain words, secret-free, same as the
/// Diagnostics tab) or a status WORD from `readiness().configured`. NEVER the
/// `ReadinessItem.detail` — for cloud AI it embeds the bridge LAN IP
/// (`ai_base_url`), which must not reach this screen-shareable summary panel
/// (security invariant). Called whenever step 7 is reached — via Next OR Skip —
/// so a fully-skipped run still shows a populated summary.
pub(crate) fn refill_wizard_summary(w: &WizardWindow, cfg: &overlay_backend::config::SharedConfig) {
    let r = cfg.read().readiness();
    let ru = cfg.read().ui_is_ru();
    // Only a live probe that passed may use the "configured" fallback. A
    // skipped (-default 3) or still-running check must never look green (D-106).
    let pick = |live: SharedString, level: i32, configured: bool| -> SharedString {
        if level == 3 || level == -1 {
            return SharedString::default();
        }
        if !live.is_empty() {
            live
        } else if level == 0 && configured {
            SharedString::from(if ru {
                "настроено"
            } else {
                "configured"
            })
        } else {
            SharedString::from("—")
        }
    };
    w.set_summary_ai(pick(w.get_ai_detail(), w.get_ai_level(), r.ai.configured));
    w.set_summary_stt(pick(
        w.get_stt_detail(),
        w.get_stt_level(),
        r.stt.configured,
    ));
    w.set_summary_mic(pick(
        w.get_mic_detail(),
        w.get_mic_level(),
        r.mic.configured,
    ));
    w.set_summary_sys(pick(
        w.get_sys_detail(),
        w.get_sys_level(),
        r.sys.configured,
    ));
}

/// Wizard draft and step checkpoint. Only the step/mode and the selected
/// surface are stored here; the subscription link stays in the protected
/// credential store, never in this file.
const WIZARD_PROGRESS_FILE: &str = "setup-wizard.progress.json";

pub(crate) fn save_wizard_progress(w: &WizardWindow) {
    let Some(root) = overlay_backend::paths::data_root() else {
        return;
    };
    let _ = std::fs::create_dir_all(&root);
    let mut progress = serde_json::Map::new();
    progress.insert("step".into(), w.get_step().into());
    progress.insert("mode".into(), w.get_mode().into());
    progress.insert("manual_mode".into(), w.get_manual_mode().into());
    #[cfg(not(feature = "remote-ui"))]
    progress.insert("p100_mode".into(), w.get_p100_mode().into());
    let value = serde_json::Value::Object(progress);
    if let Err(error) = overlay_backend::paths::replace_private(
        &root.join(WIZARD_PROGRESS_FILE),
        value.to_string().as_bytes(),
    ) {
        eprintln!("[overlay-host] wizard progress save failed: {error}");
    }
}

fn load_wizard_progress() -> Option<serde_json::Value> {
    let root = overlay_backend::paths::data_root()?;
    let bytes = std::fs::read(root.join(WIZARD_PROGRESS_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn restore_wizard_progress(w: &WizardWindow) {
    let Some(value) = load_wizard_progress() else {
        return;
    };
    let step = value["step"].as_i64().unwrap_or(0).clamp(0, 6) as i32;
    let manual = value["manual_mode"].as_bool().unwrap_or(false);
    let mode = value["mode"].as_i64().unwrap_or(0).clamp(0, 2) as i32;
    if manual {
        w.set_manual_mode(true);
    }
    w.set_mode(mode);
    if step > 0 || manual {
        w.set_step(step);
    }
    #[cfg(not(feature = "remote-ui"))]
    if value["p100_mode"].as_bool().unwrap_or(false) {
        w.set_p100_mode(true);
    }
}

/// Wire all 7 wizard steps. Each per-step check REUSES the Diagnostics backend
/// fns (see `on_diagnostics_check_all_clicked`) on a throwaway thread, reporting
/// a level int (-1 checking · 0 ok · 4 needs-attention) + a secret-free detail.
/// An error NEVER blocks Next. Every closure is panic-free (no unwrap/expect).
#[allow(clippy::too_many_arguments)]
pub(crate) fn wire_wizard_steps(
    win: &WizardWindow,
    cfg: &overlay_backend::config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
    settings_ref: &Rc<RefCell<Option<SettingsWindow>>>,
    // Phase 1 (§5.1) — the wizard's in-window stealth toggle now re-stealths
    // EVERY open window (tiles / palette / text_ask / Settings / 🆘 help /
    // recover-offer) through `registry.apply_stealth`, replacing the previous
    // per-window clones + loop (palette_ref / text_ask_ref / help_ref /
    // recover_offer_ref / tiles are all reached via the registry now).
    registry: &WindowRegistry,
    #[cfg(target_os = "macos")] cancellation: &Arc<AtomicBool>,
) {
    // nav-next: advance + auto-run the NEW step's check; refill summary at step 7.
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_nav_next(move || {
            let Some(w) = weak.upgrade() else { return };
            let n = (w.get_step() + 1).min(6);
            w.set_step(n);
            save_wizard_progress(&w);
            match n {
                1 if !cfg!(target_os = "macos") => w.invoke_ai_test_clicked(),
                2 if !cfg!(target_os = "macos") => w.invoke_stt_test_clicked(),
                3 if w.get_mic_level() == 3 => w.set_mic_detail(
                    if cfg_c.read().ui_is_ru() {
                        "Микрофон выключен. Для проверки нажмите кнопку записи."
                    } else {
                        "The microphone is off. Press Record test to check it."
                    }
                    .into(),
                ),
                4 if w.get_sys_level() == 3 => w.set_sys_detail(
                    if cfg_c.read().ui_is_ru() {
                        "Тест не запускался. Нажмите кнопку проверки системного звука."
                    } else {
                        "Not tested. Press Check system audio to run the test."
                    }
                    .into(),
                ),
                6 => refill_wizard_summary(&w, &cfg_c),
                _ => {}
            }
        });
    }
    {
        let weak = win.as_weak();
        win.on_nav_back(move || {
            if let Some(w) = weak.upgrade() {
                w.set_step((w.get_step() - 1).max(0));
                save_wizard_progress(&w);
            }
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_nav_skip(move || {
            if let Some(w) = weak.upgrade() {
                w.set_step((w.get_step() + 1).min(6));
                save_wizard_progress(&w);
                // Refill the summary if Skip lands on step 7 too — otherwise a
                // fully-skipped run shows blank rows (caught in live testing).
                if w.get_step() == 6 {
                    refill_wizard_summary(&w, &cfg_c);
                }
            }
        });
    }

    // Step 1: mode → write provider fields + save (this CREATES config.json).
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_mode_selected(move |m| {
            let mut c = cfg_c.write();
            match m {
                0 => {
                    c.ai_provider = "cloud".into();
                    c.stt_provider = "cloud".into();
                    c.vision_provider = "cloud".into();
                }
                1 => {
                    c.ai_provider = "local".into();
                    // Prefer GigaAM when it's configured (its model dir is set) —
                    // it's the stronger local STT and avoids defaulting to a
                    // whisper-server the user may not be running. Same "configured"
                    // test the diagnostics readiness() uses. Fall back to whisper.
                    c.stt_provider = if c.stt_gigaam_dir.trim().is_empty() {
                        "whisper".into()
                    } else {
                        "gigaam".into()
                    };
                    c.vision_provider = "local".into();
                }
                _ => {} // Mixed: leave provider fields as-is.
            }
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] wizard mode save failed: {e:#}");
            }
            drop(c);
            if let Some(w) = weak.upgrade() {
                save_wizard_progress(&w);
            }
        });
    }
    // WizardView.qml manages its manual page locally.
    #[cfg(not(feature = "remote-ui"))]
    {
        let weak = win.as_weak();
        win.on_manual_mode_chosen(move || {
            if let Some(w) = weak.upgrade() {
                w.set_manual_mode(true);
                save_wizard_progress(&w);
                #[cfg(windows)]
                w.invoke_open_setup_settings(11);
            }
        });
    }
    #[cfg(not(feature = "remote-ui"))]
    {
        let weak = win.as_weak();
        win.on_manual_mode_cancelled(move || {
            if let Some(w) = weak.upgrade() {
                w.set_manual_mode(false);
                w.set_step(0);
                save_wizard_progress(&w);
            }
        });
    }

    // Step 2: AI — REUSE ai::test_connection via the RESOLVER (security: never
    // the raw ai_base_url — ai_endpoint(false) picks local vs cloud).
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let attempts = Arc::new(AtomicU64::new(0));
        win.on_ai_test_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            let attempts = attempts.clone();
            let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
            w.set_ai_level(-1);
            w.set_ai_detail(SharedString::from(""));
            let (endpoint, ui_is_ru) = {
                let c = cfg_c.read();
                (c.ai_endpoint(false), c.ui_is_ru())
            };
            let wr = w.as_weak();
            std::thread::spawn(move || {
                let (lvl, msg): (i32, String) = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::ai::test_connection_endpoint(endpoint)) {
                            Ok(_) => (
                                0,
                                if ui_is_ru {
                                    "Подключение работает"
                                } else {
                                    "Connection works"
                                }
                                .to_string(),
                            ),
                            Err(e) => {
                                let chain = format!("{e:#}");
                                let msg = overlay_backend::deep_lock::blocked_test_result(
                                    ui_is_ru, &chain,
                                )
                                .unwrap_or_else(|| {
                                    super::status_copy::connection_failed(ui_is_ru, &chain)
                                });
                                (4, msg)
                            }
                        }
                    }
                    Err(e) => (4, super::status_copy::check_not_started(ui_is_ru, &e)),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if attempts.load(Ordering::Relaxed) != attempt {
                        return;
                    }
                    if let Some(w) = wr.upgrade() {
                        w.set_ai_level(lvl);
                        w.set_ai_detail(SharedString::from(msg));
                    }
                });
            });
        });
    }

    // Step 3: STT — REUSE stt::test_connection_backend.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let attempts = Arc::new(AtomicU64::new(0));
        win.on_stt_test_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            let attempts = attempts.clone();
            let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
            w.set_stt_level(-1);
            w.set_stt_detail(SharedString::from(""));
            let backend = cfg_c.read().stt_backend();
            let ui_is_ru = cfg_c.read().ui_is_ru();
            let wr = w.as_weak();
            std::thread::spawn(move || {
                let (lvl, msg): (i32, String) = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::stt::test_connection_backend(&backend)) {
                            Ok(_) => (
                                0,
                                if ui_is_ru {
                                    "Подключение работает"
                                } else {
                                    "Connection works"
                                }
                                .to_string(),
                            ),
                            Err(e) => (
                                4,
                                super::status_copy::speech_connection_failed(ui_is_ru, &e),
                            ),
                        }
                    }
                    Err(e) => (4, super::status_copy::check_not_started(ui_is_ru, &e)),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if attempts.load(Ordering::Relaxed) != attempt {
                        return;
                    }
                    if let Some(w) = wr.upgrade() {
                        w.set_stt_level(lvl);
                        w.set_stt_detail(SharedString::from(msg));
                    }
                });
            });
        });
    }

    // Step 4: mic — REUSE record_mic_blocking + rms_dbfs WITH the single-mic
    // guard (so a wizard probe during an active session reports busy, not a
    // device fight). 3s blocking record on a throwaway thread.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_mic_test_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_mic_level() == -1 {
                return;
            }
            w.set_mic_level(-1);
            let ui_is_ru = cfg_c.read().ui_is_ru();
            w.set_mic_detail(SharedString::from(if ui_is_ru {
                "Запись 3 секунды…"
            } else {
                "Recording 3 seconds…"
            }));
            let dev = cfg_c.read().mic_capture_device();
            let wr = w.as_weak();
            std::thread::spawn(move || {
                let mic_guard = try_acquire_mic();
                let (lvl, msg): (i32, String) = if mic_guard.is_none() {
                    (
                        4,
                        if ui_is_ru {
                            "Микрофон занят — завершите голосовой ввод и повторите"
                        } else {
                            "Microphone busy — finish voice input and retry"
                        }
                        .to_string(),
                    )
                } else {
                    let r = super::diagnostics::record_mic_probe(dev);
                    drop(mic_guard); // release before processing (RAII: also on panic)
                    match r {
                        Ok((s, _)) if s.is_empty() => (
                            4,
                            if ui_is_ru {
                                "Звук не записан"
                            } else {
                                "No audio captured"
                            }
                            .to_string(),
                        ),
                        Ok((s, fallback)) => {
                            let d = overlay_backend::audio::rms_dbfs(&s);
                            let (level, message) = if d >= -45.0 {
                                (
                                    0,
                                    if ui_is_ru {
                                        format!("Голос слышен ({d:.0} dBFS)")
                                    } else {
                                        format!("Heard you ({d:.0} dBFS)")
                                    },
                                )
                            } else {
                                (
                                    0,
                                    if ui_is_ru {
                                        format!("Запись работает · тихо ({d:.0} dBFS)")
                                    } else {
                                        format!("Capture works · quiet ({d:.0} dBFS)")
                                    },
                                )
                            };
                            (
                                level,
                                super::diagnostics::mic_probe_message(message, fallback, ui_is_ru),
                            )
                        }
                        Err(e) => {
                            log::warn!("wizard: mic check failed: {e}");
                            (
                                4,
                                super::diagnostics::mic_record_error(&e, ui_is_ru).map_or_else(
                                    || {
                                        super::diagnostics::mic_open_failed(
                                            ui_is_ru,
                                            ("Record test", "Записать тест"),
                                        )
                                    },
                                    str::to_owned,
                                ),
                            )
                        }
                    }
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = wr.upgrade() {
                        w.set_mic_level(lvl);
                        w.set_mic_detail(SharedString::from(msg));
                    }
                });
            });
        });
    }

    // Step 5: system audio — REUSE play_tone_and_capture (the diag sys-phase
    // self-test: play a tone through the default output, hear it on loopback).
    #[cfg(not(target_os = "macos"))]
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_sys_test_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            w.set_sys_level(-1);
            w.set_sys_detail(SharedString::from(""));
            let ui_is_ru = cfg_c.read().ui_is_ru();
            let dev = cfg_c.read().system_audio_device.clone();
            let wr = w.as_weak();
            std::thread::spawn(move || {
                let (lvl, msg): (i32, String) =
                    match overlay_backend::audio::play_tone_and_capture(dev) {
                        Ok(s) => {
                            let d = overlay_backend::audio::rms_dbfs(&s);
                            if d > -60.0 {
                                (
                                    0,
                                    if ui_is_ru { format!("Проверочный звук записан ({d:.0} dBFS)") } else { format!("Test tone captured ({d:.0} dBFS)") },
                                )
                            } else {
                                (
                                    4,
                                    if ui_is_ru { "Проверочный звук не записан — проверьте выбранное устройство вывода" } else { "Test tone not captured — check the selected output device" }
                                        .to_string(),
                                )
                            }
                        }
                        Err(e) => {
                            log::warn!("wizard: system audio check failed: {e}");
                            (4, if ui_is_ru { "Не удалось открыть устройство вывода" } else { "Could not open the output device" }.to_string())
                        }
                    };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = wr.upgrade() {
                        w.set_sys_level(lvl);
                        w.set_sys_detail(SharedString::from(msg));
                    }
                });
            });
        });
    }
    #[cfg(target_os = "macos")]
    {
        let cfg = cfg.clone();
        let weak = win.as_weak();
        let cancellation = cancellation.clone();
        win.on_sys_test_clicked(move || {
            let Some(win) = weak.upgrade() else { return };
            if win.get_sys_level() == -1 {
                return;
            }
            win.set_sys_level(-1);
            win.set_sys_detail(SharedString::default());
            let (ru, route) = {
                let current = cfg.read();
                (current.ui_is_ru(), current.system_capture_device())
            };
            let cancelled = cancellation.clone();
            let weak = win.as_weak();
            let cfg = cfg.clone();
            std::thread::spawn(move || {
                let outcome = super::diagnostics::run_mac_system_cue(cancelled.clone(), route);
                let _ = slint::invoke_from_event_loop(move || {
                    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    if let Some(win) = weak.upgrade() {
                        let (level, detail) =
                            super::diagnostics::mac_system_cue_message(outcome, ru);
                        win.set_sys_level(level);
                        win.set_sys_detail(detail.into());
                        if win.get_step() == 6 {
                            refill_wizard_summary(&win, &cfg);
                        }
                    }
                });
            });
        });
    }

    // Step 6: "Open diagnostics" — dismiss the wizard first (it's always-on-top,
    // so otherwise the re-shown Settings opens BEHIND it and looks like nothing
    // happened), then open Settings on the right tab.
    {
        let weak = win.as_weak();
        let ow = overlay_weak.clone();
        let set = settings_ref.clone();
        win.on_open_diagnostics(move || {
            if let Some(w) = weak.upgrade() {
                w.invoke_cancelled();
            }
            if let Some(o) = ow.upgrade() {
                o.invoke_open_settings_clicked();
            }
            // 🩺 Diagnostics tab (index 13) + auto-run the readiness check.
            if let Some(sw) = set.borrow().as_ref() {
                sw.set_active_tab(13);
                #[cfg(target_os = "macos")]
                sw.invoke_tab_selected(13);
                #[cfg(not(target_os = "macos"))]
                sw.invoke_diagnostics_check_all_clicked();
            }
        });
    }

    // Frameless window drag — the header row is the handle (same cursor-delta
    // idiom as Settings/bar/tiles): grab_hwnd + drag_begin/drag_update reused.
    {
        let weak = win.as_weak();
        win.on_drag_start_requested(move || {
            if let Some(w) = weak.upgrade() {
                #[cfg(target_os = "macos")]
                let _ = slint_replay::native::window::begin_drag(w.window());
                if let Ok(hwnd) = grab_hwnd(w.window()) {
                    drag_begin(hwnd);
                }
            }
        });
        let weak_move = win.as_weak();
        win.on_drag_moved(move || {
            if let Some(w) = weak_move.upgrade() {
                if let Ok(hwnd) = grab_hwnd(w.window()) {
                    drag_update(hwnd);
                }
            }
        });
    }

    // Step 6: stealth — the SAME global stealth path as on_stealth_toggle_clicked,
    // routed through the shared `WindowRegistry` so the wizard toggle covers every
    // open window (incl. the wizard itself, which is in the registry). The bar is
    // driven inline (it also drops its taskbar button under stealth).
    {
        let ow = overlay_weak.clone();
        let registry_c = registry.clone();
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        win.on_stealth_toggled(move |on| {
            if cfg!(target_os = "macos") {
                return;
            }
            {
                let mut st = match state_c.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.stealth = on;
            }
            set_global_stealth(on);
            {
                let mut c = cfg_c.write();
                c.stealth_enabled = on;
                // Security-relevant: a silent save-fail means stealth won't persist
                // across restart (bar visible to capture); log it (audit Q4).
                if let Err(e) = config::save(&c) {
                    eprintln!(
                        "[overlay-host] wizard stealth save failed (will not persist): {e:#}"
                    );
                }
            }
            // I1 — the bar goes through the ONE shared apply path: the 🎯 chip
            // + pill follow the VERIFIED exclusion (apply + readback), never the
            // intent alone; a failure surfaces "stealth unavailable" while the
            // config intent above is preserved for the next retry.
            if let Some(o) = ow.upgrade() {
                apply_bar_stealth(&o, &state_c, on);
            }
            // All other open windows (incl. this wizard) via the single path.
            registry_c.apply_stealth(on);
        });
    }
}

/// V0.8.4 — first-run guided setup. Created on demand like `open_text_ask`:
/// centred + WDA-stealthed via `present_window_stealth_aware`, keyboard-focused.
/// Re-opening while it's up just re-focuses the existing window.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_wizard(
    slot_ref: &Rc<RefCell<Option<WizardWindow>>>,
    cfg: &overlay_backend::config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
    settings_ref: &Rc<RefCell<Option<SettingsWindow>>>,
    // Phase 1 (§5.1) — forwarded to wire_wizard_steps so the wizard's stealth
    // toggle re-stealths every open window through the shared registry (tiles /
    // palette / text_ask / 🆘 help / recover-offer are all reached via it).
    registry: &WindowRegistry,
) {
    {
        let slot = slot_ref.borrow();
        if let Some(existing) = slot.as_ref() {
            let _ = existing.show();
            if let Ok(hwnd) = grab_hwnd(existing.window()) {
                focus_window(hwnd);
            }
            return;
        }
    }
    let win = match WizardWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("[overlay-host] WizardWindow::new failed: {e}");
            return;
        }
    };
    apply_scheme_wizard(&win, global_scheme());
    win.global::<super::ui::Platform>()
        .set_is_macos(cfg!(target_os = "macos"));
    win.set_stealth_on(global_stealth());
    restore_wizard_progress(&win);
    #[cfg(target_os = "macos")]
    {
        #[cfg(not(feature = "remote-ui"))]
        {
            let subscription = win.get_step() == 0 && win.get_p100_mode();
            win.set_p100_mode(subscription);
            win.set_manual_mode(!subscription);
        }
        #[cfg(feature = "remote-ui")]
        win.set_manual_mode(true);
    }
    // Omarchy preflight owns the first-run marker. Reopening a saved step
    // from Settings on an existing install must not enable onboarding at login.
    #[cfg(all(not(target_os = "macos"), not(feature = "remote-ui")))]
    {
        let resumed = win.get_step() > 0 || win.get_manual_mode() || win.get_p100_mode();
        if resumed {
            super::app_bootstrap::mark_setup_pending();
        }
    }
    if win.get_step() == 6 {
        refill_wizard_summary(&win, cfg);
    }
    // Offer the managed Russian speech download only where the wizard is wired
    // and no GigaAM model (managed or a custom folder) is present yet.
    let gigaam_offer = !cfg!(target_os = "macos")
        && super::settings_stt::installed_gigaam_dir(&cfg.read().stt_gigaam_dir).is_none();
    win.set_gigaam_offer(gigaam_offer);
    let cancellation = Arc::new(AtomicBool::new(false));
    wire_wizard_steps(
        &win,
        cfg,
        state,
        overlay_weak,
        settings_ref,
        registry,
        #[cfg(target_os = "macos")]
        &cancellation,
    );
    #[cfg(any(not(target_os = "macos"), not(feature = "remote-ui")))]
    guided::wire(&win, cfg, state, &cancellation);
    {
        let weak = win.as_weak();
        let ow = overlay_weak.clone();
        let settings = settings_ref.clone();
        win.on_open_setup_settings(move |tab| {
            let Some(w) = weak.upgrade() else { return };
            #[cfg(not(all(any(windows, target_os = "macos"), not(feature = "remote-ui"))))]
            w.invoke_cancelled();
            if let Some(o) = ow.upgrade() {
                o.invoke_open_settings_clicked();
            }
            if let Some(panel) = settings.borrow().as_ref() {
                panel.set_active_tab(tab);
                panel.invoke_tab_selected(tab);
                #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
                {
                    if w.get_p100_mode() {
                        w.invoke_p100_cancel();
                    }
                    save_wizard_progress(&w);
                    RETURN_FROM_SETTINGS.with_borrow_mut(|slot| *slot = Some(w.as_weak()));
                    let _ = w.hide();
                }
            }
        });
    }
    {
        let weak = win.as_weak();
        let settings = settings_ref.clone();
        win.on_open_model_server(move || {
            if let Some(w) = weak.upgrade() {
                w.invoke_open_setup_settings(11);
                if let Some(panel) = settings.borrow().as_ref() {
                    panel.invoke_model_source_browse(1);
                }
            }
        });
    }
    {
        let weak = win.as_weak();
        let ow = overlay_weak.clone();
        let settings = settings_ref.clone();
        win.on_install_gigaam_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            w.invoke_cancelled();
            if let Some(o) = ow.upgrade() {
                o.invoke_open_settings_clicked();
            }
            if let Some(w) = settings.borrow().as_ref() {
                w.set_active_tab(12);
                w.invoke_tab_selected(12);
                w.set_stt_provider_index(1);
            }
        });
    }
    {
        let weak = win.as_weak();
        let slot = slot_ref.clone();
        let cancellation = cancellation.clone();
        win.on_finished(move || {
            cancellation.store(true, std::sync::atomic::Ordering::Release);
            if let Some(w) = weak.upgrade() {
                #[cfg(any(not(feature = "remote-ui"), target_os = "linux"))]
                if w.get_p100_mode() {
                    w.invoke_p100_cancel();
                }
                super::app_bootstrap::mark_setup_completed();
                let _ = w.hide();
            }
            *slot.borrow_mut() = None;
        });
    }
    {
        let weak = win.as_weak();
        let slot = slot_ref.clone();
        win.on_cancelled(move || {
            cancellation.store(true, std::sync::atomic::Ordering::Release);
            if let Some(w) = weak.upgrade() {
                #[cfg(any(not(feature = "remote-ui"), target_os = "linux"))]
                if w.get_p100_mode() {
                    w.invoke_p100_cancel();
                }
                save_wizard_progress(&w);
                let _ = w.hide();
            }
            *slot.borrow_mut() = None;
        });
    }
    #[cfg(any(target_os = "macos", all(windows, not(feature = "remote-ui"))))]
    {
        let weak = win.as_weak();
        win.window().on_close_requested(move || {
            if let Some(w) = weak.upgrade() {
                w.invoke_cancelled();
            }
            if cfg!(target_os = "macos") {
                slint::CloseRequestResponse::HideWindow
            } else {
                slint::CloseRequestResponse::KeepWindowShown
            }
        });
    }
    present_window_stealth_aware(&win, |hwnd| {
        // Keep these transient overlay windows out of the taskbar + Alt-Tab,
        // like the bar/tiles — otherwise under stealth they leak an existence
        // entry while open (content is WDA-hidden, but the window button isn't).
        let _ = slint_replay::win32::set_skip_taskbar(hwnd, true);
        // OS-level rounded corners (opaque frameless window) — same as archive.
        slint_replay::win32::set_round_corners(hwnd);
        focus_window(hwnd);
    });
    *slot_ref.borrow_mut() = Some(win);
}
