//! One-click local-AI installer Settings wiring (P1 of
//! `docs/overlay-host-gaps-and-next-checks.md` — splitting the
//! `settings_controller.rs` god-function by domain, the same way Phase 2's
//! `diagnostics.rs` and Wave 1-3's `settings_vision.rs` / `settings_stt.rs` /
//! `settings_ai.rs` were extracted).
//!
//! This module owns the local-AI installer wiring previously inlined in
//! `open_settings`: the install action (`on_install_local_ai_clicked` — runs the
//! whole download + launch pipeline on a worker thread, streams progress, and on
//! success stores the server handles for kill-on-quit, writes the local config,
//! and refreshes the dropdowns + the bar's active-stack readout) and the Cancel
//! action (`on_cancel_local_ai_clicked` — flips the shared cancel flag watched by
//! the worker thread and the curl poll loop). The blocks moved here VERBATIM —
//! same captures, same bodies, byte-for-byte identical behavior. `open_settings`
//! now only CALLS `wire_local_ai(&win, cfg, state, overlay_weak)` where the two
//! install blocks sat.
//!
//! SECURITY (CRITICAL — unchanged by this mechanical move): this is a
//! download-then-execute path. The SHA-256 / allow-list verification + the spawn
//! all live in `overlay_backend::local_ai` (`install` orchestrates
//! download -> verify -> launch internally); this UI closure only CALLS
//! `install(&opts, &cancel, &on)` and then `apply_result`, so the
//! download -> backend verify -> spawn sequence is byte-for-byte identical to
//! before. Progress / error strings stay GENERIC (no `base_url` / path leak into
//! a screen-shared Settings window); a cancel is reported as "Отменено.".
//!
//! NOTE: `diag!` is reached by textual macro scope (the parent defines it before
//! the `mod settings_local_ai;` declaration); only the crate-root items are
//! imported explicitly below (`active_stack_label` stays in `overlay_host.rs`).
#[cfg(any(windows, target_os = "linux"))]
use super::{active_stack_label, refresh_local_model_resource_warning};
use super::{ComponentHandle, ModelRc, OverlayBarWindow, SettingsWindow, SharedString, VecModel};

#[cfg(any(windows, target_os = "linux"))]
#[path = "settings_catalogue.rs"]
mod catalogue;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use catalogue::set_server_catalogue;

#[cfg(any(test, windows, target_os = "linux"))]
fn model_downloaded_label(
    model: overlay_backend::local_ai::ManagedModel,
    ru: bool,
) -> &'static str {
    use overlay_backend::local_ai::ManagedModel;
    match (model, ru) {
        (ManagedModel::Legacy4B, true) => "Быстрая модель (4B) загружена. Нажмите «Использовать» в её строке, чтобы включить.",
        (ManagedModel::Legacy4B, false) => "The fast model (4B) is downloaded. Click 'Use' in its row to activate it.",
        (ManagedModel::Fallback12B, true) => "Сбалансированная модель (12B QAT) загружена. Нажмите «Использовать» в её строке, чтобы включить.",
        (ManagedModel::Fallback12B, false) => "The balanced model (12B QAT) is downloaded. Click 'Use' in its row to activate it.",
        (ManagedModel::Primary26B, true) => "Основная модель 26B-A4B загружена. Нажмите «Использовать» в её строке, чтобы включить.",
        (ManagedModel::Primary26B, false) => "The primary model 26B-A4B is downloaded. Click 'Use' in its row to activate it.",
    }
}

pub(crate) fn refresh_local_context_controls(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
) {
    super::settings_model_speed::refresh(win, cfg);
    let root = overlay_backend::local_ai::default_root();
    let requested = overlay_backend::local_ai::ManagedModel::from_config(
        &cfg.ai_local_model,
        cfg.ai_local_quality,
    );
    let custom_name =
        overlay_backend::local_ai::custom_gguf_display_name(&cfg.ai_local_custom_gguf);
    let custom_active = !custom_name.is_empty();
    let model = overlay_backend::local_ai::effective_managed_model(&root, requested);
    let profile = if custom_active {
        overlay_backend::local_ai::HardwareModelProfile::Unknown
    } else {
        overlay_backend::local_ai::current_server_profile(model.is_quality())
    };
    let preset = overlay_backend::local_ai::LocalContextPreset::from_config(&cfg.ai_local_context);
    win.set_ai_local_quality(!custom_active && model.is_quality());
    win.set_ai_local_model_profile_index(if custom_active { -1 } else { model.index() });
    win.set_ai_local_custom_active(custom_active);
    win.set_ai_local_custom_model_name(SharedString::from(custom_name));
    win.set_ai_local_vision_available(overlay_backend::local_ai::local_vision_available(
        cfg, &root,
    ));
    win.set_legacy_model_present(overlay_backend::local_ai::legacy_model_present(&root));
    win.set_fallback_model_present(overlay_backend::local_ai::fallback_model_present(&root));
    win.set_ai_local_context_index(preset.index());
    refresh_local_context_preview(win, cfg, model, profile, preset, custom_active);
    #[cfg(any(windows, target_os = "linux"))]
    refresh_now_answering(win, cfg);
}

fn refresh_local_context_preview(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
    model: overlay_backend::local_ai::ManagedModel,
    profile: overlay_backend::local_ai::HardwareModelProfile,
    preset: overlay_backend::local_ai::LocalContextPreset,
    custom_active: bool,
) {
    win.set_ai_local_context_preview_index(preset.index());
    win.set_ai_local_hardware_profile_index(profile.index());
    win.set_ai_local_context_max_k((profile.context_tokens(false) / 1024) as i32);
    win.set_ai_local_context_auto_k(
        (overlay_backend::local_ai::LocalContextPreset::Auto.context_tokens(profile, false) / 1024)
            as i32,
    );
    let gib = f64::from(overlay_backend::local_ai::estimated_total_vram_mib(
        model, preset, profile,
    )) / 1024.0;
    let hint = if custom_active && cfg.ui_language == "ru" {
        "Для пользовательской GGUF-модели объём VRAM неизвестен; Auto использует безопасный контекст 8K.".to_string()
    } else if custom_active {
        "VRAM use is unknown for a user GGUF model; Auto uses a safe 8K context.".to_string()
    } else if cfg.ui_language == "ru" {
        format!(
            "Оценка до запуска: ~{gib:.1} ГиБ VRAM. Фактическое значение зависит от драйвера и GPU offload."
        )
    } else {
        format!(
            "Pre-launch estimate: ~{gib:.1} GiB VRAM. Actual use depends on the driver and GPU offload."
        )
    };
    win.set_ai_local_context_vram_hint(SharedString::from(hint));
}

#[cfg(any(windows, target_os = "linux"))]
static NOW_SHARED_CONFIG: std::sync::Mutex<Option<overlay_backend::config::SharedConfig>> =
    std::sync::Mutex::new(None);

#[cfg(any(windows, target_os = "linux"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivationFailure {
    Superseded,
    Save,
    Restore,
}

#[cfg(any(windows, target_os = "linux"))]
impl ActivationFailure {
    fn message(self, ru: bool) -> &'static str {
        match (self, ru) {
            (Self::Superseded, true) => "Переключение отменено. Текущий выбор сохранён.",
            (Self::Superseded, false) => "Switch cancelled. Your current selection was kept.",
            (Self::Save, true) => "Не удалось сохранить изменения. Прежние настройки сохранены.",
            (Self::Save, false) => "Could not save the change. Your previous settings were kept.",
            (Self::Restore, true) => {
                "Не удалось сохранить изменения и запустить прежнюю модель. Запустите её повторно."
            }
            (Self::Restore, false) => {
                "Could not save the change or restart the previous model. Start it again."
            }
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn activation_current(
    live: &overlay_backend::config::Config,
    before: &overlay_backend::config::Config,
) -> bool {
    !live.deep_lock
        && live.same_local_route(before)
        && live.ai_local_context == before.ai_local_context
        && live.ai_local_custom_gguf == before.ai_local_custom_gguf
        && live.ai_local_recipe == before.ai_local_recipe
        && live.ai_local_quality == before.ai_local_quality
}

// Call under the config write lock. Preserve unrelated changes made during startup.
#[cfg(any(windows, target_os = "linux"))]
fn save_activation(
    live: &mut overlay_backend::config::Config,
    before: &overlay_backend::config::Config,
    cancelled: bool,
    apply: impl FnOnce(&mut overlay_backend::config::Config),
    save: impl FnOnce(&overlay_backend::config::Config) -> anyhow::Result<()>,
) -> Result<(), ActivationFailure> {
    if cancelled || !activation_current(live, before) {
        return Err(ActivationFailure::Superseded);
    }
    let mut next = live.clone();
    apply(&mut next);
    save(&next).map_err(|_| ActivationFailure::Save)?;
    *live = next;
    Ok(())
}

// Only a running, owned process is eligible for an automatic restart.
// The caller holds the lifecycle lock until a catalog restart needs its own.
#[cfg(any(windows, target_os = "linux"))]
enum PreviousEngine {
    Llama(overlay_backend::local_ai::ManagedLlamaChoice),
    Strata(std::path::PathBuf, std::path::PathBuf),
    Catalog,
    None,
}

#[cfg(any(windows, target_os = "linux"))]
impl PreviousEngine {
    fn capture(root: &std::path::Path, cfg: &overlay_backend::config::Config) -> Self {
        use overlay_backend::local_ai as ai;
        if let Some((dir, config)) = ai::running_strata_location() {
            Self::Strata(dir, config)
        } else if ai::is_managed_llama_config(cfg) && ai::owns_recorded_llama_process(root) {
            Self::Llama(ai::ManagedLlamaChoice::from_config(
                &cfg.ai_local_model,
                cfg.ai_local_quality,
                &cfg.ai_local_custom_gguf,
                ai::LocalContextPreset::from_config(&cfg.ai_local_context),
            ))
        } else if ai::catalog::desktop::selected(cfg)
            && ai::catalog::desktop::owns_endpoint(&cfg.ai_local_base_url)
        {
            Self::Catalog
        } else {
            Self::None
        }
    }

    fn reject_candidate(
        self,
        error: ActivationFailure,
        root: &std::path::Path,
        cfg: &overlay_backend::config::SharedConfig,
        before: &overlay_backend::config::Config,
        children: &mut Vec<std::process::Child>,
        release_for_catalog: impl FnOnce(),
    ) -> ActivationFailure {
        use overlay_backend::local_ai as ai;
        // A confirmed switch has verified the first child as llama.cpp.
        // Keep the independent Whisper server, if one was also launched.
        let mut launched = std::mem::take(children).into_iter();
        ai::terminate_servers(launched.next());
        children.extend(launched);
        let current = || activation_current(&cfg.read(), before);
        if error == ActivationFailure::Superseded || !current() {
            return ActivationFailure::Superseded;
        }
        let restored = match self {
            Self::Llama(choice) => {
                let (outcome, processes) = ai::restart_llama_server(root, choice);
                if current() && ai::switch_commits_choice(outcome) {
                    children.extend(processes);
                    true
                } else {
                    ai::terminate_servers(processes);
                    false
                }
            }
            Self::Strata(dir, config) => {
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let outcome = ai::start_strata_at(root, &dir, &config, &cancel, &|_| {});
                if outcome == ai::StrataStart::Ready && !current() {
                    ai::stop_strata();
                }
                outcome == ai::StrataStart::Ready
            }
            Self::Catalog => {
                // resume acquires the AI and lifecycle permits itself.
                release_for_catalog();
                current() && ai::catalog::desktop::resume(cfg, false)
            }
            Self::None => true,
        };
        if !current() {
            ActivationFailure::Superseded
        } else if restored {
            ActivationFailure::Save
        } else {
            ActivationFailure::Restore
        }
    }
}

/// Wire the local-AI installer Settings callbacks onto the Settings window.
/// Moved VERBATIM out of `open_settings` (P1 domain split) — same captures, same
/// behavior. Beyond `win` + `cfg`, the install closure captures `state` (for the
/// shared `local_ai_cancel` flag, draining previously-launched servers, and
/// storing the new server handles) and `overlay_weak` (to refresh the bar's
/// active-stack readout on success); the Cancel closure captures `state` (to
/// flip the cancel flag). Those are threaded through as extra params, matching
/// the names `open_settings` used.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn wire_local_ai(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
) {
    *NOW_SHARED_CONFIG.lock().unwrap_or_else(|p| p.into_inner()) = Some(cfg.clone());
    catalogue::wire(win, cfg, state, overlay_weak);
    let pending_custom_gguf =
        std::sync::Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_now_refresh_requested(move || {
            if let Some(w) = weak.upgrade() {
                // A job finishing on the same endpoint must not replace Check.
                if w.get_ai_local_test_result().is_empty() {
                    refresh_now_answering(&w, &cfg_c.read());
                }
            }
        });
    }

    // E10.4 — one-click in-app local-AI installer. Runs the whole
    // download + launch pipeline on a worker thread, streams progress to
    // the panel, and on success stores the server handles (for kill-on-
    // quit), writes the local config (secrets preserved), and refreshes
    // the panel dropdowns + the bar's active-stack readout.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let overlay_c = overlay_weak.clone();
        let weak = win.as_weak();
        win.on_install_local_ai_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_local_ai_installing() {
                return; // re-entry guard (same window)
            }
            // Downloads do not resurrect the managed server under deep lock.
            // Keep the launch guard for the existing local-provider path.
            let download_only = {
                let c = cfg_c.read();
                if c.ai_provider == "local" && c.deep_lock {
                    let ru = c.ui_is_ru();
                    w.set_local_ai_status(SharedString::from(
                        overlay_backend::deep_lock::lifecycle_guard_notice(ru),
                    ));
                    return;
                }
                c.ai_provider != "local"
            };
            // B3 — process-global dedup: the per-window bool above resets when
            // Settings is closed+reopened, so a 2nd click on a fresh window could
            // spawn a 2nd worker. This flag survives window reuse; the guard frees
            // it on every worker exit incl. panic.
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return; // another local-AI op is already running
            };
            w.set_local_ai_installing(true);
            w.set_local_ai_progress(0.0);
            w.set_local_ai_gpu(SharedString::from(""));
            w.set_local_ai_status(preparing_copy(cfg_c.read().ui_is_ru()));
            let cfg_t = cfg_c.clone();
            let state_t = state_c.clone();
            let overlay_t = overlay_c.clone();
            let weak_t = w.as_weak();
            // Shared cancel flag (lives in AppState so the Cancel button can
            // flip it); reset before each run.
            let cancel = {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel.clone()
            };
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            std::thread::spawn(move || {
                let _busy_guard = busy_guard; // frees local_ai_busy on exit incl. panic
                let on = {
                    let weak_p = weak_t.clone();
                    move |p: overlay_backend::local_ai::Progress| {
                        let weak_p = weak_p.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(w) = weak_p.upgrade() else { return };
                            match p {
                                overlay_backend::local_ai::Progress::Step(s) => {
                                    w.set_local_ai_status(SharedString::from(s));
                                }
                                overlay_backend::local_ai::Progress::Bytes {
                                    label,
                                    done,
                                    total,
                                } => {
                                    let frac = if total > 0 {
                                        (done as f64 / total as f64) as f32
                                    } else {
                                        0.0
                                    };
                                    w.set_local_ai_progress(frac);
                                    let mb = |b: u64| (b as f64) / 1_048_576.0;
                                    w.set_local_ai_status(SharedString::from(format!(
                                        "{label}: {:.0} / {:.0} MB",
                                        mb(done),
                                        mb(total)
                                    )));
                                }
                                overlay_backend::local_ai::Progress::Gpu(s) => {
                                    w.set_local_ai_on_gpu(s.starts_with("GPU"));
                                    w.set_local_ai_gpu(SharedString::from(s));
                                }
                            }
                        });
                    }
                };
                // Own the local-AI lifecycle lock for the WHOLE install so the
                // boot/watchdog auto-recovery can't race our free+relaunch of
                // :8080 (it try_locks and skips its tick while we hold it). RAII
                // release covers every exit path including a panic, so the lock
                // can never wedge.
                let lifecycle_lock = {
                    let s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(_ai_guard) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                // Re-install hardening: stop any servers we previously launched
                // so a fresh `--mmproj` llama-server can bind :8080. Without this
                // a stale vision-less server keeps the port and the new one
                // silently fails to start (wait_ready still sees the old one and
                // reports success). Fresh installs have nothing to drain.
                // While answers stay on another provider, speech keeps its own
                // engine too: no local Whisper server is downloaded or wired.
                let mut opts = overlay_backend::local_ai::InstallOptions {
                    download_only,
                    skip_whisper: download_only,
                    ..Default::default()
                };
                let before_install = cfg_t.read().clone();
                let (restore_previous, restore_whisper, previous_choice) = {
                    let c = cfg_t.read();
                    opts.context =
                        overlay_backend::local_ai::LocalContextPreset::from_config(
                            &c.ai_local_context,
                        );
                    (
                        !download_only
                            && overlay_backend::local_ai::is_managed_llama_config(&c)
                            && overlay_backend::local_ai::base_model_present(&opts.root),
                        !download_only
                            && c.stt_provider == "whisper"
                            && c.stt_whisper_url.contains(":8081"),
                        overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                            &c.ai_local_model,
                            c.ai_local_quality,
                            &c.ai_local_custom_gguf,
                            opts.context,
                        ),
                    )
                };
                if !download_only {
                    let old_servers = {
                        let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                        std::mem::take(&mut s.local_ai_servers)
                    };
                    overlay_backend::local_ai::stop_managed_servers(&opts.root, old_servers);
                }
                let mut activation_failure = None;
                let installed = overlay_backend::local_ai::install(&opts, &cancel, &on)
                    .and_then(|res| {
                        let outcome = {
                            let mut c = cfg_t.write();
                            let cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
                            if download_only {
                                let mut next = c.clone();
                                overlay_backend::local_ai::apply_download_result(&mut next, &res);
                                if next.stt_gigaam_dir == c.stt_gigaam_dir {
                                    Ok(())
                                } else if overlay_backend::config::save(&next).is_ok() {
                                    *c = next;
                                    Ok(())
                                } else {
                                    Err(ActivationFailure::Save)
                                }
                            } else {
                                let stale = !install_routes_unchanged(&c, &before_install);
                                save_activation(
                                    &mut c,
                                    &before_install,
                                    cancelled || stale,
                                    |next| overlay_backend::local_ai::apply_result(next, &res),
                                    overlay_backend::config::save,
                                )
                            }
                        };
                        if let Err(error) = outcome {
                            activation_failure = Some(error);
                            overlay_backend::local_ai::terminate_servers(res.servers);
                            anyhow::bail!("local AI activation was not committed");
                        }
                        Ok(res)
                    });
                match installed {
                    Ok(res) if download_only => {
                        let cfg_done = cfg_t.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = weak_t.upgrade() {
                                let c = cfg_done.read();
                                w.set_local_ai_installing(false);
                                w.set_local_ai_progress(1.0);
                                w.set_local_ai_status(SharedString::from(if c.ui_is_ru() {
                                    "Загружено. Выберите «Модель на этом ПК» → «Использовать для ответов», чтобы отвечать с её помощью."
                                } else {
                                    "Downloaded. Choose «Model on this PC» → «Use for answers» to answer with it."
                                }));
                                w.set_quality_selection_allowed(
                                    overlay_backend::local_ai::primary_26b_allowed(res.hardware_profile),
                                );
                                w.set_quality_model_present(
                                    overlay_backend::local_ai::quality_model_present(&opts.root),
                                );
                                w.set_quality_vision_supported(
                                    overlay_backend::local_ai::quality_vision_supported(&opts.root),
                                );
                                w.set_quality_vision_present(
                                    overlay_backend::local_ai::quality_vision_present(&opts.root),
                                );
                                w.set_managed_local_server(
                                    overlay_backend::local_ai::is_managed_llama_config(&c),
                                );
                                w.set_ai_local_base_url_input(SharedString::from(
                                    c.ai_local_base_url.as_str(),
                                ));
                                refresh_local_context_controls(&w, &c);
                                refresh_local_engine_controls(&w, &c);
                            }
                        });
                    }
                    Ok(res) => {
                        let model = res.ai_local_model.clone();
                        let gigaam_dir = res.stt_gigaam_dir.clone();
                        let on_gpu = res.on_gpu;
                        let quality = res.ai_local_quality;
                        let quality_selection_allowed =
                            overlay_backend::local_ai::primary_26b_allowed(res.hardware_profile);
                        let quality_present =
                            overlay_backend::local_ai::quality_model_present(&opts.root);
                        overlay_backend::ai::set_local_no_think(!cfg_t.read().ai_local_thinking);
                        {
                            let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                            s.local_ai_servers.extend(res.servers);
                        }
                        let weak_done = weak_t.clone();
                        let overlay_done = overlay_t.clone();
                        let cfg_done = cfg_t.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            diag!("local-ai installed: model={} gpu={}", model, on_gpu);
                            if let Some(w) = weak_done.upgrade() {
                                w.set_local_ai_installing(false);
                                w.set_local_ai_progress(1.0);
                                w.set_local_ai_status(SharedString::from(
                                    if cfg_done.read().ui_is_ru() {
                                        "Готово. Локальный AI настроен и запущен."
                                    } else {
                                        "Done. The local AI is set up and running."
                                    },
                                ));
                                w.set_ai_provider_index(1);
                                w.set_openai_provider_active(false);
                                w.set_anthropic_provider_active(false);
                                w.set_ai_local_base_url_input(SharedString::from(
                                    overlay_backend::local_ai::LLAMA_BASE_URL,
                                ));
                                w.set_managed_local_server(true);
                                w.set_ai_local_quality(quality);
                                w.set_quality_selection_allowed(quality_selection_allowed);
                                // The Settings window is reused. Replace a prior
                                // custom-server list so its selected model cannot
                                // disagree with the model this reinstall launched.
                                w.set_ai_local_models(ModelRc::new(VecModel::from(vec![
                                    SharedString::from(model.clone()),
                                ])));
                                w.set_ai_local_model_index(0);
                                w.set_quality_model_present(quality_present);
                                {
                                    let c = cfg_done.read();
                                    refresh_local_context_controls(&w, &c);
                                    refresh_local_engine_controls(&w, &c);
                                    w.set_ai_local_vision(c.ai_local_vision);
                                    w.set_vision_same_available(c.ai_local_vision);
                                    w.set_vision_provider_index(
                                        super::settings_vision::vision_provider_index_from_id(
                                            &c.vision_provider,
                                        ),
                                    );
                                }
                                refresh_local_model_resource_warning(
                                    &w,
                                    overlay_backend::local_ai::default_root(),
                                    overlay_backend::local_ai::LLAMA_BASE_URL.to_string(),
                                    model,
                                );
                                let c = cfg_done.read();
                                w.set_stt_provider_index(super::settings_stt::stt_provider_index(
                                    &c.stt_provider,
                                ));
                                super::settings_stt::populate_whisper(&w, &c);
                                w.set_stt_test_result(SharedString::default());
                                w.set_stt_gigaam_dir_input(SharedString::from(gigaam_dir));
                            }
                            if let Some(o) = overlay_done.upgrade() {
                                o.set_active_stack(SharedString::from(active_stack_label(
                                    &cfg_done.read(),
                                )));
                            }
                        });
                    }
                    Err(e) => {
                        // A reinstall deliberately stops the old managed server
                        // before replacing files. If any later stage fails (or is
                        // cancelled), restore the last effective persisted model
                        // and keep its handles tracked instead of leaving local AI
                        // down until the next app restart.
                        let mut restored_servers = Vec::new();
                        let mut restored_label = None;
                        let mut restored_settings = None;
                        if restore_previous && activation_current(&cfg_t.read(), &before_install) {
                            let (outcome, restored) =
                                overlay_backend::local_ai::restart_llama_server(
                                    &opts.root,
                                    previous_choice.clone(),
                                );
                            if matches!(
                                outcome,
                                overlay_backend::local_ai::ModelSwitch::Switched
                                    | overlay_backend::local_ai::ModelSwitch::FallbackStarted
                            ) {
                                restored_servers.extend(restored);
                                let mut c = cfg_t.write();
                                if outcome
                                    == overlay_backend::local_ai::ModelSwitch::FallbackStarted
                                {
                                    c.ai_local_quality = false;
                                }
                                if overlay_backend::local_ai::repair_managed_model_state_after_verification(
                                    &mut c,
                                    &opts.root,
                                ) {
                                    if let Err(save_error) = overlay_backend::config::save(&c) {
                                        eprintln!(
                                            "[overlay-host] restored local-AI state save failed: {save_error:#}"
                                        );
                                    }
                                }
                                restored_label = Some(active_stack_label(&c));
                                restored_settings = Some((
                                    c.ai_local_quality,
                                    c.ai_local_base_url.clone(),
                                    c.ai_local_model.clone(),
                                    c.ai_local_vision,
                                    c.vision_provider.clone(),
                                ));
                            } else {
                                overlay_backend::local_ai::terminate_servers(restored);
                            }
                        }
                        if restore_whisper && {
                            let live = cfg_t.read();
                            !live.deep_lock
                                && live.stt_provider == before_install.stt_provider
                                && live.stt_whisper_url == before_install.stt_whisper_url
                        } {
                            restored_servers.extend(overlay_backend::local_ai::ensure_servers(
                                &opts.root,
                                false,
                                true,
                                previous_choice,
                            ));
                        }
                        if !download_only {
                            state_t
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .local_ai_servers
                                .extend(restored_servers);
                        }
                        if !e
                            .to_string()
                            .contains(overlay_backend::local_ai::CANCEL_SENTINEL)
                        {
                            eprintln!("[overlay-host] local-ai install failed: {e:#}");
                        }
                        let ru = cfg_t.read().ui_is_ru();
                        let msg = match activation_failure {
                            Some(failure) => failure.message(ru).to_owned(),
                            None => local_ai_stop_copy(&e, ru, ("Установить", "Install")),
                        };
                        let weak_err = weak_t.clone();
                        let overlay_err = overlay_t.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = weak_err.upgrade() {
                                w.set_local_ai_installing(false);
                                w.set_local_ai_status(SharedString::from(msg));
                                if let Some((
                                    quality,
                                    base_url,
                                    model,
                                    local_vision,
                                    vision_provider,
                                )) = restored_settings
                                {
                                    // A primary restore can downgrade to 12B.
                                    // Refresh the reused Settings window from
                                    // the persisted effective state so its
                                    // active profile, vision controls, model
                                    // list, and resource warning agree with
                                    // the server that is now running.
                                    w.set_ai_local_quality(quality);
                                    w.set_ai_local_model_profile_index(
                                        overlay_backend::local_ai::ManagedModel::from_config(
                                            &model, quality,
                                        )
                                        .index(),
                                    );
                                    w.set_ai_local_models(ModelRc::new(VecModel::from(vec![
                                        SharedString::from(model.clone()),
                                    ])));
                                    w.set_ai_local_model_index(0);
                                    w.set_ai_local_vision(local_vision);
                                    w.set_vision_same_available(local_vision);
                                    w.set_vision_provider_index(
                                        super::settings_vision::vision_provider_index_from_id(
                                            &vision_provider,
                                        ),
                                    );
                                    refresh_local_model_resource_warning(
                                        &w,
                                        opts.root.clone(),
                                        base_url,
                                        model,
                                    );
                                }
                            }
                            if let (Some(label), Some(o)) =
                                (restored_label, overlay_err.upgrade())
                            {
                                o.set_active_stack(SharedString::from(label));
                            }
                        });
                    }
                }
                // _ai_guard drops here → lifecycle lock released, watchdog re-armed.
            });
        });
    }

    // E10.4 — Cancel button: flip the shared cancel flag the install worker
    // thread + the curl poll loop watch. Shared with the 12B download (same
    // flag), so one Cancel button serves both long downloads.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        win.on_cancel_local_ai_clicked(move || {
            {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(w) = weak.upgrade() {
                let cancelling = SharedString::from(if cfg_c.read().ui_is_ru() {
                    "Отмена…"
                } else {
                    "Cancelling…"
                });
                w.set_local_ai_status(cancelling.clone());
                w.set_quality_status(cancelling);
            }
        });
    }

    {
        let pending = pending_custom_gguf.clone();
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        win.on_choose_custom_gguf_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if state_c
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .local_ai_busy
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            if cfg_c.read().deep_lock {
                w.set_now_notice(SharedString::from(
                    overlay_backend::deep_lock::lifecycle_guard_notice(cfg_c.read().ui_is_ru()),
                ));
                return;
            }
            let cfg_c = cfg_c.clone();
            let pending = pending.clone();
            let weak = w.as_weak();
            super::settings_dialogs::pick(
                rfd::AsyncFileDialog::new().add_filter("GGUF model", &["gguf"]),
                super::settings_dialogs::Kind::File,
                move |path| {
                    let (Some(w), Some(path)) = (weak.upgrade(), path) else {
                        return;
                    };
                    if overlay_backend::local_ai::valid_custom_gguf_path(&path.to_string_lossy())
                        .is_none()
                    {
                        w.set_quality_status(SharedString::from(if cfg_c.read().ui_is_ru() {
                            "Выбранный файл не является корректной GGUF-моделью."
                        } else {
                            "The chosen file is not a valid GGUF model."
                        }));
                        return;
                    }
                    if !w.get_managed_local_server() {
                        let choice = overlay_backend::local_ai::ManagedLlamaChoice::for_custom(
                            path,
                            overlay_backend::local_ai::LocalContextPreset::from_config(
                                &cfg_c.read().ai_local_context,
                            ),
                        );
                        *PENDING_BUILTIN_CHOICE
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) = Some(choice);
                        w.invoke_local_engine_activate(0);
                        return;
                    }
                    *pending.lock().unwrap_or_else(|p| p.into_inner()) = Some(path);
                    let weak_invoke = w.as_weak();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_invoke.upgrade() {
                            w.invoke_model_profile_changed(-1);
                        }
                    });
                },
            );
        });
    }

    // Explicit bundled/user model switch. Persists the choice, then
    // (off the UI thread) frees :8080 owner-aware and relaunches llama-server
    // with the selected GGUF. STT (:8081) is left alone.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let overlay_c = overlay_weak.clone();
        let pending_custom = pending_custom_gguf.clone();
        let weak = win.as_weak();
        win.on_model_profile_changed(move |index| {
            let Some(w) = weak.upgrade() else { return };
            let custom_path = if index < 0 {
                pending_custom
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
            } else {
                None
            };
            let want_model = overlay_backend::local_ai::ManagedModel::from_index(index);
            // Re-entry guard (review #3): the Slint `enabled:` bindings only
            // block the SAME button, so a fast opposite-button click during the
            // relaunch could double-launch :8080. `model-switching` gates both.
            if w.get_model_switching() {
                return;
            }
            // No-op if already on the requested model (the active button is
            // disabled, but guard anyway).
            if custom_path.is_none()
                && w.get_ai_local_model_profile_index() == want_model.index()
                && !w.get_ai_local_custom_active()
            {
                return;
            }
            if !w.get_managed_local_server() {
                return;
            }
            // Deep lock (v0.37): a model switch restarts :8080 — refuse while
            // the user wants the managed server unloaded.
            {
                let c = cfg_c.read();
                if c.deep_lock {
                    let ru = c.ui_is_ru();
                    w.set_quality_status(SharedString::from(
                        overlay_backend::deep_lock::lifecycle_guard_notice(ru),
                    ));
                    return;
                }
            }
            let root = overlay_backend::local_ai::default_root();
            if custom_path.is_none()
                && !overlay_backend::local_ai::managed_model_present(&root, want_model)
            {
                w.set_quality_status(SharedString::from(if cfg_c.read().ui_is_ru() {
                    "Файл выбранной модели не установлен."
                } else {
                    "The chosen model file is not installed."
                }));
                return;
            }
            // UI-audit 2026-06-13 (IMPORTANT): do NOT flip ai_local_quality /
            // config optimistically. If the relaunch returns PortBusy/
            // FailedToStart, an optimistic flip would leave the "●" active
            // marker + the button enabled-states pointing at a model the server
            // is NOT running, while the status says "не выполнено". We commit
            // the flip (config + UI) ONLY on a confirmed Switched outcome below;
            // until then the UI keeps showing the previous (still-running) model.
            // B3 — process-global dedup (survives Settings reopen) + RAII release.
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return; // another local-AI op is already running
            };
            w.set_model_switching(true);
            let custom_name = custom_path.as_ref().and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            });
            let ru = cfg_c.read().ui_is_ru();
            w.set_quality_status(SharedString::from(
                if let Some(name) = custom_name.as_deref() {
                    if ru {
                        format!("Переключаю на пользовательскую модель {name}…")
                    } else {
                        format!("Switching to your model {name}…")
                    }
                } else {
                    match (want_model, ru) {
                        (overlay_backend::local_ai::ManagedModel::Legacy4B, true) => {
                            "Переключаю на быструю модель (4B)…".to_string()
                        }
                        (overlay_backend::local_ai::ManagedModel::Legacy4B, false) => {
                            "Switching to the fast model (4B)…".to_string()
                        }
                        (overlay_backend::local_ai::ManagedModel::Fallback12B, true) => {
                            "Переключаю на сбалансированную модель (12B QAT)…".to_string()
                        }
                        (overlay_backend::local_ai::ManagedModel::Fallback12B, false) => {
                            "Switching to the balanced model (12B QAT)…".to_string()
                        }
                        (overlay_backend::local_ai::ManagedModel::Primary26B, true) => {
                            "Переключаю на максимальную модель (26B-A4B)…".to_string()
                        }
                        (overlay_backend::local_ai::ManagedModel::Primary26B, false) => {
                            "Switching to the best model (26B-A4B)…".to_string()
                        }
                    }
                },
            ));
            let cfg_t = cfg_c.clone();
            let state_t = state_c.clone();
            let overlay_t = overlay_c.clone();
            let weak_t = w.as_weak();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard; // frees local_ai_busy on exit incl. panic
                let root = overlay_backend::local_ai::default_root();
                // Own the local-AI lifecycle lock for the whole switch so the
                // boot/watchdog auto-recovery can't race our free+relaunch of
                // :8080 (it try_locks and skips while we hold it). RAII release
                // covers every exit path incl. panic.
                let lifecycle_lock = {
                    let s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(_ai_guard) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                let before_switch = cfg_t.read().clone();
                if before_switch.deep_lock
                    || !overlay_backend::local_ai::is_managed_llama_config(&before_switch)
                {
                    let weak_done = weak_t.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_done.upgrade() {
                            w.set_model_switching(false);
                        }
                    });
                    return;
                }
                let (previous, target, want_whisper) = {
                    let c = &before_switch;
                    let context = overlay_backend::local_ai::LocalContextPreset::from_config(
                        &c.ai_local_context,
                    );
                    (
                        overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                            &c.ai_local_model,
                            c.ai_local_quality,
                            &c.ai_local_custom_gguf,
                            context,
                        ),
                        custom_path.map_or_else(
                            || {
                                overlay_backend::local_ai::ManagedLlamaChoice::for_model(
                                    want_model, context,
                                )
                            },
                            |path| {
                                overlay_backend::local_ai::ManagedLlamaChoice::for_custom(
                                    path, context,
                                )
                            },
                        ),
                        c.stt_provider == "whisper" && c.stt_whisper_url.contains(":8081"),
                    )
                };
                // Backend frees :8080 owner-aware, relaunches with the chosen
                // GGUF, and POLLS until it answers — returning the honest
                // outcome (review #1/#2) instead of a blind "done".
                let rollback = PreviousEngine::capture(&root, &before_switch);
                let (outcome, mut started) = overlay_backend::local_ai::switch_local_model(
                    &root,
                    previous,
                    target.clone(),
                    want_whisper,
                );
                let quality_present = overlay_backend::local_ai::quality_model_present(&root);
                let switched = overlay_backend::local_ai::switch_commits_choice(outcome);
                let serving = matches!(
                    outcome,
                    overlay_backend::local_ai::ModelSwitch::Switched
                        | overlay_backend::local_ai::ModelSwitch::RolledBack
                );
                let route_changed = {
                    let c = cfg_t.read();
                    c.deep_lock || !c.same_local_route(&before_switch)
                };
                if route_changed {
                    overlay_backend::local_ai::terminate_servers(started);
                    let weak_done = weak_t.clone();
                    let cfg_done = cfg_t.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_done.upgrade() {
                            w.set_model_switching(false);
                            let ru = cfg_done.read().ui_is_ru();
                            w.set_quality_status(SharedString::from(if ru {
                                "За время запуска подключение изменилось. Текущий выбор сохранён."
                            } else {
                                "The connection changed during startup. Your selection was kept."
                            }));
                        }
                    });
                    return;
                }
                let mut failure = None;
                if switched {
                    let result = save_activation(
                        &mut cfg_t.write(),
                        &before_switch,
                        false,
                        |c| overlay_backend::local_ai::apply_llama_choice(c, &root, &target),
                        overlay_backend::config::save,
                    );
                    if let Err(error) = result {
                        failure = Some(rollback.reject_candidate(
                            error,
                            &root,
                            &cfg_t,
                            &before_switch,
                            &mut started,
                            || drop(_ai_guard),
                        ));
                    }
                }
                let to_terminate = {
                    let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    // Reap only DEFINITIVELY-exited handles (Ok(Some)); keep
                    // running (Ok(None)) AND unknown (Err) so a live child is
                    // never lost from kill-on-quit tracking (review #3).
                    s.local_ai_servers
                        .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                    if serving {
                        s.local_ai_servers.extend(started);
                        Vec::new()
                    } else {
                        // Failed relaunch — don't track its dead/wedged children.
                        started
                    }
                };
                // Outside the state lock: kill the failed relaunch's children
                // (no-op when switched). No port sweep → whisper (:8081) is left
                // alone.
                overlay_backend::local_ai::terminate_servers(to_terminate);
                let weak_done = weak_t.clone();
                let overlay_done = overlay_t.clone();
                let cfg_done = cfg_t.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_done.upgrade() {
                        w.set_model_switching(false);
                        // A failed worker-side SHA review removes the rejected
                        // exact-size primary. Refresh this reused Settings window
                        // from disk so its normal download control is available.
                        if outcome
                            == overlay_backend::local_ai::ModelSwitch::TargetUnavailable
                        {
                            w.set_quality_model_present(quality_present);
                        }
                        let ru = cfg_done.read().ui_is_ru();
                        let status = if let Some(error) = failure {
                            error.message(ru).to_string()
                        } else if outcome
                            == overlay_backend::local_ai::ModelSwitch::Switched
                            && custom_name.is_some()
                        {
                            let name = custom_name.as_deref().unwrap_or_default();
                            if ru {
                                format!("Готово: пользовательская модель {name}.")
                            } else {
                                format!("Done: your model {name}.")
                            }
                        } else if !ru {
                            switch_outcome_en(outcome, want_model).to_string()
                        } else {
                            match outcome {
                                overlay_backend::local_ai::ModelSwitch::Switched => {
                                    match want_model {
                                    overlay_backend::local_ai::ManagedModel::Legacy4B => {
                                        "Готово: быстрая модель (4B)."
                                    }
                                    overlay_backend::local_ai::ManagedModel::Fallback12B => {
                                        "Готово: сбалансированная модель (12B QAT)."
                                    }
                                    overlay_backend::local_ai::ManagedModel::Primary26B => {
                                        "Готово: максимальная модель (26B-A4B)."
                                    }
                                    }
                                }
                                overlay_backend::local_ai::ModelSwitch::RolledBack => {
                                    "Новая модель не прошла проверку; предыдущая модель восстановлена."
                                }
                                overlay_backend::local_ai::ModelSwitch::PortBusy => {
                                    "Порт :8080 занят другим процессом — переключение не выполнено."
                                }
                                overlay_backend::local_ai::ModelSwitch::TargetUnavailable => {
                                    "Файл основной модели недоступен или не прошёл проверку целостности. Загрузите его заново."
                                }
                                overlay_backend::local_ai::ModelSwitch::HardwareUnsupported => {
                                    "26B-A4B доступна только для подтверждённой матрицы VRAM/RAM."
                                }
                                overlay_backend::local_ai::ModelSwitch::FallbackStarted => {
                                    "Основная модель не запустилась; включён RAM-safe fallback (12B QAT)."
                                }
                                overlay_backend::local_ai::ModelSwitch::FailedToStart => {
                                    "Не удалось запустить модель — проверьте установку локального AI."
                                }
                            }
                            .to_string()
                        };
                        w.set_quality_status(SharedString::from(status));
                        let (local_vision, vision_provider, base_url, model) = {
                            let c = cfg_done.read();
                            refresh_local_context_controls(&w, &c);
                            refresh_local_engine_state(&w, &c);
                            (
                                c.ai_local_vision,
                                c.vision_provider.clone(),
                                c.ai_local_base_url.clone(),
                                c.ai_local_model.clone(),
                            )
                        };
                        w.set_ai_local_models(ModelRc::new(VecModel::from(vec![
                            SharedString::from(model.clone()),
                        ])));
                        w.set_ai_local_model_index(0);
                        w.set_ai_local_vision(local_vision);
                        w.set_vision_same_available(local_vision);
                        w.set_vision_provider_index(
                            super::settings_vision::vision_provider_index_from_id(
                                &vision_provider,
                            ),
                        );
                        refresh_local_model_resource_warning(&w, root.clone(), base_url, model);
                    }
                    if let Some(o) = overlay_done.upgrade() {
                        o.set_active_stack(SharedString::from(active_stack_label(
                            &cfg_done.read(),
                        )));
                    }
                });
                // _ai_guard drops here → lifecycle lock released, watchdog re-armed.
            });
        });
    }

    // Slider movement is preview-only: update the estimate without persisting or
    // restarting. The Apply button calls `ai_local_context_changed` once.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_local_context_preview_changed(move |value| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_model_switching() || !w.get_managed_local_server() {
                return;
            }
            let index = value.round().clamp(0.0, 5.0) as i32;
            if w.get_ai_local_context_preview_index() == index {
                return;
            }
            let c = cfg_c.read();
            let root = overlay_backend::local_ai::default_root();
            let requested = overlay_backend::local_ai::ManagedModel::from_config(
                &c.ai_local_model,
                c.ai_local_quality,
            );
            let model = overlay_backend::local_ai::effective_managed_model(&root, requested);
            let profile = overlay_backend::local_ai::HardwareModelProfile::from_index(
                w.get_ai_local_hardware_profile_index(),
            );
            refresh_local_context_preview(
                &w,
                &c,
                model,
                profile,
                overlay_backend::local_ai::LocalContextPreset::from_index(index),
                w.get_ai_local_custom_active(),
            );
        });
    }

    // Managed llama.cpp context preset. Auto stays compact; manual presets use
    // one fixed context for live + prep. A restart is transactional through the
    // same backend primitive as a model switch.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let overlay_c = overlay_weak.clone();
        let weak = win.as_weak();
        win.on_ai_local_context_changed(move |index| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_model_switching() || !w.get_managed_local_server() {
                return;
            }
            let target_context = overlay_backend::local_ai::LocalContextPreset::from_index(index);
            let profile = overlay_backend::local_ai::HardwareModelProfile::from_index(
                w.get_ai_local_hardware_profile_index(),
            );
            let max_k = profile.context_tokens(false) / 1024;
            let allowed = match target_context {
                overlay_backend::local_ai::LocalContextPreset::Auto => true,
                overlay_backend::local_ai::LocalContextPreset::K8 => max_k >= 8,
                overlay_backend::local_ai::LocalContextPreset::K16 => max_k >= 16,
                overlay_backend::local_ai::LocalContextPreset::K32 => max_k >= 32,
                overlay_backend::local_ai::LocalContextPreset::K64 => max_k >= 64,
                overlay_backend::local_ai::LocalContextPreset::K96 => max_k >= 96,
            };
            if !allowed {
                w.set_quality_status(SharedString::from(if cfg_c.read().ui_is_ru() {
                    "Этот контекст выше безопасного лимита текущего профиля."
                } else {
                    "This context is above the safe limit for the current profile."
                }));
                return;
            }
            let previous_context = {
                let c = cfg_c.read();
                overlay_backend::local_ai::LocalContextPreset::from_config(&c.ai_local_context)
            };
            if previous_context == target_context {
                return;
            }

            // If the live token count is unchanged (for example Auto 16K ->
            // fixed 16K), only the persisted mode changes; no restart needed.
            if previous_context.context_tokens(profile, false)
                == target_context.context_tokens(profile, false)
            {
                let mut c = cfg_c.write();
                let saved_context = c.ai_local_context.clone();
                c.ai_local_context = target_context.as_config().to_string();
                match overlay_backend::config::save(&c) {
                    Ok(()) => {
                        refresh_local_context_controls(&w, &c);
                        w.set_quality_status(SharedString::from(if c.ui_is_ru() {
                            "Контекст сохранён; новые запросы используют выбранный режим."
                        } else {
                            "Context saved; new requests use the chosen mode."
                        }));
                    }
                    Err(e) => {
                        c.ai_local_context = saved_context;
                        eprintln!("[overlay-host] local context save failed: {e:#}");
                        w.set_quality_status(SharedString::from(if c.ui_is_ru() {
                            "Не удалось сохранить настройку контекста."
                        } else {
                            "Could not save the context setting."
                        }));
                    }
                }
                return;
            }

            // Deep lock (v0.37): applying this context restarts :8080 — refuse
            // while the managed server must stay unloaded (the save-only path
            // above already returned without touching the server).
            {
                let c = cfg_c.read();
                if c.deep_lock {
                    let ru = c.ui_is_ru();
                    w.set_quality_status(SharedString::from(
                        overlay_backend::deep_lock::lifecycle_guard_notice(ru),
                    ));
                    return;
                }
            }

            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return;
            };
            w.set_model_switching(true);
            w.set_quality_status(SharedString::from(if cfg_c.read().ui_is_ru() {
                "Применяю контекст и перезапускаю локальный AI…"
            } else {
                "Applying the context and restarting the local AI…"
            }));
            let cfg_t = cfg_c.clone();
            let state_t = state_c.clone();
            let overlay_t = overlay_c.clone();
            let weak_t = w.as_weak();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard;
                let lifecycle_lock = {
                    let s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(_ai_guard) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                let root = overlay_backend::local_ai::default_root();
                let before_switch = cfg_t.read().clone();
                if before_switch.deep_lock
                    || !overlay_backend::local_ai::is_managed_llama_config(&before_switch)
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_t.upgrade() {
                            w.set_model_switching(false);
                            let c = cfg_t.read();
                            refresh_local_context_controls(&w, &c);
                            w.set_quality_status(ActivationFailure::Superseded.message(c.ui_is_ru()).into());
                        }
                    });
                    return;
                }
                let rollback = PreviousEngine::capture(&root, &before_switch);
                let (previous, want_whisper) = {
                    let c = &before_switch;
                    let previous_context =
                        overlay_backend::local_ai::LocalContextPreset::from_config(
                            &c.ai_local_context,
                        );
                    (
                        overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                            &c.ai_local_model,
                            c.ai_local_quality,
                            &c.ai_local_custom_gguf,
                            previous_context,
                        ),
                        c.stt_provider == "whisper" && c.stt_whisper_url.contains(":8081"),
                    )
                };
                let target = previous.with_context(target_context);
                let (outcome, mut started) = overlay_backend::local_ai::switch_local_model(
                    &root,
                    previous,
                    target,
                    want_whisper,
                );
                let serving = matches!(
                    outcome,
                    overlay_backend::local_ai::ModelSwitch::Switched
                        | overlay_backend::local_ai::ModelSwitch::RolledBack
                        | overlay_backend::local_ai::ModelSwitch::FallbackStarted
                );
                let mut failure = None;
                if matches!(
                    outcome,
                    overlay_backend::local_ai::ModelSwitch::Switched
                        | overlay_backend::local_ai::ModelSwitch::FallbackStarted
                ) {
                    let result = save_activation(
                        &mut cfg_t.write(),
                        &before_switch,
                        false,
                        |c| {
                            c.ai_local_context = target_context.as_config().to_string();
                            if outcome == overlay_backend::local_ai::ModelSwitch::FallbackStarted {
                                c.ai_local_quality = false;
                                overlay_backend::local_ai::repair_managed_model_state_after_verification(c, &root);
                            }
                        },
                        overlay_backend::config::save,
                    );
                    if let Err(error) = result {
                        failure = Some(rollback.reject_candidate(
                            error,
                            &root,
                            &cfg_t,
                            &before_switch,
                            &mut started,
                            || drop(_ai_guard),
                        ));
                    }
                }
                let to_terminate = {
                    let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_servers
                        .retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_))));
                    if serving {
                        s.local_ai_servers.extend(started);
                        Vec::new()
                    } else {
                        started
                    }
                };
                overlay_backend::local_ai::terminate_servers(to_terminate);

                let weak_done = weak_t.clone();
                let cfg_done = cfg_t.clone();
                let overlay_done = overlay_t.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_done.upgrade() {
                        w.set_model_switching(false);
                        let c = cfg_done.read();
                        w.set_ai_local_quality(c.ai_local_quality);
                        refresh_local_context_controls(&w, &c);
                        let status = match outcome {
                            _ if !c.ui_is_ru() => context_outcome_en(outcome),
                            overlay_backend::local_ai::ModelSwitch::Switched => {
                                "Готово: контекст применён."
                            }
                            overlay_backend::local_ai::ModelSwitch::RolledBack => {
                                "Новый контекст не запустился; прежний режим восстановлен."
                            }
                            overlay_backend::local_ai::ModelSwitch::FallbackStarted => {
                                "26B не запустилась; включён безопасный fallback 12B."
                            }
                            overlay_backend::local_ai::ModelSwitch::PortBusy => {
                                "Порт :8080 занят другим процессом — контекст не изменён."
                            }
                            overlay_backend::local_ai::ModelSwitch::TargetUnavailable => {
                                "Файл основной модели недоступен — контекст не изменён."
                            }
                            overlay_backend::local_ai::ModelSwitch::HardwareUnsupported => {
                                "Профиль 26B не поддерживается на этом компьютере."
                            }
                            overlay_backend::local_ai::ModelSwitch::FailedToStart => {
                                "Не удалось перезапустить локальный AI."
                            }
                        };
                        w.set_quality_status(SharedString::from(
                            failure.map_or(status, |error| error.message(c.ui_is_ru())),
                        ));
                    }
                    if let Some(o) = overlay_done.upgrade() {
                        o.set_active_stack(SharedString::from(active_stack_label(
                            &cfg_done.read(),
                        )));
                    }
                });
            });
        });
    }

    // Download EXACTLY the clicked bundled model (4B/12B/26B) on demand, on any
    // hardware. Same worker/progress pattern as the installer; the backend
    // verifies the pinned SHA-256 before the file is ever loaded. On success the
    // matching "Installed" button appears; the user taps it to switch (no
    // auto-switch, so a background download can't swap the model mid-call). The
    // generic full-stack installer (`install-local-ai-clicked`) stays separate.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        win.on_download_model_clicked(move |index| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_quality_downloading() {
                return; // re-entry guard (same window)
            }
            // B3 — process-global dedup (survives Settings reopen) + RAII release.
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return; // another local-AI op is already running
            };
            let model = overlay_backend::local_ai::ManagedModel::from_index(index);
            let model_label = model.spec().label;
            w.set_local_download_profile(index);
            w.set_quality_downloading(true);
            w.set_quality_progress(0.0);
            let ru = cfg_c.read().ui_is_ru();
            w.set_quality_status(preparing_copy(ru));
            let cancel = {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel.clone()
            };
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            let weak_t = w.as_weak();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard; // frees local_ai_busy on exit incl. panic
                let on = {
                    let weak_p = weak_t.clone();
                    move |p: overlay_backend::local_ai::Progress| {
                        let weak_p = weak_p.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(w) = weak_p.upgrade() else { return };
                            match p {
                                overlay_backend::local_ai::Progress::Step(s) => {
                                    w.set_quality_status(SharedString::from(s));
                                }
                                overlay_backend::local_ai::Progress::Bytes {
                                    label,
                                    done,
                                    total,
                                } => {
                                    let frac = if total > 0 {
                                        (done as f64 / total as f64) as f32
                                    } else {
                                        0.0
                                    };
                                    w.set_quality_progress(frac);
                                    let mb = |b: u64| (b as f64) / 1_048_576.0;
                                    w.set_quality_status(SharedString::from(format!(
                                        "{label}: {:.0} / {:.0} MB",
                                        mb(done),
                                        mb(total)
                                    )));
                                }
                                overlay_backend::local_ai::Progress::Gpu(_) => {}
                            }
                        });
                    }
                };
                let root = overlay_backend::local_ai::default_root();
                let res =
                    overlay_backend::local_ai::download_managed_model(&root, model, &cancel, &on);
                let weak_done = weak_t.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_done.upgrade() else { return };
                    w.set_quality_downloading(false);
                    w.set_local_download_profile(-1);
                    match res {
                        Ok(()) => {
                            w.set_quality_progress(1.0);
                            match model {
                                overlay_backend::local_ai::ManagedModel::Legacy4B => {
                                    w.set_legacy_model_present(true);
                                }
                                overlay_backend::local_ai::ManagedModel::Fallback12B => {
                                    w.set_fallback_model_present(true);
                                }
                                overlay_backend::local_ai::ManagedModel::Primary26B => {
                                    w.set_quality_model_present(true);
                                }
                            }
                            let done = model_downloaded_label(model, ru);
                            w.set_quality_status(SharedString::from(done));
                        }
                        Err(e) => {
                            if !e
                                .to_string()
                                .contains(overlay_backend::local_ai::CANCEL_SENTINEL)
                            {
                                eprintln!("[overlay-host] {model_label} download failed: {e:#}");
                            }
                            w.set_quality_status(SharedString::from(local_ai_stop_copy(
                                &e,
                                ru,
                                ("Скачать", "Download model"),
                            )));
                        }
                    }
                });
            });
        });
    }

    // Download the matching 26B vision projector. On success, relaunch :8080
    // transactionally so the projector is attached before F8 is enabled.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        win.on_download_vision12b_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_vision12b_downloading() {
                return; // re-entry guard (same window)
            }
            // B3 — process-global dedup (survives Settings reopen) + RAII release.
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return; // another local-AI op is already running
            };
            let before_download = cfg_c.read().clone();
            w.set_vision12b_downloading(true);
            w.set_quality_progress(0.0);
            w.set_vision12b_status(preparing_copy(cfg_c.read().ui_is_ru()));
            let cancel = {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel.clone()
            };
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            let cfg_t = cfg_c.clone();
            let state_t = state_c.clone();
            let weak_t = w.as_weak();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard; // frees local_ai_busy on exit incl. panic
                let on = {
                    let weak_p = weak_t.clone();
                    move |p: overlay_backend::local_ai::Progress| {
                        let weak_p = weak_p.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(w) = weak_p.upgrade() else { return };
                            match p {
                                overlay_backend::local_ai::Progress::Step(s) => {
                                    w.set_vision12b_status(SharedString::from(s));
                                }
                                overlay_backend::local_ai::Progress::Bytes {
                                    label,
                                    done,
                                    total,
                                } => {
                                    w.set_quality_progress(if total > 0 { done as f32 / total as f32 } else { 0.0 });
                                    let mb = |b: u64| (b as f64) / 1_048_576.0;
                                    w.set_vision12b_status(SharedString::from(format!(
                                        "{label}: {:.0} / {:.0} MB",
                                        mb(done),
                                        mb(total)
                                    )));
                                }
                                overlay_backend::local_ai::Progress::Gpu(_) => {}
                            }
                        });
                    }
                };
                let root = overlay_backend::local_ai::default_root();
                let res = overlay_backend::local_ai::download_quality_vision(&root, &cancel, &on);
                // Hold the lifecycle lock ONLY for the restart so the long
                // download never blocks the watchdog. RAII release. A deep
                // lock keeps the server unloaded — the download still lands,
                // the restart is skipped (status offers the app-restart path).
                let mut save_failed = false;
                let restarted = (|| {
                    use overlay_backend::local_ai as ai;
                    let eligible = || {
                        !cancel.load(std::sync::atomic::Ordering::Relaxed)
                            && projector_target_unchanged(&cfg_t.read(), &before_download)
                    };
                    if res.is_err() || !eligible() {
                        return false;
                    }
                    let lifecycle_lock = {
                        let s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                        s.local_ai_lock.clone()
                    };
                    let Some(_ai_guard) = ai::blocking_acquire_lifecycle(&lifecycle_lock) else {
                        return false;
                    };
                    if !eligible() || !ai::owns_recorded_llama_process(&root) {
                        return false;
                    }
                    let context = ai::LocalContextPreset::from_config(&before_download.ai_local_context);
                    let choice = ai::ManagedLlamaChoice::new(true, context);
                    // The projector only affects the answer server. Leave speech alone.
                    let (outcome, started) =
                        ai::switch_local_model(&root, choice.clone(), choice, false);
                    let (keep, enabled) = {
                        let mut c = cfg_t.write();
                        let keep = ai::switch_has_ready_server(outcome)
                            && managed_projector_target(&c)
                            && c.same_local_route(&before_download);
                        let mut enabled = false;
                        if keep
                            && ai::switch_commits_choice(outcome)
                            && !cancel.load(std::sync::atomic::Ordering::Relaxed)
                            && projector_target_unchanged(&c, &before_download)
                        {
                            let mut next = c.clone();
                            ai::set_local_vision(&mut next, &root, true);
                            if managed_projector_target(&next)
                                && next.ai_local_vision
                                && next.vision_provider == "same"
                            {
                                if overlay_backend::config::save(&next).is_ok() {
                                    *c = next;
                                    enabled = true;
                                } else {
                                    save_failed = true;
                                }
                            }
                        }
                        (keep, enabled)
                    };
                    if keep {
                        let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                        s.local_ai_servers.retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                        s.local_ai_servers.extend(started);
                    } else {
                        ai::terminate_servers(started);
                    }
                    enabled
                })();
                let weak_done = weak_t.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_done.upgrade() else { return };
                    w.set_vision12b_downloading(false);
                    match res {
                        Ok(()) => {
                            w.set_quality_vision_present(true);
                            let c = cfg_t.read();
                            let enabled = restarted && managed_projector_target(&c)
                                && c.ai_local_vision && c.vision_provider == "same";
                            if enabled {
                                w.set_ai_local_vision_available(true);
                                w.set_ai_local_vision(true);
                                w.set_vision_same_available(true);
                                w.set_vision_provider_index(
                                    super::settings_vision::vision_provider_index_from_id("same"),
                                );
                            }
                            w.set_vision12b_status(SharedString::from(match (enabled, save_failed, c.ui_is_ru()) {
                                (true, _, true) => "Зрение 26B включено — скриншоты обрабатывает модель 26B.",
                                (true, _, false) => "26B vision is on — screenshots now use 26B.",
                                (_, true, true) => "Проектор 26B загружен. Не удалось сохранить настройки скриншотов.",
                                (_, true, false) => "The 26B projector was downloaded. Could not save screenshot settings.",
                                (_, false, true) => "Проектор 26B загружен. Настройки скриншотов не изменились.",
                                (_, false, false) => "The 26B projector was downloaded. Screenshot settings are unchanged.",
                            }));
                        }
                        Err(e) => {
                            let cancelled = e
                                .to_string()
                                .contains(overlay_backend::local_ai::CANCEL_SENTINEL);
                            let ru = cfg_t.read().ui_is_ru();
                            if cancelled {
                                w.set_vision12b_status(SharedString::from(if ru {
                                    "Отменено."
                                } else {
                                    "Cancelled."
                                }));
                            } else {
                                eprintln!("[overlay-host] 26B vision projector download failed: {e:#}");
                                w.set_vision12b_status(SharedString::from(if ru {
                                    "Не удалось загрузить проектор зрения. Попробуйте ещё раз."
                                } else {
                                    "Could not download the vision projector. Try again."
                                }));
                            }
                        }
                    }
                });
            });
        });
    }

    // v0.18.2 — manual "Update engine": pull the latest llama.cpp, verify it runs
    // on this PC, then swap it in (verify-before-swap keeps a bad build from
    // breaking local AI). On a real update the live server was stopped, so we
    // relaunch it with the user's preferred model. Bypasses the weekly throttle.
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        let overlay = overlay_weak.clone();
        win.on_update_engine_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_engine_updating() {
                return; // re-entry guard (same window)
            }
            // Deep lock (v0.37): a real engine swap stops :8080 and the
            // watchdog won't restart it while locked — refuse until unlocked.
            {
                let c = cfg_c.read();
                if c.deep_lock {
                    let ru = c.ui_is_ru();
                    w.set_engine_update_status(SharedString::from(
                        overlay_backend::deep_lock::lifecycle_guard_notice(ru),
                    ));
                    return;
                }
            }
            // B3 — process-global dedup (survives Settings reopen) + RAII release.
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return; // another local-AI op is already running
            };
            w.set_engine_updating(true);
            w.set_engine_update_status(SharedString::from(if cfg_c.read().ui_is_ru() {
                "Проверяю обновление движка…"
            } else {
                "Checking for an engine update…"
            }));
            let cancel = {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel.clone()
            };
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            let cfg_t = cfg_c.clone();
            let state_t = state_c.clone();
            let weak_t = w.as_weak();
            let overlay_t = overlay.clone();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard; // frees local_ai_busy on exit incl. panic
                let on = {
                    let weak_p = weak_t.clone();
                    move |p: overlay_backend::local_ai::Progress| {
                        let weak_p = weak_p.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(w) = weak_p.upgrade() else { return };
                            match p {
                                overlay_backend::local_ai::Progress::Step(s) => {
                                    w.set_engine_update_status(SharedString::from(s));
                                }
                                overlay_backend::local_ai::Progress::Bytes {
                                    label,
                                    done,
                                    total,
                                } => {
                                    let mb = |b: u64| (b as f64) / 1_048_576.0;
                                    w.set_engine_update_status(SharedString::from(format!(
                                        "{label}: {:.0} / {:.0} MB",
                                        mb(done),
                                        mb(total)
                                    )));
                                }
                                overlay_backend::local_ai::Progress::Gpu(_) => {}
                            }
                        });
                    }
                };
                let root = overlay_backend::local_ai::default_root();
                // Own the lifecycle lock for the whole check/swap so the watchdog
                // can't race the binary swap. RAII release covers every path.
                let lifecycle_lock = {
                    let s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(_ai_guard) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                let choice = {
                    let c = cfg_t.read();
                    overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                        &c.ai_local_model,
                        c.ai_local_quality,
                        &c.ai_local_custom_gguf,
                        overlay_backend::local_ai::LocalContextPreset::from_config(
                            &c.ai_local_context,
                        ),
                    )
                };
                let update_res = overlay_backend::local_ai::update_llama_engine_with_choice(
                    &root,
                    choice.clone(),
                    &cancel,
                    &on,
                );
                let res = update_res.map(|(outcome, started)| {
                    if !started.is_empty() {
                        let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                        s.local_ai_servers
                            .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                        s.local_ai_servers.extend(started);
                    }
                    outcome
                });
                overlay_backend::local_ai::mark_engine_update_checked(&root);
                // Ensure the preferred model is serving on the new engine (if
                // update already confirmed it on :8080, ensure_llama_serving is
                // a fast no-op).
                let restarted_model = if matches!(
                    res.as_ref(),
                    Ok(overlay_backend::local_ai::EngineUpdate::Updated { .. })
                ) {
                    let (outcome, started) =
                        overlay_backend::local_ai::ensure_llama_serving(&root, choice);
                    let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_servers
                        .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                    if matches!(
                        outcome,
                        overlay_backend::local_ai::ModelSwitch::Switched
                            | overlay_backend::local_ai::ModelSwitch::FallbackStarted
                    ) {
                        s.local_ai_servers.extend(started);
                    } else {
                        overlay_backend::local_ai::terminate_servers(started);
                    }
                    drop(s);
                    if matches!(
                        outcome,
                        overlay_backend::local_ai::ModelSwitch::Switched
                            | overlay_backend::local_ai::ModelSwitch::FallbackStarted
                    ) {
                        let mut c = cfg_t.write();
                        if outcome == overlay_backend::local_ai::ModelSwitch::FallbackStarted {
                            c.ai_local_quality = false;
                        }
                        if overlay_backend::local_ai::repair_managed_model_state_after_verification(
                            &mut c, &root,
                        ) {
                            if let Err(e) = overlay_backend::config::save(&c) {
                                eprintln!(
                                    "[overlay-host] engine-update local-AI state save failed: {e:#}"
                                );
                            }
                        }
                        Some((
                            c.ai_local_quality,
                            c.ai_local_base_url.clone(),
                            c.ai_local_model.clone(),
                            c.ai_local_vision,
                            c.vision_provider.clone(),
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let build = overlay_backend::local_ai::installed_engine_build(&root);
                let supported = overlay_backend::local_ai::quality_vision_supported(&root);
                let weak_done = weak_t.clone();
                let cfg_done = cfg_t.clone();
                let overlay_done = overlay_t.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_done.upgrade() else { return };
                    w.set_engine_updating(false);
                    if let Some(b) = build {
                        w.set_engine_build(SharedString::from(format!("b{b}")));
                    }
                    // The engine may now (or no longer) support managed vision.
                    w.set_quality_vision_supported(supported);
                    if let Some((quality, base_url, model, local_vision, vision_provider)) =
                        restarted_model
                    {
                        w.set_ai_local_quality(quality);
                        w.set_ai_local_model_profile_index(
                            overlay_backend::local_ai::ManagedModel::from_config(&model, quality)
                                .index(),
                        );
                        w.set_ai_local_models(ModelRc::new(VecModel::from(vec![
                            SharedString::from(model.clone()),
                        ])));
                        w.set_ai_local_model_index(0);
                        w.set_ai_local_vision(local_vision);
                        w.set_vision_same_available(local_vision);
                        w.set_vision_provider_index(
                            super::settings_vision::vision_provider_index_from_id(&vision_provider),
                        );
                        refresh_local_model_resource_warning(&w, root.clone(), base_url, model);
                    }
                    let ru = cfg_done.read().ui_is_ru();
                    let msg = match (res, ru) {
                        (Ok(overlay_backend::local_ai::EngineUpdate::UpToDate { .. }), true) => {
                            "Движок уже последней версии.".to_string()
                        }
                        (Ok(overlay_backend::local_ai::EngineUpdate::UpToDate { .. }), false) => {
                            "The engine is already the latest version.".to_string()
                        }
                        (Ok(overlay_backend::local_ai::EngineUpdate::Updated { to, .. }), true) => {
                            format!("Движок обновлён до b{to}.")
                        }
                        (
                            Ok(overlay_backend::local_ai::EngineUpdate::Updated { to, .. }),
                            false,
                        ) => {
                            format!("The engine is updated to b{to}.")
                        }
                        (Ok(overlay_backend::local_ai::EngineUpdate::Skipped { .. }), true) => {
                            "Обновление пропущено — оставлен текущий движок.".to_string()
                        }
                        (Ok(overlay_backend::local_ai::EngineUpdate::Skipped { .. }), false) => {
                            "Update skipped — the current engine stays.".to_string()
                        }
                        (Err(e), ru) => {
                            eprintln!("[overlay-host] engine update failed: {e:#}");
                            local_ai_stop_copy(&e, ru, ("Обновить движок", "Update engine"))
                        }
                    };
                    w.set_engine_update_status(SharedString::from(msg));
                    if let Some(o) = overlay_done.upgrade() {
                        o.set_active_stack(SharedString::from(active_stack_label(
                            &cfg_done.read(),
                        )));
                    }
                });
            });
        });
    }
}

/// "Preparing…" for the local-AI status lines.
#[cfg(any(windows, target_os = "linux"))]
fn preparing_copy(ru: bool) -> SharedString {
    SharedString::from(if ru {
        "Подготовка…"
    } else {
        "Preparing…"
    })
}

/// Status after a local-AI install, download or update stops: what happened and
/// which button to press next, in the UI language. Never echoes the raw chain
/// (it can carry a home path or URL in a screen-shared window); the full chain
/// goes to the log separately.
#[cfg(any(windows, target_os = "linux"))]
fn local_ai_stop_copy(e: &anyhow::Error, ru: bool, (button_ru, button_en): (&str, &str)) -> String {
    let chain = format!("{e:#}").to_ascii_lowercase();
    if chain.contains(overlay_backend::local_ai::CANCEL_SENTINEL) {
        return if ru {
            "Отменено."
        } else {
            "Cancelled."
        }
        .to_string();
    }
    if let Some(d) = e.downcast_ref::<overlay_backend::local_ai::DiskSpaceError>() {
        return if ru {
            format!(
                "Не хватает места на диске: нужно около {} ГБ, свободно {} ГБ. Освободите место и нажмите «{button_ru}» снова.",
                d.need_gib, d.free_gib
            )
        } else {
            format!(
                "Not enough disk space: about {} GB needed, {} GB free. Free up space, then press {button_en} again.",
                d.need_gib, d.free_gib
            )
        };
    }
    let has = |words: &[&str]| words.iter().any(|w| chain.contains(w));
    if has(&["curl not found", "curl.exe not found"]) {
        return match (ru, cfg!(windows)) {
            (true, true) => format!(
                "curl.exe отсутствует в PATH (входит в Windows 10 и новее). Добавьте его в PATH и нажмите «{button_ru}» снова."
            ),
            (false, true) => format!(
                "curl.exe is missing from PATH (included with Windows 10 and later). Add it to PATH, then press {button_en} again."
            ),
            (true, false) => format!(
                "curl не установлен. Установите curl и нажмите «{button_ru}» снова."
            ),
            (false, false) => format!(
                "curl is not installed. Install curl, then press {button_en} again."
            ),
        };
    }
    let (cause_ru, cause_en) = if has(&["sha-256", "sha256", "digest", "integrity"]) {
        (
            "Скачанный файл не прошёл проверку целостности",
            "The downloaded file failed its integrity check",
        )
    } else if has(&["archive", "extract"]) {
        (
            "Не удалось распаковать скачанный архив",
            "The downloaded archive could not be unpacked",
        )
    } else if has(&[
        "build asset",
        "build for this pc",
        "unsupported linux architecture",
    ]) {
        (
            "Для этого компьютера нет подходящей сборки движка",
            "There is no engine build for this computer",
        )
    } else if has(&[
        "did not become ready",
        "did not start",
        ":8080",
        "port busy",
    ]) {
        (
            "Локальный сервер не запустился",
            "The local server did not start",
        )
    } else if has(&[
        "curl",
        "http",
        "github",
        "attempts",
        "download",
        "timed out",
        "resolve",
    ]) {
        (
            "Загрузка прервалась — нет связи с сервером загрузки",
            "The download stopped — the download server is unreachable",
        )
    } else if ru {
        return format!(
            "Не получилось. Нажмите «{button_ru}», чтобы повторить; подробности — «Диагностика» → «Собрать логи»."
        );
    } else {
        return format!(
            "That failed. Press {button_en} to try again; details: Diagnostics → Collect logs."
        );
    };
    if ru {
        format!("{cause_ru}. Нажмите «{button_ru}», чтобы повторить.")
    } else {
        format!("{cause_en}. Press {button_en} to try again.")
    }
}

/// English model-switch outcome; the Russian copy stays at the call site.
#[cfg(any(windows, target_os = "linux"))]
fn switch_outcome_en(
    outcome: overlay_backend::local_ai::ModelSwitch,
    model: overlay_backend::local_ai::ManagedModel,
) -> &'static str {
    use overlay_backend::local_ai::{ManagedModel, ModelSwitch};
    match outcome {
        ModelSwitch::Switched => match model {
            ManagedModel::Legacy4B => "Done: the fast model (4B).",
            ManagedModel::Fallback12B => "Done: the balanced model (12B QAT).",
            ManagedModel::Primary26B => "Done: the best model (26B-A4B).",
        },
        ModelSwitch::RolledBack => "The new model failed its check; the previous model is back.",
        ModelSwitch::PortBusy => {
            "Port :8080 is used by another program — the switch did not happen."
        }
        ModelSwitch::TargetUnavailable => {
            "The main model file is missing or failed its integrity check. Download it again."
        }
        ModelSwitch::HardwareUnsupported => {
            "26B-A4B is available only on a confirmed VRAM/RAM setup."
        }
        ModelSwitch::FallbackStarted => {
            "The main model did not start; the RAM-safe fallback (12B QAT) is on."
        }
        ModelSwitch::FailedToStart => "The model did not start — check the local AI install.",
    }
}

/// English context-change outcome; the Russian copy stays at the call site.
#[cfg(any(windows, target_os = "linux"))]
fn context_outcome_en(outcome: overlay_backend::local_ai::ModelSwitch) -> &'static str {
    use overlay_backend::local_ai::ModelSwitch;
    match outcome {
        ModelSwitch::Switched => "Done: the context is applied.",
        ModelSwitch::RolledBack => "The new context did not start; the previous mode is back.",
        ModelSwitch::FallbackStarted => "26B did not start; the safe 12B fallback is on.",
        ModelSwitch::PortBusy => {
            "Port :8080 is used by another program — the context did not change."
        }
        ModelSwitch::TargetUnavailable => {
            "The main model file is missing — the context did not change."
        }
        ModelSwitch::HardwareUnsupported => "The 26B profile is not supported on this computer.",
        ModelSwitch::FailedToStart => "Could not restart the local AI.",
    }
}

/// Suflyor's own Strata steps in the UI language; Strata's setup output
/// (its own English lines) passes through unchanged.
#[cfg(any(windows, target_os = "linux"))]
fn strata_step_text(step: &str, ru: bool) -> String {
    if !ru {
        return step.to_string();
    }
    if step == "Starting Strata" {
        return "запуск".to_string();
    }
    if let Some(secs) = step
        .strip_prefix("Loading the model (")
        .and_then(|r| r.strip_suffix(" s)"))
    {
        return format!("модель загружается ({secs} с)");
    }
    if let Some(version) = step.strip_prefix("Downloading Strata ") {
        return format!("скачиваю Strata {version}");
    }
    step.to_string()
}

/// Status text for one Strata install/start progress event.
#[cfg(any(windows, target_os = "linux"))]
fn strata_progress_line(p: &overlay_backend::local_ai::Progress, ru: bool) -> String {
    match p {
        overlay_backend::local_ai::Progress::Step(s) => {
            format!("Strata: {}", strata_step_text(s, ru))
        }
        overlay_backend::local_ai::Progress::Bytes { label, done, total } => {
            let mb = |b: u64| (b as f64) / 1_048_576.0;
            if ru {
                format!("{label}: {:.0} / {:.0} МБ", mb(*done), mb(*total))
            } else {
                format!("{label}: {:.0} / {:.0} MB", mb(*done), mb(*total))
            }
        }
        _ => String::new(),
    }
}

// The engine switch commits a requested built-in choice only once it answers.
#[cfg(any(windows, target_os = "linux"))]
static PENDING_BUILTIN_CHOICE: std::sync::Mutex<
    Option<overlay_backend::local_ai::ManagedLlamaChoice>,
> = std::sync::Mutex::new(None);

/// A Strata the user installed before Suflyor: found on Settings open or
/// picked by folder. "Use" on its row adopts it.
#[cfg(any(windows, target_os = "linux"))]
static FOUND_STRATA: std::sync::Mutex<Option<overlay_backend::local_ai::FoundStrata>> =
    std::sync::Mutex::new(None);
/// Model servers found running on this PC, in row order after the Strata row.
static FOUND_SERVERS: std::sync::Mutex<Vec<overlay_backend::local_ai::RunningServer>> =
    std::sync::Mutex::new(Vec::new());
/// Loopback model servers that returned HTTP 401/403 and require an API key.
static FOUND_AUTH_SERVERS: std::sync::Mutex<Vec<overlay_backend::local_ai::AuthRequiredServer>> =
    std::sync::Mutex::new(Vec::new());
/// True when OS listening-socket enumeration was partial and fell back to well-known ports.
static DISCOVERY_INCOMPLETE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Shared cancellation flag for the currently running local discovery scan.
static DISCOVERY_CANCEL: std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
    std::sync::Mutex::new(None);
/// Bumped by a folder pick: a discovery that started earlier does not
/// replace the picked Strata when it finishes.
#[cfg(any(windows, target_os = "linux"))]
static FOUND_STRATA_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn begin_discovery_cancel_token() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let next = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut guard = DISCOVERY_CANCEL.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(prev) = guard.replace(next.clone()) {
        prev.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    next
}

pub(crate) fn cancel_active_discovery(win: Option<&SettingsWindow>) {
    use std::sync::atomic::Ordering;
    #[cfg(any(windows, target_os = "linux"))]
    {
        SEARCH_GENERATION.fetch_add(1, Ordering::SeqCst);
        DISCOVERY.with_borrow_mut(DiscoveryQueue::cancel_pending);
    }
    #[cfg(target_os = "macos")]
    MACOS_SEARCH_GENERATION.fetch_add(1, Ordering::SeqCst);
    let guard = DISCOVERY_CANCEL.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(flag) = guard.as_ref() {
        flag.store(true, Ordering::Relaxed);
    }
    if let Some(w) = win {
        w.set_found_models_searching(false);
    }
}

fn listed_servers() -> Vec<overlay_backend::local_ai::RunningServer> {
    FOUND_SERVERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

fn listed_auth_servers() -> Vec<overlay_backend::local_ai::AuthRequiredServer> {
    FOUND_AUTH_SERVERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

fn discovery_incomplete() -> bool {
    DISCOVERY_INCOMPLETE.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(any(windows, target_os = "linux"))]
fn is_own_managed_llama_server(
    cfg: &overlay_backend::config::Config,
    root: &std::path::Path,
    server: &overlay_backend::local_ai::RunningServer,
) -> bool {
    cfg.ai_provider == "local"
        && overlay_backend::local_ai::is_managed_llama_config(cfg)
        && overlay_backend::local_ai::is_managed_llama_endpoint(&server.base_url)
        && overlay_backend::local_ai::owns_recorded_llama_process(root)
}

#[cfg(any(windows, target_os = "linux"))]
fn select_strata_folder(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    folder: &std::path::Path,
) {
    let weak = win.as_weak();
    let cfg = cfg.clone();
    let folder = folder.to_path_buf();
    let generation = FOUND_STRATA_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let mut found = overlay_backend::local_ai::strata_in_folder(&folder);
        if found.is_empty() {
            if let Ok(entries) = std::fs::read_dir(&folder) {
                for sub in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
                    found.extend(overlay_backend::local_ai::strata_in_folder(&sub));
                }
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = weak.upgrade() else { return };
            if FOUND_STRATA_GEN.load(std::sync::atomic::Ordering::SeqCst) != generation {
                return;
            }
            let Some(first) = found.first().cloned() else {
                win.set_strata_status(SharedString::from(if cfg.read().ui_is_ru() {
                    "В этой папке нет готовых конфигураций Strata. Выберите установленный движок. Папка весов задаётся в разделе хранения моделей."
                } else {
                    "No Strata run configurations found. Choose an installed engine here, or select a weights folder under Model storage."
                }));
                return;
            };
            *FOUND_STRATA.lock().unwrap_or_else(|p| p.into_inner()) = Some(first);
            catalogue::remember_folders(&found);
            if cfg!(feature = "remote-ui") {
                show_found_models(&win, &cfg.read());
                win.invoke_strata_choose(false);
            } else {
                win.set_model_source_page(0);
                win.set_strata_status(
                    if cfg.read().ui_is_ru() {
                        "Выберите модель из этой папки в каталоге."
                    } else {
                        "Choose a model from this folder in the catalogue."
                    }
                    .into(),
                );
                discover_models(&win, &cfg, false, true);
            }
        });
    });
}

/// The "Already on this PC" rows: the found Strata, then running servers.
/// Only folder names: Settings may be screen-shared.
#[cfg(any(windows, target_os = "linux"))]
fn show_found_models(win: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    let ru = cfg.ui_is_ru();
    let strata = FOUND_STRATA
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let mut rows = Vec::new();
    if let Some(f) = &strata {
        let folder = f
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        rows.push(super::FoundModel {
            title: SharedString::from(f.model.clone()),
            detail: SharedString::from(if ru {
                format!("Ваша Strata · папка {folder}")
            } else {
                format!("Your Strata · folder {folder}")
            }),
            kind: 1,
            active: false,
        });
    }
    let mut external = false;
    for server in listed_servers() {
        let name = if server.name.is_empty() {
            if ru {
                "Совместимый сервер"
            } else {
                "Compatible server"
            }
            .to_string()
        } else {
            server.name.clone()
        };
        let more = server.models.len().saturating_sub(1);
        let mut detail = if ru {
            format!("{name} · уже запущен · порт {}", server.port)
        } else {
            format!("{name} · already running · port {}", server.port)
        };
        if more > 0 {
            detail.push_str(&if ru {
                format!(" · ещё моделей: {more}")
            } else if more == 1 {
                " · 1 more model".to_string()
            } else {
                format!(" · {more} more models")
            });
        }
        // A Strata on :8090 is in use through the chosen folder's row when
        // one is chosen.
        let current = cfg.ai_provider == "local"
            && server.is_current(&cfg.ai_local_base_url, &cfg.ai_local_model)
            && !(server.strata_ready && overlay_backend::local_ai::adopted_strata().is_some());
        external |= current && server.strata_ready;
        rows.push(super::FoundModel {
            title: SharedString::from(server.pick_model(&cfg.ai_local_model)),
            detail: SharedString::from(detail),
            kind: 0,
            active: current,
        });
    }
    for auth in listed_auth_servers() {
        let name = if auth.name.is_empty() {
            if ru {
                "Совместимый сервер"
            } else {
                "Compatible server"
            }
            .to_string()
        } else {
            auth.name.clone()
        };
        rows.push(super::FoundModel {
            title: SharedString::from(format!(
                "{name} · {} {}",
                if ru { "порт" } else { "port" },
                auth.port
            )),
            detail: SharedString::from(if ru {
                "Сервер требует ключ доступа"
            } else {
                "Server requires an API key"
            }),
            kind: 2,
            active: false,
        });
    }
    win.set_strata_external(external);
    win.set_found_models(ModelRc::new(VecModel::from(rows)));
    catalogue::render(win, cfg);
}

/// A refresh supersedes scans started for an older storage selection.
#[cfg(any(windows, target_os = "linux"))]
static SEARCH_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(any(windows, target_os = "linux"))]
struct DiscoveryQueue<T> {
    running: bool,
    next: Option<(T, bool)>,
}

#[cfg(any(windows, target_os = "linux"))]
impl<T> DiscoveryQueue<T> {
    const fn new() -> Self {
        Self {
            running: false,
            next: None,
        }
    }

    fn submit(&mut self, target: T, force: bool) -> bool {
        if self.running {
            let force = force || self.next.as_ref().is_some_and(|(_, f)| *f);
            self.next = Some((target, force));
            return false;
        }
        self.running = true;
        true
    }

    fn finish(&mut self) -> Option<(T, bool)> {
        self.running = false;
        self.next.take()
    }

    fn cancel_pending(&mut self) {
        self.next = None;
    }
}

#[cfg(any(windows, target_os = "linux"))]
thread_local! {
    static DISCOVERY: std::cell::RefCell<DiscoveryQueue<(slint::Weak<SettingsWindow>, overlay_backend::config::SharedConfig, bool)>> =
        const { std::cell::RefCell::new(DiscoveryQueue::new()) };
}

// Each source owns one reference. Release the scan slot only after all its
// workers have posted their results, including errors and a closed window.
#[cfg(any(windows, target_os = "linux"))]
struct DiscoveryCompletion {
    weak: slint::Weak<SettingsWindow>,
    generation: u64,
}

#[cfg(any(windows, target_os = "linux"))]
impl Drop for DiscoveryCompletion {
    fn drop(&mut self) {
        let weak = self.weak.clone();
        let generation = self.generation;
        let _ = slint::invoke_from_event_loop(move || {
            if SEARCH_GENERATION.load(std::sync::atomic::Ordering::SeqCst) == generation {
                if let Some(w) = weak.upgrade() {
                    w.set_found_models_searching(false);
                }
            }
            let next = DISCOVERY.with_borrow_mut(DiscoveryQueue::finish);
            if let Some(((window, cfg, local_only), force)) = next {
                if let Some(w) = window.upgrade() {
                    discover_models(&w, &cfg, force, local_only);
                }
            }
        });
    }
}

/// Look for running model servers and, unless one is chosen, a Strata
/// folder, off the UI thread. Each result lands on the UI thread on its own:
/// a slow disk does not hold back the servers.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn search_found_models(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) {
    discover_models(win, cfg, false, false);
}

#[cfg(any(windows, target_os = "linux"))]
fn discover_models(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    force: bool,
    local_only: bool,
) {
    use std::sync::atomic::Ordering;
    let request = SEARCH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    win.set_found_models_searching(true);
    if !DISCOVERY.with_borrow_mut(|q| q.submit((win.as_weak(), cfg.clone(), local_only), force)) {
        return;
    }
    let completion = std::sync::Arc::new(DiscoveryCompletion {
        weak: win.as_weak(),
        generation: request,
    });
    let cancel = begin_discovery_cancel_token();
    let cfg_snapshot = cfg.read().clone();
    let weak = win.as_weak();
    let cfg_t = cfg.clone();
    let source_done = completion.clone();
    let cancel_net = cancel.clone();
    std::thread::spawn(move || {
        let _done = source_done;
        let root = overlay_backend::local_ai::default_root();
        let report = overlay_backend::local_ai::discover_running_servers(Some(&cancel_net));
        if cancel_net.load(Ordering::Relaxed) || report.cancelled {
            return;
        }
        let servers: Vec<_> = report
            .servers
            .into_iter()
            // Suflyor's own managed engines already have their rows in the catalogue.
            // A foreign external server on :8080 or :8090 remains discoverable.
            .filter(|s| {
                !is_own_managed_llama_server(&cfg_snapshot, &root, s)
                    && !(overlay_backend::local_ai::strata_running()
                        && overlay_backend::local_ai::is_managed_strata_endpoint(&s.base_url))
                    && !overlay_backend::local_ai::catalog::desktop::owns_endpoint(&s.base_url)
            })
            .collect();
        let auth_required = report.auth_required;
        let scan_incomplete = report.scan_incomplete || report.timed_out;
        let cancel_ui = cancel_net.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if cancel_ui.load(Ordering::Relaxed)
                || SEARCH_GENERATION.load(Ordering::SeqCst) != request
            {
                return;
            }
            *FOUND_SERVERS.lock().unwrap_or_else(|p| p.into_inner()) = servers;
            *FOUND_AUTH_SERVERS.lock().unwrap_or_else(|p| p.into_inner()) = auth_required;
            DISCOVERY_INCOMPLETE.store(scan_incomplete, Ordering::Relaxed);
            let c = cfg_t.read();
            show_found_models(&w, &c);
            if w.get_local_connect_auto() {
                w.set_local_connect_open(
                    !overlay_backend::local_ai::is_managed_llama_config(&c)
                        && !overlay_backend::local_ai::is_managed_strata_config(&c)
                        && !overlay_backend::local_ai::catalog::desktop::selected(&c)
                        && !listed_servers()
                            .iter()
                            .any(|s| s.is_current(&c.ai_local_base_url, &c.ai_local_model)),
                );
            }
            // Discovery must not replace an explicit connection check, and a
            // strictly local scan ("Find local models on this computer") must
            // never fire a remote P100 or non-loopback network probe.
            let allow_now_refresh = !local_only
                || (c.ai_provider == "local"
                    && overlay_backend::local_ai::catalog::probe::validate_loopback_base_url(
                        &c.ai_local_base_url,
                    )
                    .is_ok());
            if allow_now_refresh && w.get_ai_local_test_result().is_empty() {
                refresh_now_answering(&w, &c);
            }
            w.set_found_models_note(SharedString::from(if c.ui_is_ru() {
                "На этом ПК не найдено запущенных моделей и папок Strata."
            } else {
                "No running models or Strata folders found on this PC."
            }));
        });
    });
    // Known ports do not cover a second computer or a reverse proxy with a
    // custom prefix. Query the applied route on initial Settings open ONLY —
    // the "Find local models on this computer" button stays strictly local.
    if !local_only {
        let weak = win.as_weak();
        let shared = cfg.clone();
        let route = {
            let c = cfg.read();
            (c.ai_provider == "local"
                || (c.ai_provider == "cloud" && !c.has_factory_bridge_example()))
            .then(|| {
                (
                    c.ai_provider.clone(),
                    c.ai_endpoint(false),
                    overlay_backend::local_ai::is_managed_llama_config(&c)
                        || overlay_backend::local_ai::catalog::desktop::selected(&c),
                )
            })
        };
        let list_ticket = catalogue::begin_applied_list(win, &cfg.read());
        if let Some((provider, endpoint, is_managed_llama)) = route {
            if !is_managed_llama
                && !overlay_backend::local_ai::is_managed_strata_config(&cfg.read())
            {
                let source_done = completion.clone();
                let cancel_applied = cancel.clone();
                std::thread::spawn(move || {
                    let _done = source_done;
                    if cancel_applied.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(address) =
                        overlay_backend::ai::normalize_compatible_base_url(&endpoint.base_url)
                    else {
                        return;
                    };
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        return;
                    };
                    let mut list_ep = endpoint.clone();
                    list_ep.base_url = address.clone();
                    let result = rt.block_on(overlay_backend::ai::list_models_endpoint(&list_ep));
                    let cancel_ui = cancel_applied.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(w) = weak.upgrade() else { return };
                        let c = shared.read();
                        if cancel_ui.load(Ordering::Relaxed)
                            || SEARCH_GENERATION.load(Ordering::SeqCst) != request
                            || c.ai_provider != provider
                        {
                            return;
                        }
                        let current = c.ai_endpoint(false);
                        if current.base_url == endpoint.base_url
                            && current.bearer == endpoint.bearer
                        {
                            catalogue::set_applied_server(
                                &w,
                                &c,
                                address,
                                provider == "cloud",
                                result.ok(),
                                list_ticket,
                            );
                        }
                    });
                });
            }
        }
    }
    let generation = FOUND_STRATA_GEN.load(Ordering::SeqCst);
    let weak = win.as_weak();
    let shared = cfg.clone();
    let custom_file = cfg.read().ai_local_custom_gguf.clone();
    let adopted = overlay_backend::local_ai::adopted_strata();
    let saved = cfg.read().ai_strata_dir.clone();
    let chosen = catalogue::chosen_runtimes();
    let trusted_runtime = chosen
        .first()
        .cloned()
        .or_else(|| (!saved.trim().is_empty()).then(|| std::path::PathBuf::from(saved)));
    let source_done = completion.clone();
    let cancel_disk = cancel.clone();
    std::thread::spawn(move || {
        let _done = source_done;
        if cancel_disk.load(Ordering::Relaxed) {
            return;
        }
        use overlay_backend::local_ai as ai;
        let root = ai::default_root();
        let library =
            overlay_backend::paths::configured_model_storage_root().unwrap_or_else(|| root.clone());
        if !local_only && force && ai::catalog::refresh::refresh_configured().is_err() {
            log::warn!("Catalog update unavailable, keeping the last verified list");
        }
        if cancel_disk.load(Ordering::Relaxed) {
            return;
        }
        let engines = catalogue::discover(&root, &library);
        let quarantined = ai::catalog::basalt_setup::quarantine_snapshot(&root);
        let Some(mut disk) =
            ai::scan_local_model_directories_cancellable(&library, &root, Some(&cancel_disk))
        else {
            return;
        };
        if cancel_disk.load(Ordering::Relaxed) {
            return;
        }
        if let Some(file) = ai::valid_custom_gguf_path(&custom_file) {
            if !disk.ggufs.contains(&file) {
                disk.ggufs.push(file);
            }
        }
        disk.configs
            .extend(ai::strata_in_folder(&ai::strata_dir(&root)));
        for dir in chosen {
            disk.configs.extend(ai::strata_in_folder(&dir));
        }
        let legacy = ai::find_existing_strata(&root);
        let first = legacy.first().cloned();
        disk.configs.extend(legacy);
        if let Some(found) = adopted {
            disk.configs.extend(ai::strata_in_folder(&found.dir));
            disk.configs.push(found);
        }
        disk.configs.retain(ai::FoundStrata::has_configured_weights);
        disk.configs.sort_by(|a, b| a.config.cmp(&b.config));
        disk.configs.dedup_by(|a, b| a.config == b.config);
        let cancel_ui = cancel_disk.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if cancel_ui.load(Ordering::Relaxed)
                || SEARCH_GENERATION.load(Ordering::SeqCst) != request
            {
                return;
            }
            if !w.get_strata_adopted() && FOUND_STRATA_GEN.load(Ordering::SeqCst) == generation {
                *FOUND_STRATA.lock().unwrap_or_else(|p| p.into_inner()) = first;
            }
            let c = shared.read();
            catalogue::set_disk(&w, &c, disk, engines, quarantined);
            show_found_models(&w, &c);
        });
    });
    if !local_only {
        let weak = win.as_weak();
        let shared = cfg.clone();
        let cancel_upstream = cancel;
        std::thread::spawn(move || {
            let _done = completion;
            if cancel_upstream.load(Ordering::Relaxed) {
                return;
            }
            let list = overlay_backend::local_ai::strata_catalogue(
                &overlay_backend::local_ai::default_root(),
                trusted_runtime.as_deref(),
                force,
            );
            let cancel_ui = cancel_upstream.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(w) = weak.upgrade() else { return };
                if !cancel_ui.load(Ordering::Relaxed)
                    && SEARCH_GENERATION.load(Ordering::SeqCst) == request
                {
                    catalogue::set_upstream(&w, &shared.read(), list);
                }
            });
        });
    } else {
        drop(completion);
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod now_answering_tests {
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn discovery_keeps_one_latest_window_and_folder_with_pending_forced_refresh() {
        let mut queue = super::DiscoveryQueue::new();
        assert!(queue.submit(("old window", "old folder"), false));
        assert!(!queue.submit(("old window", "intermediate folder"), true));
        assert!(!queue.submit(("current window", "selected folder"), false));
        assert_eq!(
            queue.finish(),
            Some((("current window", "selected folder"), true))
        );
        assert!(queue.submit(("current window", "selected folder"), true));
        assert!(queue.finish().is_none());

        // Cancelling clears any queued re-run so closing/reopening does not replay a cancelled scan.
        assert!(queue.submit(("run1", "dir1"), false));
        assert!(!queue.submit(("run2", "dir2"), true));
        queue.cancel_pending();
        assert!(queue.finish().is_none());
    }

    #[test]
    fn downloaded_model_names_identity_and_use_button_in_both_languages() {
        use overlay_backend::local_ai::ManagedModel;
        for (model, identity) in [
            (ManagedModel::Legacy4B, "4B"),
            (ManagedModel::Fallback12B, "12B QAT"),
            (ManagedModel::Primary26B, "26B-A4B"),
        ] {
            let en = super::model_downloaded_label(model, false);
            let ru = super::model_downloaded_label(model, true);
            assert!(en.contains(identity) && en.contains("Click 'Use'"));
            assert!(ru.contains(identity) && ru.contains("Нажмите «Использовать»"));
        }
    }

    #[test]
    fn caption_keeps_only_the_endpoint_authority() {
        for (url, expected) in [
            (
                "http://user:secret@127.0.0.1:1234/v1/private?token=secret#x",
                "127.0.0.1:1234",
            ),
            ("https://[::1]:8443/v1", "[::1]:8443"),
            ("https://localhost/v1", "localhost:443"),
            ("http://localhost:11434?secret", "localhost:11434"),
            ("C:\\private\\model.gguf", ""),
        ] {
            assert_eq!(super::now_endpoint_authority(url), expected);
        }
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
#[allow(clippy::items_after_test_module)]
mod stop_copy_tests {
    use super::local_ai_stop_copy;
    use overlay_backend::local_ai::{DiskSpaceError, CANCEL_SENTINEL};

    const INSTALL: (&str, &str) = ("Установить", "Install");

    #[test]
    fn disk_space_names_both_sizes_and_the_button() {
        let e = anyhow::Error::from(DiskSpaceError {
            need_gib: 9,
            free_gib: 7,
            root: "/home/someone/suflyor-local-ai".into(),
        });
        let en = local_ai_stop_copy(&e, false, INSTALL);
        assert_eq!(
            en,
            "Not enough disk space: about 9 GB needed, 7 GB free. Free up space, then press Install again."
        );
        let ru = local_ai_stop_copy(&e.context("install"), true, INSTALL);
        assert!(ru.contains("нужно около 9 ГБ, свободно 7 ГБ") && ru.contains("«Установить»"));
        assert!(!ru.contains("/home") && !en.contains("/home"));
    }

    #[test]
    fn known_causes_are_named_without_the_raw_chain() {
        let e = anyhow::anyhow!("curl exit 6 (after 3 attempts)")
            .context("create install root /home/someone/suflyor-local-ai");
        let en = local_ai_stop_copy(&e, false, INSTALL);
        assert_eq!(
            en,
            "The download stopped — the download server is unreachable. Press Install to try again."
        );
        assert!(!local_ai_stop_copy(&e, true, INSTALL).contains("/home"));
        let e = anyhow::anyhow!("release asset host is not supported");
        assert!(!local_ai_stop_copy(&e, false, INSTALL).contains("server did not start"));
    }

    #[test]
    fn missing_curl_names_the_tool_and_setup_step_before_retrying() {
        for message in ["curl not found", "curl.exe not found"] {
            let e =
                anyhow::anyhow!(message).context("download engine /home/someone/suflyor-local-ai");
            let en = local_ai_stop_copy(&e, false, INSTALL);
            let ru = local_ai_stop_copy(&e, true, INSTALL);
            if cfg!(windows) {
                assert_eq!(en, "curl.exe is missing from PATH (included with Windows 10 and later). Add it to PATH, then press Install again.");
                assert_eq!(ru, "curl.exe отсутствует в PATH (входит в Windows 10 и новее). Добавьте его в PATH и нажмите «Установить» снова.");
            } else {
                assert_eq!(
                    en,
                    "curl is not installed. Install curl, then press Install again."
                );
                assert_eq!(
                    ru,
                    "curl не установлен. Установите curl и нажмите «Установить» снова."
                );
            }
        }
    }

    #[test]
    fn cancel_and_unknown_failures_say_what_to_press() {
        let cancelled = anyhow::anyhow!("{CANCEL_SENTINEL}");
        assert_eq!(local_ai_stop_copy(&cancelled, false, INSTALL), "Cancelled.");
        assert_eq!(local_ai_stop_copy(&cancelled, true, INSTALL), "Отменено.");
        let other = anyhow::anyhow!("something odd");
        assert_eq!(
            local_ai_stop_copy(&other, false, INSTALL),
            "That failed. Press Install to try again; details: Diagnostics → Collect logs."
        );
    }
}

#[cfg(any(windows, target_os = "linux"))]
static NOW_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn begin_now_check(win: &SettingsWindow) -> u64 {
    win.set_now_state(0);
    NOW_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn now_check_is_current(generation: u64) -> bool {
    NOW_GENERATION.load(std::sync::atomic::Ordering::SeqCst) == generation
}

/// No credentials, URL path, query or fragment in the screen-shared caption.
pub(crate) fn now_endpoint_authority(base: &str) -> String {
    let authority = base
        .trim()
        .strip_prefix("http://")
        .or_else(|| base.trim().strip_prefix("https://"))
        .unwrap_or("")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    if authority.is_empty() || (authority.contains(':') && !authority.ends_with(']')) {
        authority.to_string()
    } else {
        format!(
            "{authority}:{}",
            if base.trim().starts_with("https://") {
                443
            } else {
                80
            }
        )
    }
}

/// Pure helper for the "Now answering" card when `ai_provider == "p100"`.
/// Never echoes a stale deleted `config.json` model name when unchecked or offline.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn p100_now_card(
    live: &overlay_backend::guided_setup::p100::LiveState,
    configured: bool,
    ru: bool,
) -> (String, i32, String) {
    use overlay_backend::guided_setup::p100::LiveState;
    if !configured {
        return (
            if ru {
                "Модель ещё не выбрана"
            } else {
                "No model yet"
            }
            .to_string(),
            4,
            String::new(),
        );
    }
    match live {
        LiveState::Available { model } if !model.trim().is_empty() => {
            (model.trim().to_string(), 1, String::new())
        }
        LiveState::Busy { model } => (
            if model.trim().is_empty() {
                "Ninitux AI".to_string()
            } else {
                model.trim().to_string()
            },
            6,
            if ru {
                "Сервер Ninitux AI занят другой задачей."
            } else {
                "The Ninitux AI server is busy with another task."
            }
            .to_string(),
        ),
        LiveState::Unavailable | LiveState::Available { .. } => (
            "Ninitux AI".to_string(),
            3,
            if ru {
                "Модель Ninitux AI сейчас недоступна на сервере."
            } else {
                "The Ninitux AI model is currently unavailable on the server."
            }
            .to_string(),
        ),
        LiveState::Unchecked => ("Ninitux AI".to_string(), 0, String::new()),
    }
}

/// Seed the saved choice immediately, then check its models endpoint off-thread.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn refresh_now_answering(win: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    // Asset-only refreshes (including builtin-busy changes) must not probe or
    // imply readiness of a server that downloading deliberately did not start.
    let ru = cfg.ui_is_ru();
    if cfg.ai_provider == overlay_backend::config::P100_PROVIDER {
        let ep = cfg.ai_endpoint(false);
        let configured = !ep.base_url.trim().is_empty() && !ep.bearer.trim().is_empty();
        let provider = super::settings_controller::provider_name(&cfg.ai_provider, ru);
        let kind = if ru {
            "Удалённый сервер"
        } else {
            "Remote server"
        };
        win.set_now_detail(format!("{kind} · {provider}").into());
        let initial_live = overlay_backend::guided_setup::p100::live_state();
        let (title, state, notice) = p100_now_card(&initial_live, configured, ru);
        win.set_now_title(SharedString::from(title));
        win.set_now_state(state);
        win.set_now_notice(SharedString::from(notice));
        if !configured {
            NOW_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        let Some(shared_cfg) = NOW_SHARED_CONFIG
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        else {
            return;
        };
        let generation = begin_now_check(win);
        let live_gen = overlay_backend::guided_setup::p100::begin_live_update();
        let expected_base = cfg.ai_p100_base_url.clone();
        let expected_bearer = cfg.ai_p100_bearer.clone();
        let weak = win.as_weak();
        std::thread::spawn(move || {
            use overlay_backend::guided_setup::p100;
            let probed = p100::status("");
            if !now_check_is_current(generation) || p100::current_live_generation() != live_gen {
                return;
            }
            let (live, published_gen) = match probed {
                Ok(status) => match p100::sync_config_from_status_if_current(
                    &shared_cfg,
                    live_gen,
                    &expected_base,
                    &expected_bearer,
                    &status,
                ) {
                    Some(res) => res,
                    None => return,
                },
                Err(_) => match p100::record_unavailable_for_route_if_current(
                    &shared_cfg,
                    live_gen,
                    &expected_base,
                    &expected_bearer,
                ) {
                    Some(next_gen) => (p100::LiveState::Unavailable, next_gen),
                    None => return,
                },
            };
            let snap = shared_cfg.read().clone();
            let (title, state, notice) = p100_now_card(&live, true, ru);
            let rows = super::settings_controller::active_rows(&snap);
            let _ = slint::invoke_from_event_loop(move || {
                if now_check_is_current(generation)
                    && p100::current_live_generation() == published_gen
                {
                    if let Some(w) = weak.upgrade() {
                        w.set_now_title(SharedString::from(title));
                        w.set_now_state(state);
                        w.set_now_notice(SharedString::from(notice));
                        w.set_active_rows(ModelRc::new(VecModel::from(rows)));
                    }
                }
            });
        });
        return;
    }
    if cfg.ai_provider != "local" {
        NOW_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ep = cfg.ai_endpoint(false);
        let configured = !ep.model.trim().is_empty()
            && match ep.protocol {
                overlay_backend::ai::AiProtocol::CodexSubscription => true,
                overlay_backend::ai::AiProtocol::SubscriptionAnswers => {
                    overlay_backend::guided_setup::has_identity()
                }
                _ => !ep.base_url.trim().is_empty() && cfg.endpoint_has_auth(&ep),
            };
        let name = if configured {
            &ep.model
        } else if ru {
            "Модель ещё не выбрана"
        } else {
            "No model yet"
        };
        win.set_now_title(name.into());
        let provider = super::settings_controller::provider_name(&cfg.ai_provider, ru);
        let kind = if ru {
            "Облачный сервис"
        } else {
            "Cloud service"
        };
        win.set_now_detail(format!("{kind} · {provider}").into());
        win.set_now_state(if configured { 5 } else { 4 });
        win.set_now_notice("".into());
        return;
    }
    let base = cfg.ai_local_base_url.clone();
    let llama = overlay_backend::local_ai::is_managed_llama_config(cfg);
    let strata = overlay_backend::local_ai::is_managed_strata_config(cfg);
    let server = listed_servers().into_iter().find(|s| {
        s.is_current(&base, &cfg.ai_local_model)
            && !(strata && (win.get_strata_adopted() || !win.get_strata_external()))
    });
    let (title, detail) = if llama {
        let title = if cfg.ai_local_custom_gguf.is_empty() {
            overlay_backend::local_ai::ManagedModel::from_config(
                &cfg.ai_local_model,
                cfg.ai_local_quality,
            )
            .spec()
            .label
            .to_string()
        } else {
            cfg.ai_local_custom_gguf
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_string()
        };
        (
            title,
            if ru {
                "Встроенный движок"
            } else {
                "Built-in engine"
            }
            .to_string(),
        )
    } else if let Some(server) = server {
        let name = if server.name.is_empty() {
            if ru {
                "Сервер"
            } else {
                "Server"
            }
        } else {
            &server.name
        };
        (
            server.pick_model(&cfg.ai_local_model),
            if ru {
                format!("{name} · порт {}", server.port)
            } else {
                format!("{name} · port {}", server.port)
            },
        )
    } else if strata {
        if let Some(found) = overlay_backend::local_ai::adopted_strata() {
            let folder = found
                .dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (
                found.model,
                if ru {
                    format!("Strata · папка {folder}")
                } else {
                    format!("Strata · folder {folder}")
                },
            )
        } else {
            (cfg.ai_local_model.clone(), "Strata".to_string())
        }
    } else {
        (
            cfg.ai_local_model.clone(),
            format!(
                "{} · {}",
                if ru { "Сервер" } else { "Server" },
                now_endpoint_authority(&base)
            ),
        )
    };
    // Preserve namespaced model IDs, but never show an absolute file path.
    let title = if title.starts_with('/')
        || title.starts_with('\\')
        || title.as_bytes().get(1) == Some(&b':')
    {
        title.rsplit(['/', '\\']).next().unwrap_or_default()
    } else {
        &title
    };
    win.set_now_title(SharedString::from(title));
    win.set_now_detail(SharedString::from(detail));
    let generation = begin_now_check(win);
    win.set_now_notice(SharedString::from(if cfg.deep_lock {
        overlay_backend::deep_lock::lifecycle_guard_notice(ru)
    } else {
        ""
    }));
    if base.trim().is_empty()
        || cfg.ai_local_model.trim().is_empty()
        || (llama && !win.get_llama_installed())
        || (strata
            && !win.get_strata_installed()
            && !win.get_strata_adopted()
            && !win.get_strata_external())
    {
        // Nothing runs yet: no model name that is not there.
        win.set_now_title(SharedString::from(if ru {
            "Модель ещё не выбрана"
        } else {
            "No model yet"
        }));
        win.set_now_detail(SharedString::from(if ru {
            "Выберите или скачайте модель ниже."
        } else {
            "Pick or download one below."
        }));
        win.set_now_state(4);
        return;
    }
    // A compatible server may answer manual IDs without advertising them. Listing is
    // an availability hint, while only an explicit completion verifies those IDs.
    // Pass the full AiEndpoint (with LocalRequestPolicy::is_external) so Deep Lock
    // does not falsely block an external server running on a managed port.
    let endpoint = cfg.ai_endpoint(false);
    let selected_model = cfg.ai_local_model.clone();
    let weak = win.as_weak();
    std::thread::spawn(move || {
        let models = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .and_then(|rt| {
                rt.block_on(async {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(3),
                        overlay_backend::ai::list_models_endpoint(&endpoint),
                    )
                    .await
                    .ok()?
                    .ok()
                })
            });
        let state = match models {
            Some(ids) if ids.iter().any(|id| id == &selected_model) => 1,
            None if llama || strata => 3,
            _ => 5,
        };
        let _ = slint::invoke_from_event_loop(move || {
            if now_check_is_current(generation) {
                if let Some(w) = weak.upgrade() {
                    w.set_now_state(state);
                }
            }
        });
    });
}

/// Refresh saved engine/model state without moving the user's open fold.
pub(crate) fn refresh_local_engine_state(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
) {
    super::settings_model_speed::refresh(win, cfg);
    let root = overlay_backend::local_ai::default_root();
    win.set_llama_installed(overlay_backend::local_ai::llama_engine_installed(&root));
    win.set_strata_installed(overlay_backend::local_ai::own_strata_installed(&root));
    #[cfg(any(windows, target_os = "linux"))]
    super::settings_strata_vision::refresh(win, cfg);
    #[cfg(any(windows, target_os = "linux"))]
    super::settings_strata_updates::refresh(win);
    win.set_strata_active(overlay_backend::local_ai::is_managed_strata_config(cfg));
    let adopted = overlay_backend::local_ai::adopted_strata();
    win.set_strata_adopted(adopted.is_some());
    #[cfg(any(windows, target_os = "linux"))]
    {
        if let Some(found) = adopted {
            *FOUND_STRATA.lock().unwrap_or_else(|p| p.into_inner()) = Some(found);
        }
        show_found_models(win, cfg);
        win.set_ai_local_test_result(SharedString::default());
        refresh_now_answering(win, cfg);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = adopted;
        show_found_models_macos(win, cfg, 0);
    }
}

/// On Settings open: seed the inline server form and legacy engine index.
pub(crate) fn refresh_local_engine_controls(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
) {
    win.set_local_connect_open(
        !overlay_backend::local_ai::is_managed_llama_config(cfg)
            && !overlay_backend::local_ai::is_managed_strata_config(cfg)
            && !listed_servers()
                .iter()
                .any(|s| s.is_current(&cfg.ai_local_base_url, &cfg.ai_local_model)),
    );
    refresh_local_engine_state(win, cfg);
    let strata_active = overlay_backend::local_ai::is_managed_strata_config(cfg);
    let llama_active = overlay_backend::local_ai::is_managed_llama_config(cfg);
    win.set_local_engine_index(if win.get_strata_busy() || strata_active {
        1
    } else if llama_active {
        0
    } else {
        2
    });
}

// A saved quality preference survives a switch to an external server.
// Only the managed 26B model can use this particular projector.
#[cfg(any(windows, target_os = "linux"))]
fn managed_projector_target(c: &overlay_backend::config::Config) -> bool {
    let active = c.ai_provider == "local" && c.ai_local_quality && !c.deep_lock;
    active
        && overlay_backend::local_ai::is_managed_llama_config(c)
        && c.ai_local_custom_gguf.trim().is_empty()
        && c.ai_local_model
            .eq_ignore_ascii_case(overlay_backend::local_ai::ManagedModel::Primary26B.file_name())
}

#[cfg(any(windows, target_os = "linux"))]
fn projector_target_unchanged(
    c: &overlay_backend::config::Config,
    before: &overlay_backend::config::Config,
) -> bool {
    managed_projector_target(before)
        && managed_projector_target(c)
        && c.same_local_route(before)
        && c.ai_local_context == before.ai_local_context
        && vision_route_unchanged(c, before)
}

#[cfg(any(windows, target_os = "linux"))]
fn install_routes_unchanged(
    c: &overlay_backend::config::Config,
    before: &overlay_backend::config::Config,
) -> bool {
    c.stt_provider == before.stt_provider
        && c.stt_whisper_url == before.stt_whisper_url
        && c.stt_whisper_bearer == before.stt_whisper_bearer
        && c.stt_whisper_model == before.stt_whisper_model
        && c.stt_gigaam_dir == before.stt_gigaam_dir
        && vision_route_unchanged(c, before)
}

#[cfg(any(windows, target_os = "linux"))]
fn vision_route_unchanged(
    c: &overlay_backend::config::Config,
    before: &overlay_backend::config::Config,
) -> bool {
    c.ai_local_vision == before.ai_local_vision
        && c.vision_provider == before.vision_provider
        && c.vision_local_base_url == before.vision_local_base_url
        && c.vision_local_model == before.vision_local_model
        && c.vision_local_bearer == before.vision_local_bearer
        && c.vision_base_url == before.vision_base_url
        && c.vision_model == before.vision_model
        && c.vision_bearer == before.vision_bearer
}

#[cfg(all(test, any(windows, target_os = "linux")))]
#[test]
fn projector_activation_requires_the_same_managed_26b_route() {
    use overlay_backend::config::{Config, LocalServerOwnership};
    use overlay_backend::local_ai::{ManagedModel, LLAMA_BASE_URL};

    let before = Config {
        ai_provider: "local".into(),
        ai_local_base_url: LLAMA_BASE_URL.into(),
        ai_local_model: ManagedModel::Primary26B.file_name().into(),
        ai_local_quality: true,
        ai_local_ownership: LocalServerOwnership::Managed,
        vision_provider: "off".into(),
        ..Config::default()
    };
    assert!(projector_target_unchanged(&before, &before));
    let mut current = before.clone();
    current.ai_local_ownership = LocalServerOwnership::External;
    assert!(!projector_target_unchanged(&current, &current));
    assert!(!projector_target_unchanged(&current, &before));
    current.ai_local_base_url = "http://127.0.0.1:19001/v1".into();
    assert!(!projector_target_unchanged(&current, &current));
    let mut current = before.clone();
    current.ai_local_model = "different.gguf".into();
    assert!(!projector_target_unchanged(&current, &current));
    let mut current = before.clone();
    current.vision_provider = "local".into();
    assert!(!projector_target_unchanged(&current, &before));
    assert!(!install_routes_unchanged(&current, &before));
    current = before.clone();
    assert!(install_routes_unchanged(&current, &before));
    current.stt_whisper_url = "http://127.0.0.1:19005".into();
    assert!(!install_routes_unchanged(&current, &before));
    current = before.clone();
    current.stt_whisper_bearer = "changed-during-install".into();
    assert!(!install_routes_unchanged(&current, &before));
    current = before.clone();
    current.deep_lock = true;
    assert!(!projector_target_unchanged(&current, &before));
}

/// Wire the Strata engine and the engine switch (built-in llama.cpp or Strata).
/// Both engines need the whole GPU, so a switch stops one before it starts
/// the other, under the same busy flag and lifecycle lock as a model switch.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn wire_strata(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
) {
    super::settings_strata_updates::wire(win, cfg, state);
    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        win.on_builtin_model_use(move |index| {
            let Some(w) = weak.upgrade() else { return };
            if !(0..=2).contains(&index) || w.get_model_switching() || w.get_strata_busy() {
                return;
            }
            let c = cfg_c.read();
            if c.deep_lock {
                w.set_now_notice(SharedString::from(
                    overlay_backend::deep_lock::lifecycle_guard_notice(c.ui_is_ru()),
                ));
                return;
            }
            if state_c
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .local_ai_busy
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            let root = overlay_backend::local_ai::default_root();
            let model = overlay_backend::local_ai::ManagedModel::from_index(index);
            if !overlay_backend::local_ai::managed_model_present(&root, model) {
                return;
            }
            let choice = overlay_backend::local_ai::ManagedLlamaChoice::for_model(
                model,
                overlay_backend::local_ai::LocalContextPreset::from_config(&c.ai_local_context),
            );
            drop(c);
            *PENDING_BUILTIN_CHOICE
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(choice);
            w.invoke_local_engine_activate(0);
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let state_c = state.clone();
        win.on_strata_choose(move |own| {
            let Some(w) = weak.upgrade() else { return };
            // The same guards as the engine switch, checked before the choice
            // is saved: a refused switch leaves the previous choice in place.
            if w.get_strata_busy() || w.get_model_switching() {
                return;
            }
            {
                let c = cfg_c.read();
                if c.deep_lock {
                    w.set_strata_status(SharedString::from(
                        overlay_backend::deep_lock::lifecycle_guard_notice(c.ui_is_ru()),
                    ));
                    return;
                }
            }
            if state_c
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .local_ai_busy
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            let found = if own {
                None
            } else {
                let found = FOUND_STRATA
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                if found.is_none() {
                    return;
                }
                found
            };
            let (dir, config) = found.as_ref().map_or_else(Default::default, |f| {
                (
                    f.dir.to_string_lossy().into_owned(),
                    f.config.to_string_lossy().into_owned(),
                )
            });
            {
                let mut c = cfg_c.write();
                c.ai_strata_dir.clone_from(&dir);
                c.ai_strata_config.clone_from(&config);
                if let Err(e) = overlay_backend::config::save(&c) {
                    eprintln!("[overlay-host] Strata choice save failed: {e:#}");
                }
            }
            overlay_backend::local_ai::set_adopted_strata(&dir, &config);
            w.set_strata_adopted(found.is_some());
            // Start the chosen install (it restarts a server that runs from
            // the other one).
            w.invoke_local_engine_activate(1);
        });
    }

    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let cfg_refresh = cfg.clone();
        let weak_refresh = win.as_weak();
        let weak_cancel = win.as_weak();
        win.on_catalogue_refresh(move || {
            if let Some(w) = weak_refresh.upgrade() {
                // "Find local models on this computer" scans strictly loopback
                // listeners and local model directories without contacting cloud
                // bridges or remote catalog feeds.
                discover_models(&w, &cfg_refresh, false, true);
            }
        });
        win.on_found_models_search(move || {
            if let Some(w) = weak.upgrade() {
                discover_models(&w, &cfg_c, false, true);
            }
        });
        win.on_found_models_cancel(move || {
            cancel_active_discovery(weak_cancel.upgrade().as_ref());
        });
    }

    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let state_c = state.clone();
        win.on_found_model_use(move |index| {
            let Some(w) = weak.upgrade() else { return };
            // A running install, download or switch owns the engine.
            if w.get_strata_busy()
                || w.get_model_switching()
                || state_c
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .local_ai_busy
                    .load(std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            let has_strata_row = FOUND_STRATA
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some();
            let Ok(mut index) = usize::try_from(index) else {
                return;
            };
            if has_strata_row {
                if index == 0 {
                    w.invoke_strata_choose(false);
                    return;
                }
                index -= 1;
            }
            let servers = listed_servers();
            let Some(server) = servers.get(index).cloned() else {
                if let Some(auth) = listed_auth_servers()
                    .get(index.saturating_sub(servers.len()))
                    .cloned()
                {
                    let c = cfg_c.read();
                    let ru = c.ui_is_ru();
                    super::settings_ai::open_discovered_server(&w, &c, false, &auth.base_url, "");
                    w.set_server_status(SharedString::from(if ru {
                        "Укажите ключ доступа к этому серверу и нажмите «Загрузить модели»."
                    } else {
                        "Enter the API key for this server, then press Load models."
                    }));
                }
                return;
            };
            if cfg!(any(windows, target_os = "linux")) {
                // A discovered address can serve several models. Use the same
                // verified draft editor on both Windows and Linux before changing
                // the active route so External ownership and key scoping hold.
                let c = cfg_c.read();
                let same_address =
                    overlay_backend::ai::normalize_compatible_base_url(&c.ai_local_base_url)
                        .ok()
                        .as_deref()
                        == Some(server.base_url.as_str());
                let saved_model = if same_address {
                    c.ai_local_model.clone()
                } else {
                    String::new()
                };
                drop(c);
                w.invoke_server_edited(true);
                w.set_ai_local_base_url_input(server.base_url.into());
                w.set_ai_local_bearer_input("".into());
                w.set_server_clear_key(false);
                w.set_server_model(saved_model.into());
                w.set_local_connect_open(true);
                w.set_local_connect_auto(false);
                w.invoke_server_request(false);
                return;
            }
            // A Strata the user started on :8090: use it as the Strata engine
            // (3 = the running one, nothing is started).
            if server.strata_ready
                && overlay_backend::local_ai::is_managed_strata_endpoint(&server.base_url)
            {
                w.invoke_local_engine_activate(3);
                return;
            }
            let leaving_builtin = {
                let mut c = cfg_c.write();
                let leaving = overlay_backend::local_ai::is_managed_llama_config(&c);
                let picked = server.pick_model(&c.ai_local_model);
                if c.ai_local_model != picked || c.ai_local_base_url != server.base_url {
                    c.ai_local_recipe = None;
                    c.ai_local_thinking_override = None;
                }
                c.ai_local_model = picked;
                leaving
            };
            // The URL save stores both, stops a running Strata, and reloads
            // the model list.
            w.set_local_engine_index(2);
            w.invoke_ai_local_base_url_save(SharedString::from(server.base_url.clone()));
            // The built-in engine holds the GPU and RAM the other server needs.
            // Under the lifecycle lock (a running summary or a switch keeps
            // it), and only while the choice still stands.
            if leaving_builtin {
                let lifecycle_lock = state_c
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .local_ai_lock
                    .clone();
                let cfg_t = cfg_c.clone();
                std::thread::spawn(move || {
                    let Some(_guard) =
                        overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                    else {
                        return;
                    };
                    if overlay_backend::local_ai::is_managed_llama_config(&cfg_t.read()) {
                        return;
                    }
                    let root = overlay_backend::local_ai::default_root();
                    let _ = overlay_backend::local_ai::free_llama_port(&root);
                });
            }
            // A real request, not a claim: the test line shows the answer.
            w.invoke_ai_local_test_clicked();
        });
    }

    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_strata_find_folder_clicked(move || {
            let cfg_c = cfg_c.clone();
            let weak = weak.clone();
            super::settings_dialogs::pick(
                rfd::AsyncFileDialog::new(),
                super::settings_dialogs::Kind::Folder,
                move |folder| {
                    if let (Some(w), Some(folder)) = (weak.upgrade(), folder) {
                        select_strata_folder(&w, &cfg_c, &folder);
                    }
                },
            );
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_strata_folder_selected(move |folder| {
            if let Some(w) = weak.upgrade() {
                select_strata_folder(&w, &cfg_c, std::path::Path::new(folder.as_str()));
            }
        });
    }

    win.on_strata_license_clicked(|| {
        #[cfg(target_os = "linux")]
        let _ = slint_replay::native::desktop::open(std::ffi::OsStr::new(
            overlay_backend::local_ai::STRATA_MODEL_LICENSE_URL,
        ));
        #[cfg(not(target_os = "linux"))]
        let _ = std::process::Command::new("explorer")
            .arg(overlay_backend::local_ai::STRATA_MODEL_LICENSE_URL)
            .spawn();
    });

    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let weak = win.as_weak();
        win.on_strata_install_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_strata_busy() {
                return;
            }
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return;
            };
            let ru = cfg_c.read().ui_is_ru();
            let selected_variant = catalogue::pending_install();
            w.set_local_strata_job(0);
            w.set_strata_busy(true);
            w.set_strata_status(SharedString::from(if ru {
                "Подготовка…"
            } else {
                "Preparing…"
            }));
            let cancel = {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel.clone()
            };
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            let weak_t = w.as_weak();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard;
                let root = overlay_backend::local_ai::default_root();
                let on = {
                    let weak_p = weak_t.clone();
                    move |p: overlay_backend::local_ai::Progress| {
                        let line = strata_progress_line(&p, ru);
                        if line.is_empty() {
                            return;
                        }
                        let weak_p = weak_p.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = weak_p.upgrade() {
                                w.set_strata_status(SharedString::from(line));
                            }
                        });
                    }
                };
                let res = match &selected_variant {
                    Some((dir, variant)) => overlay_backend::local_ai::install_strata_variant(dir, variant, &cancel, &on),
                    None => overlay_backend::local_ai::install_strata(&root, &cancel, &on),
                };
                if let Err(e) = &res {
                    eprintln!("[overlay-host] Strata install failed: {e:#}");
                }
                // The row of Suflyor's own install shows this, not the
                // adopted one.
                let installed = overlay_backend::local_ai::own_strata_installed(&root);
                // A failed check of Strata's own setup (no NVIDIA driver, too
                // little RAM) is the one detail the user needs to act on.
                let stopped = res.as_ref().err().and_then(|e| {
                    e.to_string()
                        .strip_prefix(overlay_backend::local_ai::STRATA_SETUP_STOPPED)
                        .map(str::to_owned)
                });
                // Otherwise generic text: setup errors can carry paths, and
                // Settings may be screen-shared.
                let msg = match &res {
                    Err(_) if stopped.is_some() => {
                        let reason = stopped.clone().unwrap_or_default();
                        if ru {
                            format!("Установка Strata остановлена: {reason}")
                        } else {
                            format!("Strata setup stopped: {reason}")
                        }
                    }
                    Ok(()) if ru => "Strata установлена. Нажмите «Использовать», чтобы запустить её.".to_string(),
                    Ok(()) => "Strata is installed. Press Use to start it.".to_string(),
                    Err(e) if e.to_string().contains(overlay_backend::local_ai::CANCEL_SENTINEL) => {
                        if ru {
                            "Отменено. Повторный запуск продолжит загрузку.".to_string()
                        } else {
                            "Cancelled. Installing again resumes the download.".to_string()
                        }
                    }
                    Err(e) if e.to_string().contains("not enough free disk space") => {
                        if ru {
                            "Недостаточно места для выбранного профиля Strata.".to_string()
                        } else {
                            "Too little free disk space for this Strata profile.".to_string()
                        }
                    }
                    Err(_) if ru => {
                        "Установка Strata не удалась. Подробности — в suflyor-setup.log в папке Strata.".to_string()
                    }
                    Err(_) => "Strata setup failed. Details are in suflyor-setup.log in the Strata folder.".to_string(),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_t.upgrade() {
                        w.set_strata_busy(false);
                        w.set_local_strata_job(-1);
                        catalogue::set_installing(None);
                        w.set_strata_installed(installed);
                        w.set_strata_status(SharedString::from(msg));
                        w.invoke_found_models_search();
                    }
                });
            });
        });
    }

    {
        let cfg_c = cfg.clone();
        let state_c = state.clone();
        let overlay_c = overlay_weak.clone();
        let weak = win.as_weak();
        win.on_local_engine_activate(move |index| {
            let selected_config = catalogue::activating().filter(|_| index == 1);
            let requested_choice = PENDING_BUILTIN_CHOICE.lock().unwrap_or_else(|p| p.into_inner()).take();
            let Some(w) = weak.upgrade() else { return };
            if w.get_strata_busy() || w.get_model_switching() {
                return;
            }
            let before = {
                let c = cfg_c.read();
                if c.deep_lock {
                    w.set_strata_status(SharedString::from(
                        overlay_backend::deep_lock::lifecycle_guard_notice(c.ui_is_ru()),
                    ));
                    return;
                }
                c.clone()
            };
            let ru = before.ui_is_ru();
            let Some(busy_guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire({
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_busy.clone()
            }) else {
                return;
            };
            // 1 = start Strata, 3 = use the Strata already running on :8090.
            let to_strata = index == 1 || index == 3;
            let running_strata = index == 3;
            if to_strata {
                w.set_local_strata_job(if selected_config.is_some() || overlay_backend::local_ai::adopted_strata().is_some() { 1 } else { 0 });
                w.set_strata_busy(true);
                w.set_strata_status(SharedString::from(if ru {
                    "Запускаю Strata: модель загружается в память 1–3 минуты…"
                } else {
                    "Starting Strata: the model takes 1-3 minutes to load…"
                }));
            } else {
                w.set_model_switching(true);
                w.set_quality_status(SharedString::from(if ru {
                    "Переключаю на встроенный движок…"
                } else {
                    "Switching to the built-in engine…"
                }));
            }
            let cancel = {
                let s = state_c.lock().unwrap_or_else(|p| p.into_inner());
                s.local_ai_cancel.clone()
            };
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            let cfg_t = cfg_c.clone();
            let state_t = state_c.clone();
            let overlay_t = overlay_c.clone();
            let weak_t = w.as_weak();
            std::thread::spawn(move || {
                let _busy_guard = busy_guard;
                let root = overlay_backend::local_ai::default_root();
                // A boot or watchdog start of Strata may hold the lock while
                // the model loads; the user's choice wins.
                if !to_strata {
                    overlay_backend::local_ai::abort_strata_start();
                }
                // Holding the lifecycle lock keeps the llama watchdog from
                // restarting :8080 behind the switch.
                let lifecycle_lock = {
                    let s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(_ai_guard) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                let previous = {
                    let c = cfg_t.read();
                    overlay_backend::local_ai::is_managed_llama_config(&c)
                        .then(|| {
                            overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                                &c.ai_local_model,
                                c.ai_local_quality,
                                &c.ai_local_custom_gguf,
                                overlay_backend::local_ai::LocalContextPreset::from_config(
                                    &c.ai_local_context,
                                ),
                            )
                        })
                };
                let mut started = Vec::new();
                let mut strata_ready = false;
                let msg = if to_strata {
                    let on = {
                        let weak_p = weak_t.clone();
                        move |p: overlay_backend::local_ai::Progress| {
                            let line = strata_progress_line(&p, ru);
                            if line.is_empty() {
                                return;
                            }
                            let weak_p = weak_p.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = weak_p.upgrade() {
                                    w.set_strata_status(SharedString::from(line));
                                }
                            });
                        }
                    };
                    let strata_pid_before = overlay_backend::local_ai::running_strata_pid();
                    let outcome = if running_strata {
                        overlay_backend::local_ai::use_running_strata(&root)
                    } else if let Some(f) = &selected_config {
                        overlay_backend::local_ai::start_strata_at(&root, &f.dir, &f.config, &cancel, &on)
                    } else {
                        overlay_backend::local_ai::start_strata(&root, &cancel, &on)
                    };
                    let strata_pid_after = overlay_backend::local_ai::running_strata_pid();
                    let spawned_new_strata = !running_strata
                        && strata_pid_after.is_some()
                        && strata_pid_after != strata_pid_before;
                    strata_ready = outcome == overlay_backend::local_ai::StrataStart::Ready;
                    let mut save_notice = None;
                    if strata_ready {
                        let model = overlay_backend::local_ai::served_strata_model();
                        let stop_spawned_strata = {
                            let mut c = cfg_t.write();
                            if c.deep_lock
                                || !c.same_local_route(&before)
                                || cancel.load(std::sync::atomic::Ordering::Relaxed)
                            {
                                save_notice = Some(if ru {
                                    "За время запуска подключение изменилось. Текущий выбор сохранён."
                                } else {
                                    "The connection changed during startup. Your selection was kept."
                                });
                                true
                            } else if let Some(model) = model {
                                let mut next = c.clone();
                                if !overlay_backend::local_ai::is_managed_strata_config(&next) {
                                    next.ai_local_bearer.clear();
                                }
                                overlay_backend::local_ai::apply_strata_choice(&mut next, &model);
                                if running_strata {
                                    next.ai_local_ownership =
                                        overlay_backend::config::LocalServerOwnership::External;
                                }
                                next.ai_provider = "local".into();
                                if let Some(f) = &selected_config {
                                    next.ai_strata_dir = f.dir.to_string_lossy().into_owned();
                                    next.ai_strata_config =
                                        f.config.to_string_lossy().into_owned();
                                }
                                if overlay_backend::config::save(&next).is_ok() {
                                    overlay_backend::local_ai::set_adopted_strata(
                                        &next.ai_strata_dir,
                                        &next.ai_strata_config,
                                    );
                                    overlay_backend::ai::set_local_no_think(
                                        !next.ai_local_thinking,
                                    );
                                    *c = next;
                                    false
                                } else {
                                    save_notice = Some(if ru {
                                        "Не удалось сохранить подключение к Strata."
                                    } else {
                                        "Could not save the Strata connection."
                                    });
                                    true
                                }
                            } else {
                                save_notice = Some(if ru {
                                    "Strata не вернула ID модели."
                                } else {
                                    "Strata did not report a model ID."
                                });
                                true
                            }
                        };
                        if stop_spawned_strata {
                            if spawned_new_strata {
                                overlay_backend::local_ai::stop_strata();
                                // `start_strata_at` stopped the previously managed
                                // llama.cpp before launching Strata. When saving
                                // failed (or Strata reported no model) while the
                                // route stayed unchanged, restore the previous
                                // llama.cpp so config never points at a dead server.
                                if let Some(choice) = previous.filter(|_| {
                                    let c = cfg_t.read();
                                    !c.deep_lock
                                        && c.same_local_route(&before)
                                        && !cancel.load(std::sync::atomic::Ordering::Relaxed)
                                }) {
                                    let (back, children) =
                                        overlay_backend::local_ai::restart_llama_server(
                                            &root, choice,
                                        );
                                    let still_unchanged = {
                                        let c = cfg_t.read();
                                        !c.deep_lock && c.same_local_route(&before)
                                    };
                                    if still_unchanged
                                        && overlay_backend::local_ai::switch_has_ready_server(back)
                                    {
                                        started = children;
                                    } else {
                                        overlay_backend::local_ai::terminate_servers(children);
                                    }
                                }
                            }
                            strata_ready = overlay_backend::local_ai::strata_running();
                        }
                    } else if let Some(choice) = previous.filter(|_| {
                        let c = cfg_t.read();
                        !c.deep_lock && c.same_local_route(&before)
                    }) {
                        // Strata stopped llama.cpp before it failed: bring the
                        // previous model back.
                        let (back, children) =
                            overlay_backend::local_ai::restart_llama_server(&root, choice);
                        let still_unchanged = {
                            let c = cfg_t.read();
                            !c.deep_lock && c.same_local_route(&before)
                        };
                        if still_unchanged
                            && overlay_backend::local_ai::switch_has_ready_server(back)
                        {
                            started = children;
                        } else {
                            overlay_backend::local_ai::terminate_servers(children);
                        }
                    }
                    match (save_notice, outcome, ru) {
                        (Some(notice), _, _) => notice.to_owned(),
                        (None, overlay_backend::local_ai::StrataStart::Ready, true) => {
                            "Готово: работает Strata.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::Ready, false) => {
                            "Done: Strata is running.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::NotInstalled, true) => {
                            "Strata не установлена.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::NotInstalled, false) => {
                            "Strata is not installed.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::PortBusy, true) => {
                            "Порт :8090 занят другим процессом — Strata не запущена.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::PortBusy, false) => {
                            "Port :8090 is used by another program — Strata did not start."
                                .to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::Cancelled, true) => {
                            "Отменено.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::Cancelled, false) => {
                            "Cancelled.".to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::FailedToStart, true) => {
                            "Strata не запустилась. Подробности — в suflyor-server.log в папке Strata."
                                .to_string()
                        }
                        (None, overlay_backend::local_ai::StrataStart::FailedToStart, false) => {
                            "Strata did not start. Details are in suflyor-server.log in the Strata folder."
                                .to_string()
                        }
                    }
                } else {
                    let aborted_before_start = {
                        let c = cfg_t.read();
                        c.deep_lock
                            || !c.same_local_route(&before)
                            || cancel.load(std::sync::atomic::Ordering::Relaxed)
                    };
                    if aborted_before_start {
                        if ru {
                            "За время запуска подключение изменилось. Текущий выбор сохранён."
                                .to_string()
                        } else {
                            "The connection changed during startup. Your selection was kept."
                                .to_string()
                        }
                    } else {
                        let rollback = PreviousEngine::capture(&root, &before);
                        overlay_backend::local_ai::stop_strata();
                        let activate_answers = requested_choice.is_some();
                        let choice = requested_choice.unwrap_or_else(|| {
                            let mut target = cfg_t.read().clone();
                            target.ai_local_base_url =
                                overlay_backend::local_ai::LLAMA_BASE_URL.to_string();
                            target.ai_local_ownership =
                                overlay_backend::config::LocalServerOwnership::Managed;
                            overlay_backend::local_ai::repair_managed_model_state(
                                &mut target,
                                &root,
                            );
                            overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                                &target.ai_local_model,
                                target.ai_local_quality,
                                &target.ai_local_custom_gguf,
                                overlay_backend::local_ai::LocalContextPreset::from_config(
                                    &target.ai_local_context,
                                ),
                            )
                        });
                        let (outcome, children) =
                            overlay_backend::local_ai::restart_llama_server(&root, choice.clone());
                        let route_changed = {
                            let c = cfg_t.read();
                            c.deep_lock
                                || !c.same_local_route(&before)
                                || cancel.load(std::sync::atomic::Ordering::Relaxed)
                        };
                        if route_changed {
                            overlay_backend::local_ai::terminate_servers(children);
                            if ru {
                                "За время запуска подключение изменилось. Текущий выбор сохранён."
                                    .to_string()
                            } else {
                                "The connection changed during startup. Your selection was kept."
                                    .to_string()
                            }
                        } else {
                            // A cloud user chose this model, not an unrelated fallback.
                            // Keep their cloud route if only the fallback became ready.
                            let ready = overlay_backend::local_ai::switch_has_ready_server(outcome)
                                && (cfg_t.read().ai_provider == "local"
                                    || overlay_backend::local_ai::switch_commits_choice(outcome));
                            let mut failure = None;
                            if ready {
                                let choice = if outcome
                                    == overlay_backend::local_ai::ModelSwitch::FallbackStarted
                                {
                                    overlay_backend::local_ai::ManagedLlamaChoice::for_model(
                                        overlay_backend::local_ai::effective_managed_model(
                                            &root,
                                            overlay_backend::local_ai::ManagedModel::Fallback12B,
                                        ),
                                        choice.context,
                                    )
                                } else {
                                    choice
                                };
                                let result = {
                                    let mut live = cfg_t.write();
                                    let saved = save_activation(
                                        &mut live,
                                        &before,
                                        cancel.load(std::sync::atomic::Ordering::Relaxed),
                                        |c| {
                                            overlay_backend::local_ai::apply_llama_choice(c, &root, &choice);
                                            overlay_backend::local_ai::repair_managed_model_state_after_verification(c, &root);
                                            if activate_answers {
                                                c.ai_provider = "local".to_string();
                                            }
                                        },
                                        overlay_backend::config::save,
                                    );
                                    if saved.is_ok() && activate_answers {
                                        overlay_backend::ai::set_local_no_think(!live.ai_local_thinking);
                                    }
                                    saved
                                };
                                match result {
                                    Ok(()) => started = children,
                                    Err(error) => {
                                        started = children;
                                        failure = Some(rollback.reject_candidate(
                                            error,
                                            &root,
                                            &cfg_t,
                                            &before,
                                            &mut started,
                                            || drop(_ai_guard),
                                        ));
                                        strata_ready = overlay_backend::local_ai::strata_running();
                                    }
                                }
                            } else {
                                overlay_backend::local_ai::terminate_servers(children);
                            }
                            let status = match (ready, outcome, ru) {
                                (true, overlay_backend::local_ai::ModelSwitch::FallbackStarted, true) => "Выбранная модель не запустилась; работает резервная модель.".to_string(),
                                (true, overlay_backend::local_ai::ModelSwitch::FallbackStarted, false) => "The selected model did not start; the fallback model is running.".to_string(),
                                (true, _, true) => "Готово: работает встроенный движок.".to_string(),
                                (true, _, false) => "Done: the built-in engine is running.".to_string(),
                                (false, _, true) => {
                                    "Встроенный движок не запустился — проверьте установку локального AI."
                                        .to_string()
                                }
                                (false, _, false) => {
                                    "The built-in engine did not start — check the local AI install."
                                        .to_string()
                                }
                            };
                            failure.map_or(status, |error| error.message(ru).to_owned())
                        }
                    }
                };
                if !started.is_empty() {
                    let mut s = state_t.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_servers
                        .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                    s.local_ai_servers.extend(started);
                }
                let weak_done = weak_t.clone();
                let cfg_done = cfg_t.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_done.upgrade() {
                        w.set_strata_busy(false);
                        w.set_local_strata_job(-1);
                        w.set_model_switching(false);
                        catalogue::finish_activation();
                        super::populate_token_status(&w, &cfg_done);
                        w.set_strata_running(strata_ready);
                        if to_strata {
                            w.set_strata_status(SharedString::from(msg));
                        } else {
                            w.set_quality_status(SharedString::from(msg));
                        }
                        let c = cfg_done.read();
                        if c.ai_provider == "local" {
                            w.set_ai_provider_index(1);
                        }
                        refresh_local_engine_state(&w, &c);
                        refresh_local_context_controls(&w, &c);
                        // Stay on the panel of the engine the user asked for:
                        // its status line explains the outcome.
                        w.set_local_engine_index(if to_strata { 1 } else { 0 });
                    }
                    if let Some(o) = overlay_t.upgrade() {
                        o.set_active_stack(SharedString::from(active_stack_label(
                            &cfg_done.read(),
                        )));
                    }
                });
            });
        });
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod activation_tests {
    use super::{save_activation, ActivationFailure};
    use overlay_backend::config::{Config, LocalServerOwnership};

    #[test]
    fn failed_model_save_keeps_the_live_route_and_its_key() {
        let mut live = Config {
            ai_provider: "cloud".into(),
            ai_local_model: "previous".into(),
            ai_local_bearer: "fixture".into(),
            ai_local_ownership: LocalServerOwnership::External,
            ..Config::default()
        };
        let before = live.clone();
        let result = save_activation(
            &mut live,
            &before,
            false,
            |c| {
                c.ai_provider = "local".into();
                c.ai_local_model = "candidate".into();
                c.ai_local_bearer.clear();
                c.ai_local_ownership = LocalServerOwnership::Managed;
            },
            |next| {
                assert_eq!(next.ai_local_model, "candidate");
                anyhow::bail!("simulated write failure")
            },
        );
        assert_eq!(result, Err(ActivationFailure::Save));
        assert!(live.same_local_route(&before));
        assert_eq!(live.ai_local_bearer, "fixture");
    }

    #[test]
    fn stale_model_activation_never_writes_or_replaces_newer_settings() {
        let before = Config::default();
        for change in 0..4 {
            let mut live = before.clone();
            match change {
                0 => live.deep_lock = true,
                1 => live.ai_local_model = "newer".into(),
                2 => live.ai_local_context = "other".into(),
                _ => {}
            }
            let mut written = false;
            let result = save_activation(
                &mut live,
                &before,
                change == 3,
                |c| c.ai_local_model = "stale".into(),
                |_| {
                    written = true;
                    Ok(())
                },
            );
            assert_eq!(result, Err(ActivationFailure::Superseded));
            assert!(!written);
            assert_ne!(live.ai_local_model, "stale");
        }
        let mut live = before.clone();
        live.stealth_enabled = !before.stealth_enabled;
        let result = save_activation(
            &mut live,
            &before,
            false,
            |c| c.ai_local_model = "candidate".into(),
            |next| {
                assert_ne!(next.stealth_enabled, before.stealth_enabled);
                Ok(())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(live.ai_local_model, "candidate");
        assert_ne!(live.stealth_enabled, before.stealth_enabled);
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod p100_now_card_tests {
    use super::p100_now_card;
    use overlay_backend::guided_setup::p100::LiveState;

    #[test]
    fn p100_now_card_never_shows_stale_model_when_offline_or_unchecked() {
        let (title, state, notice) = p100_now_card(&LiveState::Unchecked, false, true);
        assert_eq!(title, "Модель ещё не выбрана");
        assert_eq!(state, 4);
        assert!(notice.is_empty());

        let (title, state, notice) = p100_now_card(&LiveState::Unchecked, true, false);
        assert_eq!(title, "Ninitux AI");
        assert_eq!(state, 0);
        assert!(notice.is_empty());

        let (title, state, notice) = p100_now_card(&LiveState::Unavailable, true, true);
        assert_eq!(title, "Ninitux AI");
        assert_eq!(state, 3);
        assert!(notice.contains("недоступна"));

        let (title, state, notice) = p100_now_card(
            &LiveState::Available {
                model: "ninitux-ai".into(),
            },
            true,
            false,
        );
        assert_eq!(title, "ninitux-ai");
        assert_eq!(state, 1);
        assert!(notice.is_empty());

        let (title, state, notice) = p100_now_card(
            &LiveState::Busy {
                model: String::new(),
            },
            true,
            false,
        );
        assert_eq!(title, "Ninitux AI");
        assert_eq!(state, 6);
        assert!(notice.contains("busy"));
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
enum MacFoundAction {
    Server {
        base_url: String,
        model: String,
        models: std::sync::Arc<Vec<String>>,
    },
    Auth {
        base_url: String,
    },
}

#[cfg(target_os = "macos")]
static MACOS_SEARCH_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "macos")]
static MACOS_DISK_WEIGHT_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(target_os = "macos")]
static MACOS_FOUND_ACTIONS: std::sync::Mutex<Vec<MacFoundAction>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "macos")]
pub(crate) fn refresh_macos_found_models(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
) {
    let count = MACOS_DISK_WEIGHT_COUNT.load(std::sync::atomic::Ordering::Relaxed);
    show_found_models_macos(win, cfg, count);
}

#[cfg(target_os = "macos")]
fn show_found_models_macos(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
    disk_weight_count: usize,
) {
    let ru = cfg.ui_is_ru();
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    for server in listed_servers() {
        let name = if server.name.is_empty() {
            if ru {
                "Совместимый сервер"
            } else {
                "Compatible server"
            }
            .to_string()
        } else {
            server.name.clone()
        };
        let detail = if ru {
            format!("{name} · уже запущен · порт {}", server.port)
        } else {
            format!("{name} · already running · port {}", server.port)
        };
        let shared_models = std::sync::Arc::new(
            server
                .models
                .iter()
                .take(overlay_backend::local_ai::MAX_MODELS_PER_SERVER)
                .cloned()
                .collect::<Vec<_>>(),
        );
        let mut seen = std::collections::HashSet::new();
        for model in shared_models.iter() {
            if model.trim().is_empty() || !seen.insert(model.as_str()) {
                continue;
            }
            let current = cfg.ai_provider == "local"
                && server.is_current(&cfg.ai_local_base_url, model)
                && cfg.ai_local_model == *model;
            let display_title = overlay_backend::local_ai::safe_model_display_name(model);
            rows.push(super::FoundModel {
                title: SharedString::from(display_title),
                detail: SharedString::from(detail.clone()),
                kind: 0,
                active: current,
            });
            actions.push(MacFoundAction::Server {
                base_url: server.base_url.clone(),
                model: model.clone(),
                models: shared_models.clone(),
            });
        }
    }
    for auth in listed_auth_servers() {
        let name = if auth.name.is_empty() {
            if ru {
                "Совместимый сервер"
            } else {
                "Compatible server"
            }
            .to_string()
        } else {
            auth.name.clone()
        };
        rows.push(super::FoundModel {
            title: SharedString::from(format!(
                "{name} · {} {}",
                if ru { "порт" } else { "port" },
                auth.port
            )),
            detail: SharedString::from(if ru {
                "Сервер требует ключ доступа"
            } else {
                "Server requires an API key"
            }),
            kind: 2,
            active: false,
        });
        actions.push(MacFoundAction::Auth {
            base_url: auth.base_url,
        });
    }
    let rows_empty = rows.is_empty();
    *MACOS_FOUND_ACTIONS
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = actions;
    win.set_found_models(ModelRc::new(VecModel::from(rows)));
    let note = if rows_empty {
        if disk_weight_count > 0 {
            if ru {
                format!(
                    "Запущенных серверов не найдено (на диске найдено локальных весов: {disk_weight_count}). Запустите движок (Ollama, LM Studio, MLX и др.) и повторите поиск."
                )
            } else {
                format!(
                    "No running servers found ({disk_weight_count} local model files/folders found on disk). Start your server (Ollama, LM Studio, MLX, etc.) and search again."
                )
            }
        } else if discovery_incomplete() {
            if ru {
                "Запущенных серверов на стандартных портах не найдено; полный список локальных портов недоступен. Укажите адрес вручную ниже."
            } else {
                "No running servers found on standard ports; full local port listing was unavailable. Enter a custom address below."
            }
            .to_string()
        } else if ru {
            "На этом Mac не найдено запущенных серверов моделей.".to_string()
        } else {
            "No running model servers found on this Mac.".to_string()
        }
    } else if discovery_incomplete() {
        if ru {
            "Не удалось прочитать список всех локальных портов — проверены стандартные порты. Если сервер на другом порту, укажите его адрес ниже."
        } else {
            "Could not read all local listening ports — checked standard ports. For a custom port, enter its address below."
        }
        .to_string()
    } else {
        String::new()
    };
    win.set_found_models_note(SharedString::from(note));
}

#[cfg(target_os = "macos")]
pub(crate) fn search_found_models_macos(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) {
    use std::sync::atomic::Ordering;
    let request = MACOS_SEARCH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = begin_discovery_cancel_token();
    win.set_found_models_searching(true);
    let weak = win.as_weak();
    let cfg_t = cfg.clone();
    std::thread::spawn(move || {
        let report = overlay_backend::local_ai::discover_running_servers(Some(&cancel));
        if cancel.load(Ordering::Relaxed) || report.cancelled {
            let _ = slint::invoke_from_event_loop(move || {
                if MACOS_SEARCH_GENERATION.load(Ordering::SeqCst) == request {
                    if let Some(w) = weak.upgrade() {
                        w.set_found_models_searching(false);
                    }
                }
            });
            return;
        }
        let root = overlay_backend::local_ai::default_root();
        let library =
            overlay_backend::paths::configured_model_storage_root().unwrap_or_else(|| root.clone());
        let Some(disk) = overlay_backend::local_ai::scan_local_model_directories_cancellable(
            &library,
            &root,
            Some(&cancel),
        ) else {
            let _ = slint::invoke_from_event_loop(move || {
                if MACOS_SEARCH_GENERATION.load(Ordering::SeqCst) == request {
                    if let Some(w) = weak.upgrade() {
                        w.set_found_models_searching(false);
                    }
                }
            });
            return;
        };
        let disk_weight_count = disk.ggufs.len() + disk.mlx_dirs.len();
        let scan_incomplete = report.scan_incomplete || report.timed_out;
        let cancel_ui = cancel.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if cancel_ui.load(Ordering::Relaxed)
                || MACOS_SEARCH_GENERATION.load(Ordering::SeqCst) != request
            {
                return;
            }
            *FOUND_SERVERS.lock().unwrap_or_else(|p| p.into_inner()) = report.servers;
            *FOUND_AUTH_SERVERS.lock().unwrap_or_else(|p| p.into_inner()) = report.auth_required;
            DISCOVERY_INCOMPLETE.store(scan_incomplete, Ordering::Relaxed);
            MACOS_DISK_WEIGHT_COUNT.store(disk_weight_count, Ordering::Relaxed);
            w.set_found_models_searching(false);
            let c = cfg_t.read();
            show_found_models_macos(&w, &c, disk_weight_count);
        });
    });
}

#[cfg(target_os = "macos")]
pub(crate) fn wire_macos_local_discovery(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
) {
    {
        let weak = win.as_weak();
        let weak_cancel = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_found_models_search(move || {
            if let Some(w) = weak.upgrade() {
                search_found_models_macos(&w, &cfg_c);
            }
        });
        win.on_found_models_cancel(move || {
            cancel_active_discovery(weak_cancel.upgrade().as_ref());
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        let overlay = overlay_weak.clone();
        win.on_found_model_use(move |index| {
            let Some(w) = weak.upgrade() else { return };
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let Some(action) = MACOS_FOUND_ACTIONS
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(index)
                .cloned()
            else {
                return;
            };
            match action {
                MacFoundAction::Auth { base_url } => {
                    super::settings_ai::clear_macos_local_draft();
                    let ru = cfg_c.read().ui_is_ru();
                    w.set_ai_local_base_url_input(SharedString::from(base_url));
                    w.set_ai_local_bearer_input(SharedString::default());
                    w.set_ai_local_models(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
                    w.set_ai_local_model_index(-1);
                    w.set_ai_local_test_result(SharedString::from(if ru {
                        "Укажите ключ доступа к этому серверу ниже и нажмите «Загрузить модели»."
                    } else {
                        "Enter the API key for this server below, then press Load models."
                    }));
                }
                MacFoundAction::Server {
                    base_url,
                    model,
                    models,
                } => {
                    super::settings_ai::verify_and_apply_macos_local(
                        &w,
                        &cfg_c,
                        &overlay,
                        &base_url,
                        &model,
                        ("", None),
                        Some(models),
                    );
                }
            }
        });
    }
}
