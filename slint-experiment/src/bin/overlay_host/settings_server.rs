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
use std::sync::atomic::{AtomicU64, Ordering};

static EDIT: AtomicU64 = AtomicU64::new(0);

fn invalidate(win: &SettingsWindow, clear_list: bool) {
    EDIT.fetch_add(1, Ordering::Relaxed);
    win.set_server_busy(false);
    win.set_server_verifying(false);
    if clear_list {
        win.set_server_options(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        win.set_server_index(-1);
    }
}

pub(crate) fn reset_server_form(win: &SettingsWindow) {
    invalidate(win, true);
    win.set_ai_local_bearer_input("".into());
    win.set_server_token("".into());
    win.set_server_clear_key(false);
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

fn draft_key(c: &Config, target: ModelTarget, url: &str, input: &str, clear: bool) -> String {
    if input.trim().is_empty() && !clear {
        saved_key(c, target, url).unwrap_or_default().to_owned()
    } else {
        input.trim().to_owned()
    }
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
        _ => 0,
    }
}

pub(crate) fn open_server_form(win: &SettingsWindow, c: &Config, page: i32) {
    reset_server_form(win);
    win.set_model_source_page(page);
    win.set_ai_bridge_test_result("".into());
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
    Answer,
}

fn fetch(endpoint: &ai::AiEndpoint, apply: bool) -> anyhow::Result<Outcome> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if apply {
        rt.block_on(ai::probe_compatible_answer(endpoint))
            .map(|_| Outcome::Answer)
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
fn retain_vision_token_origin(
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

fn apply_endpoint(c: &mut Config, endpoint: ai::AiEndpoint) {
    if endpoint.is_local {
        retain_vision_token_origin(
            &mut c.vision_local_base_url,
            &mut c.vision_local_bearer,
            &c.ai_local_base_url,
            &endpoint.base_url,
        );
        if c.ai_local_base_url != endpoint.base_url || c.ai_local_model != endpoint.model {
            c.ai_local_prep_model.clear();
            c.ai_local_vision = false;
            c.ai_local_recipe = None;
            c.ai_local_thinking_override = None;
        }
        c.ai_provider = "local".into();
        c.ai_local_base_url = endpoint.base_url;
        c.ai_local_model = endpoint.model;
        c.ai_local_bearer = endpoint.bearer;
    } else {
        retain_vision_token_origin(
            &mut c.vision_base_url,
            &mut c.vision_bearer,
            &c.ai_base_url,
            &endpoint.base_url,
        );
        if ai::normalize_compatible_base_url(&c.ai_base_url)
            .ok()
            .as_deref()
            != Some(&endpoint.base_url)
        {
            c.prep_model.clone_from(&endpoint.model);
            c.ai_reasoning_effort.clear();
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
    if c.vision_provider == "same" && !c.same_text_model_accepts_images_declared() {
        c.vision_provider = "off".into();
    }
}

fn same_connection(c: &Config, before: &Config) -> bool {
    c.same_local_route(before)
        && ModelTarget::Cloud.connection(c) == ModelTarget::Cloud.connection(before)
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
fn save_verified<E>(
    c: &mut Config,
    endpoint: ai::AiEndpoint,
    save: impl FnOnce(&Config) -> Result<(), E>,
) -> Result<(), E> {
    let mut next = c.clone();
    apply_endpoint(&mut next, endpoint);
    save(&next)?;
    *c = next;
    Ok(())
}

fn uses_strata(c: &Config) -> bool {
    local_ai::is_managed_strata_endpoint(&c.ai_endpoint(false).base_url)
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
}

impl ServerRequest {
    fn new(before: Config, endpoint: ai::AiEndpoint, apply: bool) -> Self {
        Self {
            ticket: EDIT.fetch_add(1, Ordering::Relaxed) + 1,
            before,
            endpoint,
            apply,
        }
    }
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
    } = request;
    if EDIT.load(Ordering::Relaxed) != ticket {
        return;
    }
    w.set_server_busy(false);
    w.set_server_verifying(false);
    let mut c = shared.write();
    let ru = c.ui_is_ru();
    if (endpoint.is_local != (w.get_model_source_page() == 1))
        || ai::normalize_compatible_base_url(w.get_server_url().as_str())
            .ok()
            .as_deref()
            != Some(endpoint.base_url.as_str())
        || draft_key(
            &c,
            target(w),
            &endpoint.base_url,
            w.get_server_token().as_str(),
            w.get_server_clear_key(),
        ) != endpoint.bearer
        || (apply && w.get_server_model().trim() != endpoint.model)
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
        Ok(Outcome::Answer) => {
            let page = if endpoint.is_local { 1 } else { 2 };
            if save_verified(&mut c, endpoint, config::save).is_err() {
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
                && local_ai::is_managed_strata_endpoint(&before.ai_local_base_url)
                && !uses_strata(&c)
                && local_ai::strata_running();
            // Canonicalize the form but keep its advertised picker and inventory.
            let (url, key, model) = target(w).connection(&c);
            w.set_server_url(url.into());
            w.set_server_model(model.into());
            w.set_server_token("".into());
            w.set_server_key_saved(!key.is_empty());
            w.set_server_clear_key(false);
            w.set_model_source_page(page);
            drop(c);
            if release_strata {
                release_previous_strata(shared.clone());
            }
            populate_token_status(w, shared);
            if let Some(bar) = overlay.upgrade() {
                refresh_lock_chip(&bar, shared);
            }
            status(
                w,
                ru,
                "The model answered. Connection saved.",
                "Модель ответила. Подключение сохранено.",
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
    let key = draft_key(
        &before,
        target(w),
        &url,
        w.get_server_token().as_str(),
        w.get_server_clear_key(),
    );
    let endpoint = ai::AiEndpoint {
        base_url: url,
        bearer: key,
        model,
        protocol: ai::AiProtocol::OpenAiCompatible,
        reasoning_effort: None,
        is_local: w.get_model_source_page() == 1,
        local_policy: None,
    };
    let request = ServerRequest::new(before, endpoint, apply);
    w.set_server_busy(true);
    w.set_server_verifying(apply);
    status(w, ru, "Checking the server…", "Проверяем сервер…");
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let outcome = fetch(&request.endpoint, apply);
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
            if page != w.get_model_source_page() {
                open_server_form(&w, &shared.read(), page);
            }
        }
    });
    let weak = win.as_weak();
    let shared = cfg.clone();
    win.on_server_edited(move |source_changed| {
        if let Some(w) = weak.upgrade() {
            // Model editing can continue while /models loads. Only a completion
            // depends on which ID was in the editor when its request started.
            if source_changed || w.get_server_verifying() {
                invalidate(&w, source_changed);
            }
            if source_changed {
                let c = shared.read();
                w.set_server_key_saved(
                    saved_key(&c, target(&w), w.get_server_url().as_str()).is_some(),
                );
                #[cfg(any(windows, target_os = "linux"))]
                catalogue(&w, &c, "", &[]);
            }
            w.set_server_status("".into());
        }
    });
    let weak = win.as_weak();
    let shared = cfg.clone();
    let overlay = overlay.clone();
    win.on_server_request(move |apply| {
        if let Some(w) = weak.upgrade() {
            submit(&w, shared.clone(), overlay.clone(), apply);
        }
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
        let stale_list = ServerRequest::new(c.clone(), c.ai_endpoint(false), false);
        let stale_error = ServerRequest::new(c.clone(), c.ai_endpoint(false), false);
        win.set_server_url("https://two.invalid/api/models".into());
        win.set_server_token("fixture".into());
        win.invoke_server_edited(true);
        let mut endpoint = c.ai_endpoint(false);
        endpoint.base_url = "https://two.invalid/api".into();
        endpoint.bearer = "fixture".into();
        let latest = ServerRequest::new(c.clone(), endpoint, false);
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
        open_server_form(&w, &old, 1);
        w.set_server_token("unsaved-old-key".into());
        w.set_server_busy(true);
        w.set_server_verifying(true);
        let closed_probe = ServerRequest::new(old.clone(), old.ai_endpoint(false), true);
        reset_server_form(&w);
        finish(&w, &shared, &bar, closed_probe, Ok(Outcome::Answer));
        assert_eq!(shared.read().ai_provider, "local");
        assert!(!w.get_server_busy() && !w.get_server_verifying());
        assert!(w.get_server_status().is_empty() && w.get_server_token().is_empty());

        open_server_form(&w, &old, 1);
        let superseded = ServerRequest::new(old.clone(), old.ai_endpoint(false), true);
        let imported = Config {
            ai_provider: "cloud".into(),
            ai_base_url: "https://new.invalid/custom".into(),
            ai_bearer: "imported-key".into(),
            ai_model: "imported-model".into(),
            ..old.clone()
        };
        let merged = config::apply_server_settings(&old, imported);
        crate::settings_controller::apply_imported_config(&w, &shared, merged);
        finish(&w, &shared, &bar, superseded, Ok(Outcome::Answer));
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
}
