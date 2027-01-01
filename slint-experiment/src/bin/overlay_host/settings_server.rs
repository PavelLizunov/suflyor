//! Draft a model-server connection and activate it after a verified answer.
use super::{
    populate_token_status, refresh_lock_chip, ComponentHandle, ModelRc, ModelTarget,
    OverlayBarWindow, SettingsWindow, SharedString, VecModel,
};
use overlay_backend::{
    ai,
    config::{self, Config, SharedConfig},
    local_ai,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

static EDIT: AtomicU64 = AtomicU64::new(0);
static FALLBACK_TEXT_ONLY: Mutex<Option<(u64, Config, ai::AiEndpoint)>> = Mutex::new(None);
/// Normalized URL to which the currently typed `server-token` input belongs.
/// Cleared whenever the form is reset or the URL changes so a typed secret for
/// Server A can never be sent to Server B.
static TYPED_TOKEN_URL: Mutex<Option<String>> = Mutex::new(None);

fn clear_typed_token_origin() {
    *TYPED_TOKEN_URL.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

fn current_typed_token_origin() -> Option<String> {
    TYPED_TOKEN_URL
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

fn clear_fallback(win: &SettingsWindow) {
    *FALLBACK_TEXT_ONLY.lock().unwrap_or_else(|p| p.into_inner()) = None;
    win.set_server_vision_fallback_ready(false);
}

fn invalidate(win: &SettingsWindow, clear_list: bool) {
    EDIT.fetch_add(1, Ordering::Relaxed);
    win.set_server_busy(false);
    win.set_server_verifying(false);
    clear_fallback(win);
    if clear_list {
        win.set_server_options(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        win.set_server_index(-1);
    }
}

pub(crate) fn invalidate_pending(win: &SettingsWindow) {
    invalidate(win, false);
}

pub(crate) fn reset_server_form(win: &SettingsWindow) {
    invalidate(win, true);
    clear_typed_token_origin();
    win.set_ai_local_bearer_input("".into());
    win.set_server_token("".into());
    win.set_server_clear_key(false);
    win.set_server_vision(false);
    win.set_server_status("".into());
}

fn target(win: &SettingsWindow) -> ModelTarget {
    if win.get_model_source_page() == 2 {
        ModelTarget::Cloud
    } else {
        ModelTarget::Local
    }
}

fn saved_key<'a>(c: &'a Config, target: ModelTarget, url: &str) -> Option<&'a str> {
    let (saved_url, key, _) = target.connection(c);
    let url = ai::normalize_compatible_base_url(url).ok()?;
    (!key.is_empty() && ai::normalize_compatible_base_url(saved_url).ok().as_ref() == Some(&url))
        .then_some(key)
}

/// Resolve the bearer token for a candidate URL, refusing to forward a typed
/// token unless `input_bound_url` explicitly normalizes to the SAME destination
/// URL. This guarantees a key typed for Server A can never be sent to Server B
/// even if the URL field changed without clearing the token field first.
pub(crate) fn draft_key_bound(
    c: &Config,
    target: ModelTarget,
    url: &str,
    input: &str,
    input_bound_url: Option<&str>,
    clear: bool,
) -> String {
    let normalized_target = ai::normalize_compatible_base_url(url).ok();
    let trimmed = input.trim();
    if trimmed.is_empty() {
        if clear {
            String::new()
        } else {
            saved_key(c, target, url).unwrap_or_default().to_owned()
        }
    } else if normalized_target.is_some()
        && input_bound_url.and_then(|u| ai::normalize_compatible_base_url(u).ok())
            == normalized_target
    {
        trimmed.to_owned()
    } else {
        String::new()
    }
}

#[cfg(test)]
pub(crate) fn draft_key(
    c: &Config,
    target: ModelTarget,
    url: &str,
    input: &str,
    clear: bool,
) -> String {
    draft_key_bound(c, target, url, input, Some(url), clear)
}

#[cfg(any(windows, target_os = "linux"))]
fn catalogue(win: &SettingsWindow, c: &Config, endpoint: &str, ids: &[String]) {
    super::super::settings_local_ai::set_server_catalogue(
        win,
        c,
        endpoint,
        ids,
        win.get_model_source_page() == 2,
    );
}

fn cloud_service_index(provider: &str) -> i32 {
    match provider {
        "openai" => 1,
        "anthropic" => 2,
        "codex" => 3,
        // Appended after the four existing entries; the combo has no P100
        // editor because the route is verified only by guided setup.
        "p100" => 4,
        "subscription" => 5,
        _ => 0,
    }
}

fn saved_server_vision(c: &Config, target: ModelTarget) -> bool {
    match target {
        ModelTarget::Local => {
            c.ai_provider == "local" && c.ai_local_vision && c.vision_provider == "same"
        }
        ModelTarget::Cloud => {
            c.ai_provider == "cloud" && c.ai_cloud_vision && c.vision_provider == "same"
        }
    }
}

pub(crate) fn open_server_form(win: &SettingsWindow, c: &Config, page: i32) {
    super::invalidate_direct_test();
    reset_server_form(win);
    #[cfg(target_os = "macos")]
    {
        super::clear_macos_local_draft();
        win.set_ai_local_bearer_input(SharedString::default());
        win.set_ai_local_base_url_input(c.ai_local_base_url.as_str().into());
        win.set_ai_local_test_result(SharedString::default());
        let saved = super::super::settings_controller::ai_provider_index(&c.ai_provider, true);
        let preview = match page {
            1 => 1,
            2 if !matches!(saved, 2 | 3 | 5) => 0,
            3 => 4,
            _ => saved,
        };
        // Changing the index through ai-provider-changed would persist a
        // bridge or local server before the user chose to use it.
        win.set_ai_provider_index(preview);
        super::refresh_mlx_activity(win, c);
    }
    win.set_model_search("".into());
    win.set_show_unavailable_models(false);
    win.set_basalt_quarantine_pending(false);
    win.set_model_source_page(page);
    win.set_ai_bridge_test_result("".into());
    win.set_direct_apply_status("".into());
    win.set_cloud_service_index(cloud_service_index(&c.ai_provider));
    let target = target(win);
    let (url, _, model) = if matches!(target, ModelTarget::Cloud) && c.has_factory_bridge_example()
    {
        ("", "", "")
    } else {
        target.connection(c)
    };
    win.set_server_url(url.into());
    win.set_server_model(model.into());
    win.set_server_model_manual(false);
    win.set_server_key_saved(saved_key(c, target, url).is_some());
    win.set_server_vision(saved_server_vision(c, target));
    win.set_server_status("".into());
    #[cfg(any(windows, target_os = "linux"))]
    catalogue(win, c, "", &[]);
}

/// Inventory rows enter the same editor and verification path as typed addresses.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn open_discovered_server(
    win: &SettingsWindow,
    c: &Config,
    cloud: bool,
    url: &str,
    model: &str,
) {
    let page = if cloud { 2 } else { 1 };
    let same_address = ai::normalize_compatible_base_url(url)
        .ok()
        .is_some_and(|url| {
            ai::normalize_compatible_base_url(win.get_server_url().as_str()).ok() == Some(url)
        });
    if win.get_model_source_page() != page || !same_address {
        open_server_form(win, c, page);
        win.set_server_url(url.into());
    } else {
        invalidate(win, false);
    }
    if cloud {
        win.set_cloud_service_index(0);
    }
    win.set_server_status("".into());
    win.set_server_key_saved(saved_key(c, target(win), url).is_some());
    win.set_server_model(model.into());
    win.set_server_model_manual(false);
    let ids = win.get_server_options();
    use slint::Model;
    win.set_server_index(
        ids.iter()
            .position(|id| id.as_str() == model)
            .map_or(-1, |i| i as i32),
    );
}

fn status(win: &SettingsWindow, ru: bool, en: &str, russian: &str) {
    win.set_server_status(if ru { russian } else { en }.into());
}

enum Outcome {
    Models(Vec<String>),
    Answer { vision_verified: bool },
    TextOnlyFallback,
}

fn fetch(endpoint: &ai::AiEndpoint, apply: bool, want_vision: bool) -> anyhow::Result<Outcome> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if apply {
        rt.block_on(ai::probe_compatible_answer(endpoint))?;
        if want_vision {
            match rt.block_on(overlay_backend::vision::probe_vision_answer(endpoint)) {
                Ok(_) => Ok(Outcome::Answer {
                    vision_verified: true,
                }),
                Err(_) => Ok(Outcome::TextOnlyFallback),
            }
        } else {
            Ok(Outcome::Answer {
                vision_verified: false,
            })
        }
    } else {
        rt.block_on(ai::list_models_endpoint(endpoint))
            .map(Outcome::Models)
    }
}

fn show_models(w: &SettingsWindow, ids: Vec<String>, selected: &str, ru: bool) {
    let index = super::model_list_index(&ids, selected);
    let empty = ids.is_empty();
    let values = ids.into_iter().map(SharedString::from).collect::<Vec<_>>();
    w.set_server_options(ModelRc::new(VecModel::from(values)));
    w.set_server_index(index);
    if empty {
        status(
            w,
            ru,
            "The server listed no models. Enter the model ID.",
            "Сервер вернул пустой список. Введите ID модели.",
        );
    } else if !selected.is_empty() && index < 0 {
        status(
            w,
            ru,
            "Model ID is not listed. You can still test it.",
            "ID модели нет в списке. Её можно проверить.",
        );
    } else {
        w.set_server_status("".into());
    }
}

// A separately saved vision token can inherit its address from the text route.
// Keep it at that address when text moves. An unbound token has no safe recipient.
pub(crate) fn retain_vision_token_origin(
    vision_url: &mut String,
    vision_token: &mut String,
    old_text_url: &str,
    new_text_url: &str,
) {
    if !vision_url.trim().is_empty() || vision_token.is_empty() {
        return;
    }
    match ai::normalize_compatible_base_url(old_text_url) {
        Ok(old) if old != new_text_url => *vision_url = old,
        Err(_) => vision_token.clear(),
        _ => {}
    }
}

#[cfg(test)]
fn apply_endpoint(c: &mut Config, endpoint: ai::AiEndpoint) {
    apply_endpoint_with_vision(c, endpoint, None);
}

fn apply_endpoint_with_vision(
    c: &mut Config,
    endpoint: ai::AiEndpoint,
    verified_vision: Option<bool>,
) {
    // Capture whether Vision was still on the unconfigured factory default or
    // inheriting the text route BEFORE overwriting URL/bearer, so a negative
    // image check never leaves F8 silently inheriting the new text-only server.
    let was_factory_vision = c.vision_is_unconfigured_factory();
    let old_cloud_url = c.ai_base_url.clone();
    let old_cloud_bearer = c.ai_bearer.clone();
    let old_local_url = c.ai_local_base_url.clone();
    let old_local_bearer = c.ai_local_bearer.clone();
    let old_local_model = c.ai_local_model.clone();
    let cloud_vision_inherited =
        c.vision_provider == "cloud" && c.vision_base_url.trim().is_empty();
    let local_vision_inherited =
        c.vision_provider == "local" && c.vision_local_base_url.trim().is_empty();
    let local_vision_model_inherited =
        c.vision_provider == "local" && c.vision_local_model.trim().is_empty();
    if endpoint.is_local {
        retain_vision_token_origin(
            &mut c.vision_local_base_url,
            &mut c.vision_local_bearer,
            &c.ai_local_base_url,
            &endpoint.base_url,
        );
        let route_changed =
            c.ai_local_base_url != endpoint.base_url || c.ai_local_model != endpoint.model;
        if route_changed {
            c.ai_local_prep_model.clear();
            c.ai_local_vision = false;
            c.ai_local_thinking_override = None;
        }
        // Any server attached through the Model server / discovery editor is
        // explicitly external — always clear any managed catalog recipe / Basalt
        // pack file even when URL and model match a previously managed route so
        // Basalt/PolyStrata cannot auto-start on the next launch.
        if c.ai_local_recipe.is_some() {
            c.ai_local_thinking_override = None;
        }
        c.ai_local_recipe = None;
        c.ai_local_basalt_file.clear();
        if let Some(vision) = verified_vision {
            c.ai_local_vision = vision;
        }
        c.ai_provider = "local".into();
        c.ai_local_base_url = endpoint.base_url;
        c.ai_local_model = endpoint.model;
        c.ai_local_bearer = endpoint.bearer;
        // Any server attached through the Model server / discovery editor is
        // explicitly external, even if it listens on :8080 or :8090.
        c.ai_local_ownership = config::LocalServerOwnership::External;
    } else {
        retain_vision_token_origin(
            &mut c.vision_base_url,
            &mut c.vision_bearer,
            &c.ai_base_url,
            &endpoint.base_url,
        );
        let url_changed = ai::normalize_compatible_base_url(&c.ai_base_url)
            .ok()
            .as_deref()
            != Some(&endpoint.base_url);
        let model_changed = c.ai_model != endpoint.model;
        if url_changed {
            c.prep_model.clone_from(&endpoint.model);
            c.ai_reasoning_effort.clear();
        }
        if url_changed || model_changed {
            c.ai_cloud_vision = false;
        }
        if let Some(vision) = verified_vision {
            c.ai_cloud_vision = vision;
        }
        c.ai_provider = "cloud".into();
        c.ai_keyless_bridge_url = if endpoint.bearer.is_empty() {
            endpoint.base_url.clone()
        } else {
            String::new()
        };
        c.ai_base_url = endpoint.base_url;
        c.ai_model = endpoint.model;
        c.ai_bearer = endpoint.bearer;
    }
    if verified_vision == Some(true) {
        c.vision_provider = "same".into();
    } else if c.vision_provider == "same" && !c.same_text_model_accepts_images_declared() {
        c.vision_provider = "off".into();
    } else if !endpoint.is_local && c.vision_provider == "cloud" && verified_vision == Some(false) {
        if cloud_vision_inherited && c.vision_base_url.trim().is_empty() {
            let old_norm = ai::normalize_compatible_base_url(&old_cloud_url).ok();
            let new_norm = ai::normalize_compatible_base_url(&c.ai_base_url).ok();
            if was_factory_vision || old_norm.is_none() || old_norm == new_norm {
                c.vision_provider = "off".into();
            } else {
                // Preserve the previously working separate bridge explicitly
                // instead of silently inheriting the new text-only server.
                c.vision_base_url = old_cloud_url;
                if c.vision_bearer.is_empty() {
                    c.vision_bearer = old_cloud_bearer;
                }
            }
        }
    } else if endpoint.is_local && c.vision_provider == "local" {
        let old_norm = ai::normalize_compatible_base_url(&old_local_url).ok();
        let new_norm = ai::normalize_compatible_base_url(&c.ai_local_base_url).ok();
        let url_changed = old_norm.is_some() && old_norm != new_norm;
        let model_changed =
            !old_local_model.trim().is_empty() && old_local_model != c.ai_local_model;
        if url_changed && local_vision_inherited && c.vision_local_base_url.trim().is_empty() {
            c.vision_local_base_url = old_local_url;
            if c.vision_local_bearer.is_empty() {
                c.vision_local_bearer = old_local_bearer;
            }
        }
        if local_vision_model_inherited
            && (url_changed || model_changed)
            && !old_local_model.trim().is_empty()
        {
            c.vision_local_model = old_local_model;
        }
    }
    // Fail-closed invariant: after a failed image probe, F8 must never resolve
    // to the exact (base_url, model) endpoint that just failed vision verification.
    if verified_vision == Some(false) {
        let failed_url = if endpoint.is_local {
            ai::normalize_compatible_base_url(&c.ai_local_base_url).ok()
        } else {
            ai::normalize_compatible_base_url(&c.ai_base_url).ok()
        };
        let failed_model = if endpoint.is_local {
            c.ai_local_model.as_str()
        } else {
            c.ai_model.as_str()
        };
        if let Some(vep) = c.vision_endpoint() {
            let vision_url = ai::normalize_compatible_base_url(&vep.base_url).ok();
            let points_at_failed_endpoint = vision_url.is_some()
                && vision_url == failed_url
                && (vep.model == failed_model
                    || (!endpoint.is_local
                        && c.vision_provider == "cloud"
                        && c.vision_base_url.trim().is_empty()));
            if points_at_failed_endpoint {
                c.vision_provider = "off".into();
            }
        }
    }
}

fn same_connection(c: &Config, before: &Config) -> bool {
    c.same_local_route(before)
        && ModelTarget::Cloud.connection(c) == ModelTarget::Cloud.connection(before)
        && c.vision_provider == before.vision_provider
        && c.vision_base_url == before.vision_base_url
        && c.vision_bearer == before.vision_bearer
        && c.vision_model == before.vision_model
        && c.vision_local_base_url == before.vision_local_base_url
        && c.vision_local_bearer == before.vision_local_bearer
        && c.vision_local_model == before.vision_local_model
        && c.codex_vision_model == before.codex_vision_model
        && c.ai_cloud_vision == before.ai_cloud_vision
        && c.ai_local_vision == before.ai_local_vision
        && match c.ai_provider.as_str() {
            "openai" => {
                c.openai_base_url == before.openai_base_url && c.openai_model == before.openai_model
            }
            "anthropic" => {
                c.anthropic_base_url == before.anthropic_base_url
                    && c.anthropic_model == before.anthropic_model
            }
            "codex" => c.codex_model == before.codex_model,
            _ => true,
        }
}

// Only publish the new route in memory after its atomic disk write succeeds.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn save_verified<E>(
    c: &mut Config,
    endpoint: ai::AiEndpoint,
    save: impl FnOnce(&Config) -> Result<(), E>,
) -> Result<(), E> {
    save_verified_with_vision(c, endpoint, None, save)
}

fn save_verified_with_vision<E>(
    c: &mut Config,
    endpoint: ai::AiEndpoint,
    verified_vision: Option<bool>,
    save: impl FnOnce(&Config) -> Result<(), E>,
) -> Result<(), E> {
    let mut next = c.clone();
    apply_endpoint_with_vision(&mut next, endpoint, verified_vision);
    save(&next)?;
    *c = next;
    Ok(())
}

fn uses_strata(c: &Config) -> bool {
    local_ai::is_managed_strata_config(c)
        || c.vision_endpoint()
            .is_some_and(|e| local_ai::is_managed_strata_endpoint(&e.base_url))
}

// The previous owned Strata can release GPU memory after the new route has
// been saved. Serialize with in-flight requests and engine switches, and
// recheck both the text route and any separately configured vision server.
fn release_previous_strata(shared: SharedConfig) {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        let Ok(_ai) = rt.block_on(ai::acquire_exclusive_ai()) else {
            return;
        };
        let Some(_engine) = local_ai::blocking_acquire_lifecycle(&local_ai::lifecycle_lock())
        else {
            return;
        };
        let c = shared.read();
        if !uses_strata(&c) {
            local_ai::stop_strata();
        }
    });
}

struct ServerRequest {
    ticket: u64,
    before: Config,
    endpoint: ai::AiEndpoint,
    apply: bool,
    want_vision: bool,
}

impl ServerRequest {
    fn new(before: Config, endpoint: ai::AiEndpoint, apply: bool, want_vision: bool) -> Self {
        Self {
            ticket: EDIT.fetch_add(1, Ordering::Relaxed) + 1,
            before,
            endpoint,
            apply,
            want_vision,
        }
    }
}

fn commit_verified_endpoint(
    w: &SettingsWindow,
    shared: &SharedConfig,
    overlay: &slint::Weak<OverlayBarWindow>,
    before: &Config,
    endpoint: ai::AiEndpoint,
    vision_verified: bool,
    (status_en, status_ru): (&str, &str),
) {
    let mut c = shared.write();
    let ru = c.ui_is_ru();
    if c.deep_lock || !same_connection(&c, before) {
        w.set_server_status("".into());
        return;
    }
    let page = if endpoint.is_local { 1 } else { 2 };
    if save_verified_with_vision(&mut c, endpoint, Some(vision_verified), config::save).is_err() {
        status(
            w,
            ru,
            "The model answered, but saving failed.",
            "Модель ответила, но сохранить подключение не удалось.",
        );
        return;
    }
    ai::set_local_no_think(c.ai_provider == "local" && !c.ai_local_thinking);
    ai::set_reasoning_efforts(c.reasoning_efforts());
    let release_strata = before.ai_provider == "local"
        && local_ai::is_managed_strata_config(before)
        && !uses_strata(&c)
        && local_ai::strata_running();
    let (url, key, model) = target(w).connection(&c);
    w.set_server_url(url.into());
    w.set_server_model(model.into());
    w.set_server_token("".into());
    clear_typed_token_origin();
    w.set_server_key_saved(!key.is_empty());
    w.set_server_clear_key(false);
    w.set_server_vision(vision_verified);
    w.set_model_source_page(page);
    clear_fallback(w);
    drop(c);
    if release_strata {
        release_previous_strata(shared.clone());
    }
    populate_token_status(w, shared);
    if let Some(bar) = overlay.upgrade() {
        refresh_lock_chip(&bar, shared);
    }
    status(w, ru, status_en, status_ru);
}

fn finish(
    w: &SettingsWindow,
    shared: &SharedConfig,
    overlay: &slint::Weak<OverlayBarWindow>,
    request: ServerRequest,
    outcome: anyhow::Result<Outcome>,
) {
    let ServerRequest {
        ticket,
        before,
        endpoint,
        apply,
        want_vision,
    } = request;
    if EDIT.load(Ordering::Relaxed) != ticket {
        return;
    }
    w.set_server_busy(false);
    w.set_server_verifying(false);
    let c = shared.read();
    let ru = c.ui_is_ru();
    if (endpoint.is_local != (w.get_model_source_page() == 1))
        || ai::normalize_compatible_base_url(w.get_server_url().as_str())
            .ok()
            .as_deref()
            != Some(endpoint.base_url.as_str())
        || draft_key_bound(
            &c,
            target(w),
            &endpoint.base_url,
            w.get_server_token().as_str(),
            current_typed_token_origin().as_deref(),
            w.get_server_clear_key(),
        ) != endpoint.bearer
        || (apply && w.get_server_model().trim() != endpoint.model)
        || (apply && w.get_server_vision() != want_vision)
        || c.deep_lock
        || !same_connection(&c, &before)
    {
        w.set_server_status("".into());
        return;
    }
    match outcome {
        Ok(Outcome::Models(ids)) => {
            #[cfg(any(windows, target_os = "linux"))]
            catalogue(w, &c, &endpoint.base_url, &ids);
            show_models(w, ids, w.get_server_model().trim(), ru);
        }
        Ok(Outcome::Answer { vision_verified }) => {
            drop(c);
            let (en, ru_msg) = if vision_verified {
                (
                    "Model and screenshots verified. Connection saved.",
                    "Модель и скриншоты проверены. Подключение сохранено.",
                )
            } else {
                (
                    "The model answered. Connection saved.",
                    "Модель ответила. Подключение сохранено.",
                )
            };
            commit_verified_endpoint(
                w,
                shared,
                overlay,
                &before,
                endpoint,
                vision_verified,
                (en, ru_msg),
            );
        }
        Ok(Outcome::TextOnlyFallback) => {
            drop(c);
            *FALLBACK_TEXT_ONLY.lock().unwrap_or_else(|p| p.into_inner()) =
                Some((ticket, before, endpoint));
            w.set_server_vision_fallback_ready(true);
            status(
                w,
                ru,
                "The model answered text, but did not confirm screenshot support. Previous connection kept.",
                "Модель ответила по тексту, но не подтвердила работу со скриншотами. Прежнее подключение сохранено.",
            );
        }
        Err(error) => {
            let code = error
                .downcast_ref::<ai::CompatibleHttpStatus>()
                .map(|s| s.0);
            let (en, russian) = failure_copy(code, apply);
            status(w, ru, en, russian);
        }
    }
}

fn failure_copy(code: Option<u16>, apply: bool) -> (&'static str, &'static str) {
    match code {
        Some(401 | 403) => (
            "Access denied. Check the token.",
            "Доступ запрещён. Проверьте токен.",
        ),
        Some(404) if apply => (
            "Address or model not found.",
            "Адрес или модель не найдены.",
        ),
        Some(404) => (
            "No model list at this address. Enter an ID.",
            "Списка моделей по этому адресу нет. Введите ID.",
        ),
        Some(429) => (
            "Too many requests. Try again later.",
            "Слишком много запросов. Повторите позже.",
        ),
        _ if apply => (
            "No answer. Check the address and model ID.",
            "Нет ответа. Проверьте адрес и ID модели.",
        ),
        _ => (
            "Could not load models. Check the address.",
            "Не удалось загрузить модели. Проверьте адрес.",
        ),
    }
}

fn submit(
    w: &SettingsWindow,
    shared: SharedConfig,
    overlay: slint::Weak<OverlayBarWindow>,
    apply: bool,
) {
    if w.get_server_busy()
        || !(w.get_model_source_page() == 1
            || (w.get_model_source_page() == 2 && w.get_cloud_service_index() == 0))
    {
        return;
    }
    let before = shared.read().clone();
    let ru = before.ui_is_ru();
    if before.deep_lock {
        w.set_server_status(overlay_backend::deep_lock::blocked_notice(ru).into());
        return;
    }
    let Ok(url) = ai::normalize_compatible_base_url(w.get_server_url().as_str()) else {
        status(
            w,
            ru,
            "Enter an HTTP or HTTPS server address.",
            "Введите HTTP- или HTTPS-адрес сервера.",
        );
        return;
    };
    let model = w.get_server_model().trim().to_string();
    if apply && (model.is_empty() || model.len() > 512 || model.chars().any(char::is_control)) {
        status(
            w,
            ru,
            "Choose or enter a model ID.",
            "Выберите или введите ID модели.",
        );
        return;
    }
    let key = draft_key_bound(
        &before,
        target(w),
        &url,
        w.get_server_token().as_str(),
        current_typed_token_origin().as_deref(),
        w.get_server_clear_key(),
    );
    let is_local = w.get_model_source_page() == 1;
    let endpoint = ai::AiEndpoint {
        base_url: url,
        bearer: key,
        model,
        protocol: ai::AiProtocol::OpenAiCompatible,
        reasoning_effort: None,
        is_local,
        local_policy: is_local.then(|| {
            overlay_backend::local_ai::catalog::LocalRequestPolicy::external(
                before.ai_local_thinking,
            )
        }),
    };
    let want_vision = apply && w.get_server_vision();
    let request = ServerRequest::new(before, endpoint, apply, want_vision);
    clear_fallback(w);
    w.set_server_busy(true);
    w.set_server_verifying(apply);
    status(w, ru, "Checking the server…", "Проверяем сервер…");
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let outcome = fetch(&request.endpoint, apply, want_vision);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            finish(&w, &shared, &overlay, request, outcome);
        });
    });
}

pub(super) fn wire(
    win: &SettingsWindow,
    cfg: &SharedConfig,
    overlay: &slint::Weak<OverlayBarWindow>,
) {
    let weak = win.as_weak();
    let shared = cfg.clone();
    win.on_model_source_browse(move |page| {
        if let Some(w) = weak.upgrade() {
            // Guided setup and the voice settings can jump here even when
            // the connection editor is hidden behind Omarchy's tools page.
            if !(0..=super::super::settings_controller::MODEL_ENGINE_SETUP).contains(&page) {
                return;
            }
            w.set_model_advanced_open(false);
            if page != w.get_model_source_page() {
                open_server_form(&w, &shared.read(), page);
            }
        }
    });
    let weak = win.as_weak();
    #[cfg(not(target_os = "macos"))]
    let shared = cfg.clone();
    win.on_server_edited(move |source_changed| {
        if let Some(w) = weak.upgrade() {
            #[cfg(target_os = "macos")]
            {
                super::on_macos_local_draft_edited(&w, source_changed);
            }
            #[cfg(not(target_os = "macos"))]
            {
                // Model editing can continue while /models loads. Only a completion
                // depends on which ID was in the editor when its request started.
                if source_changed || w.get_server_verifying() {
                    invalidate(&w, source_changed);
                } else {
                    clear_fallback(&w);
                }
                if source_changed {
                    let norm_url =
                        ai::normalize_compatible_base_url(w.get_server_url().as_str()).ok();
                    let typed_token = w.get_server_token();
                    if typed_token.trim().is_empty() {
                        clear_typed_token_origin();
                    } else {
                        let mut bound = TYPED_TOKEN_URL.lock().unwrap_or_else(|p| p.into_inner());
                        match (&*bound, &norm_url) {
                            (Some(prev), Some(curr)) if prev == curr => {}
                            (None, Some(curr)) => {
                                *bound = Some(curr.clone());
                            }
                            _ => {
                                *bound = None;
                                drop(bound);
                                w.set_server_token("".into());
                                w.set_server_clear_key(false);
                            }
                        }
                    }
                    let c = shared.read();
                    w.set_server_key_saved(
                        saved_key(&c, target(&w), w.get_server_url().as_str()).is_some(),
                    );
                    #[cfg(any(windows, target_os = "linux"))]
                    catalogue(&w, &c, "", &[]);
                }
                w.set_server_status("".into());
            }
        }
    });
    let weak = win.as_weak();
    let shared = cfg.clone();
    let overlay_req = overlay.clone();
    win.on_server_request(move |apply| {
        if let Some(w) = weak.upgrade() {
            submit(&w, shared.clone(), overlay_req.clone(), apply);
        }
    });
    let weak = win.as_weak();
    let shared = cfg.clone();
    let overlay_fallback = overlay.clone();
    win.on_server_apply_text_only(move || {
        let Some(w) = weak.upgrade() else { return };
        let pending = FALLBACK_TEXT_ONLY
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some((ticket, before, endpoint)) = pending else {
            w.set_server_vision_fallback_ready(false);
            return;
        };
        if EDIT.load(Ordering::Relaxed) != ticket {
            w.set_server_vision_fallback_ready(false);
            return;
        }
        commit_verified_endpoint(
            &w,
            &shared,
            &overlay_fallback,
            &before,
            endpoint,
            false,
            (
                "Connection saved for text answers only.",
                "Подключение сохранено только для текстовых ответов.",
            ),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p100_gets_the_appended_cloud_service_entry_without_moving_existing_indices() {
        assert_eq!(cloud_service_index("cloud"), 0);
        assert_eq!(cloud_service_index("openai"), 1);
        assert_eq!(cloud_service_index("anthropic"), 2);
        assert_eq!(cloud_service_index("codex"), 3);
        assert_eq!(
            cloud_service_index("p100"),
            4,
            "P100 is appended, never substituted for the bridge"
        );
        assert_eq!(
            cloud_service_index("subscription"),
            5,
            "Ninitux subscription gets its own card instead of falling into bridge"
        );
        assert_eq!(cloud_service_index(""), 0);
    }

    #[test]
    fn verified_server_switch_sets_only_compatible_routes() {
        let mut c = Config {
            ai_provider: "cloud".into(),
            ai_base_url: "https://bridge.invalid/v1".into(),
            ai_local_base_url: "http://localhost:8080/v1".into(),
            ai_local_model: "old".into(),
            ai_local_prep_model: "old-prep".into(),
            ai_local_bearer: "old-key".into(),
            ai_local_vision: true,
            ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
            ai_local_thinking_override: Some(
                overlay_backend::local_ai::catalog::ThinkingOverride::Auto,
            ),
            vision_provider: "same".into(),
            stt_provider: "gigaam".into(),
            ..Config::default()
        };
        let endpoint = ai::AiEndpoint {
            base_url: "http://localhost:8123/v1".into(),
            bearer: String::new(),
            model: "manual-alias".into(),
            protocol: ai::AiProtocol::OpenAiCompatible,
            reasoning_effort: None,
            is_local: true,
            local_policy: None,
        };
        apply_endpoint(&mut c, endpoint.clone());
        assert_eq!(c.ai_provider, "local");
        assert_eq!(c.ai_local_base_url, endpoint.base_url);
        assert_eq!(c.ai_local_model, "manual-alias");
        assert!(c.ai_local_bearer.is_empty() && c.ai_local_prep_model.is_empty());
        assert!(c.ai_local_recipe.is_none());
        assert!(c.ai_local_thinking_override.is_none());
        assert_eq!(c.vision_provider, "off");
        assert_eq!(c.stt_provider, "gigaam");
        assert_eq!(c.ai_base_url, "https://bridge.invalid/v1");
        c.ai_local_vision = true;
        c.vision_provider = "same".into();
        c.ai_local_prep_model = "verified-prep".into();
        apply_endpoint(&mut c, endpoint);
        assert!(c.ai_local_vision);
        assert_eq!(c.ai_local_prep_model, "verified-prep");
        assert_eq!(c.vision_provider, "same");
    }

    #[test]
    fn a_saved_bearer_is_scoped_to_the_same_server_and_can_be_cleared() {
        let c = Config {
            ai_local_base_url: "https://example.invalid/a/v1/chat/completions".into(),
            ai_local_bearer: "synthetic".into(),
            ..Config::default()
        };
        let same = "https://example.invalid/a/v1";
        assert_eq!(
            draft_key(&c, ModelTarget::Local, same, "", false),
            "synthetic"
        );
        assert_eq!(draft_key(&c, ModelTarget::Local, same, "", true), "");
        assert_eq!(
            draft_key(
                &c,
                ModelTarget::Local,
                "https://example.invalid/b/v1",
                "",
                false
            ),
            ""
        );
        assert_eq!(
            draft_key(
                &c,
                ModelTarget::Local,
                "https://other.invalid/a/v1",
                "",
                false
            ),
            ""
        );
        assert_eq!(
            draft_key(&c, ModelTarget::Local, same, " replacement ", false),
            "replacement"
        );
        // Typed key bound to server A MUST NOT be sent when destination URL changes to server B.
        assert_eq!(
            draft_key_bound(
                &c,
                ModelTarget::Local,
                "https://example.invalid/b/v1",
                "typed-for-a",
                Some("https://example.invalid/a/v1"),
                false,
            ),
            ""
        );
        assert_eq!(
            draft_key_bound(
                &c,
                ModelTarget::Local,
                "https://example.invalid/b/v1",
                "typed-for-b",
                Some("https://example.invalid/b/v1"),
                false,
            ),
            "typed-for-b"
        );
    }
    #[test]
    fn untouched_bridge_example_is_hidden_but_verified_or_edited_profiles_are_preserved() {
        let mut c = Config::defaults();
        assert!(c.has_factory_bridge_example());
        c.ai_keyless_bridge_url = c.ai_base_url.clone();
        assert!(!c.has_factory_bridge_example());
        c.ai_keyless_bridge_url.clear();
        c.ai_bearer = "fixture".into();
        assert!(!c.has_factory_bridge_example());
        c.ai_bearer.clear();
        c.ai_model = "chosen".into();
        assert!(!c.has_factory_bridge_example());
    }

    #[test]
    fn changing_text_servers_keeps_separate_vision_tokens_at_the_old_address() {
        for provider in ["cloud", "local"] {
            let original = "https://old.invalid/v1";
            let mut c = Config {
                ai_provider: provider.into(),
                vision_provider: provider.into(),
                ai_base_url: original.into(),
                ai_local_base_url: original.into(),
                vision_bearer: "cloud-vision".into(),
                vision_local_bearer: "local-vision".into(),
                ..Config::default()
            };
            let mut chosen = c.ai_endpoint(false);
            chosen.base_url = "https://new.invalid/v1".into();
            chosen.bearer = "new-text-token".into();
            let expected = c.vision_endpoint().map(|e| (e.base_url, e.bearer));
            apply_endpoint(&mut c, chosen);
            assert_eq!(
                c.vision_endpoint().map(|e| (e.base_url, e.bearer)),
                expected
            );
        }
        let mut url = String::new();
        let mut token = "unbound".to_string();
        retain_vision_token_origin(&mut url, &mut token, "", "https://new.invalid/v1");
        assert!(token.is_empty());
    }

    #[test]
    fn changing_cloud_drafts_never_reuses_another_destinations_saved_key() {
        let c = Config {
            ai_base_url: "https://one.invalid/custom/v1".into(),
            ai_bearer: "saved-fixture".into(),
            ai_local_base_url: "https://two.invalid/custom/v1".into(),
            ai_local_bearer: "other-fixture".into(),
            ..Config::default()
        };
        assert_eq!(
            draft_key(
                &c,
                ModelTarget::Cloud,
                "https://one.invalid/custom/v1/models",
                "",
                false
            ),
            "saved-fixture"
        );
        assert_eq!(
            draft_key(&c, ModelTarget::Cloud, &c.ai_local_base_url, "", false),
            ""
        );
        assert_eq!(
            draft_key(
                &c,
                ModelTarget::Cloud,
                &c.ai_local_base_url,
                "draft-fixture",
                false
            ),
            "draft-fixture"
        );
        assert!(!same_connection(
            &Config {
                ai_bearer: String::new(),
                ..c.clone()
            },
            &c
        ));
    }

    #[cfg(all(not(target_os = "macos"), not(feature = "remote-ui")))]
    static WINDOW_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(all(not(target_os = "macos"), not(feature = "remote-ui")))]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn newer_models_and_manual_input_survive_reversed_replies_and_a_late_failure() {
        use slint::Model;
        let _guard = WINDOW_TESTS.lock().unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let win = SettingsWindow::new().unwrap();
        let c = Config {
            ui_language: "en".into(),
            ai_provider: "cloud".into(),
            ai_model: "previous".into(),
            ai_base_url: "https://one.invalid/v1".into(),
            ..Config::default()
        };
        let shared = config::shared_from(c.clone());
        let bar = slint::Weak::default();
        wire(&win, &shared, &bar);
        open_server_form(&win, &c, 2);
        let stale_list = ServerRequest::new(c.clone(), c.ai_endpoint(false), false, false);
        let stale_error = ServerRequest::new(c.clone(), c.ai_endpoint(false), false, false);
        win.set_server_url("https://two.invalid/api/models".into());
        win.set_server_token("fixture".into());
        win.invoke_server_edited(true);
        let mut endpoint = c.ai_endpoint(false);
        endpoint.base_url = "https://two.invalid/api".into();
        endpoint.bearer = "fixture".into();
        let latest = ServerRequest::new(c.clone(), endpoint, false, false);
        win.set_server_busy(true);
        win.set_server_model("manual-id".into());
        win.invoke_server_edited(false);
        assert!(win.get_server_busy());
        finish(
            &win,
            &shared,
            &bar,
            latest,
            Ok(Outcome::Models(vec!["new".into()])),
        );
        let current_status = win.get_server_status();
        finish(
            &win,
            &shared,
            &bar,
            stale_error,
            Err(ai::CompatibleHttpStatus(401).into()),
        );
        finish(
            &win,
            &shared,
            &bar,
            stale_list,
            Ok(Outcome::Models(vec!["obsolete".into()])),
        );
        assert_eq!(win.get_server_status(), current_status);
        assert_eq!(win.get_server_options().row_count(), 1);
        assert_eq!(
            win.get_server_options().row_data(0).unwrap().as_str(),
            "new"
        );
        assert_eq!(win.get_server_index(), -1);
        assert_eq!(win.get_server_model().as_str(), "manual-id");
        assert_eq!(win.get_server_token().as_str(), "fixture");
        assert!(same_connection(&shared.read(), &c));
    }

    #[cfg(all(not(target_os = "macos"), not(feature = "remote-ui")))]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn close_and_applied_import_invalidate_probes_and_reseed_the_saved_profile() {
        let _guard = WINDOW_TESTS.lock().unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let w = SettingsWindow::new().unwrap();
        let old = Config {
            ai_provider: "local".into(),
            ai_local_base_url: "https://previous.invalid/v1".into(),
            ai_local_model: "previous-model".into(),
            ..Config::default()
        };
        let shared = config::shared_from(old.clone());
        let bar = slint::Weak::default();
        wire(&w, &shared, &bar);
        open_server_form(&w, &old, 1);
        w.set_server_token("unsaved-old-key".into());
        w.set_server_busy(true);
        w.set_server_verifying(true);
        let closed_probe = ServerRequest::new(old.clone(), old.ai_endpoint(false), true, false);
        reset_server_form(&w);
        finish(
            &w,
            &shared,
            &bar,
            closed_probe,
            Ok(Outcome::Answer {
                vision_verified: false,
            }),
        );
        assert_eq!(shared.read().ai_provider, "local");
        assert!(!w.get_server_busy() && !w.get_server_verifying());
        assert!(w.get_server_status().is_empty() && w.get_server_token().is_empty());

        open_server_form(&w, &old, 1);
        let superseded = ServerRequest::new(old.clone(), old.ai_endpoint(false), true, false);
        let imported = Config {
            ai_provider: "cloud".into(),
            ai_base_url: "https://new.invalid/custom".into(),
            ai_bearer: "imported-key".into(),
            ai_model: "imported-model".into(),
            ..old.clone()
        };
        let merged = config::apply_server_settings(&old, imported);
        assert!(
            crate::settings_import_export::commit_import(&shared, &old, merged, |_| Ok(()))
                .unwrap()
        );
        w.set_model_advanced_open(true);
        w.set_model_search("old query".into());
        w.set_show_unavailable_models(true);
        crate::settings_controller::refresh_imported_settings(&w, &shared, &old);
        finish(
            &w,
            &shared,
            &bar,
            superseded,
            Ok(Outcome::Answer {
                vision_verified: false,
            }),
        );
        // Imports return to the summary. Browsing the picker must not commit
        // a draft or change the newly imported answer route.
        assert_eq!(
            w.get_model_source_page(),
            crate::settings_controller::MODEL_OVERVIEW
        );
        w.invoke_model_source_browse(crate::settings_controller::MODEL_PICKER);
        assert_eq!(shared.read().ai_endpoint(false).model, "imported-model");
        assert!(!w.get_model_advanced_open() && !w.get_show_unavailable_models());
        assert!(w.get_model_search().is_empty());
        assert!(w.get_server_token().is_empty() && w.get_server_status().is_empty());
        assert_eq!(shared.read().ai_endpoint(false).model, "imported-model");
        w.invoke_model_source_browse(2);
        assert_eq!(w.get_model_source_page(), 2);
        assert_eq!(w.get_server_url().as_str(), "https://new.invalid/custom");
        assert_eq!(w.get_server_model().as_str(), "imported-model");
        assert!(w.get_server_key_saved());
        assert!(w.get_server_token().is_empty() && w.get_server_status().is_empty());
        let c = shared.read();
        assert_eq!(
            draft_key(&c, target(&w), w.get_server_url().as_str(), "", false),
            "imported-key"
        );
        assert_eq!(c.ai_endpoint(false).model, "imported-model");
    }

    #[test]
    fn disk_failure_keeps_the_active_route_and_allows_the_verified_draft_to_retry() {
        let mut c = Config {
            ai_provider: "local".into(),
            ai_local_base_url: "https://old.invalid/v1".into(),
            ai_local_model: "old".into(),
            ai_base_url: "https://previous.invalid/v1".into(),
            ai_model: "previous".into(),
            ai_bearer: "saved".into(),
            ..Config::default()
        };
        let original = c.clone();
        let mut draft = c.ai_endpoint(false);
        draft.base_url = "https://new.invalid/custom".into();
        draft.model = "working-unlisted-model".into();
        draft.is_local = false;
        assert!(save_verified(&mut c, draft.clone(), |_| Err(())).is_err());
        assert!(same_connection(&original, &c));
        assert!(save_verified(&mut c, draft.clone(), |_| Ok::<_, ()>(())).is_ok());
        let active = c.ai_endpoint(false);
        assert_eq!(active.base_url, draft.base_url);
        assert_eq!(active.model, draft.model);
        assert_eq!(c.ai_keyless_bridge_url, draft.base_url);
        assert!(active.bearer.is_empty());
        assert!(!active.is_local);
        assert_eq!(c.ai_provider, "cloud");
        assert_eq!(c.ai_local_model, original.ai_local_model);
        draft.bearer = "replacement".into();
        apply_endpoint(&mut c, draft);
        assert!(c.ai_keyless_bridge_url.is_empty());
        assert_eq!(c.ai_bearer, "replacement");
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn verified_vision_sets_cloud_or_local_flag_and_resets_when_model_or_url_changes() {
        let mut c = Config::defaults();
        let cloud_ep = ai::AiEndpoint {
            base_url: "https://proxy.invalid/v1".into(),
            bearer: "tok".into(),
            model: "vlm-1".into(),
            protocol: ai::AiProtocol::OpenAiCompatible,
            reasoning_effort: None,
            is_local: false,
            local_policy: None,
        };
        apply_endpoint_with_vision(&mut c, cloud_ep.clone(), Some(true));
        assert_eq!(c.ai_provider, "cloud");
        assert!(c.ai_cloud_vision);
        assert_eq!(c.vision_provider, "same");
        assert!(c.vision_endpoint().is_some());

        // Switching to a different model without verifying vision resets ai_cloud_vision
        // and disables "same" (fail-closed).
        let mut text_ep = cloud_ep;
        text_ep.model = "text-only-2".into();
        apply_endpoint_with_vision(&mut c, text_ep.clone(), Some(false));
        assert!(!c.ai_cloud_vision);
        assert_eq!(c.vision_provider, "off");
        assert!(c.vision_endpoint().is_none());

        // Factory vision_provider="cloud" must NOT silently inherit a new text-only server.
        let mut factory = Config::defaults();
        assert!(factory.vision_is_unconfigured_factory());
        apply_endpoint_with_vision(&mut factory, text_ep.clone(), Some(false));
        assert_eq!(factory.vision_provider, "off");
        assert!(factory.vision_endpoint().is_none());

        // Previously configured bridge with key and empty vision_base_url keeps
        // its old Vision bridge explicitly instead of inheriting the new text-only server.
        let mut prev_bridge = Config::defaults();
        prev_bridge.ai_provider = "cloud".into();
        prev_bridge.ai_base_url = "https://old-vision-bridge.invalid/v1".into();
        prev_bridge.ai_bearer = "old-tok".into();
        prev_bridge.vision_provider = "cloud".into();
        prev_bridge.vision_base_url.clear();
        prev_bridge.vision_bearer.clear();
        apply_endpoint_with_vision(&mut prev_bridge, text_ep.clone(), Some(false));
        assert_eq!(prev_bridge.vision_provider, "cloud");
        assert_eq!(
            prev_bridge.vision_base_url,
            "https://old-vision-bridge.invalid/v1"
        );
        assert_eq!(prev_bridge.vision_bearer, "old-tok");
        assert_ne!(
            prev_bridge.vision_endpoint().map(|e| e.base_url),
            Some(text_ep.base_url.clone())
        );

        // Switching model on the SAME cloud URL with inherited vision_base_url
        // and verified_vision=false disables F8 instead of inheriting text-only.
        let mut same_host_inherited = Config::defaults();
        same_host_inherited.ai_provider = "cloud".into();
        same_host_inherited.ai_base_url = text_ep.base_url.clone();
        same_host_inherited.ai_bearer = "tok".into();
        same_host_inherited.vision_provider = "cloud".into();
        same_host_inherited.vision_base_url.clear();
        apply_endpoint_with_vision(&mut same_host_inherited, text_ep.clone(), Some(false));
        assert_eq!(same_host_inherited.vision_provider, "off");

        // Switching local server with inherited vision_local_base_url + empty
        // vision_local_model preserves the previous local Vision URL, bearer, AND model.
        let mut prev_local = Config::defaults();
        prev_local.ai_provider = "local".into();
        prev_local.ai_local_base_url = "http://127.0.0.1:11434/v1".into();
        prev_local.ai_local_bearer = "old-ltok".into();
        prev_local.ai_local_model = "old-local-vlm".into();
        prev_local.vision_provider = "local".into();
        prev_local.vision_local_base_url.clear();
        prev_local.vision_local_bearer.clear();
        prev_local.vision_local_model.clear();
        let new_local_ep = ai::AiEndpoint {
            base_url: "http://127.0.0.1:1234/v1".into(),
            bearer: String::new(),
            model: "new-local-text".into(),
            protocol: ai::AiProtocol::OpenAiCompatible,
            reasoning_effort: None,
            is_local: true,
            local_policy: None,
        };
        apply_endpoint_with_vision(&mut prev_local, new_local_ep.clone(), Some(false));
        assert_eq!(prev_local.vision_provider, "local");
        assert_eq!(
            prev_local.vision_local_base_url,
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(prev_local.vision_local_bearer, "old-ltok");
        assert_eq!(prev_local.vision_local_model, "old-local-vlm");

        // Same case with a SEPARATE vision_local_bearer (so retain_vision_token_origin
        // fills vision_local_base_url first): vision_local_model MUST still preserve
        // the old model and keep the separate vision bearer intact.
        let mut prev_local_sep_key = Config::defaults();
        prev_local_sep_key.ai_provider = "local".into();
        prev_local_sep_key.ai_local_base_url = "http://127.0.0.1:11434/v1".into();
        prev_local_sep_key.ai_local_bearer = "old-text-tok".into();
        prev_local_sep_key.ai_local_model = "old-local-vlm".into();
        prev_local_sep_key.vision_provider = "local".into();
        prev_local_sep_key.vision_local_base_url.clear();
        prev_local_sep_key.vision_local_bearer = "separate-vision-tok".into();
        prev_local_sep_key.vision_local_model.clear();
        apply_endpoint_with_vision(&mut prev_local_sep_key, new_local_ep, Some(false));
        assert_eq!(prev_local_sep_key.vision_provider, "local");
        assert_eq!(
            prev_local_sep_key.vision_local_base_url,
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            prev_local_sep_key.vision_local_bearer,
            "separate-vision-tok"
        );
        assert_eq!(prev_local_sep_key.vision_local_model, "old-local-vlm");
        let vep = prev_local_sep_key
            .vision_endpoint()
            .expect("preserved local vision endpoint");
        assert_eq!(vep.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(vep.model, "old-local-vlm");

        // Same local server URL explicitly set on Vision, empty vision_local_model,
        // switching to a DIFFERENT text-only model on the SAME server: preserves old
        // vision model so vision_endpoint() does NOT switch to the failed text-only model.
        let mut same_local_url_new_model = Config::defaults();
        same_local_url_new_model.ai_provider = "local".into();
        same_local_url_new_model.ai_local_base_url = "http://127.0.0.1:11434/v1".into();
        same_local_url_new_model.ai_local_model = "old-local-vlm".into();
        same_local_url_new_model.vision_provider = "local".into();
        same_local_url_new_model.vision_local_base_url = "http://127.0.0.1:11434/v1".into();
        same_local_url_new_model.vision_local_model.clear();
        let same_url_text_ep = ai::AiEndpoint {
            base_url: "http://127.0.0.1:11434/v1".into(),
            bearer: String::new(),
            model: "new-text-only".into(),
            protocol: ai::AiProtocol::OpenAiCompatible,
            reasoning_effort: None,
            is_local: true,
            local_policy: None,
        };
        apply_endpoint_with_vision(
            &mut same_local_url_new_model,
            same_url_text_ep.clone(),
            Some(false),
        );
        assert_eq!(same_local_url_new_model.vision_provider, "local");
        assert_eq!(same_local_url_new_model.vision_local_model, "old-local-vlm");
        let preserved = same_local_url_new_model
            .vision_endpoint()
            .expect("old vision model preserved");
        assert_eq!(preserved.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(preserved.model, "old-local-vlm");

        // If the previous local model was the SAME model that just failed vision (or empty),
        // F8 turns off instead of resolving to the failed model.
        let mut unrecoverable_local = Config::defaults();
        unrecoverable_local.ai_provider = "local".into();
        unrecoverable_local.ai_local_base_url = "http://127.0.0.1:11434/v1".into();
        unrecoverable_local.ai_local_model = "new-text-only".into();
        unrecoverable_local.vision_provider = "local".into();
        unrecoverable_local.vision_local_base_url = "http://127.0.0.1:11434/v1".into();
        unrecoverable_local.vision_local_model.clear();
        apply_endpoint_with_vision(&mut unrecoverable_local, same_url_text_ep, Some(false));
        assert_eq!(unrecoverable_local.vision_provider, "off");
        assert!(unrecoverable_local.vision_endpoint().is_none());

        // Separately configured cloud Vision route IS preserved on text-only fallback.
        let mut separate_vision = Config::defaults();
        separate_vision.vision_provider = "cloud".into();
        separate_vision.vision_base_url = "https://vision-only.invalid/v1".into();
        separate_vision.vision_model = "gpt-5.4".into();
        separate_vision.vision_bearer = "vtok".into();
        apply_endpoint_with_vision(&mut separate_vision, text_ep, Some(false));
        assert_eq!(separate_vision.vision_provider, "cloud");
        assert_eq!(
            separate_vision.vision_base_url,
            "https://vision-only.invalid/v1"
        );
        assert_eq!(separate_vision.vision_model, "gpt-5.4");
    }

    #[test]
    fn same_connection_rejects_later_vision_route_changes() {
        let before = Config::defaults();
        let mut changed = before.clone();
        assert!(same_connection(&changed, &before));
        changed.vision_provider = "off".into();
        assert!(!same_connection(&changed, &before));
        let mut bearer_changed = before.clone();
        bearer_changed.vision_bearer = "new-vtok".into();
        assert!(!same_connection(&bearer_changed, &before));
        let mut local_bearer_changed = before.clone();
        local_bearer_changed.vision_local_bearer = "new-lvtok".into();
        assert!(!same_connection(&local_bearer_changed, &before));
    }

    #[cfg(all(not(target_os = "macos"), not(feature = "remote-ui")))]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn text_only_fallback_keeps_previous_route_until_confirmed_and_invalidates_on_vision_toggle() {
        let _guard = WINDOW_TESTS.lock().unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let w = SettingsWindow::new().unwrap();
        let old = Config {
            ui_language: "en".into(),
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
            ai_local_model: "old-model".into(),
            ..Config::defaults()
        };
        let shared = config::shared_from(old.clone());
        let bar = slint::Weak::default();
        wire(&w, &shared, &bar);
        open_server_form(&w, &old, 2);
        w.set_server_url("https://proxy.invalid/v1".into());
        w.set_server_model("text-model".into());
        w.set_server_vision(true);
        let ep = ai::AiEndpoint {
            base_url: "https://proxy.invalid/v1".into(),
            bearer: String::new(),
            model: "text-model".into(),
            protocol: ai::AiProtocol::OpenAiCompatible,
            reasoning_effort: None,
            is_local: false,
            local_policy: None,
        };
        let req = ServerRequest::new(old.clone(), ep.clone(), true, true);
        finish(&w, &shared, &bar, req, Ok(Outcome::TextOnlyFallback));
        // Previous route is preserved while waiting for user confirmation.
        assert_eq!(shared.read().ai_provider, "local");
        assert!(w.get_server_vision_fallback_ready());
        // Toggling F8 invalidates the pending fallback.
        w.set_server_vision(false);
        w.invoke_server_edited(false);
        assert!(!w.get_server_vision_fallback_ready());

        // A stale probe result after F8 changed must be ignored.
        w.set_server_vision(true);
        let stale_req = ServerRequest::new(old.clone(), ep, true, true);
        w.set_server_vision(false);
        finish(
            &w,
            &shared,
            &bar,
            stale_req,
            Ok(Outcome::Answer {
                vision_verified: true,
            }),
        );
        assert_eq!(shared.read().ai_provider, "local");
    }
}
