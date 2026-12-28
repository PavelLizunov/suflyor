//! Vision (screenshot) Settings tab: provider switch + field saves + live test
//! (P1 of `docs/overlay-host-gaps-and-next-checks.md` — splitting the
//! `settings_controller.rs` god-function by domain, the same way Phase 2's
//! `diagnostics.rs` was extracted).
//!
//! This module owns the V4 "vision channel" wiring previously inlined in
//! `open_settings`: the provider dropdown (`on_vision_provider_changed`), the
//! phonetics toggle, the cloud + local field saves (base_url / bearer / model),
//! and the `on_vision_test_clicked` connection test. The form saves its
//! connection in one write, keeping keys bound to their original server.
//!
//! SECURITY: the vision test-result tile keeps generic messages so
//! no `base_url` / LAN IP leaks into a screen-shared Settings window. The
//! endpoint resolves via `cfg.vision_endpoint()` exactly as before.
use super::{ComponentHandle, SettingsWindow, SharedString};
use slint::Model;

/// The direct API profile that "Same as the answer model" stands for when the
/// answers go through OpenAI or Anthropic. The Vision entries for those APIs
/// already reuse the key, address and model from AI providers, so choosing
/// "same" saves that entry instead of asking for the connection again.
pub(crate) fn same_choice_direct_provider(
    c: &overlay_backend::config::Config,
) -> Option<&'static str> {
    match c.ai_provider.as_str() {
        "openai" => Some("openai"),
        "anthropic" => Some("anthropic"),
        _ => None,
    }
}

/// Whether "Same as the answer model" can be chosen for screenshots.
pub(crate) fn same_choice_available(c: &overlay_backend::config::Config) -> bool {
    c.same_text_model_accepts_images_declared() || same_choice_direct_provider(c).is_some()
}

pub(crate) fn vision_provider_index_from_id(provider: &str) -> i32 {
    match provider {
        "off" => 0,
        "same" => 1,
        "cloud" => 2,
        "local" => 3,
        "openai" => 4,
        "anthropic" => 5,
        "codex" if !cfg!(target_os = "macos") => 6,
        "codex" => -1,
        "p100" if !cfg!(target_os = "macos") => 7,
        "mlx" if cfg!(target_os = "macos") => 6,
        _ => 0,
    }
}

// Read the address, model and key as one draft. A blank address inherits
// the text server, so compare the effective destinations before reusing a key.
fn vision_draft(
    cfg: &overlay_backend::config::Config,
    local: bool,
    address: &str,
    model: &str,
    key: &str,
) -> anyhow::Result<overlay_backend::config::Config> {
    let mut next = cfg.clone();
    let (url, model_id, bearer, fallback) = if local {
        (
            &mut next.vision_local_base_url,
            &mut next.vision_local_model,
            &mut next.vision_local_bearer,
            &next.ai_local_base_url,
        )
    } else {
        (
            &mut next.vision_base_url,
            &mut next.vision_model,
            &mut next.vision_bearer,
            &next.ai_base_url,
        )
    };
    let target = |v: &str| {
        overlay_backend::ai::normalize_compatible_base_url(if v.trim().is_empty() {
            fallback.as_str()
        } else {
            v
        })
    };
    let destination = target(address)?;
    if !key.trim().is_empty() {
        *bearer = key.trim().to_owned();
    } else if target(url).ok().as_ref() != Some(&destination) {
        bearer.clear();
    }
    *url = address.trim().to_owned();
    *model_id = model.trim().to_owned();
    Ok(next)
}

pub(super) fn save_vision_form(
    cfg: &mut overlay_backend::config::Config,
    local: bool,
    address: &str,
    model: &str,
    key: &str,
    save: impl FnOnce(&overlay_backend::config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let next = vision_draft(cfg, local, address, model, key)?;
    save(&next)?;
    *cfg = next;
    Ok(())
}

fn vision_inputs(w: &SettingsWindow, local: bool) -> (SharedString, SharedString, SharedString) {
    if local {
        (
            w.get_vision_local_base_url_input(),
            w.get_vision_local_model_input(),
            w.get_vision_local_bearer_input(),
        )
    } else {
        (
            w.get_vision_base_url_input(),
            w.get_vision_model_input(),
            w.get_vision_bearer_input(),
        )
    }
}

fn vision_test_endpoint(
    w: &SettingsWindow,
    cfg: &overlay_backend::config::Config,
) -> anyhow::Result<Option<overlay_backend::ai::AiEndpoint>> {
    let provider = w.get_vision_provider_index();
    anyhow::ensure!(
        provider == vision_provider_index_from_id(&cfg.vision_provider),
        "selection changed"
    );
    if cfg!(target_os = "macos") && provider == 6 {
        anyhow::ensure!(
            super::settings_ai::MlxRole::Vision(w.get_mlx_vision_model_index()).enabled(cfg),
            "selection changed"
        );
    }
    if !matches!(provider, 2 | 3) {
        return Ok(cfg.vision_endpoint());
    }
    let local = provider == 3;
    let (address, model, key) = vision_inputs(w, local);
    let draft = vision_draft(cfg, local, address.as_str(), model.as_str(), key.as_str())?;
    Ok(draft.vision_endpoint())
}

fn save_vision_inputs(
    w: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    local: bool,
    address: &str,
) {
    let (draft_url, model, key) = vision_inputs(w, local);
    if draft_url.as_str() != address {
        return;
    }
    let saved = save_vision_form(
        &mut cfg.write(),
        local,
        address,
        model.as_str(),
        key.as_str(),
        overlay_backend::config::save,
    );
    if saved.is_err() {
        w.set_vision_test_result(
            if cfg.read().ui_is_ru() {
                "Не удалось сохранить подключение. Проверьте адрес сервера."
            } else {
                "Could not save the connection. Check the server address."
            }
            .into(),
        );
        return;
    }
    if local {
        w.set_vision_local_bearer_input(SharedString::default());
    } else {
        w.set_vision_bearer_input(SharedString::default());
    }
    w.set_vision_test_result(SharedString::default());
    super::settings_ai::invalidate_pending_server(w);
}

/// Wire the screenshot provider, server editor and connection test.
pub(crate) fn wire_vision_settings(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) {
    // ===== V4 — vision (screenshot) channel: provider switch + field saves + test =====
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_vision_provider_changed(move |idx| {
            if let Some(w) = weak.upgrade() {
                w.set_vision_test_result(SharedString::default());
                super::settings_ai::refresh_mlx_activity(&w, &cfg_c.read());
            }
            // Selecting the catalog entry does not start or route to MLX. The
            // explicit Vision enable button owns that state change.
            if cfg!(target_os = "macos") && idx == 6 {
                return;
            }
            if idx == 1 {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                if !window.get_vision_same_available() {
                    let current = cfg_c.read().vision_provider.clone();
                    window.set_vision_provider_index(vision_provider_index_from_id(&current));
                    return;
                }
            }
            let direct_same = (idx == 1)
                .then(|| same_choice_direct_provider(&cfg_c.read()))
                .flatten();
            let provider = direct_same.unwrap_or(match idx {
                0 => "off",
                1 => "same",
                2 => "cloud",
                3 => "local",
                4 => "openai",
                5 => "anthropic",
                6 => "codex",
                7 if !cfg!(target_os = "macos") => "p100",
                _ => "off",
            });
            let (leaving_mlx, text_uses_mlx) = {
                let current = cfg_c.read();
                (
                    current.vision_provider == "mlx",
                    current.ai_provider == "mlx",
                )
            };
            let retiring_mlx = if leaving_mlx && !text_uses_mlx {
                let Some(generation) = overlay_backend::mlx_runtime::idle_generation() else {
                    if let Some(window) = weak.upgrade() {
                        window.set_vision_provider_index(6);
                    }
                    return;
                };
                Some(generation)
            } else {
                None
            };
            let (saved_provider, snap) = {
                let mut c = cfg_c.write();
                if provider == "p100" && c.p100_vision_endpoint().is_none() {
                    if let Some(w) = weak.upgrade() {
                        w.set_vision_provider_index(vision_provider_index_from_id(
                            &c.vision_provider,
                        ));
                        w.set_vision_test_result(
                            if c.ui_is_ru() {
                                "Сначала подключите Ninitux AI для ответов."
                            } else {
                                "Connect Ninitux AI for answers first."
                            }
                            .into(),
                        );
                    }
                    return;
                }
                let mut next = c.clone();
                next.vision_provider = provider.to_string();
                if provider == "same" && c.ai_provider == "codex" {
                    next.codex_vision_model = c.codex_model.clone();
                }
                // Re-apply the selected model's projector invariant so choosing
                // "same" cannot route F8 to a managed text-only server.
                overlay_backend::local_ai::repair_managed_model_state(
                    &mut next,
                    &overlay_backend::local_ai::default_root(),
                );
                if overlay_backend::config::save(&next).is_err() {
                    if let Some(w) = weak.upgrade() {
                        w.set_vision_provider_index(vision_provider_index_from_id(
                            &c.vision_provider,
                        ));
                        w.set_vision_test_result(
                            if c.ui_is_ru() {
                                "Не удалось сохранить выбор модели."
                            } else {
                                "Could not save the model selection."
                            }
                            .into(),
                        );
                    }
                    return;
                }
                *c = next;
                (c.vision_provider.clone(), c.clone())
            };
            if let Some(generation) = retiring_mlx {
                super::stop_unused_mlx(cfg_c.clone(), generation);
            }
            if let Some(w) = weak.upgrade() {
                super::settings_ai::invalidate_pending_server(&w);
                super::settings_ai::refresh_mlx_activity(&w, &snap);
                if saved_provider != provider || direct_same.is_some() {
                    w.set_vision_provider_index(vision_provider_index_from_id(&saved_provider));
                }
                if !w.get_openai_draft_dirty() {
                    w.set_openai_use_for_vision(
                        snap.vision_provider == "openai" || snap.vision_is_unconfigured_factory(),
                    );
                }
                if !w.get_anthropic_draft_dirty() {
                    w.set_anthropic_use_for_vision(
                        snap.vision_provider == "anthropic"
                            || snap.vision_is_unconfigured_factory(),
                    );
                }
                if !w.get_codex_draft_dirty() {
                    let verified = w.get_codex_catalog_verified();
                    let accepts = w.get_codex_model_accepts_images();
                    let selected_model = if w.get_codex_model_index() >= 0 {
                        w.get_codex_model_ids()
                            .row_data(w.get_codex_model_index() as usize)
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| snap.codex_model.clone())
                    } else {
                        snap.codex_model.clone()
                    };
                    w.set_codex_use_for_vision(super::settings_ai::codex_suggested_vision_for_ui(
                        &snap,
                        &selected_model,
                        verified,
                        accepts,
                    ));
                }
                w.set_server_vision(
                    snap.vision_provider == "same"
                        && ((w.get_model_source_page() == 2 && snap.ai_cloud_vision)
                            || (w.get_model_source_page() != 2 && snap.ai_local_vision)),
                );
            }
            if saved_provider == "codex" {
                super::settings_ai::refresh_codex_account_status(weak.clone(), cfg_c.clone());
            }
            diag!("vision_provider -> {saved_provider}");
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_vision_phonetics_changed(move |on| {
            let mut c = cfg_c.write();
            c.vision_phonetics = on;
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] vision_phonetics save failed: {e:#}");
                return;
            }
            diag!("vision_phonetics -> {on}");
        });
    }
    {
        let cfg_c = cfg.clone();
        // v0.11.0 — Test Practice toggle for plain F8 (study / self-check).
        win.on_vision_test_practice_changed(move |on| {
            let mut c = cfg_c.write();
            c.vision_test_practice = on;
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] vision_test_practice save failed: {e:#}");
                return;
            }
            diag!("vision_test_practice -> {on}");
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_vision_base_url_save(move |v| {
            if let Some(w) = weak.upgrade() {
                save_vision_inputs(&w, &cfg_c, false, v.as_str());
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_vision_local_base_url_save(move |v| {
            if let Some(w) = weak.upgrade() {
                save_vision_inputs(&w, &cfg_c, true, v.as_str());
            }
        });
    }
    {
        // Vision connection test — resolve the vision endpoint, then send the
        // SYNTHETIC test image (never the user's screen) so this actually
        // exercises the IMAGE path, not just text reachability. Off-thread so the
        // HTTP round-trip can't freeze the UI.
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        win.on_vision_test_clicked(move || {
            use std::sync::atomic::Ordering;
            let Some(w) = weak.upgrade() else { return };
            let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
            let (endpoint, ui_is_ru) = {
                let c = cfg_c.read();
                (vision_test_endpoint(&w, &c), c.ui_is_ru())
            };
            let Ok(ep) = endpoint else {
                let mlx = cfg!(target_os = "macos") && w.get_vision_provider_index() == 6;
                w.set_vision_test_result(SharedString::from(match (mlx, ui_is_ru) {
                    (true, true) => "Сначала включите выбранную модель для снимков экрана.",
                    (true, false) => "Enable the selected screenshot model first.",
                    (false, true) => "Проверьте адрес сервера и выбранную модель.",
                    (false, false) => "Check the server address and selected model.",
                }));
                return;
            };
            let Some(ep) = ep else {
                w.set_vision_test_result(SharedString::from(if ui_is_ru {
                    "Анализ скриншотов выключен"
                } else {
                    "Screenshot analysis is off"
                }));
                return;
            };
            let checking = if ui_is_ru {
                "Проверка…"
            } else {
                "Checking…"
            };
            w.set_vision_test_result(SharedString::from(checking));
            let weak_res = w.as_weak();
            let attempts = attempts.clone();
            let shared = cfg_c.clone();
            std::thread::spawn(move || {
                let msg = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::vision::test_connection_endpoint(
                            ep.clone(),
                        )) {
                            Ok(_) => {
                                if ui_is_ru {
                                    "Подключение работает".to_string()
                                } else {
                                    "Connection works".to_string()
                                }
                            }
                            Err(e) => {
                                let chain = format!("{e:#}");
                                if overlay_backend::deep_lock::is_blocked_error(&chain) {
                                    overlay_backend::deep_lock::blocked_notice(ui_is_ru).to_string()
                                } else {
                                    super::status_copy::connection_failed(ui_is_ru, &chain)
                                }
                            }
                        }
                    }
                    Err(_) => if ui_is_ru {
                        "Не удалось запустить проверку"
                    } else {
                        "Could not start the check"
                    }
                    .to_string(),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_res.upgrade() {
                        super::settings_ai::refresh_mlx_activity(&w, &shared.read());
                        if attempts.load(Ordering::Relaxed) != attempt
                            || w.get_vision_test_result().as_str() != checking
                        {
                            return;
                        }
                        let current = vision_test_endpoint(&w, &shared.read()).ok().flatten();
                        if current.as_ref() == Some(&ep) {
                            w.set_vision_test_result(SharedString::from(msg));
                        } else {
                            w.set_vision_test_result(SharedString::default());
                        }
                    }
                });
            });
        });
    }

    // ===== OCR engine (Tesseract) — download-on-demand install button =====
    // Mirrors the voice installer: download + SHA-verify + extract on a worker
    // thread (the ~53 MB engine is NOT bundled). On success the OCR path
    // (Shift+Alt+2 / Ctrl+F8) starts using Tesseract instead of the VLM.
    #[cfg(windows)]
    {
        let weak = win.as_weak();
        win.on_ocr_install_clicked(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if w.get_ocr_installing() || super::settings_controller::inline_install_running(&w, 4) {
                return;
            }
            w.set_ocr_installing(true);
            w.set_ocr_install_phase(1); // preparing
            let weak_done = w.as_weak();
            std::thread::spawn(move || {
                let weak_cb = weak_done.clone();
                let on = move |p: overlay_backend::ocr_install::OcrProgress| {
                    use overlay_backend::ocr_install::OcrProgress;
                    // Semantic variant → phase int; the .slint renders the
                    // localized text via @tr (no label needed for OCR).
                    let phase: i32 = match p {
                        OcrProgress::Downloading => 2,
                        OcrProgress::Verifying => 3,
                        OcrProgress::Unpacking => 4,
                        OcrProgress::AlreadyInstalled => 5,
                        OcrProgress::Installed => 6,
                    };
                    let weak_in = weak_cb.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_in.upgrade() {
                            w.set_ocr_install_phase(phase);
                        }
                    });
                };
                let result = overlay_backend::ocr_install::install(&on);
                if let Err(e) = &result {
                    diag!("[overlay-host] OCR install failed: {e:#}");
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_done.upgrade() else {
                        return;
                    };
                    w.set_ocr_installing(false);
                    if result.is_err() {
                        w.set_ocr_install_phase(8); // generic failure
                    } else {
                        // Final phase was set by install() via the progress
                        // callback; just flip the installed flag so the button
                        // disappears.
                        w.set_ocr_installed(true);
                    }
                });
            });
        });
    }

    {
        let weak = win.as_weak();
        win.on_diar_engine_selected(move |use_nemotron| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_diar_installing() {
                return;
            }
            let engine = overlay_backend::diarize::DiarEngine::from_id(if use_nemotron {
                "nemotron3"
            } else {
                "pyannote"
            });
            if let Err(error) = overlay_backend::diarize::save_engine(engine) {
                log::warn!("diarization preference: {error}");
                return;
            }
            w.set_diar_use_nemotron(engine == overlay_backend::diarize::DiarEngine::Nemotron3);
            w.set_diar_models_installed(overlay_backend::diarize::engine_ready(engine));
            w.set_diar_install_status(SharedString::default());
        });
    }
    // Legacy and Nemotron use the same progress events. Resolve the display
    // language on delivery so an open Settings window can change language.
    {
        let weak = win.as_weak();
        win.on_diar_install_clicked(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if w.get_diar_installing() {
                return;
            }
            let engine =
                overlay_backend::diarize::DiarEngine::from_id(if w.get_diar_use_nemotron() {
                    "nemotron3"
                } else {
                    "pyannote"
                });
            w.set_diar_installing(true);
            w.set_diar_install_status(diar_progress(None, w.get_ui_language_index() == 0).into());
            let weak_done = w.as_weak();
            std::thread::spawn(move || {
                let weak_cb = weak_done.clone();
                let on = move |p: overlay_backend::diar_install::DiarProgress| {
                    let weak_in = weak_cb.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_in.upgrade() {
                            if w.get_diar_installing() {
                                w.set_diar_install_status(
                                    diar_progress(Some(&p), w.get_ui_language_index() == 0).into(),
                                );
                            }
                        }
                    });
                };
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let result = overlay_backend::diarize::install_engine(engine, &cancel, &on);
                if let Err(e) = &result {
                    diag!("[overlay-host] diarization models install failed: {e:#}");
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_done.upgrade() else {
                        return;
                    };
                    w.set_diar_installing(false);
                    let ready = overlay_backend::diarize::engine_ready(engine);
                    w.set_diar_models_installed(ready);
                    if result.is_err() || !ready {
                        w.set_diar_install_status(
                            diar_install_failed(w.get_ui_language_index() == 0).into(),
                        );
                    } else {
                        // The translated confirmation is shown once the files are ready.
                        w.set_diar_install_status(SharedString::default());
                    }
                });
            });
        });
    }
}

fn diar_progress(
    progress: Option<&overlay_backend::diar_install::DiarProgress>,
    ru: bool,
) -> String {
    use overlay_backend::diar_install::DiarProgress::*;
    let model = |label: &str| match (label, ru) {
        ("Сегментация речи", true) => "сегментация речи",
        ("Сегментация речи", false) => "speech segmentation",
        ("Голосовые эмбеддинги", true) => "различение голосов",
        ("Голосовые эмбеддинги", false) => "voice identification",
        ("Nemotron-3-Diarization", _) => "Nemotron-3-Diarization",
        ("Nemotron runtime", true) => "компоненты Nemotron",
        ("Nemotron runtime", false) => "Nemotron runtime",
        (_, true) => "модель",
        (_, false) => "model",
    };
    match (progress, ru) {
        (None, true) => "Подготовка…".into(),
        (None, false) => "Preparing…".into(),
        (Some(AlreadyInstalled(label)), true) => format!("Уже установлено — {}", model(label)),
        (Some(AlreadyInstalled(label)), false) => format!("Already installed — {}", model(label)),
        (Some(Downloading(label)), true) => format!("Скачивание — {}…", model(label)),
        (Some(Downloading(label)), false) => format!("Downloading {}…", model(label)),
        (Some(Verifying(label)), true) => format!("Проверка — {}…", model(label)),
        (Some(Verifying(label)), false) => format!("Verifying {}…", model(label)),
        (Some(Unpacking(label)), true) => format!("Распаковка — {}…", model(label)),
        (Some(Unpacking(label)), false) => format!("Unpacking {}…", model(label)),
        (Some(ModelFailed(label)), true) => format!("Ошибка установки — {}", model(label)),
        (Some(ModelFailed(label)), false) => format!("Could not install {}", model(label)),
        (Some(AllInstalled), true) => "Завершение установки…".into(),
        (Some(AllInstalled), false) => "Finishing installation…".into(),
    }
}

fn diar_install_failed(ru: bool) -> &'static str {
    if ru {
        "Не удалось установить модели. Проверьте подключение и свободное место на диске, затем повторите попытку."
    } else {
        "Could not install the models. Check your connection and free disk space, then try again."
    }
}

#[cfg(test)]
mod tests {
    use super::{
        same_choice_available, same_choice_direct_provider, vision_provider_index_from_id,
    };

    #[test]
    fn speaker_model_progress_follows_the_current_ui_language() {
        use overlay_backend::diar_install::DiarProgress::*;
        assert_eq!(super::diar_progress(None, false), "Preparing…");
        assert_eq!(super::diar_progress(None, true), "Подготовка…");
        for event in [
            AlreadyInstalled("Сегментация речи".into()),
            Downloading("Голосовые эмбеддинги".into()),
            Verifying("Nemotron-3-Diarization".into()),
            Unpacking("Nemotron runtime".into()),
            ModelFailed("Голосовые эмбеддинги".into()),
            AllInstalled,
        ] {
            let en = super::diar_progress(Some(&event), false);
            let ru = super::diar_progress(Some(&event), true);
            assert!(!en.is_empty());
            assert!(!en.chars().any(|ch| ('А'..='я').contains(&ch)));
            assert!(ru.chars().any(|ch| ('А'..='я').contains(&ch)));
            let failed = matches!(event, ModelFailed(_));
            assert_eq!(en.starts_with("Could not install"), failed);
            assert_eq!(ru.starts_with("Ошибка установки"), failed);
        }
        assert!(super::diar_install_failed(true).contains("Не удалось"));
        assert!(super::diar_install_failed(false).contains("Could not install"));
    }

    #[test]
    fn same_choice_reuses_the_direct_api_profile() {
        let mut c = overlay_backend::config::Config::defaults();
        c.ai_provider = "openai".into();
        assert_eq!(same_choice_direct_provider(&c), Some("openai"));
        assert!(same_choice_available(&c));
        c.ai_provider = "anthropic".into();
        assert_eq!(same_choice_direct_provider(&c), Some("anthropic"));
        c.ai_provider = "cloud".into();
        assert_eq!(same_choice_direct_provider(&c), None);
        assert!(!same_choice_available(&c));
        c.ai_provider = "local".into();
        c.ai_local_vision = true;
        assert_eq!(same_choice_direct_provider(&c), None);
        assert!(same_choice_available(&c));
    }

    #[test]
    fn vision_provider_ids_match_the_shared_settings_catalog() {
        assert_eq!(vision_provider_index_from_id("off"), 0);
        assert_eq!(vision_provider_index_from_id("same"), 1);
        assert_eq!(vision_provider_index_from_id("cloud"), 2);
        assert_eq!(vision_provider_index_from_id("local"), 3);
        assert_eq!(vision_provider_index_from_id("openai"), 4);
        assert_eq!(vision_provider_index_from_id("anthropic"), 5);
        assert_eq!(
            vision_provider_index_from_id("codex"),
            if cfg!(target_os = "macos") { -1 } else { 6 }
        );
        assert_eq!(vision_provider_index_from_id("retired-provider"), 0);
    }

    #[test]
    fn screenshot_probe_uses_the_unsaved_server_without_mutating_the_saved_one(
    ) -> anyhow::Result<()> {
        let a = "http://127.0.0.1:19889/v1";
        let b = "http://127.0.0.1:19890/v1";
        for local in [true, false] {
            let saved = overlay_backend::config::Config {
                vision_provider: if local { "local" } else { "cloud" }.into(),
                vision_base_url: a.into(),
                vision_local_base_url: a.into(),
                vision_bearer: "first".into(),
                vision_local_bearer: "first".into(),
                ..Default::default()
            };
            let first = saved.vision_endpoint();
            for (key, expected) in [("", ""), ("second", "second")] {
                let draft = super::vision_draft(&saved, local, b, "probe", key)?;
                let endpoint = draft
                    .vision_endpoint()
                    .ok_or_else(|| anyhow::anyhow!("missing test endpoint"))?;
                assert_eq!(endpoint.model, "probe");
                assert_eq!(endpoint.base_url, b);
                assert_eq!(endpoint.bearer, expected);
                assert!(Some(endpoint) != first);
                assert!(saved.vision_endpoint() == first);
            }
            assert!(super::vision_draft(&saved, local, "invalid", "probe", "").is_err());
        }
        Ok(())
    }

    #[test]
    fn vision_form_never_moves_the_old_key_or_publishes_a_failed_save() {
        let a = "https://a.invalid/v1";
        let b = "https://b.invalid/v1";
        for local in [true, false] {
            let mut cfg = overlay_backend::config::Config {
                ai_local_base_url: b.into(),
                ai_base_url: b.into(),
                vision_provider: if local { "local" } else { "cloud" }.into(),
                vision_base_url: a.into(),
                vision_local_base_url: a.into(),
                vision_bearer: "a-key".into(),
                vision_local_bearer: "a-key".into(),
                ..Default::default()
            };
            let selected = |cfg: &overlay_backend::config::Config| {
                cfg.vision_endpoint()
                    .map(|e| (e.base_url, e.bearer, e.model))
            };
            let before = selected(&cfg);
            assert!(
                super::save_vision_form(&mut cfg, local, b, "new", "b-key", |_| {
                    anyhow::bail!("save failed")
                })
                .is_err()
            );
            assert_eq!(selected(&cfg), before);

            let save = |cfg: &mut overlay_backend::config::Config, url: &str, key: &str| {
                assert!(super::save_vision_form(cfg, local, url, "new", key, |_| Ok(())).is_ok());
                cfg.vision_endpoint().map(|e| e.bearer)
            };
            assert_eq!(
                save(&mut cfg, "https://a.invalid/v1/", ""),
                Some("a-key".into())
            );
            assert_eq!(save(&mut cfg, "", ""), Some(String::new()));
            assert_eq!(save(&mut cfg, b, "b-key"), Some("b-key".into()));
            assert_eq!(save(&mut cfg, "", ""), Some("b-key".into()));
            assert_eq!(save(&mut cfg, a, ""), Some(String::new()));
            assert_eq!(save(&mut cfg, b, "new-b"), Some("new-b".into()));
            let before_invalid = selected(&cfg);
            assert!(
                super::save_vision_form(&mut cfg, local, ":", "bad", "key", |_| Ok(())).is_err()
            );
            assert_eq!(selected(&cfg), before_invalid);
        }
    }
}
