//! AI providers, model selection and connection checks in Settings.
#[cfg(not(target_os = "macos"))]
use super::refresh_local_engine_state;
use super::{
    active_stack_label, populate_token_status, refresh_lock_chip, ComponentHandle, ModelRc,
    OverlayBarWindow, SettingsWindow, SharedString, VecModel,
};
use slint::Model;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

#[path = "settings_server.rs"]
mod settings_server;

pub(crate) use settings_server::invalidate_pending as invalidate_pending_server;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use settings_server::open_discovered_server;
#[cfg(not(target_os = "macos"))]
pub(crate) use settings_server::open_server_form;

/// The same resident Gemma can serve both cards, but enabling one route
/// does not opt the other into MLX. The dropdown alone is a preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MlxRole {
    Text(i32),
    Vision(i32),
}

impl MlxRole {
    pub(super) fn model(self) -> &'static str {
        match self {
            Self::Text(0) => overlay_backend::mlx_install::DEFAULT_TEXT_MODEL,
            Self::Text(_) => overlay_backend::mlx_install::GEMMA4_MODEL,
            Self::Vision(0) => overlay_backend::mlx_install::DEFAULT_VISION_MODEL,
            Self::Vision(_) => overlay_backend::mlx_install::GEMMA4_MODEL,
        }
    }

    pub(super) fn route(self, cfg: &overlay_backend::config::Config) -> (&str, &str) {
        match self {
            Self::Text(_) => (&cfg.ai_provider, &cfg.ai_mlx_model),
            Self::Vision(_) => (&cfg.vision_provider, &cfg.vision_mlx_model),
        }
    }

    pub(super) fn enabled(self, cfg: &overlay_backend::config::Config) -> bool {
        matches!(self, Self::Text(0 | 1) | Self::Vision(0 | 1))
            && self.route(cfg) == ("mlx", self.model())
    }

    pub(super) fn active(
        self,
        cfg: &overlay_backend::config::Config,
        resident: Option<&str>,
    ) -> bool {
        self.enabled(cfg) && resident == Some(self.model())
    }
}

pub(super) fn clear_mlx_text_check(window: &SettingsWindow) {
    #[cfg(target_os = "macos")]
    MACOS_LOCAL_DRAFT_GEN.fetch_add(1, Ordering::SeqCst);
    window.set_ai_local_test_result(SharedString::default());
    if window.get_vision_provider_index() == 1 {
        window.set_vision_test_result(SharedString::default());
    }
}

pub(super) fn refresh_mlx_activity(window: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let resident = overlay_backend::mlx_runtime::selected_model();
    window.set_mlx_text_active(
        MlxRole::Text(window.get_mlx_text_model_index()).active(cfg, resident.as_deref()),
    );
    window.set_mlx_vision_active(
        MlxRole::Vision(window.get_mlx_vision_model_index()).active(cfg, resident.as_deref()),
    );
}

#[cfg(target_os = "macos")]
#[derive(Clone)]
struct MacLocalDraft {
    base_url: String,
    bearer: String,
    models: Vec<String>,
}

#[cfg(target_os = "macos")]
static MACOS_LOCAL_DRAFT: Mutex<Option<MacLocalDraft>> = Mutex::new(None);
#[cfg(target_os = "macos")]
static MACOS_LOCAL_DRAFT_GEN: AtomicU64 = AtomicU64::new(0);
/// Normalized URL to which the currently typed macOS `ai-local-bearer-input`
/// belongs. Cleared on form reset or URL edit so a key typed for Server A can
/// never be sent to Server B.
#[cfg(target_os = "macos")]
static MACOS_DRAFT_KEY_URL: Mutex<Option<String>> = Mutex::new(None);

#[cfg(target_os = "macos")]
pub(crate) fn clear_macos_local_draft() {
    MACOS_LOCAL_DRAFT_GEN.fetch_add(1, Ordering::SeqCst);
    ModelTarget::Local
        .generation()
        .fetch_add(1, Ordering::Relaxed);
    *MACOS_LOCAL_DRAFT.lock().unwrap_or_else(|p| p.into_inner()) = None;
    *MACOS_DRAFT_KEY_URL
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
}

/// Handle edits to the macOS local server URL or bearer fields: invalidate any
/// in-flight model fetch, probe, or verification so an older server response can
/// never overwrite newer input, and bind any typed key strictly to the URL it
/// was entered for.
#[cfg(target_os = "macos")]
pub(super) fn on_macos_local_draft_edited(win: &SettingsWindow, url_changed: bool) {
    MACOS_LOCAL_DRAFT_GEN.fetch_add(1, Ordering::SeqCst);
    ModelTarget::Local
        .generation()
        .fetch_add(1, Ordering::Relaxed);
    *MACOS_LOCAL_DRAFT.lock().unwrap_or_else(|p| p.into_inner()) = None;
    win.set_ai_local_test_result(SharedString::default());
    if url_changed {
        *MACOS_DRAFT_KEY_URL
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        win.set_ai_local_bearer_input(SharedString::default());
        win.set_ai_local_models(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        win.set_ai_local_model_index(-1);
    } else {
        let typed = win.get_ai_local_bearer_input();
        let next_origin = if typed.trim().is_empty() {
            None
        } else {
            overlay_backend::ai::normalize_compatible_base_url(
                win.get_ai_local_base_url_input().as_str(),
            )
            .ok()
        };
        *MACOS_DRAFT_KEY_URL
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = next_origin;
    }
}

pub(crate) fn reset_server_form(win: &SettingsWindow) {
    #[cfg(target_os = "macos")]
    clear_macos_local_draft();
    settings_server::reset_server_form(win);
}

/// Build an explicitly external local `AiEndpoint` from an atomic `(url, key, model)`
/// draft pair. Uses the shared key-scoping rule from `settings_server::draft_key_bound`:
/// a saved key for server A is NEVER attached when probing or connecting to server B,
/// and a typed key entered for server A is NEVER sent to server B.
#[cfg(any(test, target_os = "macos"))]
fn resolve_local_draft_endpoint(
    cfg: &overlay_backend::config::Config,
    draft_url: &str,
    typed_key: &str,
    typed_key_bound_url: Option<&str>,
    model: &str,
) -> Result<overlay_backend::ai::AiEndpoint, ()> {
    let url = overlay_backend::ai::normalize_compatible_base_url(draft_url).map_err(|_| ())?;
    let bearer = settings_server::draft_key_bound(
        cfg,
        ModelTarget::Local,
        &url,
        typed_key,
        typed_key_bound_url,
        false,
    );
    Ok(overlay_backend::ai::AiEndpoint {
        protocol: overlay_backend::ai::AiProtocol::OpenAiCompatible,
        base_url: url,
        bearer,
        model: model.trim().to_string(),
        reasoning_effort: None,
        is_local: true,
        local_policy: Some(
            overlay_backend::local_ai::catalog::LocalRequestPolicy::external(cfg.ai_local_thinking),
        ),
    })
}

#[cfg(target_os = "macos")]
fn macos_local_draft_models(win: &SettingsWindow, cfg: &overlay_backend::config::SharedConfig) {
    let before = cfg.read().clone();
    let ru = before.ui_is_ru();
    let raw_url = win.get_ai_local_base_url_input();
    let typed_key = win.get_ai_local_bearer_input();
    let bound_url = MACOS_DRAFT_KEY_URL
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let Ok(endpoint) = resolve_local_draft_endpoint(
        &before,
        raw_url.as_str(),
        typed_key.as_str(),
        bound_url.as_deref(),
        "",
    ) else {
        win.set_ai_local_test_result(SharedString::from(if ru {
            "Введите HTTP- или HTTPS-адрес сервера."
        } else {
            "Enter an HTTP or HTTPS server address."
        }));
        return;
    };
    let generation = MACOS_LOCAL_DRAFT_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    ModelTarget::Local
        .generation()
        .fetch_add(1, Ordering::Relaxed);
    win.set_ai_local_test_result(SharedString::from(if ru {
        "Загружаю модели…"
    } else {
        "Loading models…"
    }));
    let weak = win.as_weak();
    let cfg_t = cfg.clone();
    std::thread::spawn(move || {
        let outcome = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| anyhow::anyhow!("runtime"))
            .and_then(|rt| rt.block_on(overlay_backend::ai::list_models_endpoint(&endpoint)));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if MACOS_LOCAL_DRAFT_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let c = cfg_t.read();
            let ru = c.ui_is_ru();
            match outcome {
                Ok(mut ids) => {
                    ids.truncate(overlay_backend::local_ai::MAX_MODELS_PER_SERVER);
                    let same_saved =
                        overlay_backend::ai::normalize_compatible_base_url(&c.ai_local_base_url)
                            .ok()
                            .as_deref()
                            == Some(endpoint.base_url.as_str());
                    let selected_idx = if same_saved {
                        model_list_index(&ids, &c.ai_local_model)
                    } else {
                        -1
                    };
                    *MACOS_LOCAL_DRAFT.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some(MacLocalDraft {
                            base_url: endpoint.base_url.clone(),
                            bearer: endpoint.bearer.clone(),
                            models: ids.clone(),
                        });
                    let empty = ids.is_empty();
                    let values = ids.into_iter().map(SharedString::from).collect::<Vec<_>>();
                    w.set_ai_local_models(ModelRc::new(VecModel::from(values)));
                    w.set_ai_local_model_index(selected_idx);
                    w.set_ai_local_test_result(SharedString::from(if empty {
                        if ru {
                            "Сервер вернул пустой список моделей."
                        } else {
                            "The server listed no models."
                        }
                    } else if ru {
                        "Модели загружены. Выберите модель из списка, чтобы проверить и подключиться."
                    } else {
                        "Models loaded. Choose a model from the list to verify and connect."
                    }));
                }
                Err(error) => {
                    let code = error
                        .downcast_ref::<overlay_backend::ai::CompatibleHttpStatus>()
                        .map(|s| s.0);
                    let msg = match code {
                        Some(401 | 403) => {
                            if ru {
                                "Доступ запрещён. Проверьте ключ доступа."
                            } else {
                                "Access denied. Check the API key."
                            }
                        }
                        _ => {
                            if ru {
                                "Не удалось загрузить модели — проверьте адрес и запуск сервера."
                            } else {
                                "Could not load models — check the address and that the server is running."
                            }
                        }
                    };
                    w.set_ai_local_models(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
                    w.set_ai_local_model_index(-1);
                    w.set_ai_local_test_result(SharedString::from(msg));
                }
            }
        });
    });
}

/// Verify an external local server candidate on macOS (`probe_compatible_answer`)
/// using ONLY the key scoped to that candidate's normalized URL, and commit the
/// config atomically ONLY after verification succeeds. Never sends Server A's
/// saved bearer token or Vision/prep settings to Server B.
#[cfg(target_os = "macos")]
pub(crate) fn verify_and_apply_macos_local(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    overlay: &slint::Weak<OverlayBarWindow>,
    draft_url: &str,
    model: &str,
    (typed_key, typed_key_bound_url): (&str, Option<&str>),
    advertised_models: Option<std::sync::Arc<Vec<String>>>,
) {
    let before = cfg.read().clone();
    let ru = before.ui_is_ru();
    let Ok(endpoint) =
        resolve_local_draft_endpoint(&before, draft_url, typed_key, typed_key_bound_url, model)
    else {
        win.set_ai_local_test_result(SharedString::from(if ru {
            "Введите HTTP- или HTTPS-адрес сервера."
        } else {
            "Enter an HTTP or HTTPS server address."
        }));
        return;
    };
    if endpoint.model.is_empty() {
        return;
    }
    let generation = MACOS_LOCAL_DRAFT_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    ModelTarget::Local
        .generation()
        .fetch_add(1, Ordering::Relaxed);
    win.set_ai_local_test_result(SharedString::from(if ru {
        "Проверка…"
    } else {
        "Checking…"
    }));
    let weak = win.as_weak();
    let cfg_t = cfg.clone();
    let overlay_t = overlay.clone();
    std::thread::spawn(move || {
        let outcome = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| anyhow::anyhow!("runtime"))
            .and_then(|rt| rt.block_on(overlay_backend::ai::probe_compatible_answer(&endpoint)));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if MACOS_LOCAL_DRAFT_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let ru = cfg_t.read().ui_is_ru();
            match outcome {
                Ok(_) => {
                    let saved = {
                        let mut c = cfg_t.write();
                        if !c.same_local_route(&before) {
                            None
                        } else if settings_server::save_verified(
                            &mut c,
                            endpoint.clone(),
                            overlay_backend::config::save,
                        )
                        .is_ok()
                        {
                            Some(c.clone())
                        } else {
                            None
                        }
                    };
                    let Some(c) = saved else {
                        w.set_ai_local_test_result(SharedString::from(if ru {
                            "Не удалось сохранить подключение."
                        } else {
                            "Could not save the connection."
                        }));
                        return;
                    };
                    let draft_models = MACOS_LOCAL_DRAFT
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .take()
                        .filter(|d| d.base_url == c.ai_local_base_url)
                        .map(|d| d.models);
                    let list: Vec<String> = advertised_models
                        .map(|m| m.as_ref().clone())
                        .or(draft_models)
                        .unwrap_or_else(|| vec![c.ai_local_model.clone()]);
                    let picked_idx = model_list_index(&list, &c.ai_local_model);
                    w.set_ai_provider_index(1);
                    refresh_mlx_activity(&w, &c);
                    w.set_ai_local_base_url_input(SharedString::from(c.ai_local_base_url.as_str()));
                    w.set_ai_local_bearer_input(SharedString::default());
                    *MACOS_DRAFT_KEY_URL
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = None;
                    w.set_ai_local_models(ModelRc::new(VecModel::from(
                        list.into_iter().map(SharedString::from).collect::<Vec<_>>(),
                    )));
                    w.set_ai_local_model_index(picked_idx);
                    w.set_ai_local_vision(c.ai_local_vision);
                    w.set_vision_local_base_url_input(c.vision_local_base_url.as_str().into());
                    w.set_vision_local_model_input(c.vision_local_model.as_str().into());
                    w.set_vision_local_bearer_input(SharedString::default());
                    w.set_vision_test_result(SharedString::default());
                    w.set_vision_same_available(c.ai_local_vision);
                    w.set_vision_provider_index(
                        super::settings_vision::vision_provider_index_from_id(&c.vision_provider),
                    );
                    w.set_ai_local_test_result(SharedString::from(if ru {
                        "Подключение работает"
                    } else {
                        "Connection works"
                    }));
                    super::settings_local_ai::refresh_macos_found_models(&w, &c);
                    if let Some(o) = overlay_t.upgrade() {
                        o.set_active_stack(SharedString::from(active_stack_label(&c)));
                        refresh_lock_chip(&o, &cfg_t);
                    }
                }
                Err(error) => {
                    let code = error
                        .downcast_ref::<overlay_backend::ai::CompatibleHttpStatus>()
                        .map(|s| s.0);
                    let msg = match code {
                        Some(401 | 403) => {
                            if ru {
                                "Доступ запрещён. Проверьте ключ доступа."
                            } else {
                                "Access denied. Check the API key."
                            }
                        }
                        _ => {
                            if ru {
                                "Локальный сервер не отвечает — прежнее подключение сохранено."
                            } else {
                                "The local server did not answer — previous connection kept."
                            }
                        }
                    };
                    w.set_ai_local_test_result(SharedString::from(msg));
                }
            }
        });
    });
}

/// Monotonically invalidates older worker results for the reused Settings
/// window. Hardware discovery for a 26B note can outlast a later model choice.
static LOCAL_MODEL_RESOURCE_WARNING_GENERATION: AtomicU64 = AtomicU64::new(0);
static CODEX_LOGIN_UI_GENERATION: AtomicU64 = AtomicU64::new(0);
static CODEX_SNAPSHOT_UI_GENERATION: AtomicU64 = AtomicU64::new(0);
static DIRECT_TEST_TICKET: AtomicU64 = AtomicU64::new(0);
static CODEX_ACCOUNT_MODELS: Mutex<Vec<overlay_backend::codex_subscription::CodexModel>> =
    Mutex::new(Vec::new());
const PREFERRED_CODEX_MODEL: &str = "gpt-5.6-luna";

pub(crate) fn invalidate_direct_test() {
    DIRECT_TEST_TICKET.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn codex_suggested_vision_for_ui(
    cfg: &overlay_backend::config::Config,
    model_id: &str,
    catalog_verified: bool,
    model_accepts_images: bool,
) -> bool {
    codex_suggested_vision(cfg, model_id, catalog_verified, model_accepts_images)
}

fn clear_cloud_vision_on_route_change(next: &mut overlay_backend::config::Config) {
    next.ai_cloud_vision = false;
    if next.ai_provider == "cloud" && next.vision_provider == "same" {
        next.vision_provider = "off".into();
    }
}

// The macOS bridge editor saves the address separately from the text key.
// An inactive screenshot profile may still inherit the old bridge address.
fn apply_bridge_url_change(next: &mut overlay_backend::config::Config, url: String) -> bool {
    let changed = overlay_backend::ai::normalize_compatible_base_url(&next.ai_base_url)
        .ok()
        .as_deref()
        != Some(url.as_str());
    let cleared = changed && !next.ai_bearer.is_empty();
    if changed {
        settings_server::retain_vision_token_origin(
            &mut next.vision_base_url,
            &mut next.vision_bearer,
            &next.ai_base_url,
            &url,
        );
        next.ai_bearer.clear();
        clear_cloud_vision_on_route_change(next);
    }
    next.ai_base_url = url;
    cleared
}

fn build_codex_reasoning_options(
    model: Option<&overlay_backend::codex_subscription::CodexModel>,
    saved_effort: &str,
    is_ru: bool,
) -> (Vec<String>, Vec<String>, usize) {
    let mut reasoning_ids = vec![String::new()];
    if let Some(model) = model {
        reasoning_ids.extend(model.reasoning_efforts.iter().cloned());
    }
    let default_effort = model
        .and_then(|model| model.default_reasoning_effort.as_deref())
        .unwrap_or(if is_ru {
            "по настройке модели"
        } else {
            "model default"
        });
    let mut reasoning_labels = vec![if is_ru {
        format!("По умолчанию ({default_effort})")
    } else {
        format!("Default ({default_effort})")
    }];
    reasoning_labels.extend(
        reasoning_ids
            .iter()
            .skip(1)
            .map(|effort| reasoning_label(effort, is_ru)),
    );
    let reasoning_selected = reasoning_ids
        .iter()
        .position(|effort| effort == saved_effort)
        .unwrap_or(0);
    (reasoning_ids, reasoning_labels, reasoning_selected)
}

fn codex_model_label(model: &overlay_backend::codex_subscription::CodexModel) -> SharedString {
    SharedString::from(model.display_name.clone())
}

fn preferred_codex_model_index(
    models: &[overlay_backend::codex_subscription::CodexModel],
    saved: &str,
    image_only: bool,
) -> Option<usize> {
    let allowed = |model: &overlay_backend::codex_subscription::CodexModel| {
        !image_only || model.input_modalities.iter().any(|value| value == "image")
    };
    if !saved.is_empty() {
        return models
            .iter()
            .position(|model| allowed(model) && model.id == saved);
    }
    models
        .iter()
        .position(|model| allowed(model) && model.id == PREFERRED_CODEX_MODEL)
        .or_else(|| {
            models
                .iter()
                .position(|model| allowed(model) && model.is_default)
        })
        .or_else(|| models.iter().position(allowed))
}

fn reasoning_label(effort: &str, is_ru: bool) -> String {
    let title = effort.chars().next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + &effort[first.len_utf8()..]
    });
    match (effort, is_ru) {
        ("none" | "minimal", true) => format!("{title} (без reasoning, быстрее всего)"),
        ("none" | "minimal", false) => format!("{title} (no reasoning, fastest)"),
        ("low", true) => format!("{title} (самый быстрый доступный)"),
        ("low", false) => format!("{title} (fastest available)"),
        _ => title,
    }
}

fn catalog_is_authoritative(state: &overlay_backend::codex_subscription::AccountState) -> bool {
    matches!(
        state,
        overlay_backend::codex_subscription::AccountState::SignedIn { .. }
    )
}

fn reasoning_normalization_notice(
    committed: bool,
    saved: &str,
    normalized: &str,
    is_ru: bool,
) -> Option<&'static str> {
    if !committed || saved.is_empty() || saved == normalized {
        None
    } else if is_ru {
        Some(
            "Сохранённый уровень рассуждений больше не поддерживается; выбран режим по умолчанию модели.",
        )
    } else {
        Some(
            "The saved reasoning effort is no longer supported; the model default is now selected.",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexCopyResult {
    Empty,
    Copied,
    Failed,
}

fn copy_codex_user_code<E>(
    code: &str,
    write: impl FnOnce(&str) -> Result<(), E>,
) -> CodexCopyResult {
    if code.is_empty() {
        return CodexCopyResult::Empty;
    }
    if write(code).is_ok() {
        CodexCopyResult::Copied
    } else {
        CodexCopyResult::Failed
    }
}

fn codex_copy_status(result: CodexCopyResult, is_ru: bool) -> &'static str {
    match (result, is_ru) {
        (CodexCopyResult::Empty, _) => "",
        (CodexCopyResult::Copied, true) => "Код скопирован",
        (CodexCopyResult::Copied, false) => "Code copied",
        (CodexCopyResult::Failed, true) => "Не удалось скопировать",
        (CodexCopyResult::Failed, false) => "Copy failed",
    }
}

/// Reasoning levels offered for the bridge and the OpenAI profile, in the
/// order of the Settings list. The empty first entry sends nothing.
pub(crate) const REASONING_LEVELS: [&str; 6] = ["", "none", "minimal", "low", "medium", "high"];

pub(crate) fn reasoning_level_from_index(index: i32) -> &'static str {
    usize::try_from(index)
        .ok()
        .and_then(|i| REASONING_LEVELS.get(i))
        .copied()
        .unwrap_or("")
}

/// Index of a saved level in `REASONING_LEVELS`; unknown text reads as default.
pub(crate) fn reasoning_level_index(level: &str) -> i32 {
    REASONING_LEVELS
        .iter()
        .position(|l| *l == level.trim())
        .map_or(0, |i| i as i32)
}

pub(crate) fn invalidate_codex_login_ui() -> u64 {
    overlay_backend::codex_subscription::cancel_pending_login();
    CODEX_SNAPSHOT_UI_GENERATION.fetch_add(1, Ordering::SeqCst);
    CODEX_LOGIN_UI_GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

fn codex_ui_is_current(generation: u64) -> bool {
    CODEX_LOGIN_UI_GENERATION.load(Ordering::SeqCst) == generation
}

pub(crate) fn invalidate_codex_snapshot_ui() -> u64 {
    CODEX_SNAPSHOT_UI_GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

fn codex_snapshot_ui_is_current(generation: u64) -> bool {
    CODEX_SNAPSHOT_UI_GENERATION.load(Ordering::SeqCst) == generation
}

fn codex_account_label(
    state: &overlay_backend::codex_subscription::AccountState,
    is_ru: bool,
) -> String {
    use overlay_backend::codex_subscription::AccountState;
    match state {
        AccountState::NotInstalled if is_ru => {
            "Codex app-server не найден — установите официальный Codex".into()
        }
        AccountState::NotInstalled => "Codex app-server not found — install official Codex".into(),
        AccountState::SignedOut if is_ru => "выход выполнен".into(),
        AccountState::SignedOut => "signed out".into(),
        AccountState::SignInRequired if is_ru => "требуется вход".into(),
        AccountState::SignInRequired => "sign-in required".into(),
        AccountState::SignedIn { plan } if is_ru => plan.as_ref().map_or_else(
            || "вход через ChatGPT выполнен".into(),
            |plan| format!("вход через ChatGPT выполнен ({plan})"),
        ),
        AccountState::SignedIn { plan } => plan.as_ref().map_or_else(
            || "signed in with ChatGPT".into(),
            |plan| format!("signed in with ChatGPT ({plan})"),
        ),
        AccountState::Error if is_ru => "Не удалось проверить аккаунт Codex".into(),
        AccountState::Error => "Could not query the Codex account".into(),
    }
}

fn codex_suggested_vision(
    cfg: &overlay_backend::config::Config,
    model_id: &str,
    catalog_verified: bool,
    accepts_images: bool,
) -> bool {
    if !catalog_verified || !accepts_images || model_id.trim().is_empty() {
        return false;
    }
    cfg.vision_provider == "same"
        || (cfg.vision_provider == "codex" && cfg.codex_vision_model == model_id)
        || cfg.vision_is_unconfigured_factory()
}

fn apply_codex_vision_choice(
    cfg: &mut overlay_backend::config::Config,
    model_id: &str,
    confirmed_image_capable: bool,
    want_vision: bool,
) {
    if want_vision && confirmed_image_capable && !model_id.trim().is_empty() {
        cfg.codex_vision_model = model_id.to_string();
        cfg.vision_provider = "same".into();
    } else if cfg.vision_provider == "same" {
        cfg.vision_provider = "off".into();
        cfg.codex_vision_model.clear();
    } else if !want_vision && cfg.vision_provider == "codex" && cfg.codex_vision_model == model_id {
        cfg.vision_provider = "off".into();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DirectApplyError {
    InvalidUrl,
    EmptyModel,
    MissingKeyForNewHost,
    MissingKey,
    CredentialStoreFailed,
    ConfigSaveFailed,
    ConfigSaveAndRollbackFailed,
}

fn direct_apply_error_text(err: DirectApplyError, ru: bool) -> &'static str {
    match (err, ru) {
        (DirectApplyError::InvalidUrl, true) => "Введите корректный HTTP- или HTTPS-адрес сервера.",
        (DirectApplyError::InvalidUrl, false) => "Enter a valid HTTP or HTTPS server address.",
        (DirectApplyError::EmptyModel, true) => "Введите ID модели.",
        (DirectApplyError::EmptyModel, false) => "Enter a model ID.",
        (DirectApplyError::MissingKeyForNewHost, true) => {
            "Адрес изменён — введите API-ключ для нового сервера."
        }
        (DirectApplyError::MissingKeyForNewHost, false) => {
            "Address changed — enter an API key for the new server."
        }
        (DirectApplyError::MissingKey, true) => "Введите API-ключ.",
        (DirectApplyError::MissingKey, false) => "Enter an API key.",
        (DirectApplyError::CredentialStoreFailed, true) => {
            "Не удалось прочитать или сохранить API-ключ в защищённом хранилище."
        }
        (DirectApplyError::CredentialStoreFailed, false) => {
            "Could not read or save the API key in secure storage."
        }
        (DirectApplyError::ConfigSaveFailed, true) => "Не удалось сохранить настройки сервиса.",
        (DirectApplyError::ConfigSaveFailed, false) => "Could not save the service settings.",
        (DirectApplyError::ConfigSaveAndRollbackFailed, true) => {
            "Не удалось сохранить настройки и восстановить прежний API-ключ. Проверьте ключ перед повтором."
        }
        (DirectApplyError::ConfigSaveAndRollbackFailed, false) => {
            "Could not save settings or restore the previous API key. Check your key before retrying."
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_direct_provider_draft<R, W, D, S>(
    cfg: &mut overlay_backend::config::Config,
    is_openai: bool,
    draft_url: &str,
    draft_model: &str,
    draft_key: &str,
    reasoning_index: Option<i32>,
    want_vision: bool,
    read_key: R,
    write_key: W,
    delete_key: D,
    save_cfg: S,
) -> Result<(), DirectApplyError>
where
    R: FnOnce() -> Result<Option<String>, ()>,
    W: Fn(&str) -> Result<(), ()>,
    D: Fn() -> Result<(), ()>,
    S: FnOnce(&overlay_backend::config::Config) -> Result<(), ()>,
{
    let normalized_url = overlay_backend::ai::normalize_compatible_base_url(draft_url)
        .map_err(|_| DirectApplyError::InvalidUrl)?;
    let model = draft_model.trim();
    if model.is_empty() || model.len() > 512 || model.chars().any(char::is_control) {
        return Err(DirectApplyError::EmptyModel);
    }
    let old_url = if is_openai {
        cfg.openai_base_url.as_str()
    } else {
        cfg.anthropic_base_url.as_str()
    };
    let url_changed = overlay_backend::ai::normalize_compatible_base_url(old_url)
        .ok()
        .as_deref()
        != Some(normalized_url.as_str());
    let previous_key = read_key().map_err(|()| DirectApplyError::CredentialStoreFailed)?;
    let new_key = draft_key.trim();
    if new_key.is_empty() {
        if url_changed {
            return Err(DirectApplyError::MissingKeyForNewHost);
        }
        if previous_key.as_deref().unwrap_or("").trim().is_empty() {
            return Err(DirectApplyError::MissingKey);
        }
    }

    let mut next = cfg.clone();
    let provider = if is_openai { "openai" } else { "anthropic" };
    next.ai_provider = provider.to_string();
    if is_openai {
        next.openai_base_url = normalized_url;
        next.openai_model = model.to_string();
        if let Some(idx) = reasoning_index {
            next.openai_reasoning_effort = reasoning_level_from_index(idx).to_string();
        }
    } else {
        next.anthropic_base_url = normalized_url;
        next.anthropic_model = model.to_string();
    }
    if want_vision {
        next.vision_provider = provider.to_string();
    } else if next.vision_provider == provider || next.vision_provider == "same" {
        next.vision_provider = "off".to_string();
    }

    let replaced_key = !new_key.is_empty();
    if replaced_key && write_key(new_key).is_err() {
        return Err(DirectApplyError::CredentialStoreFailed);
    }
    if save_cfg(&next).is_err() {
        if replaced_key {
            let rollback = match previous_key.as_deref() {
                Some(old) if !old.trim().is_empty() => write_key(old),
                _ => delete_key(),
            };
            if rollback.is_err() {
                return Err(DirectApplyError::ConfigSaveAndRollbackFailed);
            }
        }
        return Err(DirectApplyError::ConfigSaveFailed);
    }
    *cfg = next;
    Ok(())
}

fn draft_direct_test_endpoint(
    cfg: &overlay_backend::config::Config,
    is_openai: bool,
    draft_url: &str,
    draft_model: &str,
    draft_key: &str,
    saved_key: Option<String>,
) -> overlay_backend::ai::AiEndpoint {
    let old_url = if is_openai {
        cfg.openai_base_url.as_str()
    } else {
        cfg.anthropic_base_url.as_str()
    };
    let normalized_draft = overlay_backend::ai::normalize_compatible_base_url(draft_url)
        .unwrap_or_else(|_| draft_url.trim().to_string());
    let same_host = overlay_backend::ai::normalize_compatible_base_url(old_url)
        .ok()
        .as_deref()
        == Some(normalized_draft.as_str());
    let bearer = if !draft_key.trim().is_empty() {
        draft_key.trim().to_string()
    } else if same_host {
        saved_key.unwrap_or_default()
    } else {
        String::new()
    };
    overlay_backend::ai::AiEndpoint {
        protocol: if is_openai {
            overlay_backend::ai::AiProtocol::OpenAiResponses
        } else {
            overlay_backend::ai::AiProtocol::AnthropicMessages
        },
        base_url: normalized_draft,
        bearer,
        model: draft_model.trim().to_string(),
        reasoning_effort: None,
        is_local: false,
        local_policy: None,
    }
}

pub(crate) fn refresh_codex_account_status(
    weak: slint::Weak<SettingsWindow>,
    cfg: overlay_backend::config::SharedConfig,
) {
    let generation = invalidate_codex_snapshot_ui();
    if let Some(window) = weak.upgrade() {
        window.set_codex_models_busy(true);
    }
    std::thread::spawn(move || {
        let (
            is_ru,
            saved,
            saved_effort,
            saved_vision,
            saved_ai_provider,
            saved_vision_provider,
            baseline_same_available,
        ) = {
            let c = cfg.read();
            (
                c.ui_is_ru(),
                c.codex_model.clone(),
                c.codex_reasoning_effort.clone(),
                c.codex_vision_model.clone(),
                c.ai_provider.clone(),
                c.vision_provider.clone(),
                super::settings_vision::same_choice_available(&c),
            )
        };
        let snapshot = overlay_backend::codex_subscription::provider_snapshot();
        if !codex_snapshot_ui_is_current(generation) {
            return;
        }
        let authoritative_catalog =
            catalog_is_authoritative(&snapshot.account) && !snapshot.models.is_empty();
        let label = codex_account_label(&snapshot.account, is_ru);
        let ids: Vec<String> = snapshot
            .models
            .iter()
            .map(|model| model.id.clone())
            .collect();
        let labels: Vec<SharedString> = snapshot.models.iter().map(codex_model_label).collect();
        let selected = preferred_codex_model_index(&snapshot.models, &saved, false);
        let selected_id = selected.and_then(|index| ids.get(index)).cloned();
        let selected_model = selected.and_then(|index| snapshot.models.get(index));
        let selected_text_accepts_images = authoritative_catalog
            && selected_model
                .is_some_and(|model| model.input_modalities.iter().any(|value| value == "image"));
        let same_available = if saved_ai_provider == "codex" {
            selected_text_accepts_images
        } else {
            baseline_same_available
        };
        let suggested_codex_vision = {
            let c = cfg.read();
            codex_suggested_vision(
                &c,
                selected_id.as_deref().unwrap_or(&saved),
                authoritative_catalog,
                selected_text_accepts_images,
            )
        };
        let vision_models: Vec<_> = snapshot
            .models
            .iter()
            .filter(|model| model.input_modalities.iter().any(|value| value == "image"))
            .collect();
        let vision_selected = preferred_codex_model_index(&snapshot.models, &saved_vision, true)
            .and_then(|selected| {
                let id = &snapshot.models[selected].id;
                vision_models.iter().position(|model| model.id == *id)
            });
        let vision_selected_id = vision_selected.map(|index| vision_models[index].id.clone());
        let vision_ids: Vec<SharedString> = vision_models
            .iter()
            .map(|model| SharedString::from(model.id.clone()))
            .collect();
        let vision_labels: Vec<SharedString> = vision_models
            .iter()
            .map(|model| codex_model_label(model))
            .collect();
        let (reasoning_ids, reasoning_labels, reasoning_selected) =
            build_codex_reasoning_options(selected_model, &saved_effort, is_ru);
        let normalized_effort = reasoning_ids
            .get(reasoning_selected)
            .cloned()
            .unwrap_or_default();
        let saved_missing = authoritative_catalog && !saved.is_empty() && selected_id.is_none();
        let vision_saved_missing =
            authoritative_catalog && !saved_vision.is_empty() && vision_selected_id.is_none();
        let codex_account_ready = authoritative_catalog && !saved_missing && selected_id.is_some();
        *CODEX_ACCOUNT_MODELS
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = snapshot.models.clone();
        let mut same_forced_off = false;
        let mut selection_committed = false;
        let mut save_failed = false;
        if authoritative_catalog && codex_snapshot_ui_is_current(generation) {
            let mut live = cfg.write();
            if !codex_snapshot_ui_is_current(generation) {
                return;
            }
            let mut c = live.clone();
            let unchanged = c.codex_model == saved && c.codex_reasoning_effort == saved_effort;
            if unchanged {
                if let Some(id) = selected_id.as_ref() {
                    c.codex_model.clone_from(id);
                    c.codex_reasoning_effort.clone_from(&normalized_effort);
                }
            }
            if saved_vision.is_empty() && c.codex_vision_model.is_empty() {
                if let Some(id) = vision_selected_id.as_ref() {
                    c.codex_vision_model.clone_from(id);
                }
            }
            if unchanged
                && live.codex_vision_model == saved_vision
                && saved_ai_provider == "codex"
                && saved_vision_provider == "same"
                && c.ai_provider == "codex"
                && c.vision_provider == "same"
                && selected_id.is_some()
            {
                if selected_text_accepts_images {
                    if let Some(id) = selected_id.as_ref() {
                        c.codex_vision_model.clone_from(id);
                    }
                } else {
                    c.vision_provider = "off".into();
                    c.codex_vision_model.clear();
                }
            }
            if c.codex_model != live.codex_model
                || c.codex_reasoning_effort != live.codex_reasoning_effort
                || c.codex_vision_model != live.codex_vision_model
                || c.vision_provider != live.vision_provider
            {
                if overlay_backend::config::save(&c).is_ok() {
                    selection_committed = c.codex_reasoning_effort != live.codex_reasoning_effort;
                    same_forced_off = live.vision_provider == "same" && c.vision_provider == "off";
                    *live = c;
                } else {
                    save_failed = true;
                }
            }
        }
        let mut secondary_status = Vec::new();
        if save_failed {
            secondary_status.push(
                if is_ru {
                    "Не удалось сохранить настройки моделей Codex."
                } else {
                    "Could not save the Codex model settings."
                }
                .to_string(),
            );
        }
        if let Some(notice) = reasoning_normalization_notice(
            selection_committed,
            &saved_effort,
            &normalized_effort,
            is_ru,
        ) {
            secondary_status.push(notice.to_string());
        }
        if saved_missing {
            secondary_status.push(if is_ru {
                "Сохранённая модель недоступна; выбор сохранён без замены.".to_string()
            } else {
                "The saved model is unavailable; the selection was preserved.".to_string()
            });
        }
        if vision_saved_missing {
            secondary_status.push(if is_ru {
                "Сохранённая модель зрения недоступна или не принимает изображения; выбор сохранён без замены."
                    .to_string()
            } else {
                "The saved vision model is unavailable or cannot accept images; the selection was preserved."
                    .to_string()
            });
        }
        if let Some(status) = snapshot.rate_limits {
            secondary_status.push(if is_ru {
                format!(
                    "Лимит аккаунта: {}",
                    status
                        .replace("% used", "% использовано")
                        .replace(" min", " мин")
                )
            } else {
                format!("Account limit: {status}")
            });
        }
        let model_ids: Vec<SharedString> = ids.into_iter().map(SharedString::from).collect();
        let reasoning_ids: Vec<SharedString> =
            reasoning_ids.into_iter().map(SharedString::from).collect();
        let reasoning_labels: Vec<SharedString> = reasoning_labels
            .into_iter()
            .map(SharedString::from)
            .collect();
        let _ = slint::invoke_from_event_loop(move || {
            if codex_snapshot_ui_is_current(generation) {
                if let Some(window) = weak.upgrade() {
                    window.set_codex_auth_status(SharedString::from(label));
                    window.set_codex_auth_busy(false);
                    window.set_codex_models_busy(false);
                    window.set_codex_model_ids(ModelRc::new(VecModel::from(model_ids)));
                    window.set_codex_model_labels(ModelRc::new(VecModel::from(labels)));
                    window.set_codex_model_index(selected.map_or(-1, |index| index as i32));
                    window.set_codex_vision_model_ids(ModelRc::new(VecModel::from(vision_ids)));
                    window
                        .set_codex_vision_model_labels(ModelRc::new(VecModel::from(vision_labels)));
                    window.set_codex_vision_model_index(
                        vision_selected.map_or(-1, |index| index as i32),
                    );
                    window.set_codex_reasoning_ids(ModelRc::new(VecModel::from(reasoning_ids)));
                    window
                        .set_codex_reasoning_labels(ModelRc::new(VecModel::from(reasoning_labels)));
                    window.set_codex_reasoning_index(reasoning_selected as i32);
                    window.set_vision_same_available(same_available);
                    window.set_codex_catalog_verified(authoritative_catalog);
                    window.set_codex_account_ready(codex_account_ready);
                    window.set_codex_model_accepts_images(selected_text_accepts_images);
                    if !window.get_codex_draft_dirty() {
                        window.set_codex_use_for_vision(suggested_codex_vision);
                    }
                    if same_forced_off {
                        window.set_vision_provider_index(0);
                    }
                    window.set_codex_rate_status(SharedString::from(secondary_status.join("\n")));
                }
            }
        });
    });
}

#[cfg(any(test, not(target_os = "macos")))]
fn save_local_token(
    live: &mut overlay_backend::config::Config,
    value: &str,
    save: impl FnOnce(&overlay_backend::config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut next = live.clone();
    next.ai_local_bearer = value.trim().to_string();
    save(&next)?;
    *live = next;
    Ok(())
}

/// Which model dropdown a fetch populates — the cloud bridge or the local server.
#[derive(Clone, Copy)]
pub(crate) enum ModelTarget {
    Cloud,
    Local,
}

impl ModelTarget {
    fn connection(self, c: &overlay_backend::config::Config) -> (&str, &str, &str) {
        match self {
            Self::Cloud => (&c.ai_base_url, &c.ai_bearer, &c.ai_model),
            Self::Local => (&c.ai_local_base_url, &c.ai_local_bearer, &c.ai_local_model),
        }
    }

    fn still_current(
        self,
        cfg: &overlay_backend::config::Config,
        url: &str,
        key: &str,
        provider: &str,
        ticket: u64,
    ) -> bool {
        let (current_url, current_key, _) = self.connection(cfg);
        self.generation().load(Ordering::Relaxed) == ticket
            && current_url == url
            && current_key == key
            && cfg.ai_provider == provider
    }

    fn generation(self) -> &'static AtomicU64 {
        static CLOUD: AtomicU64 = AtomicU64::new(0);
        static LOCAL: AtomicU64 = AtomicU64::new(0);
        match self {
            Self::Cloud => &CLOUD,
            Self::Local => &LOCAL,
        }
    }
}

fn model_list_index(ids: &[String], selected: &str) -> i32 {
    ids.iter()
        .position(|id| !selected.is_empty() && id == selected)
        .map_or(-1, |idx| idx as i32)
}

/// The picker contains advertised IDs. A manually configured ID remains in its editor.
pub(crate) fn fetch_models(
    weak: slint::Weak<SettingsWindow>,
    cfg: overlay_backend::config::SharedConfig,
    target: ModelTarget,
) {
    let ticket = target.generation().fetch_add(1, Ordering::Relaxed) + 1;
    #[cfg(target_os = "macos")]
    let macos_draft_gen = MACOS_LOCAL_DRAFT_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let (base_url, bearer, provider, local_policy) = {
            let c = cfg.read();
            let (url, key, _) = target.connection(&c);
            let policy = matches!(target, ModelTarget::Local).then(|| {
                if c.ai_local_ownership == overlay_backend::config::LocalServerOwnership::External {
                    overlay_backend::local_ai::catalog::LocalRequestPolicy::external(
                        c.ai_local_thinking,
                    )
                } else {
                    c.ai_endpoint(false).local_policy.unwrap_or_else(|| {
                        overlay_backend::local_ai::catalog::LocalRequestPolicy::legacy(
                            c.ai_local_thinking,
                        )
                    })
                }
            });
            (
                url.to_owned(),
                key.to_owned(),
                c.ai_provider.clone(),
                policy,
            )
        };
        let ids = if base_url.trim().is_empty() {
            Vec::new()
        } else {
            let ep = overlay_backend::ai::AiEndpoint {
                protocol: overlay_backend::ai::AiProtocol::OpenAiCompatible,
                base_url: base_url.clone(),
                bearer: bearer.clone(),
                model: String::new(),
                reasoning_effort: None,
                is_local: matches!(target, ModelTarget::Local),
                local_policy,
            };
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()
                .and_then(|rt| {
                    rt.block_on(overlay_backend::ai::list_models_endpoint(&ep))
                        .ok()
                })
                .map(|mut list| {
                    list.truncate(overlay_backend::local_ai::MAX_MODELS_PER_SERVER);
                    list
                })
                .unwrap_or_default()
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            #[cfg(target_os = "macos")]
            if matches!(target, ModelTarget::Local) {
                if MACOS_LOCAL_DRAFT_GEN.load(Ordering::SeqCst) != macos_draft_gen {
                    return;
                }
                let live_norm = overlay_backend::ai::normalize_compatible_base_url(
                    w.get_ai_local_base_url_input().as_str(),
                )
                .ok();
                let fetched_norm =
                    overlay_backend::ai::normalize_compatible_base_url(&base_url).ok();
                if live_norm != fetched_norm {
                    return;
                }
            }
            let c = cfg.read();
            if !target.still_current(&c, &base_url, &bearer, &provider, ticket) {
                return;
            }
            let (_, _, selected) = target.connection(&c);
            // These frontends still expose a saved bridge ID through the combo.
            #[cfg(not(windows))]
            let ids = {
                let mut merged = ids;
                if !selected.is_empty() && !merged.iter().any(|id| id == selected) {
                    merged.insert(0, selected.to_owned());
                }
                merged
            };
            let index = model_list_index(&ids, selected);
            drop(c);
            let values = ids.into_iter().map(SharedString::from).collect::<Vec<_>>();
            let model = ModelRc::new(VecModel::from(values));
            match target {
                ModelTarget::Cloud => {
                    w.set_ai_models(model);
                    w.set_ai_model_index(index);
                }
                ModelTarget::Local => {
                    w.set_ai_local_models(model);
                    w.set_ai_local_model_index(index);
                }
            }
        });
    });
}

/// Resolve the managed-model resource note outside Slint's event loop. Hardware
/// discovery can call WMI, which must never make opening Settings or changing a
/// model appear frozen.
pub(crate) fn refresh_local_model_resource_warning(
    win: &SettingsWindow,
    root: std::path::PathBuf,
    base_url: String,
    model: String,
) {
    let generation = LOCAL_MODEL_RESOURCE_WARNING_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    win.set_local_model_resource_warning(SharedString::from("Проверяю ресурсы модели..."));
    let weak = win.as_weak();
    std::thread::spawn(move || {
        let warning =
            overlay_backend::local_ai::local_model_resource_warning(&root, &base_url, &model);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if LOCAL_MODEL_RESOURCE_WARNING_GENERATION.load(Ordering::Relaxed) == generation {
                w.set_local_model_resource_warning(SharedString::from(warning));
            }
        });
    });
}

pub(crate) fn wire_ai_settings(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
) {
    settings_server::wire(win, cfg, overlay_weak);
    // Phase E6 — token + AI bridge config save wires.
    {
        let cfg_c = cfg.clone();
        let weak_for_refresh = win.as_weak();
        win.on_ai_bearer_save(move |new_value| {
            let trimmed = new_value.trim().to_string();
            if trimmed.is_empty() {
                eprintln!("[overlay-host] ai_bearer save skipped: empty input");
                return;
            }
            {
                let mut c = cfg_c.write();
                let mut next = c.clone();
                next.ai_bearer = trimmed;
                if overlay_backend::config::save(&next).is_err() {
                    let ru = c.ui_is_ru();
                    drop(c);
                    invalidate_direct_test();
                    if let Some(w) = weak_for_refresh.upgrade() {
                        w.set_ai_bridge_test_result(
                            if ru {
                                "Не удалось сохранить токен."
                            } else {
                                "Could not save the token."
                            }
                            .into(),
                        );
                    }
                    return;
                }
                *c = next;
                invalidate_direct_test();
            }
            eprintln!("[overlay-host] ai_bearer saved to config.json");
            if let Some(w) = weak_for_refresh.upgrade() {
                populate_token_status(&w, &cfg_c);
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak_for_refresh = win.as_weak();
        win.on_openai_key_save(move |new_value| {
            if overlay_backend::credentials::write(
                overlay_backend::credentials::SecretSlot::OpenAi,
                new_value.as_str(),
            )
            .is_err()
            {
                eprintln!("[overlay-host] OpenAI credential save failed");
                if let Some(w) = weak_for_refresh.upgrade() {
                    w.set_openai_key_status(
                        direct_apply_error_text(
                            DirectApplyError::CredentialStoreFailed,
                            cfg_c.read().ui_is_ru(),
                        )
                        .into(),
                    );
                }
                return;
            }
            if let Some(w) = weak_for_refresh.upgrade() {
                populate_token_status(&w, &cfg_c);
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak_for_refresh = win.as_weak();
        win.on_anthropic_key_save(move |new_value| {
            if overlay_backend::credentials::write(
                overlay_backend::credentials::SecretSlot::Anthropic,
                new_value.as_str(),
            )
            .is_err()
            {
                eprintln!("[overlay-host] Anthropic credential save failed");
                if let Some(w) = weak_for_refresh.upgrade() {
                    w.set_anthropic_key_status(
                        direct_apply_error_text(
                            DirectApplyError::CredentialStoreFailed,
                            cfg_c.read().ui_is_ru(),
                        )
                        .into(),
                    );
                }
                return;
            }
            if let Some(w) = weak_for_refresh.upgrade() {
                populate_token_status(&w, &cfg_c);
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak_for_refresh = win.as_weak();
        win.on_groq_api_key_save(move |new_value| {
            let trimmed = new_value.trim().to_string();
            if trimmed.is_empty() {
                eprintln!("[overlay-host] groq_api_key save skipped: empty input");
                return;
            }
            {
                let mut c = cfg_c.write();
                c.groq_api_key = trimmed;
                if let Err(e) = overlay_backend::config::save(&c) {
                    eprintln!("[overlay-host] groq_api_key save failed: {e:#}");
                    return;
                }
            }
            eprintln!("[overlay-host] groq_api_key saved to config.json");
            if let Some(w) = weak_for_refresh.upgrade() {
                populate_token_status(&w, &cfg_c);
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_base_url_save(move |new_value| {
            invalidate_direct_test();
            let Ok(trimmed) =
                overlay_backend::ai::normalize_compatible_base_url(new_value.as_str())
            else {
                if let Some(w) = weak.upgrade() {
                    w.set_ai_bridge_test_result(
                        if cfg_c.read().ui_is_ru() {
                            "Введите адрес HTTP или HTTPS без параметров."
                        } else {
                            "Enter an HTTP or HTTPS address without query parameters."
                        }
                        .into(),
                    );
                }
                return;
            };
            let cleared = {
                let mut c = cfg_c.write();
                let mut next = c.clone();
                let cleared = apply_bridge_url_change(&mut next, trimmed);
                if overlay_backend::config::save(&next).is_err() {
                    if let Some(w) = weak.upgrade() {
                        w.set_ai_bridge_test_result(if c.ui_is_ru() { "Не удалось сохранить адрес." } else { "Could not save the address." }.into());
                    }
                    return;
                }
                *c = next;
                overlay_backend::ai::set_reasoning_efforts(c.reasoning_efforts());
                cleared
            };
            if let Some(w) = weak.upgrade() {
                populate_token_status(&w, &cfg_c);
                if cleared {
                    w.set_ai_bridge_test_result(if cfg_c.read().ui_is_ru() { "Адрес сохранён. Если сервер требует токен, введите его для нового адреса." } else { "Address saved. Enter a token if the new bridge requires one." }.into());
                }
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_openai_base_url_save(move |value| {
            let mut c = cfg_c.write();
            c.openai_base_url = value.trim().to_string();
            if let Err(error) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] OpenAI URL save failed: {error:#}");
            }
            overlay_backend::ai::set_reasoning_efforts(c.reasoning_efforts());
        });
    }
    // Reasoning level of the bridge and the OpenAI profile; index into
    // `REASONING_LEVELS` (0 = the model's own default, nothing sent).
    {
        let cfg_c = cfg.clone();
        win.on_ai_reasoning_changed(move |index| {
            let mut c = cfg_c.write();
            c.ai_reasoning_effort = reasoning_level_from_index(index).to_string();
            if let Err(error) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] bridge reasoning save failed: {error:#}");
            }
            overlay_backend::ai::set_reasoning_efforts(c.reasoning_efforts());
            diag!("ai_reasoning_effort -> {:?}", c.ai_reasoning_effort);
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_openai_reasoning_changed(move |index| {
            #[cfg(not(feature = "remote-ui"))]
            {
                let _ = (&cfg_c, index);
                if let Some(w) = weak.upgrade() {
                    w.set_openai_draft_dirty(true);
                    w.set_direct_apply_status(SharedString::default());
                }
            }
            #[cfg(feature = "remote-ui")]
            {
                let _ = &weak;
                let mut c = cfg_c.write();
                let mut next = c.clone();
                next.openai_reasoning_effort = reasoning_level_from_index(index).to_string();
                if let Err(error) = overlay_backend::config::save(&next) {
                    eprintln!("[overlay-host] OpenAI reasoning save failed: {error:#}");
                    return;
                }
                *c = next;
                overlay_backend::ai::set_reasoning_efforts(c.reasoning_efforts());
                diag!("openai_reasoning_effort -> {:?}", c.openai_reasoning_effort);
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_openai_model_save(move |value| {
            let mut c = cfg_c.write();
            c.openai_model = value.trim().to_string();
            if let Err(error) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] OpenAI model save failed: {error:#}");
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_anthropic_base_url_save(move |value| {
            let mut c = cfg_c.write();
            c.anthropic_base_url = value.trim().to_string();
            if let Err(error) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] Anthropic URL save failed: {error:#}");
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_anthropic_model_save(move |value| {
            let mut c = cfg_c.write();
            c.anthropic_model = value.trim().to_string();
            if let Err(error) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] Anthropic model save failed: {error:#}");
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_model_selected(move |new_value| {
            let trimmed = new_value.trim().to_owned();
            if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
                return;
            }
            let (vision_idx, same_avail) = {
                let mut c = cfg_c.write();
                let mut next = c.clone();
                if next.ai_model != trimmed {
                    clear_cloud_vision_on_route_change(&mut next);
                }
                next.ai_model.clone_from(&trimmed);
                if overlay_backend::config::save(&next).is_err() {
                    return;
                }
                let vision_idx =
                    super::settings_vision::vision_provider_index_from_id(&next.vision_provider);
                let same_avail = super::settings_vision::same_choice_available(&next);
                *c = next;
                (vision_idx, same_avail)
            };
            if let Some(w) = weak.upgrade() {
                invalidate_direct_test();
                w.set_ai_bridge_test_result(SharedString::default());
                w.set_ai_model_input(trimmed.clone().into());
                w.set_vision_provider_index(vision_idx);
                w.set_vision_same_available(same_avail);
                let ids = w
                    .get_ai_models()
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>();
                w.set_ai_model_index(model_list_index(&ids, &trimmed));
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_models_refresh(move || {
            fetch_models(weak.clone(), cfg_c.clone(), ModelTarget::Cloud);
        });
    }
    {
        // E9 — experimental prompt-caching toggle (default off; persists +
        // applies live via the ai.rs static).
        let cfg_c = cfg.clone();
        win.on_ai_prompt_cache_changed(move |on| {
            {
                let mut c = cfg_c.write();
                c.ai_prompt_cache = on;
                if let Err(e) = overlay_backend::config::save(&c) {
                    eprintln!("[overlay-host] ai_prompt_cache save failed: {e:#}");
                    return;
                }
            }
            overlay_backend::ai::set_prompt_cache(on);
            diag!("ai_prompt_cache -> {on}");
        });
    }
    // E9 Phase 1 — local AI provider switch + local-field saves + test.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay = overlay_weak.clone();
        win.on_ai_provider_changed(move |idx| {
            invalidate_direct_test();
            if let Some(window) = weak.upgrade() {
                window.set_ai_bridge_test_result(SharedString::default());
                window.set_direct_apply_status(SharedString::default());
                #[cfg(target_os = "macos")]
                if idx == 4 {
                    clear_mlx_text_check(&window);
                    refresh_mlx_activity(&window, &cfg_c.read());
                }
            }
            // Selecting the catalog entry only reveals it; activation stays
            // behind the explicit "Enable for text" action.
            if cfg!(target_os = "macos") && idx == 4 {
                return;
            }
            // On macOS, selecting OpenAI or Anthropic previews the card until
            // the explicit "Apply" button is pressed (closing without Apply
            // leaves the live provider unchanged).
            if cfg!(target_os = "macos") && matches!(idx, 2 | 3) {
                return;
            }
            // Windows appended "Ninitux P100" after the four existing cloud
            // services (provider index 5). Its route and scoped token are
            // created only by guided setup, so this selector must not switch
            // to an unverified P100 profile.
            if idx == 5 {
                return;
            }
            let provider = match idx {
                1 => "local",
                2 => "openai",
                3 => "anthropic",
                4 => "codex",
                _ => "cloud",
            };
            let (leaving_mlx, vision_uses_mlx) = {
                let current = cfg_c.read();
                (
                    current.ai_provider == "mlx",
                    current.vision_provider == "mlx",
                )
            };
            let retiring_mlx = if leaving_mlx && !vision_uses_mlx {
                let Some(generation) = overlay_backend::mlx_runtime::idle_generation() else {
                    if let Some(window) = weak.upgrade() {
                        window.set_ai_provider_index(4);
                    }
                    return;
                };
                Some(generation)
            } else {
                None
            };
            let mut saved = cfg_c.write();
            let mut c = saved.clone();
            if provider == "local" && !cfg!(target_os = "macos") {
                overlay_backend::local_ai::select_local_provider(
                    &mut c,
                    &overlay_backend::local_ai::default_root(),
                );
            } else {
                c.ai_provider = provider.to_string();
            }
            if provider == "codex" {
                if let Some(window) = weak.upgrade() {
                    let verified = window.get_codex_catalog_verified();
                    let vision_ids = window.get_codex_vision_model_ids();
                    let accepts_images = verified
                        && (0..vision_ids.row_count()).any(|row| {
                            vision_ids
                                .row_data(row)
                                .is_some_and(|id| id.as_str() == c.codex_model.as_str())
                        });
                    if accepts_images && c.vision_provider == "same" {
                        c.codex_vision_model = c.codex_model.clone();
                    }
                }
            }
            if overlay_backend::deep_lock::cfg_is_managed_local(&c) && c.deep_lock {
                c.suppress_tiles = true;
            }
            if c.vision_provider == "same" && !c.same_text_model_accepts_images_declared() {
                c.vision_provider = "off".into();
            }
            // Screenshots never set up (untouched factory defaults) follow
            // the direct API just chosen for answers instead of failing on F8.
            if c.vision_is_unconfigured_factory() {
                if let Some(direct) = super::settings_vision::same_choice_direct_provider(&c) {
                    c.vision_provider = direct.to_string();
                }
            }
            let vision_state = (
                c.vision_provider.clone(),
                super::settings_vision::same_choice_available(&c),
            );
            let local_state = (provider == "local").then(|| {
                let root = overlay_backend::local_ai::default_root();
                (
                    c.ai_local_base_url.clone(),
                    c.ai_local_quality,
                    c.ai_local_model.clone(),
                    c.ai_local_vision,
                    overlay_backend::local_ai::local_vision_available(&c, &root),
                )
            });
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] ai_provider save failed: {e:#}");
                let index = super::settings_controller::ai_provider_index(
                    &saved.ai_provider,
                    cfg!(target_os = "macos"),
                );
                let ru = saved.ui_is_ru();
                drop(saved);
                if let Some(w) = weak.upgrade() {
                    w.set_ai_provider_index(index);
                    w.set_ai_bridge_test_result(
                        if ru {
                            "Не удалось сохранить сервис."
                        } else {
                            "Could not save the service."
                        }
                        .into(),
                    );
                }
                return;
            }
            let codex_needed =
                !cfg!(target_os = "macos") && (provider == "codex" || c.vision_provider == "codex");
            overlay_backend::ai::set_local_no_think(provider == "local" && !c.ai_local_thinking);
            *saved = c;
            drop(saved);
            if let Some(generation) = retiring_mlx {
                super::stop_unused_mlx(cfg_c.clone(), generation);
            }
            if let Some(o) = overlay.upgrade() {
                refresh_lock_chip(&o, &cfg_c);
            }
            if let Some(window) = weak.upgrade() {
                window.set_ai_provider_index(idx);
                refresh_mlx_activity(&window, &cfg_c.read());
                window.set_openai_provider_active(provider == "openai");
                window.set_anthropic_provider_active(provider == "anthropic");
                #[cfg(any(windows, target_os = "linux"))]
                super::refresh_now_answering(&window, &cfg_c.read());
                window.set_vision_provider_index(
                    super::settings_vision::vision_provider_index_from_id(&vision_state.0),
                );
                window.set_vision_same_available(vision_state.1);
            }
            diag!("ai_provider -> {provider}");
            if codex_needed {
                refresh_codex_account_status(weak.clone(), cfg_c.clone());
            } else {
                invalidate_codex_login_ui();
                if let Some(window) = weak.upgrade() {
                    window.set_codex_auth_busy(false);
                    window.set_codex_models_busy(false);
                    window.set_codex_login_url(SharedString::default());
                    window.set_codex_user_code(SharedString::default());
                    window.set_codex_copy_status(SharedString::default());
                }
            }
            // #E10.1 — switching to Local auto-populates the model dropdown.
            if let Some((base_url, quality, model, local_vision, vision_available)) = local_state {
                if let Some(w) = weak.upgrade() {
                    w.set_ai_local_base_url_input(SharedString::from(base_url.clone()));
                    w.set_ai_local_quality(quality);
                    w.set_ai_local_model_profile_index(
                        overlay_backend::local_ai::ManagedModel::from_config(&model, quality)
                            .index(),
                    );
                    w.set_ai_local_models(ModelRc::new(VecModel::from(vec![SharedString::from(
                        model.clone(),
                    )])));
                    w.set_ai_local_model_index(if model.trim().is_empty() { -1 } else { 0 });
                    w.set_ai_local_vision(local_vision);
                    w.set_ai_local_vision_available(vision_available);
                    refresh_local_model_resource_warning(
                        &w,
                        overlay_backend::local_ai::default_root(),
                        base_url,
                        model,
                    );
                }
                fetch_models(weak.clone(), cfg_c.clone(), ModelTarget::Local);
            }
        });
    }

    // RC14 — ChatGPT subscription sign-in is delegated to the official Codex
    // app-server. Suflyor receives only account state and device-code display
    // fields; it never receives or stores OAuth tokens.
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_codex_connect_clicked(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let is_ru = cfg_c.read().ui_is_ru();
            let generation = invalidate_codex_login_ui();
            let attempt = overlay_backend::codex_subscription::begin_device_login();
            window.set_codex_auth_busy(true);
            window.set_codex_login_url(SharedString::default());
            window.set_codex_user_code(SharedString::default());
            window.set_codex_copy_status(SharedString::default());
            window.set_codex_auth_status(SharedString::from(if is_ru {
                "Запуск официального входа Codex..."
            } else {
                "Starting official Codex sign-in..."
            }));
            let worker_weak = window.as_weak();
            let worker_cfg = cfg_c.clone();
            std::thread::spawn(move || {
                overlay_backend::codex_subscription::device_login(attempt, move |event| {
                    use overlay_backend::codex_subscription::LoginEvent;
                    let event_weak = worker_weak.clone();
                    let event_cfg = worker_cfg.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(window) = event_weak.upgrade() else {
                            return;
                        };
                        if !codex_ui_is_current(generation) {
                            return;
                        }
                        let is_ru = event_cfg.read().ui_is_ru();
                        match event {
                            LoginEvent::AwaitingUser {
                                verification_url,
                                user_code,
                            } => {
                                window.set_codex_login_url(SharedString::from(verification_url));
                                window.set_codex_user_code(SharedString::from(user_code));
                                window.set_codex_copy_status(SharedString::default());
                                window.set_codex_auth_status(SharedString::from(if is_ru {
                                    "Откройте страницу входа и введите показанный код"
                                } else {
                                    "Open the sign-in page and enter the shown code"
                                }));
                            }
                            LoginEvent::SignedIn { plan } => {
                                let state =
                                    overlay_backend::codex_subscription::AccountState::SignedIn {
                                        plan,
                                    };
                                window.set_codex_auth_busy(false);
                                window.set_codex_login_url(SharedString::default());
                                window.set_codex_user_code(SharedString::default());
                                window.set_codex_copy_status(SharedString::default());
                                window.set_codex_auth_status(SharedString::from(
                                    codex_account_label(&state, is_ru),
                                ));
                                refresh_codex_account_status(window.as_weak(), event_cfg);
                            }
                            LoginEvent::SignInRequired => {
                                window.set_codex_auth_busy(false);
                                window.set_codex_login_url(SharedString::default());
                                window.set_codex_user_code(SharedString::default());
                                window.set_codex_copy_status(SharedString::default());
                                window.set_codex_auth_status(SharedString::from(if is_ru {
                                    "вход не завершён — повторите подключение"
                                } else {
                                    "sign-in not completed — connect again"
                                }));
                            }
                            LoginEvent::Error => {
                                window.set_codex_auth_busy(false);
                                window.set_codex_login_url(SharedString::default());
                                window.set_codex_user_code(SharedString::default());
                                window.set_codex_copy_status(SharedString::default());
                                window.set_codex_auth_status(SharedString::from(if is_ru {
                                    "Вход в Codex недоступен"
                                } else {
                                    "Codex sign-in unavailable"
                                }));
                            }
                        }
                    });
                });
            });
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        let overlay = overlay_weak.clone();
        win.on_codex_model_selected(move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if index < 0 {
                return;
            }
            let Some(model) = window.get_codex_model_ids().row_data(index as usize) else {
                return;
            };
            let model = model.to_string();
            let vision_ids = window.get_codex_vision_model_ids();
            let catalog_verified = window.get_codex_catalog_verified();
            let accepts_images = catalog_verified
                && (0..vision_ids.row_count()).any(|row| {
                    vision_ids
                        .row_data(row)
                        .is_some_and(|candidate| candidate.as_str() == model.as_str())
                });
            #[cfg(not(feature = "remote-ui"))]
            {
                let _ = &overlay;
                let (is_ru, suggested_vision) = {
                    let c = cfg_c.read();
                    (
                        c.ui_is_ru(),
                        codex_suggested_vision(&c, &model, catalog_verified, accepts_images),
                    )
                };
                let (reasoning_ids, reasoning_labels, reasoning_selected) = {
                    let cached = CODEX_ACCOUNT_MODELS
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    let matched = cached.iter().find(|m| m.id == model);
                    build_codex_reasoning_options(matched, "", is_ru)
                };
                let reasoning_ids: Vec<SharedString> =
                    reasoning_ids.into_iter().map(SharedString::from).collect();
                let reasoning_labels: Vec<SharedString> = reasoning_labels
                    .into_iter()
                    .map(SharedString::from)
                    .collect();
                window.set_codex_reasoning_ids(ModelRc::new(VecModel::from(reasoning_ids)));
                window.set_codex_reasoning_labels(ModelRc::new(VecModel::from(reasoning_labels)));
                window.set_codex_reasoning_index(reasoning_selected as i32);
                window.set_codex_model_accepts_images(accepts_images);
                window.set_codex_use_for_vision(suggested_vision);
                window.set_codex_draft_dirty(true);
                window.set_direct_apply_status(SharedString::default());
            }
            #[cfg(feature = "remote-ui")]
            {
                invalidate_codex_snapshot_ui();
                let mut c = cfg_c.write();
                let active_codex = c.ai_provider == "codex";
                let mut next = c.clone();
                next.codex_model.clone_from(&model);
                next.codex_reasoning_effort.clear();
                let same_forced_off = if active_codex && next.vision_provider == "same" {
                    if accepts_images {
                        next.codex_vision_model.clone_from(&model);
                        false
                    } else {
                        next.vision_provider = "off".into();
                        next.codex_vision_model.clear();
                        true
                    }
                } else {
                    false
                };
                if overlay_backend::config::save(&next).is_err() {
                    eprintln!("[overlay-host] Codex model save failed");
                    return;
                }
                let suggested_vision =
                    codex_suggested_vision(&next, &model, catalog_verified, accepts_images);
                let active_stack = active_stack_label(&next);
                *c = next;
                drop(c);
                window.set_codex_model_accepts_images(accepts_images);
                window.set_codex_use_for_vision(suggested_vision);
                window.set_codex_draft_dirty(true);
                if active_codex {
                    window.set_vision_same_available(accepts_images);
                    if same_forced_off {
                        window.set_vision_provider_index(0);
                    }
                }
                if let Some(bar) = overlay.upgrade() {
                    bar.set_active_stack(SharedString::from(active_stack));
                }
                refresh_codex_account_status(window.as_weak(), cfg_c.clone());
            }
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_codex_reasoning_selected(move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if index < 0 {
                return;
            }
            let Some(effort) = window.get_codex_reasoning_ids().row_data(index as usize) else {
                return;
            };
            #[cfg(not(feature = "remote-ui"))]
            {
                let _ = (&cfg_c, effort);
                window.set_codex_draft_dirty(true);
                window.set_direct_apply_status(SharedString::default());
            }
            #[cfg(feature = "remote-ui")]
            {
                let mut c = cfg_c.write();
                let mut next = c.clone();
                next.codex_reasoning_effort = effort.to_string();
                if overlay_backend::config::save(&next).is_err() {
                    eprintln!("[overlay-host] Codex reasoning save failed");
                    return;
                }
                *c = next;
            }
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_codex_vision_model_selected(move |index| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if index < 0 {
                return;
            }
            let Some(model) = window.get_codex_vision_model_ids().row_data(index as usize) else {
                return;
            };
            let mut c = cfg_c.write();
            c.codex_vision_model = model.to_string();
            if overlay_backend::config::save(&c).is_err() {
                eprintln!("[overlay-host] Codex vision model save failed");
            }
            drop(c);
            settings_server::invalidate_pending(&window);
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_codex_models_refresh(move || {
            refresh_codex_account_status(weak.clone(), cfg_c.clone());
        });
    }
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_codex_disconnect_clicked(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let is_ru = {
                let mut c = cfg_c.write();
                if c.ai_provider == "codex" && c.vision_provider == "same" {
                    c.vision_provider = "off".into();
                    window.set_vision_provider_index(0);
                    if overlay_backend::config::save(&c).is_err() {
                        eprintln!("[overlay-host] Codex disconnect vision repair failed");
                    }
                }
                c.ui_is_ru()
            };
            window.set_vision_same_available(false);
            window.set_codex_catalog_verified(false);
            window.set_codex_account_ready(false);
            window.set_codex_model_accepts_images(false);
            window.set_codex_use_for_vision(false);
            window.set_codex_draft_dirty(false);
            let generation = invalidate_codex_login_ui();
            window.set_codex_auth_busy(true);
            window.set_codex_models_busy(false);
            window.set_codex_login_url(SharedString::default());
            window.set_codex_user_code(SharedString::default());
            window.set_codex_copy_status(SharedString::default());
            let worker_weak = window.as_weak();
            std::thread::spawn(move || {
                let state = overlay_backend::codex_subscription::disconnect();
                let label = codex_account_label(&state, is_ru);
                let _ =
                    slint::invoke_from_event_loop(move || {
                        if codex_ui_is_current(generation) {
                            if let Some(window) = worker_weak.upgrade() {
                                window.set_codex_auth_busy(false);
                                window.set_codex_auth_status(SharedString::from(label));
                                window.set_codex_model_ids(ModelRc::new(VecModel::from(Vec::<
                                    SharedString,
                                >::new(
                                ))));
                                window.set_codex_model_labels(ModelRc::new(VecModel::from(Vec::<
                                    SharedString,
                                >::new(
                                ))));
                                window.set_codex_model_index(-1);
                                window.set_codex_reasoning_ids(ModelRc::new(VecModel::from(
                                    Vec::<SharedString>::new(),
                                )));
                                window.set_codex_reasoning_labels(ModelRc::new(VecModel::from(
                                    Vec::<SharedString>::new(),
                                )));
                                window.set_codex_reasoning_index(-1);
                                window.set_codex_vision_model_ids(ModelRc::new(VecModel::from(
                                    Vec::<SharedString>::new(),
                                )));
                                window.set_codex_vision_model_labels(ModelRc::new(VecModel::from(
                                    Vec::<SharedString>::new(),
                                )));
                                window.set_codex_vision_model_index(-1);
                                window.set_codex_rate_status(SharedString::default());
                            }
                        }
                    });
            });
        });
    }
    win.on_codex_open_signin_clicked(move |url| {
        if !overlay_backend::codex_subscription::allowed_signin_url(url.as_str()) {
            return;
        }
        #[cfg(target_os = "linux")]
        let _ = slint_replay::native::desktop::open(std::ffi::OsStr::new(url.as_str()));
        #[cfg(not(target_os = "linux"))]
        if let Err(error) = std::process::Command::new("explorer.exe")
            .arg(url.as_str())
            .spawn()
        {
            eprintln!("[overlay-host] Codex sign-in page launch failed: {error}");
        }
    });
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_codex_copy_code_clicked(move |code| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if code != window.get_codex_user_code() || code.is_empty() {
                window.set_codex_copy_status(SharedString::default());
                return;
            }
            let result = copy_codex_user_code(code.as_str(), |value| {
                slint_replay::native::clipboard::set_text(value).map_err(|_| ())
            });
            if result == CodexCopyResult::Failed {
                eprintln!("[overlay-host] Codex code copy failed");
            }
            window.set_codex_copy_status(SharedString::from(codex_copy_status(
                result,
                cfg_c.read().ui_is_ru(),
            )));
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay = overlay_weak.clone();
        win.on_ai_local_base_url_save(move |v| {
            #[cfg(target_os = "macos")]
            {
                let _ = (&v, &overlay);
                if let Some(w) = weak.upgrade() {
                    macos_local_draft_models(&w, &cfg_c);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let base_url = v.trim().to_string();
                let root = overlay_backend::local_ai::default_root();
                // Strata pins tens of GB of RAM; leaving it for another server stops it.
                if !overlay_backend::local_ai::is_managed_strata_endpoint(&base_url)
                    && overlay_backend::local_ai::strata_running()
                {
                    overlay_backend::local_ai::abort_strata_start();
                    std::thread::spawn(overlay_backend::local_ai::stop_strata);
                }
                let (
                    managed,
                    quality,
                    model,
                    saved_base_url,
                    local_vision,
                    vision_provider,
                    vision_available,
                ) = {
                    let mut c = cfg_c.write();
                    let managed = apply_local_base_url_change(&mut c, &base_url, &root);
                    if let Err(e) = overlay_backend::config::save(&c) {
                        eprintln!("[overlay-host] ai_local_base_url save failed: {e:#}");
                        return;
                    }
                    (
                        managed,
                        c.ai_local_quality,
                        c.ai_local_model.clone(),
                        c.ai_local_base_url.clone(),
                        c.ai_local_vision,
                        c.vision_provider.clone(),
                        overlay_backend::local_ai::local_vision_available(&c, &root),
                    )
                };
                if let Some(o) = overlay.upgrade() {
                    refresh_lock_chip(&o, &cfg_c);
                }
                if let Some(w) = weak.upgrade() {
                    w.set_managed_local_server(managed);
                    w.set_ai_local_quality(quality);
                    w.set_ai_local_model_profile_index(
                        overlay_backend::local_ai::ManagedModel::from_config(&model, quality)
                            .index(),
                    );
                    w.set_ai_local_base_url_input(SharedString::from(saved_base_url.clone()));
                    w.set_ai_local_vision(local_vision);
                    w.set_vision_same_available(local_vision);
                    w.set_ai_local_vision_available(vision_available);
                    w.set_vision_provider_index(
                        super::settings_vision::vision_provider_index_from_id(&vision_provider),
                    );
                    refresh_local_model_resource_warning(&w, root, saved_base_url, model);
                    refresh_local_engine_state(&w, &cfg_c.read());
                }
                // #E10.1 — re-query models against the new URL.
                fetch_models(weak.clone(), cfg_c.clone(), ModelTarget::Local);
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_local_bearer_save(move |v| {
            #[cfg(target_os = "macos")]
            {
                let _ = v;
                if let Some(w) = weak.upgrade() {
                    macos_local_draft_models(&w, &cfg_c);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let mut c = cfg_c.write();
                let ru = c.ui_is_ru();
                let saved =
                    save_local_token(&mut c, v.as_str(), overlay_backend::config::save).is_ok();
                drop(c);
                if let Some(w) = weak.upgrade() {
                    if saved {
                        w.set_ai_local_bearer_input(SharedString::default());
                        w.set_ai_local_test_result(SharedString::default());
                    } else {
                        let msg = match (v.trim().is_empty(), ru) {
                            (true, true) => "Не удалось удалить токен. Прежний токен сохранён.",
                            (true, false) => {
                                "Could not remove the token. The previous token is still saved."
                            }
                            (false, true) => "Не удалось сохранить токен.",
                            (false, false) => "Could not save the token.",
                        };
                        w.set_ai_local_test_result(msg.into());
                        w.set_server_status(msg.into());
                    }
                }
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay_m = overlay_weak.clone();
        win.on_ai_local_model_selected(move |model| {
            let m = model.trim().to_string();
            if m.is_empty() {
                return;
            }
            #[cfg(target_os = "macos")]
            {
                if let Some(w) = weak.upgrade() {
                    let raw_url = w.get_ai_local_base_url_input();
                    let typed_key = w.get_ai_local_bearer_input();
                    let norm_url =
                        overlay_backend::ai::normalize_compatible_base_url(raw_url.as_str()).ok();
                    let (draft_key, bound_url) = if typed_key.trim().is_empty() {
                        MACOS_LOCAL_DRAFT
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .as_ref()
                            .filter(|d| norm_url.as_deref() == Some(d.base_url.as_str()))
                            .map(|d| (d.bearer.clone(), Some(d.base_url.clone())))
                            .unwrap_or_else(|| (String::new(), None))
                    } else {
                        (
                            typed_key.to_string(),
                            MACOS_DRAFT_KEY_URL
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .clone(),
                        )
                    };
                    verify_and_apply_macos_local(
                        &w,
                        &cfg_c,
                        &overlay_m,
                        raw_url.as_str(),
                        &m,
                        (&draft_key, bound_url.as_deref()),
                        None,
                    );
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = &overlay_m;
                let base_url = {
                    let mut c = cfg_c.write();
                    apply_local_model_selection(&mut c, &m);
                    if let Err(e) = overlay_backend::config::save(&c) {
                        eprintln!("[overlay-host] ai_local_model save failed: {e:#}");
                        return;
                    }
                    c.ai_local_base_url.clone()
                };
                if let Some(w) = weak.upgrade() {
                    refresh_local_engine_state(&w, &cfg_c.read());
                    refresh_local_model_resource_warning(
                        &w,
                        overlay_backend::local_ai::default_root(),
                        base_url,
                        m.clone(),
                    );
                }
                diag!("ai_local_model selected: {m}");
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_local_models_refresh(move || {
            #[cfg(target_os = "macos")]
            if let Some(w) = weak.upgrade() {
                macos_local_draft_models(&w, &cfg_c);
            }
            #[cfg(not(target_os = "macos"))]
            fetch_models(weak.clone(), cfg_c.clone(), ModelTarget::Local);
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_local_vision_changed(move |on| {
            let root = overlay_backend::local_ai::default_root();
            let (local_vision, vision_provider) = {
                let mut c = cfg_c.write();
                overlay_backend::local_ai::set_local_vision(&mut c, &root, on);
                if let Err(e) = overlay_backend::config::save(&c) {
                    eprintln!("[overlay-host] ai_local_vision save failed: {e:#}");
                }
                (c.ai_local_vision, c.vision_provider.clone())
            };
            if let Some(w) = weak.upgrade() {
                w.set_ai_local_vision(local_vision);
                w.set_vision_same_available(local_vision);
                w.set_vision_provider_index(super::settings_vision::vision_provider_index_from_id(
                    &vision_provider,
                ));
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_ai_local_thinking_changed(move |on| {
            let mut c = cfg_c.write();
            c.ai_local_thinking = on;
            let _ = overlay_backend::config::save(&c);
            // Mirror the boot-time + provider-switch logic: no-think is the
            // INVERSE of "thinking" and only applies to the local provider.
            overlay_backend::ai::set_local_no_think(c.ai_provider == "local" && !on);
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_ai_agent_tools_changed(move |on| {
            let mut c = cfg_c.write();
            c.ai_agent_tools = on;
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] ai_agent_tools save failed: {e:#}");
            }
            overlay_backend::ai::set_agent_tools(on, c.ai_web_search);
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_ai_web_search_changed(move |on| {
            let mut c = cfg_c.write();
            c.ai_web_search = on;
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] ai_web_search save failed: {e:#}");
            }
            overlay_backend::ai::set_agent_tools(c.ai_agent_tools, on);
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay_c = overlay_weak.clone();
        win.on_ai_local_test_clicked(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            #[cfg(any(windows, target_os = "linux"))]
            let generation = super::settings_local_ai::begin_now_check(&w);
            let is_p100 = cfg_c.read().ai_provider == overlay_backend::config::P100_PROVIDER;
            let ui_is_ru = cfg_c.read().ui_is_ru();
            w.set_ai_local_test_result(SharedString::from(if ui_is_ru {
                "Проверка…"
            } else {
                "Checking…"
            }));
            #[cfg(any(windows, target_os = "linux"))]
            if is_p100 {
                let (configured, expected_base, expected_bearer, base_endpoint) = {
                    let c = cfg_c.read();
                    let ep = c.ai_endpoint(false);
                    let ok = !ep.base_url.trim().is_empty() && !ep.bearer.trim().is_empty();
                    (
                        ok,
                        c.ai_p100_base_url.clone(),
                        c.ai_p100_bearer.clone(),
                        ep,
                    )
                };
                if !configured {
                    let msg = if ui_is_ru {
                        "Ninitux AI ещё не подключён. Откройте мастер настройки для подключения."
                    } else {
                        "Ninitux AI is not connected yet. Open guided setup to connect it."
                    };
                    let (title, state, notice) = super::settings_local_ai::p100_now_card(
                        &overlay_backend::guided_setup::p100::LiveState::Unchecked,
                        false,
                        ui_is_ru,
                    );
                    w.set_now_title(SharedString::from(title));
                    w.set_now_state(state);
                    w.set_now_notice(SharedString::from(notice));
                    w.set_ai_local_test_result(SharedString::from(msg));
                    return;
                }
                let live_gen = overlay_backend::guided_setup::p100::begin_live_update();
                let weak_res = w.as_weak();
                let cfg_worker = cfg_c.clone();
                let overlay_worker = overlay_c.clone();
                std::thread::spawn(move || {
                    use overlay_backend::guided_setup::p100::{self, LiveState};
                    let probed_status = p100::status("");
                    // Abort BEFORE mutating LiveState or config if a newer check superseded this one.
                    if !super::settings_local_ai::now_check_is_current(generation)
                        || p100::current_live_generation() != live_gen
                    {
                        return;
                    }
                    let (live, published_gen, msg) = match probed_status {
                        Ok(status) => {
                            let mapped = p100::live_state_from_status(&status);
                            match &mapped {
                                LiveState::Available { model } => {
                                    // Verify the actual model bearer + endpoint with a real probe
                                    // before claiming "Connection works".
                                    let mut probe_ep = base_endpoint.clone();
                                    probe_ep.model = model.clone();
                                    let answer_ok = tokio::runtime::Builder::new_current_thread()
                                        .enable_all()
                                        .build()
                                        .ok()
                                        .and_then(|rt| {
                                            rt.block_on(overlay_backend::ai::probe_compatible_answer(
                                                &probe_ep,
                                            ))
                                            .ok()
                                        })
                                        .is_some_and(|ans| !ans.trim().is_empty());
                                    if !super::settings_local_ai::now_check_is_current(generation)
                                        || p100::current_live_generation() != live_gen
                                    {
                                        return;
                                    }
                                    if answer_ok {
                                        let Some((synced, next_gen)) =
                                            p100::sync_config_from_status_if_current(
                                                &cfg_worker,
                                                live_gen,
                                                &expected_base,
                                                &expected_bearer,
                                                &status,
                                            )
                                        else {
                                            return;
                                        };
                                        (
                                            synced,
                                            next_gen,
                                            if ui_is_ru {
                                                "Подключение работает"
                                            } else {
                                                "Connection works"
                                            },
                                        )
                                    } else {
                                        let Some(next_gen) =
                                            p100::record_unavailable_for_route_if_current(
                                                &cfg_worker,
                                                live_gen,
                                                &expected_base,
                                                &expected_bearer,
                                            )
                                        else {
                                            return;
                                        };
                                        (
                                            LiveState::Unavailable,
                                            next_gen,
                                            if ui_is_ru {
                                                "Проверка ключа или модели Ninitux AI не прошла. Переподключите его через мастер настройки."
                                            } else {
                                                "Ninitux AI key or model check failed. Reconnect through guided setup."
                                            },
                                        )
                                    }
                                }
                                LiveState::Busy { .. } => {
                                    let Some((synced, next_gen)) =
                                        p100::sync_config_from_status_if_current(
                                            &cfg_worker,
                                            live_gen,
                                            &expected_base,
                                            &expected_bearer,
                                            &status,
                                        )
                                    else {
                                        return;
                                    };
                                    (
                                        synced,
                                        next_gen,
                                        if ui_is_ru {
                                            "Сервер Ninitux AI занят другой задачей."
                                        } else {
                                            "The Ninitux AI server is busy with another task."
                                        },
                                    )
                                }
                                _ => {
                                    let Some((synced, next_gen)) =
                                        p100::sync_config_from_status_if_current(
                                            &cfg_worker,
                                            live_gen,
                                            &expected_base,
                                            &expected_bearer,
                                            &status,
                                        )
                                    else {
                                        return;
                                    };
                                    (
                                        synced,
                                        next_gen,
                                        if ui_is_ru {
                                            "Модель Ninitux AI сейчас недоступна на сервере."
                                        } else {
                                            "The Ninitux AI model is currently unavailable on the server."
                                        },
                                    )
                                }
                            }
                        }
                        Err(_) => {
                            let Some(next_gen) = p100::record_unavailable_for_route_if_current(
                                &cfg_worker,
                                live_gen,
                                &expected_base,
                                &expected_bearer,
                            ) else {
                                return;
                            };
                            (
                                LiveState::Unavailable,
                                next_gen,
                                if ui_is_ru {
                                    "Модель Ninitux AI сейчас недоступна на сервере."
                                } else {
                                    "The Ninitux AI model is currently unavailable on the server."
                                },
                            )
                        }
                    };
                    let (title, state, notice) =
                        super::settings_local_ai::p100_now_card(&live, true, ui_is_ru);
                    let msg = msg.to_string();
                    let snap = cfg_worker.read().clone();
                    let rows = super::settings_controller::active_rows(&snap);
                    let stack = active_stack_label(&snap);
                    let _ = slint::invoke_from_event_loop(move || {
                        if !super::settings_local_ai::now_check_is_current(generation)
                            || p100::current_live_generation() != published_gen
                        {
                            return;
                        }
                        if let Some(o) = overlay_worker.upgrade() {
                            o.set_active_stack(SharedString::from(stack));
                        }
                        if let Some(w) = weak_res.upgrade() {
                            w.set_now_title(SharedString::from(title));
                            w.set_now_state(state);
                            w.set_now_notice(SharedString::from(notice));
                            w.set_ai_local_test_result(SharedString::from(msg));
                            w.set_active_rows(ModelRc::new(VecModel::from(rows)));
                        }
                    });
                });
                return;
            }
            #[cfg(target_os = "macos")]
            let _ = (&is_p100, &overlay_c);
            #[cfg(target_os = "macos")]
            let macos_draft_gen = MACOS_LOCAL_DRAFT_GEN.load(Ordering::SeqCst);
            #[cfg(target_os = "macos")]
            let test_endpoint = {
                let c = cfg_c.read();
                let raw_url = w.get_ai_local_base_url_input().to_string();
                if raw_url.trim().is_empty() {
                    w.set_ai_local_test_result(SharedString::from(if ui_is_ru {
                        "Введите HTTP- или HTTPS-адрес сервера."
                    } else {
                        "Enter an HTTP or HTTPS server address."
                    }));
                    return;
                }
                let typed_key = w.get_ai_local_bearer_input().to_string();
                let bound_url = MACOS_DRAFT_KEY_URL
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                let saved_norm =
                    overlay_backend::ai::normalize_compatible_base_url(&c.ai_local_base_url).ok();
                let draft_norm =
                    overlay_backend::ai::normalize_compatible_base_url(&raw_url).ok();
                let draft_overrides_saved =
                    draft_norm != saved_norm || !typed_key.trim().is_empty();
                if draft_overrides_saved {
                    let draft_model = {
                        let idx = w.get_ai_local_model_index();
                        let models = w.get_ai_local_models();
                        usize::try_from(idx)
                            .ok()
                            .and_then(|i| models.row_data(i))
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match resolve_local_draft_endpoint(
                        &c,
                        &raw_url,
                        &typed_key,
                        bound_url.as_deref(),
                        &draft_model,
                    ) {
                        Ok(ep) => ep,
                        Err(()) => {
                            w.set_ai_local_test_result(SharedString::from(if ui_is_ru {
                                "Введите HTTP- или HTTPS-адрес сервера."
                            } else {
                                "Enter an HTTP or HTTPS server address."
                            }));
                            return;
                        }
                    }
                } else {
                    let mut local_cfg = c.clone();
                    local_cfg.ai_provider = "local".into();
                    local_cfg.ai_endpoint(false)
                }
            };
            #[cfg(not(target_os = "macos"))]
            let test_endpoint = {
                let c = cfg_c.read();
                let mut local_cfg = c.clone();
                local_cfg.ai_provider = "local".into();
                local_cfg.ai_endpoint(false)
            };
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                let mut working = false;
                let msg = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::ai::test_connection_endpoint(
                            test_endpoint,
                        )) {
                            Ok(_) => {
                                working = true;
                                if ui_is_ru { "Подключение работает" } else { "Connection works" }.to_string()
                            }
                            // A deep-locked managed server: the specific
                            // localized notice instead of a misleading "server
                            // not answering".
                            Err(e)
                                if overlay_backend::deep_lock::is_blocked_error(&e.to_string()) =>
                            {
                                overlay_backend::deep_lock::blocked_notice(ui_is_ru).to_string()
                            }
                            // UI-audit 2026-06-13: do NOT echo the raw error body
                            // into the panel. A starting llama-server returns the
                            // full `HTTP 503 — {"error":{"message":"Loading
                            // model"…}}` JSON, which (a) stretched the window and
                            // (b) read as a failure when the model is just still
                            // loading. Map the common cases to a short human line;
                            // a generic message otherwise (also avoids leaking a
                            // base_url/host from a transport error).
                            Err(e) => {
                                let es = e.to_string().to_lowercase();
                                if es.contains("503") || es.contains("loading") {
                                    if ui_is_ru { "Сервер запускает модель — подождите ~10 с и повторите." } else { "The server is loading the model — wait about 10 seconds and try again." }.to_string()
                                } else {
                                    if ui_is_ru { "Локальный сервер не отвечает — проверьте, что он запущен." } else { "The local server is not answering — check that it is running." }.to_string()
                                }
                            }
                        }
                    }
                    Err(_) => if ui_is_ru { "Не удалось проверить подключение." } else { "Could not check the connection." }.to_string(),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    #[cfg(any(windows, target_os = "linux"))]
                    if !super::settings_local_ai::now_check_is_current(generation) {
                        return;
                    }
                    #[cfg(target_os = "macos")]
                    if MACOS_LOCAL_DRAFT_GEN.load(Ordering::SeqCst) != macos_draft_gen {
                        return;
                    }
                    if let Some(w) = weak_res.upgrade() {
                        w.set_now_state(if working { 1 } else { 3 });
                        w.set_ai_local_test_result(SharedString::from(msg));
                    }
                });
            });
        });
    }

    // Phase E6 v27 — AI bridge connection test. Off-thread (local
    // current-thread tokio runtime) so the blocking HTTP round-trip
    // doesn't freeze the UI; result posted back via invoke_from_
    // event_loop with plain localized success copy.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_ai_bridge_test_clicked(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_ai_bridge_test_result(SharedString::from(if ru {
                "Проверка…"
            } else {
                "Checking…"
            }));
            let selected_service = w.get_cloud_service_index();
            let selected_provider = w.get_ai_provider_index();
            let ticket = DIRECT_TEST_TICKET.fetch_add(1, Ordering::Relaxed) + 1;
            let profile = cfg_c.read().clone();
            let is_openai_test = (cfg!(target_os = "macos") && w.get_ai_provider_index() == 2)
                || (!cfg!(target_os = "macos")
                    && w.get_model_source_page() == 2
                    && selected_service == 1);
            let is_anthropic_test = (cfg!(target_os = "macos") && w.get_ai_provider_index() == 3)
                || (!cfg!(target_os = "macos")
                    && w.get_model_source_page() == 2
                    && selected_service == 2);
            let draft_snapshot = if is_openai_test {
                Some((
                    true,
                    w.get_openai_base_url_input().to_string(),
                    w.get_openai_model_input().to_string(),
                    w.get_openai_key_input().to_string(),
                ))
            } else if is_anthropic_test {
                Some((
                    false,
                    w.get_anthropic_base_url_input().to_string(),
                    w.get_anthropic_model_input().to_string(),
                    w.get_anthropic_key_input().to_string(),
                ))
            } else {
                None
            };
            let endpoint = if let Some((is_openai, ref d_url, ref d_model, ref d_key)) =
                draft_snapshot
            {
                let slot = if is_openai {
                    overlay_backend::credentials::SecretSlot::OpenAi
                } else {
                    overlay_backend::credentials::SecretSlot::Anthropic
                };
                let saved_key = overlay_backend::credentials::read(slot).ok().flatten();
                draft_direct_test_endpoint(&profile, is_openai, d_url, d_model, d_key, saved_key)
            } else {
                #[cfg(all(not(target_os = "macos"), not(feature = "remote-ui")))]
                let profile = {
                    let mut profile = profile;
                    if w.get_model_source_page() == 2 {
                        profile.ai_provider = match selected_service {
                            1 => "openai",
                            2 => "anthropic",
                            3 => "codex",
                            _ => "cloud",
                        }
                        .into();
                    }
                    profile
                };
                profile.ai_endpoint(false)
            };
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                let msg = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        match rt.block_on(overlay_backend::ai::test_connection_endpoint(endpoint)) {
                            Ok(_) => if ru {
                                "Подключение работает"
                            } else {
                                "Connection works"
                            }
                            .to_string(),
                            Err(e) => super::status_copy::connection_failed(ru, &format!("{e:#}")),
                        }
                    }
                    Err(e) => super::status_copy::check_not_started(ru, &e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if DIRECT_TEST_TICKET.load(Ordering::Relaxed) != ticket {
                        return;
                    }
                    if let Some(w) = weak_res.upgrade() {
                        if cfg!(target_os = "macos") {
                            if selected_provider != w.get_ai_provider_index() {
                                return;
                            }
                        } else if selected_service != w.get_cloud_service_index() {
                            return;
                        }
                        if let Some((is_openai, d_url, d_model, d_key)) = draft_snapshot {
                            let matches = if is_openai {
                                w.get_openai_base_url_input().as_str() == d_url
                                    && w.get_openai_model_input().as_str() == d_model
                                    && w.get_openai_key_input().as_str() == d_key
                            } else {
                                w.get_anthropic_base_url_input().as_str() == d_url
                                    && w.get_anthropic_model_input().as_str() == d_model
                                    && w.get_anthropic_key_input().as_str() == d_key
                            };
                            if !matches {
                                return;
                            }
                        }
                        w.set_ai_bridge_test_result(SharedString::from(msg));
                    }
                });
            });
        });
    }
    // Unified single-click Apply for OpenAI, Anthropic, and Codex cards.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay = overlay_weak.clone();
        win.on_openai_apply_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            invalidate_direct_test();
            w.set_ai_bridge_test_result(SharedString::default());
            let slot = overlay_backend::credentials::SecretSlot::OpenAi;
            let (ru, res, active_stack) = {
                let mut c = cfg_c.write();
                let ru = c.ui_is_ru();
                let res = apply_direct_provider_draft(
                    &mut c,
                    true,
                    w.get_openai_base_url_input().as_str(),
                    w.get_openai_model_input().as_str(),
                    w.get_openai_key_input().as_str(),
                    Some(w.get_openai_reasoning_index()),
                    w.get_openai_use_for_vision(),
                    || overlay_backend::credentials::read(slot).map_err(|_| ()),
                    |secret| overlay_backend::credentials::write(slot, secret).map_err(|_| ()),
                    || overlay_backend::credentials::delete(slot).map_err(|_| ()),
                    |next| overlay_backend::config::save(next).map_err(|_| ()),
                );
                if res.is_ok() {
                    overlay_backend::ai::set_reasoning_efforts(c.reasoning_efforts());
                    overlay_backend::ai::set_local_no_think(false);
                }
                (ru, res, active_stack_label(&c))
            };
            match res {
                Ok(()) => {
                    populate_token_status(&w, &cfg_c);
                    #[cfg(any(windows, target_os = "linux"))]
                    super::refresh_now_answering(&w, &cfg_c.read());
                    w.set_direct_apply_status(SharedString::from(if ru {
                        "OpenAI применён."
                    } else {
                        "OpenAI applied."
                    }));
                    if let Some(bar) = overlay.upgrade() {
                        bar.set_active_stack(SharedString::from(active_stack));
                        refresh_lock_chip(&bar, &cfg_c);
                    }
                }
                Err(err) => {
                    w.set_direct_apply_status(SharedString::from(direct_apply_error_text(err, ru)));
                }
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay = overlay_weak.clone();
        win.on_anthropic_apply_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            invalidate_direct_test();
            w.set_ai_bridge_test_result(SharedString::default());
            let slot = overlay_backend::credentials::SecretSlot::Anthropic;
            let (ru, res, active_stack) = {
                let mut c = cfg_c.write();
                let ru = c.ui_is_ru();
                let res = apply_direct_provider_draft(
                    &mut c,
                    false,
                    w.get_anthropic_base_url_input().as_str(),
                    w.get_anthropic_model_input().as_str(),
                    w.get_anthropic_key_input().as_str(),
                    None,
                    w.get_anthropic_use_for_vision(),
                    || overlay_backend::credentials::read(slot).map_err(|_| ()),
                    |secret| overlay_backend::credentials::write(slot, secret).map_err(|_| ()),
                    || overlay_backend::credentials::delete(slot).map_err(|_| ()),
                    |next| overlay_backend::config::save(next).map_err(|_| ()),
                );
                if res.is_ok() {
                    overlay_backend::ai::set_local_no_think(false);
                }
                (ru, res, active_stack_label(&c))
            };
            match res {
                Ok(()) => {
                    populate_token_status(&w, &cfg_c);
                    #[cfg(any(windows, target_os = "linux"))]
                    super::refresh_now_answering(&w, &cfg_c.read());
                    w.set_direct_apply_status(SharedString::from(if ru {
                        "Anthropic применён."
                    } else {
                        "Anthropic applied."
                    }));
                    if let Some(bar) = overlay.upgrade() {
                        bar.set_active_stack(SharedString::from(active_stack));
                        refresh_lock_chip(&bar, &cfg_c);
                    }
                }
                Err(err) => {
                    w.set_direct_apply_status(SharedString::from(direct_apply_error_text(err, ru)));
                }
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let overlay = overlay_weak.clone();
        win.on_codex_apply_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            invalidate_direct_test();
            w.set_ai_bridge_test_result(SharedString::default());
            let idx = w.get_codex_model_index();
            let model = if idx >= 0 {
                w.get_codex_model_ids()
                    .row_data(idx as usize)
                    .map(|s| s.to_string())
            } else {
                None
            };
            let effort_idx = w.get_codex_reasoning_index();
            let effort = if effort_idx >= 0 {
                w.get_codex_reasoning_ids()
                    .row_data(effort_idx as usize)
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let catalog_verified = w.get_codex_catalog_verified();
            let vision_ids = w.get_codex_vision_model_ids();
            let want_vision = w.get_codex_use_for_vision();
            let mut c = cfg_c.write();
            let ru = c.ui_is_ru();
            let Some(model) = model.filter(|m| !m.trim().is_empty()) else {
                w.set_direct_apply_status(SharedString::from(if ru {
                    "Выберите модель аккаунта Codex."
                } else {
                    "Select a Codex account model."
                }));
                return;
            };
            let confirmed_image = catalog_verified
                && (0..vision_ids.row_count()).any(|row| {
                    vision_ids
                        .row_data(row)
                        .is_some_and(|candidate| candidate.as_str() == model.as_str())
                });
            let mut next = c.clone();
            next.ai_provider = "codex".into();
            next.codex_model = model.clone();
            next.codex_reasoning_effort = effort;
            apply_codex_vision_choice(&mut next, &model, confirmed_image, want_vision);
            if overlay_backend::config::save(&next).is_err() {
                w.set_direct_apply_status(SharedString::from(if ru {
                    "Не удалось сохранить настройки Codex."
                } else {
                    "Could not save Codex settings."
                }));
                return;
            }
            overlay_backend::ai::set_local_no_think(false);
            let vision_idx =
                super::settings_vision::vision_provider_index_from_id(&next.vision_provider);
            let same_avail = super::settings_vision::same_choice_available(&next);
            let active_stack = active_stack_label(&next);
            *c = next;
            drop(c);
            w.set_ai_provider_index(4);
            w.set_openai_provider_active(false);
            w.set_anthropic_provider_active(false);
            w.set_vision_provider_index(vision_idx);
            w.set_vision_same_available(same_avail);
            w.set_codex_account_ready(catalog_verified);
            w.set_codex_draft_dirty(false);
            #[cfg(any(windows, target_os = "linux"))]
            super::refresh_now_answering(&w, &cfg_c.read());
            w.set_direct_apply_status(SharedString::from(if ru {
                "Codex применён."
            } else {
                "Codex applied."
            }));
            if let Some(bar) = overlay.upgrade() {
                bar.set_active_stack(SharedString::from(active_stack));
                refresh_lock_chip(&bar, &cfg_c);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn reasoning_levels_round_trip_and_unknown_reads_default() {
        for (index, level) in REASONING_LEVELS.iter().enumerate() {
            assert_eq!(reasoning_level_from_index(index as i32), *level);
            assert_eq!(reasoning_level_index(level), index as i32);
        }
        assert_eq!(reasoning_level_from_index(-1), "");
        assert_eq!(reasoning_level_from_index(99), "");
        assert_eq!(reasoning_level_index("extreme"), 0);
    }
    use std::cell::RefCell;

    fn model(
        id: &str,
        is_default: bool,
        image: bool,
    ) -> overlay_backend::codex_subscription::CodexModel {
        overlay_backend::codex_subscription::CodexModel {
            id: id.to_string(),
            display_name: id.to_string(),
            is_default,
            default_reasoning_effort: Some("medium".to_string()),
            reasoning_efforts: vec!["low".to_string(), "medium".to_string()],
            input_modalities: if image {
                vec!["text".to_string(), "image".to_string()]
            } else {
                vec!["text".to_string()]
            },
        }
    }

    #[test]
    fn fresh_codex_selection_prefers_luna_but_preserves_explicit_choice() {
        let models = vec![
            model("gpt-default", true, true),
            model(PREFERRED_CODEX_MODEL, false, true),
            model("gpt-explicit", false, false),
        ];
        assert_eq!(preferred_codex_model_index(&models, "", false), Some(1));
        assert_eq!(
            preferred_codex_model_index(&models, "gpt-explicit", false),
            Some(2)
        );
        assert_eq!(
            preferred_codex_model_index(&models, "retired-model", false),
            None
        );
    }

    #[test]
    fn codex_vision_selection_filters_text_only_models() {
        let models = vec![
            model("text-default", true, false),
            model(PREFERRED_CODEX_MODEL, false, false),
            model("vision-model", false, true),
        ];
        assert_eq!(preferred_codex_model_index(&models, "", true), Some(2));
        assert_eq!(
            preferred_codex_model_index(&models, PREFERRED_CODEX_MODEL, true),
            None
        );
    }

    #[test]
    fn reasoning_labels_do_not_invent_unsupported_off_value() {
        assert_eq!(reasoning_label("low", false), "Low (fastest available)");
        assert_eq!(
            reasoning_label("minimal", false),
            "Minimal (no reasoning, fastest)"
        );
        assert_eq!(reasoning_label("high", false), "High");
    }

    #[test]
    fn catalog_repairs_require_a_signed_in_account() {
        use overlay_backend::codex_subscription::AccountState;

        assert!(catalog_is_authoritative(&AccountState::SignedIn {
            plan: Some("pro".into())
        }));
        assert!(!catalog_is_authoritative(&AccountState::SignedOut));
        assert!(!catalog_is_authoritative(&AccountState::Error));
        assert!(!catalog_is_authoritative(&AccountState::NotInstalled));
    }

    #[test]
    fn effort_normalization_is_explained_in_the_current_language() {
        assert_eq!(
            reasoning_normalization_notice(true, "high", "", false),
            Some(
                "The saved reasoning effort is no longer supported; the model default is now selected."
            )
        );
        assert!(reasoning_normalization_notice(true, "low", "low", false).is_none());
        assert!(reasoning_normalization_notice(true, "", "", true).is_none());
        assert!(reasoning_normalization_notice(false, "high", "", true).is_none());
    }

    #[test]
    fn local_token_removal_publishes_only_after_persistence() {
        let mut c = overlay_backend::config::Config {
            ai_local_bearer: "fixture".into(),
            ..Default::default()
        };
        assert!(super::save_local_token(&mut c, " ", |next| {
            assert!(next.ai_local_bearer.is_empty());
            anyhow::bail!("synthetic write failure")
        })
        .is_err());
        assert_eq!(c.ai_local_bearer, "fixture");
        assert!(super::save_local_token(&mut c, "", |_| Ok(())).is_ok());
        assert!(c.ai_local_bearer.is_empty());
    }

    #[test]
    fn model_picker_label_contains_no_reasoning_metadata() {
        let model = model("gpt-clean", true, true);
        assert_eq!(codex_model_label(&model), "gpt-clean");
    }

    #[test]
    fn codex_copy_writes_exact_displayed_code_and_skips_blank() {
        let written = RefCell::new(Vec::new());
        let result = copy_codex_user_code("ABCD-1234", |value| {
            written.borrow_mut().push(value.to_string());
            Ok::<(), ()>(())
        });
        assert_eq!(result, CodexCopyResult::Copied);
        assert_eq!(written.into_inner(), ["ABCD-1234"]);

        let called = RefCell::new(false);
        assert_eq!(
            copy_codex_user_code("", |_| {
                *called.borrow_mut() = true;
                Ok::<(), ()>(())
            }),
            CodexCopyResult::Empty
        );
        assert!(!called.into_inner());
    }

    #[test]
    fn codex_copy_feedback_is_short_generic_and_localized() {
        assert_eq!(
            codex_copy_status(CodexCopyResult::Copied, false),
            "Code copied"
        );
        assert_eq!(
            codex_copy_status(CodexCopyResult::Copied, true),
            "Код скопирован"
        );
        assert_eq!(
            codex_copy_status(CodexCopyResult::Failed, false),
            "Copy failed"
        );
        assert_eq!(
            codex_copy_status(CodexCopyResult::Failed, true),
            "Не удалось скопировать"
        );
    }
}

/// Apply a direct local base-URL edit, clearing any previously attached catalog
/// recipe/thinking override, bearer token, prep model, and inherited vision
/// whenever the normalized endpoint URL changes.
#[cfg(any(test, not(target_os = "macos")))]
fn apply_local_base_url_change(
    c: &mut overlay_backend::config::Config,
    base_url: &str,
    root: &std::path::Path,
) -> bool {
    let prev_url = c.ai_local_base_url.clone();
    let prev_model = c.ai_local_model.clone();
    let prev_norm = overlay_backend::ai::normalize_compatible_base_url(&prev_url).ok();
    let next_norm = overlay_backend::ai::normalize_compatible_base_url(base_url).ok();
    let url_changed = prev_norm != next_norm || prev_url != base_url;
    if url_changed {
        let new_target = next_norm.as_deref().unwrap_or(base_url);
        settings_server::retain_vision_token_origin(
            &mut c.vision_local_base_url,
            &mut c.vision_local_bearer,
            &prev_url,
            new_target,
        );
        c.ai_local_bearer.clear();
        c.ai_local_prep_model.clear();
        c.ai_local_vision = false;
        c.ai_local_basalt_file.clear();
        if c.ai_provider == "local" && c.vision_provider == "same" {
            c.vision_provider = "off".into();
        }
    }
    c.ai_local_base_url = base_url.to_string();
    let managed = !cfg!(target_os = "macos")
        && overlay_backend::local_ai::is_managed_llama_endpoint(base_url)
        && c.ai_local_ownership != overlay_backend::config::LocalServerOwnership::External;
    if managed {
        overlay_backend::local_ai::repair_managed_model_state(c, root);
        if c.ai_provider == "local" && c.deep_lock {
            c.suppress_tiles = true;
        }
    } else if !overlay_backend::local_ai::is_managed_strata_endpoint(base_url)
        || cfg!(target_os = "macos")
    {
        c.ai_local_ownership = overlay_backend::config::LocalServerOwnership::External;
    }
    if url_changed || c.ai_local_model != prev_model {
        c.ai_local_recipe = None;
        c.ai_local_thinking_override = None;
    }
    managed
}

/// Apply a direct local model selection, clearing any previously attached
/// catalog recipe/thinking override whenever the model id changes.
#[cfg(any(test, not(target_os = "macos")))]
fn apply_local_model_selection(c: &mut overlay_backend::config::Config, model: &str) {
    if c.ai_local_model != model {
        c.ai_local_recipe = None;
        c.ai_local_thinking_override = None;
    }
    c.ai_local_model = model.to_string();
}

#[cfg(test)]
mod model_picker_tests {
    use super::{apply_local_base_url_change, apply_local_model_selection, model_list_index};
    #[test]
    fn late_replies_cannot_replace_another_model_list_or_changed_credentials() {
        use super::{ModelTarget, Ordering};
        use overlay_backend::config::Config;
        let target = ModelTarget::Cloud;
        let mut c = Config {
            ai_provider: "cloud".into(),
            ai_base_url: "first".into(),
            ai_bearer: "first-key".into(),
            ..Config::default()
        };
        let ticket = target.generation().load(Ordering::Relaxed);
        assert!(target.still_current(&c, "first", "first-key", "cloud", ticket));
        assert!(!target.still_current(&c, "first", "first-key", "cloud", ticket.wrapping_sub(1)));
        c.ai_bearer = "new-key".into();
        assert!(!target.still_current(&c, "first", "first-key", "cloud", ticket));
        c.ai_base_url = "second".into();
        assert!(!target.still_current(&c, "first", "new-key", "cloud", ticket));
        c.ai_provider = "local".into();
        assert!(!target.still_current(&c, "second", "new-key", "cloud", ticket));
    }
    #[test]
    fn only_an_advertised_explicit_id_selects_a_row() {
        let ids = vec!["first".to_string(), "second".to_string()];
        assert_eq!(model_list_index(&ids, ""), -1);
        assert_eq!(model_list_index(&ids, "manual-id"), -1);
        assert_eq!(model_list_index(&ids, "second"), 1);
        assert_eq!(model_list_index(&[], "first"), -1);
    }

    #[test]
    fn changing_local_url_or_model_clears_stale_catalog_recipe_and_thinking_override() {
        use overlay_backend::config::Config;
        use overlay_backend::local_ai::catalog::ThinkingOverride;

        let root = std::path::Path::new(".");
        let mut c = Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:8091/v1".into(),
            ai_local_model: "Swift-Qwen4-35B-A3B".into(),
            ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
            ai_local_thinking_override: Some(ThinkingOverride::On),
            ..Config::default()
        };

        // Saving the identical URL keeps the recipe.
        apply_local_base_url_change(&mut c, "http://127.0.0.1:8091/v1", root);
        assert_eq!(
            c.ai_local_recipe.as_deref(),
            Some("basalt-swift-qwen4-35b-a3b")
        );
        assert_eq!(c.ai_local_thinking_override, Some(ThinkingOverride::On));

        // Changing the URL — even while the model name stays identical — MUST
        // clear the old recipe and thinking override.
        apply_local_base_url_change(&mut c, "http://127.0.0.1:11434/v1", root);
        assert_eq!(c.ai_local_base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(c.ai_local_model, "Swift-Qwen4-35B-A3B");
        assert!(c.ai_local_recipe.is_none());
        assert!(c.ai_local_thinking_override.is_none());

        // Changing the selected model on the same URL also clears them.
        c.ai_local_recipe = Some("basalt-swift-qwen4-35b-a3b".into());
        c.ai_local_thinking_override = Some(ThinkingOverride::Auto);
        apply_local_model_selection(&mut c, "Qwen4-35B-A3B");
        assert_eq!(c.ai_local_model, "Qwen4-35B-A3B");
        assert!(c.ai_local_recipe.is_none());
        assert!(c.ai_local_thinking_override.is_none());
    }

    #[test]
    fn direct_provider_apply_guards_keys_rolls_back_on_save_error_and_preserves_unrelated_vision() {
        use super::{apply_direct_provider_draft, draft_direct_test_endpoint, DirectApplyError};
        use overlay_backend::config::Config;
        use std::cell::RefCell;

        let stored_key = RefCell::new(Some("old-secret".to_string()));
        let mut cfg = Config {
            ai_provider: "local".into(),
            vision_provider: "local".into(),
            openai_base_url: "https://api.openai.com/v1".into(),
            openai_model: "gpt-5.2".into(),
            ..Config::defaults()
        };

        // Changing host with empty key MUST fail (never send old key to new host).
        let err = apply_direct_provider_draft(
            &mut cfg,
            true,
            "https://other-host.example/v1",
            "gpt-5.4",
            "",
            Some(0),
            false,
            || Ok(stored_key.borrow().clone()),
            |k| {
                *stored_key.borrow_mut() = Some(k.to_string());
                Ok(())
            },
            || {
                *stored_key.borrow_mut() = None;
                Ok(())
            },
            |_| Ok(()),
        );
        assert_eq!(err, Err(DirectApplyError::MissingKeyForNewHost));
        assert_eq!(stored_key.borrow().as_deref(), Some("old-secret"));

        // Credential store read error MUST fail fast before touching stored key or config.
        let wrote_on_read_err = std::cell::Cell::new(false);
        let err = apply_direct_provider_draft(
            &mut cfg,
            true,
            "https://api.openai.com/v1",
            "gpt-5.4",
            "new-secret",
            Some(0),
            true,
            || Err(()),
            |_| {
                wrote_on_read_err.set(true);
                Ok(())
            },
            || Ok(()),
            |_| Ok(()),
        );
        assert_eq!(err, Err(DirectApplyError::CredentialStoreFailed));
        assert!(!wrote_on_read_err.get());
        assert_eq!(stored_key.borrow().as_deref(), Some("old-secret"));

        // Draft test endpoint also refuses to attach saved key to a different host.
        let ep_other = draft_direct_test_endpoint(
            &cfg,
            true,
            "https://other-host.example/v1",
            "gpt-5.4",
            "",
            stored_key.borrow().clone(),
        );
        assert!(ep_other.bearer.is_empty());
        let ep_same = draft_direct_test_endpoint(
            &cfg,
            true,
            "https://api.openai.com/v1/",
            "gpt-5.4",
            "",
            stored_key.borrow().clone(),
        );
        assert_eq!(ep_same.bearer, "old-secret");
        assert_eq!(ep_same.model, "gpt-5.4");

        // Save failure after replacing key MUST restore old key and old config.
        let err = apply_direct_provider_draft(
            &mut cfg,
            true,
            "https://api.openai.com/v1",
            "gpt-5.4",
            "new-secret",
            Some(2),
            true,
            || Ok(stored_key.borrow().clone()),
            |k| {
                *stored_key.borrow_mut() = Some(k.to_string());
                Ok(())
            },
            || {
                *stored_key.borrow_mut() = None;
                Ok(())
            },
            |_| Err(()),
        );
        assert_eq!(err, Err(DirectApplyError::ConfigSaveFailed));
        assert_eq!(stored_key.borrow().as_deref(), Some("old-secret"));
        assert_eq!(cfg.ai_provider, "local");
        assert_eq!(cfg.vision_provider, "local");

        // Save failure + rollback failure MUST report ConfigSaveAndRollbackFailed honestly.
        let write_calls = RefCell::new(0usize);
        let err = apply_direct_provider_draft(
            &mut cfg,
            true,
            "https://api.openai.com/v1",
            "gpt-5.4",
            "new-secret",
            Some(2),
            true,
            || Ok(stored_key.borrow().clone()),
            |_| {
                let mut n = write_calls.borrow_mut();
                *n += 1;
                if *n == 1 {
                    Ok(())
                } else {
                    Err(())
                }
            },
            || Err(()),
            |_| Err(()),
        );
        assert_eq!(err, Err(DirectApplyError::ConfigSaveAndRollbackFailed));

        // Successful apply with want_vision=false preserves unrelated "local" vision.
        let ok = apply_direct_provider_draft(
            &mut cfg,
            true,
            "https://api.openai.com/v1",
            "gpt-5.4",
            "",
            Some(3),
            false,
            || Ok(stored_key.borrow().clone()),
            |k| {
                *stored_key.borrow_mut() = Some(k.to_string());
                Ok(())
            },
            || {
                *stored_key.borrow_mut() = None;
                Ok(())
            },
            |_| Ok(()),
        );
        assert!(ok.is_ok());
        assert_eq!(cfg.ai_provider, "openai");
        assert_eq!(cfg.openai_model, "gpt-5.4");
        assert_eq!(cfg.openai_reasoning_effort, "low");
        assert_eq!(cfg.vision_provider, "local");

        // Legacy bridge route changes clear verified cloud vision and fail-close "same".
        let mut cloud = Config {
            ai_provider: "cloud".into(),
            ai_cloud_vision: true,
            vision_provider: "same".into(),
            ..Config::defaults()
        };
        super::clear_cloud_vision_on_route_change(&mut cloud);
        assert!(!cloud.ai_cloud_vision);
        assert_eq!(cloud.vision_provider, "off");
    }

    #[test]
    fn macos_bridge_change_pins_even_an_inactive_screenshot_key() {
        use overlay_backend::config::Config;
        let a = "https://a.invalid/v1";
        let b = "https://b.invalid/v1";
        for provider in ["off", "local", "cloud", "same"] {
            for answer_key in ["", "text-a"] {
                let mut cfg = Config {
                    ai_provider: "cloud".into(),
                    ai_base_url: a.into(),
                    ai_bearer: answer_key.into(),
                    vision_provider: provider.into(),
                    vision_bearer: "image-a".into(),
                    ..Config::default()
                };
                assert_eq!(
                    super::apply_bridge_url_change(&mut cfg, b.into()),
                    !answer_key.is_empty()
                );
                assert_eq!(cfg.ai_base_url, b);
                assert!(cfg.ai_bearer.is_empty());
                cfg.vision_provider = "cloud".into();
                let vision = cfg.vision_endpoint().map(|ep| (ep.base_url, ep.bearer));
                assert_eq!(vision, Some((a.into(), "image-a".into())));
            }
        }
    }

    #[test]
    fn codex_vision_suggestion_and_apply_follow_explicit_truth_table() {
        use super::{apply_codex_vision_choice, codex_suggested_vision};
        use overlay_backend::config::Config;

        // Untouched factory defaults suggest Vision ON only when catalog verified + image capable.
        let factory = Config::defaults();
        assert!(codex_suggested_vision(&factory, "gpt-5.4", true, true));
        assert!(!codex_suggested_vision(&factory, "gpt-5.4", false, true));
        assert!(!codex_suggested_vision(&factory, "gpt-text", true, false));

        // Explicit "off" stays unchecked.
        let mut off_cfg = Config::defaults();
        off_cfg.vision_provider = "off".into();
        assert!(!codex_suggested_vision(&off_cfg, "gpt-5.4", true, true));

        // Explicit separate Vision provider stays unchecked and preserved on apply.
        let mut sep = Config::defaults();
        sep.vision_provider = "local".into();
        assert!(!codex_suggested_vision(&sep, "gpt-5.4", true, true));
        apply_codex_vision_choice(&mut sep, "gpt-5.4", true, false);
        assert_eq!(sep.vision_provider, "local");

        // Existing "same" stays checked and syncs codex_vision_model before save.
        let mut same_cfg = Config::defaults();
        same_cfg.ai_provider = "codex".into();
        same_cfg.codex_model = "gpt-5.4".into();
        same_cfg.vision_provider = "same".into();
        assert!(codex_suggested_vision(&same_cfg, "gpt-5.4", true, true));
        apply_codex_vision_choice(&mut same_cfg, "gpt-5.4", true, true);
        assert_eq!(same_cfg.vision_provider, "same");
        assert_eq!(same_cfg.codex_vision_model, "gpt-5.4");
        if cfg!(any(windows, target_os = "linux")) {
            assert!(same_cfg.same_text_model_accepts_images_declared());
        }
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn local_draft_isolates_bearer_keys_and_vision_between_servers_a_and_b() {
        use super::{resolve_local_draft_endpoint, settings_server};
        use overlay_backend::config::{Config, LocalServerOwnership};

        let mut cfg = Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:19101/v1".into(),
            ai_local_bearer: "secret-key-A".into(),
            ai_local_model: "model-a".into(),
            ai_local_prep_model: "prep-a".into(),
            ai_local_vision: true,
            vision_provider: "same".into(),
            vision_local_bearer: "vision-secret-A".into(),
            ai_local_ownership: LocalServerOwnership::External,
            ..Config::defaults()
        };

        // Selecting discovered server B with empty input MUST NEVER attach server A's bearer.
        let ep_b_open =
            resolve_local_draft_endpoint(&cfg, "http://127.0.0.1:19102/v1", "", None, "model-b")
                .expect("valid url B");
        assert_eq!(ep_b_open.base_url, "http://127.0.0.1:19102/v1");
        assert!(
            ep_b_open.bearer.is_empty(),
            "Server A's bearer token MUST NEVER be attached to Server B"
        );
        assert!(ep_b_open
            .local_policy
            .as_ref()
            .is_some_and(|p| p.is_external));

        // Typing key A while URL is A, then changing URL to B MUST NEVER leak typed key A to B.
        let ep_b_leaked_key = resolve_local_draft_endpoint(
            &cfg,
            "http://127.0.0.1:19102/v1",
            "typed-key-for-A",
            Some("http://127.0.0.1:19101/v1"),
            "model-b",
        )
        .expect("valid url B");
        assert!(
            ep_b_leaked_key.bearer.is_empty(),
            "Typed key bound to Server A MUST NEVER be sent to Server B"
        );

        // Typing key B for server B binds key B strictly to URL B (never URL A).
        let ep_b_auth = resolve_local_draft_endpoint(
            &cfg,
            "http://127.0.0.1:19102/v1",
            "secret-key-B",
            Some("http://127.0.0.1:19102/v1"),
            "model-b",
        )
        .expect("valid url B");
        assert_eq!(ep_b_auth.base_url, "http://127.0.0.1:19102/v1");
        assert_eq!(ep_b_auth.bearer, "secret-key-B");

        // Atomic commit after verified probe clears A's prep/vision/recipe and retains vision token origin at A.
        settings_server::save_verified(&mut cfg, ep_b_auth, |_| Ok::<(), ()>(())).expect("save");
        assert_eq!(cfg.ai_local_base_url, "http://127.0.0.1:19102/v1");
        assert_eq!(cfg.ai_local_bearer, "secret-key-B");
        assert_eq!(cfg.ai_local_model, "model-b");
        assert!(cfg.ai_local_prep_model.is_empty());
        assert!(!cfg.ai_local_vision);
        assert_eq!(cfg.vision_provider, "off");
        assert_eq!(cfg.vision_local_base_url, "http://127.0.0.1:19101/v1");
        assert_eq!(cfg.ai_local_ownership, LocalServerOwnership::External);
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn macos_verified_local_change_preserves_inherited_vision_until_edited() {
        use super::super::settings_vision::save_vision_form;
        use super::{resolve_local_draft_endpoint, settings_server};
        use overlay_backend::config::{Config, LocalServerOwnership};

        let a = "http://127.0.0.1:19101/v1";
        let b = "http://127.0.0.1:19102/v1";
        for separate_key in ["", "images-a"] {
            let mut cfg = Config {
                ai_provider: "local".into(),
                ai_local_base_url: a.into(),
                ai_local_bearer: "text-a".into(),
                ai_local_model: "model-a".into(),
                ai_local_ownership: LocalServerOwnership::External,
                vision_provider: "local".into(),
                vision_local_bearer: separate_key.into(),
                ..Config::defaults()
            };
            let endpoint = resolve_local_draft_endpoint(&cfg, b, "text-b", Some(b), "model-b")
                .expect("valid draft");
            settings_server::save_verified(&mut cfg, endpoint, |_| Ok::<(), ()>(()))
                .expect("saved");
            assert_eq!(cfg.vision_local_base_url, a);
            assert_eq!(cfg.vision_local_model, "model-a");
            let expected = if separate_key.is_empty() {
                "text-a"
            } else {
                separate_key
            };
            save_vision_form(&mut cfg, true, a, "images", "", |_| Ok(())).expect("same address");
            let vision = cfg
                .vision_endpoint()
                .expect("separate vision remains enabled");
            assert_eq!(vision.base_url, a);
            assert_eq!(vision.bearer, expected);

            // Reverting the image address to blank must use only B's own credentials.
            save_vision_form(&mut cfg, true, "", "images", "", |_| Ok(())).expect("inherit B");
            let vision = cfg.vision_endpoint().expect("vision inherits text");
            assert_eq!(vision.base_url, b);
            assert_eq!(vision.bearer, "text-b");
            assert!(cfg.vision_local_bearer.is_empty());
        }
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn reattaching_external_server_on_basalt_port_clears_managed_recipe() {
        use super::{resolve_local_draft_endpoint, settings_server};
        use overlay_backend::config::{Config, LocalServerOwnership};

        let mut cfg = Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:8092/v1".into(),
            ai_local_model: "Swift-Qwen4-35B-A3B".into(),
            ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
            ai_local_basalt_file: "/tmp/custom.basalt".into(),
            ai_local_ownership: LocalServerOwnership::Managed,
            ..Config::defaults()
        };
        let ep = resolve_local_draft_endpoint(
            &cfg,
            "http://127.0.0.1:8092/v1",
            "",
            None,
            "Swift-Qwen4-35B-A3B",
        )
        .expect("valid basalt url");
        settings_server::save_verified(&mut cfg, ep, |_| Ok::<(), ()>(())).expect("save");
        assert_eq!(cfg.ai_local_ownership, LocalServerOwnership::External);
        assert!(
            cfg.ai_local_recipe.is_none(),
            "re-attaching as External must clear managed catalog recipe even when URL & model match"
        );
        assert!(cfg.ai_local_basalt_file.is_empty());
        assert!(!overlay_backend::local_ai::catalog::desktop::selected(&cfg));
    }
}
