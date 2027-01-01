//! Read-aloud (Озвучка) Settings tab: engine choice + voice chooser + speed
//! preset + a test.
//!
//! Mirrors `settings_vision.rs`'s style — a `wire_voice_settings(&win, cfg)` that
//! connects the panel callbacks. The voice list + the initial dropdown indices
//! are seeded in `open_settings` (settings_controller.rs). The neural TTS itself
//! runs in the `suflyor-tts.exe` sidecar; this module only saves config and
//! nudges the running sidecar live through the `overlay_backend::tts` client.
//!
//! RC17 adds the experimental Tera engine: an engine chooser, a Tera model
//! installer (on-demand download with SHA-verify + cancel), and namespaced
//! voice ids (`piper:<dir>` / `tera:<style>`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::{ComponentHandle, ModelRc, SettingsWindow, SharedString, VecModel};

#[path = "settings_voice/byo.rs"]
pub(crate) mod byo;
#[path = "settings_voice/subscription.rs"]
pub(crate) mod subscription;
#[path = "settings_voice/zonos.rs"]
pub(crate) mod zonos;

// Sent along with the localized text. Never infer success from its wording
// or from an accepted playback request that can still fail asynchronously.
enum VoiceTone {
    Note = 0,
    Saved = 1,
    Error = 2,
}

fn piper_selected(c: &overlay_backend::config::Config) -> bool {
    !byo::uses_online_voice(c)
        && !c.uses_zonos_tts()
        && overlay_backend::tts::parse_engine(&c.tts_engine)
            == overlay_backend::tts::EngineKind::Piper
}

fn installed_piper_choice(
    c: &overlay_backend::config::Config,
    voices: &[overlay_backend::tts::VoiceInfo],
) -> Option<String> {
    use overlay_backend::tts::{
        format_voice_ref, parse_voice_ref, pick_voice_id, EngineKind, VoiceRef,
    };
    if !piper_selected(c) {
        return None;
    }
    let voice = parse_voice_ref(&c.tts_voice);
    let saved = if voice.engine == EngineKind::Piper {
        voice.id.as_str()
    } else {
        ""
    };
    let id = pick_voice_id(voices, saved)?;
    Some(format_voice_ref(&VoiceRef {
        engine: EngineKind::Piper,
        id,
    }))
}

fn reject_locked_edit(win: &SettingsWindow, cfg: &overlay_backend::config::Config) -> bool {
    if !super::tile_copy::subscription_tts::changes_locked(cfg) {
        return false;
    }
    super::settings_controller::populate_tts_voices(win, cfg);
    win.set_tts_test_tone(VoiceTone::Error as i32);
    win.set_tts_test_status(
        overlay_backend::deep_lock::lifecycle_guard_notice(cfg.ui_is_ru()).into(),
    );
    true
}

/// Engine chooser label for the Tera option (always marked experimental).
pub(crate) fn tera_engine_label(ru: bool) -> &'static str {
    if ru {
        "Tera (экспериментально)"
    } else {
        "Tera (experimental)"
    }
}

/// Dropdown label for a Tera voice style id — the upstream style ids are the
/// stable names (`ru_f1`…), prefixed so the engine is obvious.
pub(crate) fn tera_voice_label(id: &str) -> String {
    format!("Tera {id}")
}

/// Engine chooser label for the local ZONOS3-Mini voice.
pub(crate) fn zonos_engine_label() -> &'static str {
    "ZONOS3-Mini · nini-work"
}

pub(crate) fn zonos_voice_label() -> &'static str {
    "nini-work"
}

/// Find the current engine chooser slot by its visible label (the layout keeps
/// subscription and BYO entries dynamic across platforms).
pub(crate) fn engine_index_by_name(win: &SettingsWindow, name: &str) -> Option<i32> {
    use slint::Model;
    win.get_tts_engine_names()
        .iter()
        .position(|item| item.as_str() == name)
        .and_then(|index| i32::try_from(index).ok())
}

/// Automated NSIS/first-run flow: preview ZONOS3-Mini and start its verified
/// download + synthesis probe. The saved selection changes only on success.
#[cfg(all(windows, not(feature = "remote-ui")))]
pub(crate) fn install_zonos_from_setup(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) -> bool {
    zonos::install_from_setup(win, cfg)
}

/// Generic screen-share-safe copy for a read-aloud request the selected
/// engine could not accept.
pub(crate) fn tts_unavailable_status(ru: bool) -> &'static str {
    if ru {
        "Озвучка сейчас недоступна. Проверьте установленный голос и повторите."
    } else {
        "Read-aloud is unavailable. Check the installed voice and try again."
    }
}

pub(crate) fn tts_test_status(accepted: bool, ru: bool) -> &'static str {
    if accepted {
        ""
    } else {
        tts_unavailable_status(ru)
    }
}

/// Localized one-line model status for the Tera section.
pub(crate) fn tera_status_line(
    state: overlay_backend::teratts_install::TeraInstalled,
    ru: bool,
) -> String {
    use overlay_backend::teratts_install::TeraInstalled;
    match (state, ru) {
        (TeraInstalled::Ready, true) => "Голосовая модель установлена".into(),
        (TeraInstalled::Ready, false) => "Voice model installed".into(),
        (TeraInstalled::Missing, true) => {
            "Модель не установлена — нажмите «Установить модель» (~370 МБ)".into()
        }
        (TeraInstalled::Missing, false) => {
            "Model not installed — use Install model (~370 MB)".into()
        }
        (TeraInstalled::Broken, true) => {
            "Установка повреждена — отмените и установите заново".into()
        }
        (TeraInstalled::Broken, false) => "Installation broken — cancel and install again".into(),
    }
}

/// Map a speed-preset index (the «0.75× … 2.0×» ComboBox) to the engine's
/// integer rate (-10..10, where 0 = 1.0×). Matches `tts::rate_to_speed`:
/// -5 → 0.75×, 0 → 1.0×, +3 → 1.3×, +5 → 1.5×, +10 → 2.0×.
pub(crate) fn tts_rate_for_preset(idx: i32) -> i32 {
    match idx {
        0 => -5,
        2 => 3,
        3 => 5,
        4 => 10,
        _ => 0, // index 1 = «1.0×» (also the fallback for any stray index)
    }
}

/// Inverse of [`tts_rate_for_preset`]: pick the preset index whose rate is
/// nearest the saved `tts_rate`, so the ComboBox reflects the stored speed on
/// (re)open. Defaults to «1.0×» (index 1).
pub(crate) fn preset_for_tts_rate(rate: i32) -> i32 {
    [(-5_i32, 0), (0, 1), (3, 2), (5, 3), (10, 4)]
        .into_iter()
        .min_by_key(|(r, _)| r.abs_diff(rate))
        .map_or(1, |(_, idx)| idx)
}

fn save_rate(
    current: &mut overlay_backend::config::Config,
    rate: i32,
    save: impl FnOnce(&overlay_backend::config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut next = current.clone();
    next.tts_rate = rate;
    save(&next)?;
    *current = next;
    Ok(())
}

fn rate_save_error(ru: bool) -> &'static str {
    if ru {
        "Не удалось сохранить скорость чтения. Попробуйте ещё раз."
    } else {
        "Could not save the reading speed. Please try again."
    }
}

/// Wire the Read-aloud-tab Settings callbacks onto the Settings window.
pub(crate) fn wire_voice_settings(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) {
    // Voice chooser: index → the CURRENT engine's voice id, saved as a
    // namespaced reference (`piper:<dir>` / `tera:<style>`); apply live.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_tts_voice_changed(move |idx| {
            let Some(w) = weak.upgrade() else { return };
            if reject_locked_edit(&w, &cfg_c.read()) {
                return;
            }
            if byo::selected(&w) {
                return;
            }
            if subscription::is_open() || cfg_c.read().uses_subscription_tts() {
                if super::tile_copy::subscription_tts::SUBSCRIPTION_VOICE_SUPPORTED {
                    subscription::select_voice(&w, idx);
                }
                return;
            }
            let cfg_snapshot = cfg_c.read().clone();
            let Some(previous) =
                super::tile_copy::subscription_tts::SavedSelection::capture(&cfg_snapshot)
            else {
                return;
            };
            let id = if cfg_snapshot.tts_engine == overlay_backend::zonos::ENGINE {
                overlay_backend::zonos::VOICE.to_string()
            } else if cfg_snapshot.tts_engine.trim().eq_ignore_ascii_case("tera") {
                let ids = overlay_backend::tts::tera_voice_ids();
                let Some(id) = ids.get(idx.max(0) as usize) else {
                    return;
                };
                overlay_backend::tts::format_voice_ref(&overlay_backend::tts::VoiceRef {
                    engine: overlay_backend::tts::EngineKind::Tera,
                    id: id.clone(),
                })
            } else {
                let ru = cfg_snapshot.ui_is_ru();
                let voices = overlay_backend::tts::voices(ru);
                let Some(v) = voices.get(idx.max(0) as usize) else {
                    return;
                };
                overlay_backend::tts::format_voice_ref(&overlay_backend::tts::VoiceRef {
                    engine: overlay_backend::tts::parse_engine(&cfg_snapshot.tts_engine),
                    id: v.id.clone(),
                })
            };
            {
                let mut c = cfg_c.write();
                if reject_locked_edit(&w, &c) || !previous.is_current(&c) {
                    return;
                }
                let mut next = c.clone();
                next.tts_voice = id.clone();
                if overlay_backend::config::save(&next).is_err() {
                    super::settings_controller::populate_tts_voices(&w, &c);
                    w.set_tts_test_tone(VoiceTone::Error as i32);
                    w.set_tts_test_status(tts_unavailable_status(c.ui_is_ru()).into());
                    return;
                }
                *c = next;
                w.set_tts_test_tone(0);
                w.set_tts_test_status("".into());
            }
            if !cfg_snapshot.uses_zonos_tts() {
                overlay_backend::tts::set_voice(&id);
            }
            diag!("tts_voice -> {id}");
        });
    }
    // Engine chooser: save `tts_engine`, switch the live client, and reseed the
    // tab so the voice list + install surface follow the new engine.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_tts_engine_changed(move |idx| {
            let Some(w) = weak.upgrade() else { return };
            if reject_locked_edit(&w, &cfg_c.read()) {
                return;
            }
            if w.get_zonos_installing() {
                super::settings_controller::populate_tts_voices(&w, &cfg_c.read());
                return;
            }
            if byo::is_index(&w, idx) {
                zonos::clear_draft();
                w.set_zonos_engine_active(false);
                byo::preview(&w, &cfg_c.read());
                return;
            }
            zonos::clear_draft();
            w.set_zonos_engine_active(false);
            byo::reset();
            let engine_raw = {
                let c = cfg_c.read();
                let engine = subscription::engine_for_index(&w, &c, idx);
                byo::append_choice(&w, c.ui_is_ru());
                engine
            };
            let Some(engine_raw) = engine_raw else { return };
            if engine_raw == overlay_backend::zonos::ENGINE {
                let c = cfg_c.read().clone();
                zonos::preview(&w, &c);
                diag!("tts_engine preview -> {engine_raw}");
                return;
            }
            let restored_local;
            {
                let mut current = cfg_c.write();
                if reject_locked_edit(&w, &current) {
                    return;
                }
                let mut next = current.clone();
                let leaving_zonos = current.tts_engine == overlay_backend::zonos::ENGINE;
                restored_local = (byo::uses_online_voice(&current) || leaving_zonos).then(|| {
                    next.restore_local_voice(engine_raw);
                    (next.tts_voice.clone(), next.tts_rate)
                });
                next.subscription_tts_processor.clear();
                next.tts_engine = engine_raw.to_string();
                if overlay_backend::config::save(&next).is_err() {
                    super::settings_controller::populate_tts_voices(&w, &current);
                    w.set_tts_test_tone(VoiceTone::Error as i32);
                    w.set_tts_test_status(tts_unavailable_status(current.ui_is_ru()).into());
                    return;
                }
                *current = next;
            }
            if let Some((voice, rate)) = restored_local {
                super::tile_copy::stop_read_aloud();
                if !voice.is_empty() {
                    overlay_backend::tts::set_voice(&voice);
                }
                overlay_backend::tts::set_rate(rate);
            }
            overlay_backend::tts::set_engine(engine_raw);
            super::settings_controller::populate_tts_voices(&w, &cfg_c.read());
            w.set_tts_test_tone(0);
            w.set_tts_test_status("".into());
            super::tile_copy::refresh_speak_availability();
            diag!("tts_engine -> {engine_raw}");
        });
    }
    // Speed preset: index → integer rate; save + apply live.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_tts_rate_changed(move |idx| {
            let Some(w) = weak.upgrade() else { return };
            let rate = tts_rate_for_preset(idx);
            let local = {
                let mut c = cfg_c.write();
                let message = rate_save_error(c.ui_is_ru());
                if save_rate(&mut c, rate, overlay_backend::config::save).is_err() {
                    w.set_tts_rate_index(preset_for_tts_rate(c.tts_rate));
                    w.set_tts_test_tone(VoiceTone::Error as i32);
                    w.set_tts_test_status(message.into());
                    return;
                }
                if w.get_tts_test_status() == message {
                    w.set_tts_test_tone(0);
                    w.set_tts_test_status("".into());
                }
                !byo::uses_online_voice(&c) && !c.uses_zonos_tts()
            };
            if local {
                overlay_backend::tts::set_rate(rate);
            }
            diag!("tts_rate -> {rate}");
        });
    }
    // Test: speak a short sample with the CURRENT voice + speed (no tile — this
    // is a quick aural check). Plays through the sidecar like any read-aloud.
    let cfg_test = cfg.clone();
    let weak_test = win.as_weak();
    win.on_tts_test_clicked(move || {
        if let Some(w) = weak_test.upgrade() {
            if byo::test(&w, &cfg_test) || subscription::verify_pending(&w) {
                return;
            }
        }
        let (ru, is_subscription, is_zonos) = {
            let c = cfg_test.read();
            (
                c.ui_is_ru(),
                c.uses_subscription_tts(),
                c.tts_engine == overlay_backend::zonos::ENGINE,
            )
        };
        let accepted = if is_subscription {
            let weak = weak_test.clone();
            let generation = subscription::generation();
            subscription::current_window(&weak, generation).is_some()
                && super::tile_copy::play_subscription_sample(move |played| {
                    if let Some(w) = subscription::current_window(&weak, generation) {
                        w.set_tts_test_tone(if played {
                            VoiceTone::Note as i32
                        } else {
                            VoiceTone::Error as i32
                        });
                        w.set_tts_test_status(SharedString::from(tts_test_status(played, ru)));
                    }
                })
        } else if is_zonos {
            let weak = weak_test.clone();
            let generation = zonos::sample_generation();
            zonos::sample_current(&weak, generation).is_some()
                && overlay_backend::zonos::installed()
                && super::tile_copy::play_zonos_sample(move |played| {
                    if let Some(w) = zonos::sample_current(&weak, generation) {
                        w.set_tts_test_tone(if played {
                            VoiceTone::Note as i32
                        } else {
                            VoiceTone::Error as i32
                        });
                        w.set_tts_test_status(SharedString::from(tts_test_status(played, ru)));
                    }
                })
        } else if subscription::is_open() || byo::uses_online_voice(&cfg_test.read()) {
            false
        } else {
            overlay_backend::tts::speak("Привет! Это проверка озвучки: раз, два, три.")
        };
        let status = tts_test_status(accepted, ru);
        if let Some(w) = weak_test.upgrade() {
            w.set_tts_test_tone(if accepted {
                VoiceTone::Note as i32
            } else {
                VoiceTone::Error as i32
            });
            w.set_tts_test_status(SharedString::from(status));
        }
        if !status.is_empty() {
            diag!("[overlay-host] voice test unavailable");
        }
    });

    // Install the neural voices on demand (like the local-AI model installer):
    // download + SHA-verify + extract on a worker thread, then refresh the
    // chooser. The packs are large, so they are NOT bundled in the app installer.
    {
        let weak = win.as_weak();
        let cfg_install = cfg.clone();
        win.on_tts_install_clicked(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if w.get_tts_installing()
                || super::settings_controller::inline_install_running(
                    &w,
                    super::settings_controller::VOICES_ROW,
                )
                || subscription::is_open()
                || byo::selected(&w)
                || zonos::is_draft()
                || !piper_selected(&cfg_install.read())
                || reject_locked_edit(&w, &cfg_install.read())
            {
                return; // already running
            }
            w.set_tts_installing(true);
            w.set_tts_install_phase(1); // preparing
            w.set_tts_install_label(SharedString::from(""));
            // Language for the pack labels interpolated into the @tr phase
            // templates (English UI must not show Cyrillic voice names).
            let ru = cfg_install.read().ui_is_ru();
            let weak_done = w.as_weak();
            let cfg_t = cfg_install.clone();
            std::thread::spawn(move || {
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let weak_cb = weak_done.clone();
                let on = move |p: overlay_backend::tts_install::VoiceProgress| {
                    use overlay_backend::tts_install::VoiceProgress;
                    // Map the semantic variant → (phase int, label). The .slint
                    // renders the localized text via @tr from the phase; the label
                    // is the (untranslated) voice name / failed-pack list.
                    let (phase, label): (i32, String) = match p {
                        VoiceProgress::Downloading(l) => (2, l),
                        VoiceProgress::Verifying(l) => (3, l),
                        VoiceProgress::Unpacking(l) => (4, l),
                        VoiceProgress::AlreadyInstalled(l) => (5, l),
                        VoiceProgress::AllInstalled => (6, String::new()),
                        VoiceProgress::PartiallyInstalled(f) => (7, f),
                        VoiceProgress::PackFailed(l) => (9, l),
                    };
                    let weak_in = weak_cb.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_in.upgrade() {
                            w.set_tts_install_phase(phase);
                            w.set_tts_install_label(SharedString::from(label));
                        }
                    });
                };
                let result = overlay_backend::tts_install::install_voices(&cancel, &on, ru);
                if let Err(e) = &result {
                    // Detail to the local log only; the Settings field stays
                    // generic (it is screen-shareable — no path/url leak).
                    diag!("[overlay-host] voice install failed: {e:#}");
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_done.upgrade() else {
                        return;
                    };
                    w.set_tts_installing(false);
                    if result.is_err() {
                        w.set_tts_install_phase(8); // generic failure
                        return;
                    }
                    if subscription::is_open() || byo::selected(&w) || zonos::is_draft() {
                        return;
                    }
                    // Use the current choice, which can change while the packs
                    // download. A Piper completion never publishes another
                    // engine's availability or changes its selected voice.
                    let voices = overlay_backend::tts::voices(cfg_t.read().ui_is_ru());
                    let mut c = cfg_t.write();
                    if reject_locked_edit(&w, &c) || !piper_selected(&c) {
                        return;
                    }
                    let Some(namespaced) = installed_piper_choice(&c, &voices) else {
                        w.set_tts_install_phase(8);
                        super::settings_controller::populate_tts_voices(&w, &c);
                        return;
                    };
                    if c.tts_voice != namespaced {
                        let mut next = c.clone();
                        next.tts_voice = namespaced.clone();
                        if overlay_backend::config::save(&next).is_err() {
                            super::settings_controller::populate_tts_voices(&w, &c);
                            w.set_tts_test_tone(VoiceTone::Error as i32);
                            w.set_tts_test_status(tts_unavailable_status(c.ui_is_ru()).into());
                            return;
                        }
                        *c = next;
                    }
                    super::settings_controller::populate_tts_voices(&w, &c);
                    drop(c);
                    overlay_backend::tts::set_voice(&namespaced);
                    overlay_backend::tts::warm();
                });
            });
        });
    }

    // RC17 — Tera model installer: download the pinned TeraTTSv2 revision with
    // SHA-verify into a staging dir + one atomic publish, on a worker thread.
    // Cancel is generation-based: each start bumps a generation and stores a
    // fresh flag; callbacks from stale generations are dropped.
    let tera_state: Arc<Mutex<(u64, Option<Arc<AtomicBool>>)>> = Arc::new(Mutex::new((0, None)));
    {
        let weak = win.as_weak();
        let cfg_install = cfg.clone();
        let state = tera_state.clone();
        win.on_tera_install_clicked(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if w.get_tera_installing()
                || subscription::is_open()
                || byo::selected(&w)
                || zonos::is_draft()
                || cfg_install.read().uses_zonos_tts()
                || byo::uses_online_voice(&cfg_install.read())
                || reject_locked_edit(&w, &cfg_install.read())
            {
                return; // already running
            }
            let (generation, cancel) = {
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                guard.0 += 1;
                let flag = Arc::new(AtomicBool::new(false));
                guard.1 = Some(flag.clone());
                (guard.0, flag)
            };
            w.set_tera_installing(true);
            w.set_tera_install_phase(1); // preparing
            w.set_tera_install_label(SharedString::from(""));
            let weak_done = w.as_weak();
            let cfg_t = cfg_install.clone();
            let state_done = state.clone();
            std::thread::spawn(move || {
                let weak_cb = weak_done.clone();
                let state_cb = state_done.clone();
                let on = move |p: overlay_backend::teratts_install::TeraProgress| {
                    use overlay_backend::teratts_install::TeraProgress;
                    let (phase, label): (i32, String) = match p {
                        TeraProgress::Preparing => (1, String::new()),
                        TeraProgress::Downloading { file, index, total } => {
                            (2, format!("{file} ({index}/{total})"))
                        }
                        TeraProgress::Verifying { file } => (3, file),
                        TeraProgress::Publishing => (4, String::new()),
                        TeraProgress::Installed => (6, String::new()),
                    };
                    let weak_in = weak_cb.clone();
                    let state_in = state_cb.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        // Drop stale-generation callbacks (a cancelled run that
                        // reports after a newer one started).
                        let current = state_in.lock().map(|g| g.0).unwrap_or(u64::MAX);
                        if current != generation {
                            return;
                        }
                        if let Some(w) = weak_in.upgrade() {
                            w.set_tera_install_phase(phase);
                            w.set_tera_install_label(SharedString::from(label));
                        }
                    });
                };
                let result = overlay_backend::teratts_install::install(&cancel, &on);
                if let Err(e) = &result {
                    // Detail to the local log only; the Settings field stays
                    // generic (screen-shareable — no path/url leak).
                    diag!("[overlay-host] tera model install failed: {e:#}");
                }
                let cancelled = cancel.load(Ordering::Acquire);
                let _ = slint::invoke_from_event_loop(move || {
                    let current = state_done.lock().map(|g| g.0).unwrap_or(u64::MAX);
                    if current != generation {
                        return;
                    }
                    if let Ok(mut guard) = state_done.lock() {
                        guard.1 = None;
                    }
                    let Some(w) = weak_done.upgrade() else {
                        return;
                    };
                    w.set_tera_installing(false);
                    match &result {
                        Ok(()) => {
                            // Success — reseed the tab (status flips to ready,
                            // voice list becomes usable) and warm the sidecar if
                            // Tera is the selected engine.
                            let c = cfg_t.read();
                            if subscription::is_open()
                                || byo::selected(&w)
                                || zonos::is_draft()
                                || c.uses_zonos_tts()
                                || byo::uses_online_voice(&c)
                                || reject_locked_edit(&w, &c)
                            {
                                return;
                            }
                            super::settings_controller::populate_tts_voices(&w, &c);
                            overlay_backend::tts::warm();
                        }
                        Err(_) => {
                            w.set_tera_install_phase(if cancelled { 8 } else { 9 });
                        }
                    }
                });
            });
        });
    }
    {
        let state = tera_state.clone();
        win.on_tera_install_cancel_clicked(move || {
            if let Ok(guard) = state.lock() {
                if let Some(flag) = &guard.1 {
                    flag.store(true, Ordering::Release);
                    diag!("[overlay-host] tera model install cancel requested");
                }
            }
        });
    }

    // Local ZONOS3-Mini nini-work: verified download + synthesis probe, then
    // persist the selection only after both succeed.
    {
        let weak = win.as_weak();
        let cfg_install = cfg.clone();
        win.on_zonos_install_clicked(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let _ = zonos::start_from_ui(&w, &cfg_install);
        });
    }
    {
        win.on_zonos_install_cancel_clicked(zonos::request_cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piper_download_follows_a_later_voice_or_engine_selection() {
        let voices = ["irina", "other"].map(|id| overlay_backend::tts::VoiceInfo {
            id: id.into(),
            name: id.into(),
        });
        let mut cfg = overlay_backend::config::Config {
            tts_engine: "piper".into(),
            tts_voice: "piper:other".into(),
            ..Default::default()
        };
        assert_eq!(
            installed_piper_choice(&cfg, &voices).as_deref(),
            Some("piper:other")
        );
        cfg.tts_voice.clear();
        assert_eq!(
            installed_piper_choice(&cfg, &voices).as_deref(),
            Some("piper:irina")
        );
        cfg.tts_engine = "tera".into();
        assert_eq!(installed_piper_choice(&cfg, &voices), None);
        cfg.tts_engine = overlay_backend::zonos::ENGINE.into();
        assert_eq!(installed_piper_choice(&cfg, &voices), None);
    }

    #[test]
    fn preset_rate_round_trips() {
        // Every preset index maps to a rate that maps back to the same index.
        for idx in 0..=4 {
            assert_eq!(preset_for_tts_rate(tts_rate_for_preset(idx)), idx);
        }
    }

    #[test]
    fn rejected_speed_is_not_applied_or_saved_with_a_later_edit() -> anyhow::Result<()> {
        let mut cfg = overlay_backend::config::Config {
            tts_rate: 0,
            ..Default::default()
        };
        let rejected = save_rate(&mut cfg, 5, |draft| {
            assert_eq!(draft.tts_rate, 5);
            anyhow::bail!("write denied")
        });
        assert!(rejected.is_err());
        assert_eq!(cfg.tts_rate, 0);
        assert_eq!(preset_for_tts_rate(cfg.tts_rate), 1);
        save_rate(&mut cfg, 3, |draft| {
            assert_eq!(draft.tts_rate, 3);
            Ok(())
        })?;
        assert_eq!(cfg.tts_rate, 3);
        Ok(())
    }

    #[test]
    fn stray_index_and_rate_default_to_normal() {
        assert_eq!(tts_rate_for_preset(99), 0); // unknown preset → 1.0×
        assert_eq!(tts_rate_for_preset(-1), 0);
        // An arbitrary saved rate snaps to the NEAREST preset (rate 6 → 1.5×=idx3).
        assert_eq!(preset_for_tts_rate(6), 3);
        assert_eq!(preset_for_tts_rate(-10), 0); // below the slowest preset → 0.75×
        assert_eq!(preset_for_tts_rate(i32::MIN), 0);
        assert_eq!(preset_for_tts_rate(i32::MAX), 4);
        // An exact tie picks the lower preset.
        assert_eq!(preset_for_tts_rate(4), 2);
    }

    #[test]
    fn tera_labels_are_localized_and_ascii_safe() {
        assert_eq!(tera_engine_label(true), "Tera (экспериментально)");
        assert_eq!(tera_engine_label(false), "Tera (experimental)");
        assert_eq!(tera_voice_label("ru_f1"), "Tera ru_f1");
        // Plain localized status, without markers or screen-shared URLs.
        use overlay_backend::teratts_install::TeraInstalled;
        for state in [
            TeraInstalled::Ready,
            TeraInstalled::Missing,
            TeraInstalled::Broken,
        ] {
            for ru in [true, false] {
                let line = tera_status_line(state, ru);
                assert!(!line.is_empty());
                assert!(!line.contains("http"), "{line}");
                assert!(!line.starts_with('['), "{line}");
            }
        }
        assert_eq!(
            tera_status_line(TeraInstalled::Ready, true),
            "Голосовая модель установлена"
        );
        assert_eq!(
            tera_status_line(TeraInstalled::Ready, false),
            "Voice model installed"
        );
    }

    #[test]
    fn unavailable_status_is_localized_and_screen_share_safe() {
        let ru = tts_unavailable_status(true);
        let en = tts_unavailable_status(false);
        assert!(ru.contains("недоступна"));
        assert!(en.contains("unavailable"));
        for line in [ru, en] {
            assert!(!line.contains("http"));
            assert!(!line.contains('\\'));
            assert!(!line.contains('/'));
        }
        assert_eq!(tts_test_status(true, true), "");
        assert_eq!(tts_test_status(false, true), ru);
        assert_eq!(tts_test_status(false, false), en);
    }
}
