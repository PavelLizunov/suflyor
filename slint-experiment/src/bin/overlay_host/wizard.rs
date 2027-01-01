//! First-run setup, saved wizard progress and live checks. The wizard and
//! Diagnostics share audio checks. Dropping the mic guard releases the device
//! before processing the recording. The summary uses only user-facing results.

use super::{
    apply_bar_stealth, apply_scheme_wizard, config, drag_begin, drag_update, focus_window,
    global_scheme, global_stealth, grab_hwnd, present_window_stealth_aware, set_global_stealth,
    ComponentHandle, OverlayBarWindow, Rc, RefCell, SettingsWindow, SharedString, WindowRegistry,
    WizardWindow,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

#[cfg(any(not(target_os = "macos"), not(feature = "remote-ui")))]
#[path = "wizard/guided.rs"]
mod guided;

pub(crate) enum WizardEntry {
    Resume,
    Setup,
    Subscription,
    #[cfg(windows)]
    Search(SharedString),
}

thread_local! {
    static RETURN_FROM_SETTINGS: RefCell<Option<slint::Weak<WizardWindow>>> = const { RefCell::new(None) };
}

pub(super) fn return_from_setup_settings() {
    if let Some(w) = RETURN_FROM_SETTINGS
        .with_borrow_mut(Option::take)
        .and_then(|handle| handle.upgrade())
    {
        if w.window().is_visible() {
            if let Ok(hwnd) = grab_hwnd(w.window()) {
                focus_window(hwnd);
            }
            return;
        }
        if w.get_p100_mode() {
            w.invoke_p100_open();
        }
        present_wizard(&w);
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
    let (r, ru) = {
        let c = cfg.read();
        (c.readiness(), c.ui_is_ru())
    };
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

fn wizard_mode(c: &config::Config, saved: Option<i64>) -> i32 {
    // Mixed preserves the current providers. Otherwise the saved choices may
    // have changed in Settings since the last wizard checkpoint.
    if saved == Some(2) || c.ai_is_local() != c.stt_is_local() {
        2
    } else {
        i32::from(c.ai_is_local())
    }
}

fn choose_wizard_mode(
    c: &mut config::Config,
    mode: i32,
    save: impl FnOnce(&config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut next = c.clone();
    match mode {
        0 => {
            next.ai_provider = "cloud".into();
            next.stt_provider = "cloud".into();
            next.vision_provider = "cloud".into();
        }
        1 => {
            next.ai_provider = "local".into();
            next.stt_provider = if c.stt_gigaam_dir.trim().is_empty() {
                "whisper"
            } else {
                "gigaam"
            }
            .into();
            next.vision_provider = "local".into();
        }
        2 => {} // Mixed leaves provider choices intact.
        _ => anyhow::bail!("unknown wizard mode"),
    }
    save(&next)?;
    *c = next;
    Ok(())
}

fn restore_wizard_progress(w: &WizardWindow, cfg: &config::SharedConfig) {
    let Some(value) = load_wizard_progress() else {
        w.set_mode(wizard_mode(&cfg.read(), None));
        return;
    };
    let step = value["step"].as_i64().unwrap_or(0).clamp(0, 6) as i32;
    let manual = value["manual_mode"].as_bool().unwrap_or(false);
    let mode = wizard_mode(&cfg.read(), value["mode"].as_i64());
    if manual {
        w.set_manual_mode(true);
    }
    w.set_mode(mode);
    if step > 0 || manual {
        w.set_step(step);
    }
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
            let Some(w) = weak.upgrade() else { return };
            let mut c = cfg_c.write();
            let prior_mode = wizard_mode(&c, None);
            let ru = c.ui_is_ru();
            let result = choose_wizard_mode(&mut c, m, config::save);
            drop(c);
            if result.is_err() {
                w.set_mode(prior_mode);
                w.set_ai_level(4);
                w.set_ai_detail(
                    if ru {
                        "Не удалось сохранить режим. Повторите выбор."
                    } else {
                        "Could not save the mode. Choose it again."
                    }
                    .into(),
                );
                w.set_summary_ai(SharedString::default());
            } else {
                w.set_mode(m);
                if m != 2 {
                    w.set_ai_level(3);
                    w.set_stt_level(3);
                    w.set_ai_detail(SharedString::default());
                    w.set_stt_detail(SharedString::default());
                    w.set_summary_ai(SharedString::default());
                    w.set_summary_stt(SharedString::default());
                }
                save_wizard_progress(&w);
            }
        });
    }
    // The local and remote wizard share the same resumable manual step.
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
            let shared = cfg_c.clone();
            std::thread::spawn(move || {
                let (lvl, msg): (i32, String) = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::ai::test_connection_endpoint(
                            endpoint.clone(),
                        )) {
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
                        if w.get_ai_level() != -1 {
                            return;
                        }
                        if shared.read().ai_endpoint(false) != endpoint {
                            w.set_ai_level(3);
                            w.set_ai_detail(SharedString::default());
                            w.set_summary_ai(SharedString::default());
                            return;
                        }
                        w.set_ai_level(lvl);
                        w.set_ai_detail(SharedString::from(msg));
                        if w.get_step() == 6 {
                            refill_wizard_summary(&w, &shared);
                        }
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
            let shared = cfg_c.clone();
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
                        if w.get_stt_level() != -1 {
                            return;
                        }
                        if shared.read().stt_backend() != backend {
                            w.set_stt_level(3);
                            w.set_stt_detail(SharedString::default());
                            w.set_summary_stt(SharedString::default());
                            return;
                        }
                        w.set_stt_level(lvl);
                        w.set_stt_detail(SharedString::from(msg));
                        if w.get_step() == 6 {
                            refill_wizard_summary(&w, &shared);
                        }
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
            let shared = cfg_c.clone();
            std::thread::spawn(move || {
                let (lvl, msg) = super::diagnostics::check_microphone(
                    dev,
                    ui_is_ru,
                    ("Record test", "Записать тест"),
                    "wizard",
                );
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = wr.upgrade() {
                        w.set_mic_level(lvl);
                        w.set_mic_detail(SharedString::from(msg));
                        if w.get_step() == 6 {
                            refill_wizard_summary(&w, &shared);
                        }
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
            if w.get_sys_level() == -1 {
                return;
            }
            w.set_sys_level(-1);
            w.set_sys_detail(SharedString::from(""));
            let ui_is_ru = cfg_c.read().ui_is_ru();
            let dev = cfg_c.read().system_capture_device();
            let wr = w.as_weak();
            let shared = cfg_c.clone();
            std::thread::spawn(move || {
                let (lvl, msg) = super::diagnostics::check_system_audio(dev, ui_is_ru, "wizard");
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = wr.upgrade() {
                        w.set_sys_level(lvl);
                        w.set_sys_detail(SharedString::from(msg));
                        if w.get_step() == 6 {
                            refill_wizard_summary(&w, &shared);
                        }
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
    entry: WizardEntry,
) {
    {
        let slot = slot_ref.borrow();
        if let Some(existing) = slot.as_ref() {
            RETURN_FROM_SETTINGS.with_borrow_mut(|slot| *slot = None);
            if existing.window().is_visible() {
                existing.set_stealth_effective(super::global_stealth_effective());
                if !matches!(entry, WizardEntry::Resume) {
                    select_entry(existing, entry);
                }
                if let Ok(hwnd) = grab_hwnd(existing.window()) {
                    focus_window(hwnd);
                }
            } else {
                select_entry(existing, entry);
                present_wizard(existing);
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
    let platform = win.global::<super::ui::Platform>();
    platform.set_is_macos(cfg!(target_os = "macos"));
    platform.set_is_linux(cfg!(target_os = "linux"));
    win.set_stealth_on(global_stealth());
    if matches!(entry, WizardEntry::Resume) {
        restore_wizard_progress(&win, cfg);
    } else {
        win.set_mode(wizard_mode(&cfg.read(), None));
    }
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
            if let Some(o) = ow.upgrade() {
                o.invoke_open_settings_clicked();
            }
            if let Some(panel) = settings.borrow().as_ref() {
                panel.set_active_tab(tab);
                panel.invoke_tab_selected(tab);
                if w.get_p100_mode() {
                    w.invoke_p100_cancel();
                }
                save_wizard_progress(&w);
                RETURN_FROM_SETTINGS.with_borrow_mut(|slot| *slot = Some(w.as_weak()));
                let _ = w.hide();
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
    if !matches!(entry, WizardEntry::Resume) {
        select_entry(&win, entry);
    }
    present_wizard(&win);
    *slot_ref.borrow_mut() = Some(win);
}

fn select_entry(w: &WizardWindow, entry: WizardEntry) {
    if w.get_setup_busy()
        || w.get_p100_busy()
        || w.get_p100_speech_busy()
        || w.get_subscription_voice_busy()
    {
        return;
    }
    if matches!(entry, WizardEntry::Resume) {
        if w.get_p100_mode() {
            w.invoke_p100_open();
        }
        return;
    }
    // Leave the pending speech checkpoint on disk. A request to switch pages
    // must not cancel the whole wizard or an in-flight installation.
    w.set_automatic_phase(0);
    w.set_setup_detail(SharedString::default());
    w.set_step(0);
    w.set_find_online_model(false);
    if matches!(entry, WizardEntry::Subscription) && w.get_p100_available() {
        w.invoke_p100_open();
        return;
    }
    if w.get_p100_mode() {
        w.invoke_p100_back();
    }
    w.set_manual_mode(cfg!(target_os = "macos"));
    #[cfg(windows)]
    if let WizardEntry::Search(query) = entry {
        w.set_find_online_model(true);
        w.set_online_model_input(query);
    }
}

fn present_wizard(win: &WizardWindow) {
    win.set_stealth_effective(super::global_stealth_effective());
    present_window_stealth_aware(win, |hwnd| {
        // Keep these transient overlay windows out of the taskbar + Alt-Tab,
        // like the bar/tiles — otherwise under stealth they leak an existence
        // entry while open (content is WDA-hidden, but the window button isn't).
        let _ = slint_replay::win32::set_skip_taskbar(hwnd, true);
        // OS-level rounded corners (opaque frameless window) — same as archive.
        slint_replay::win32::set_round_corners(hwnd);
        focus_window(hwnd);
    });
}

#[cfg(test)]
mod manual_mode_tests {
    use super::*;

    #[test]
    fn wizard_tracks_the_active_pair_and_keeps_an_explicit_mixed_choice() -> anyhow::Result<()> {
        let mut c = config::Config::defaults();
        c.ai_provider = "local".into();
        c.stt_provider = "whisper".into();
        assert_eq!(wizard_mode(&c, None), 1);
        assert_eq!(wizard_mode(&c, Some(0)), 1);
        assert_eq!(wizard_mode(&c, Some(2)), 2);
        c.stt_provider = "cloud".into();
        assert_eq!(wizard_mode(&c, Some(1)), 2);
        choose_wizard_mode(&mut c, 2, |_| Ok(()))?;
        assert_eq!((&*c.ai_provider, &*c.stt_provider), ("local", "cloud"));
        c.stt_gigaam_dir = "example-model".into();
        choose_wizard_mode(&mut c, 1, |_| Ok(()))?;
        assert_eq!(c.stt_provider, "gigaam");
        assert_eq!(wizard_mode(&c, None), 1);
        assert!(choose_wizard_mode(&mut c, 0, |_| anyhow::bail!("test write failed")).is_err());
        assert_eq!((&*c.ai_provider, &*c.stt_provider), ("local", "gigaam"));
        choose_wizard_mode(&mut c, 0, |_| Ok(()))?;
        assert_eq!(wizard_mode(&c, None), 0);
        Ok(())
    }
}
