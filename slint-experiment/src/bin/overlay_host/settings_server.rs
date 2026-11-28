//! Draft a model-server connection and activate it after a verified answer.
use super::{
    populate_token_status, refresh_lock_chip, ComponentHandle, ModelRc, OverlayBarWindow,
    SettingsWindow, SharedString, VecModel,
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
    if clear_list {
        win.set_server_options(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        win.set_server_index(-1);
    }
}

pub(crate) fn reset_server_form(win: &SettingsWindow) {
    invalidate(win, true);
    win.set_ai_local_bearer_input("".into());
    win.set_server_clear_key(false);
}

fn draft_key(c: &Config, url: &str, input: &str, clear: bool) -> String {
    if input.trim().is_empty()
        && !clear
        && ai::normalize_compatible_base_url(&c.ai_local_base_url)
            .ok()
            .as_deref()
            == Some(url)
    {
        c.ai_local_bearer.clone()
    } else {
        input.trim().to_owned()
    }
}

fn status(win: &SettingsWindow, ru: bool, en: &str, russian: &str) {
    win.set_server_status(if ru { russian } else { en }.into());
}

enum Outcome {
    Models(Vec<String>),
    Answer,
}

fn fetch(endpoint: &ai::AiEndpoint, apply: bool) -> Option<Outcome> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    if apply {
        rt.block_on(ai::probe_local_answer(endpoint))
            .map(|_| Outcome::Answer)
    } else {
        rt.block_on(ai::list_models_endpoint(endpoint))
            .ok()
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
    } else {
        w.set_server_status("".into());
    }
}

fn apply_endpoint(c: &mut Config, endpoint: ai::AiEndpoint) {
    if c.ai_local_base_url != endpoint.base_url || c.ai_local_model != endpoint.model {
        c.ai_local_prep_model.clear();
        c.ai_local_vision = false;
    }
    c.ai_provider = "local".into();
    c.ai_local_base_url = endpoint.base_url;
    c.ai_local_model = endpoint.model;
    c.ai_local_bearer = endpoint.bearer;
    if c.vision_provider == "same" && !c.same_text_model_accepts_images_declared() {
        c.vision_provider = "off".into();
    }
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
        if c.ai_provider == "local"
            && !local_ai::is_managed_strata_endpoint(&c.ai_local_base_url)
            && !(c.vision_provider == "local"
                && local_ai::is_managed_strata_endpoint(&c.vision_local_base_url))
        {
            local_ai::stop_strata();
        }
    });
}

fn finish(
    w: &SettingsWindow,
    shared: &SharedConfig,
    overlay: &slint::Weak<OverlayBarWindow>,
    before: &Config,
    endpoint: ai::AiEndpoint,
    apply: bool,
    outcome: Option<Outcome>,
) {
    w.set_server_busy(false);
    let mut c = shared.write();
    let ru = c.ui_is_ru();
    if c.deep_lock || !c.same_local_route(before) {
        status(
            w,
            ru,
            "The connection changed. Check again.",
            "Подключение изменилось. Повторите проверку.",
        );
        return;
    }
    match outcome {
        Some(Outcome::Models(ids)) => show_models(w, ids, &endpoint.model, ru),
        Some(Outcome::Answer) => {
            let mut next = c.clone();
            apply_endpoint(&mut next, endpoint);
            if config::save(&next).is_err() {
                status(
                    w,
                    ru,
                    "The model answered, but saving failed.",
                    "Модель ответила, но сохранить подключение не удалось.",
                );
                return;
            }
            ai::set_local_no_think(!next.ai_local_thinking);
            let release_strata = before.ai_provider == "local"
                && local_ai::is_managed_strata_endpoint(&before.ai_local_base_url)
                && !local_ai::is_managed_strata_endpoint(&next.ai_local_base_url)
                && local_ai::strata_running();
            *c = next;
            drop(c);
            if release_strata {
                release_previous_strata(shared.clone());
            }
            populate_token_status(w, shared);
            w.set_local_connect_auto(false);
            w.set_local_connect_open(true);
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
        None if apply => status(
            w,
            ru,
            "No answer from this model. Check the address, token and model ID.",
            "Модель не ответила. Проверьте адрес, токен и ID модели.",
        ),
        None => status(
            w,
            ru,
            "Could not load models. Check the address and token, or enter a model ID.",
            "Не удалось загрузить модели. Проверьте адрес и токен или введите ID модели.",
        ),
    }
}

fn submit(
    w: &SettingsWindow,
    shared: SharedConfig,
    overlay: slint::Weak<OverlayBarWindow>,
    apply: bool,
) {
    if w.get_server_busy() {
        return;
    }
    let before = shared.read().clone();
    let ru = before.ui_is_ru();
    if before.deep_lock {
        w.set_server_status(overlay_backend::deep_lock::blocked_notice(ru).into());
        return;
    }
    let Ok(url) = ai::normalize_compatible_base_url(w.get_ai_local_base_url_input().as_str())
    else {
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
        &url,
        w.get_ai_local_bearer_input().as_str(),
        w.get_server_clear_key(),
    );
    let endpoint = ai::AiEndpoint {
        base_url: url,
        bearer: key,
        model,
        protocol: ai::AiProtocol::OpenAiCompatible,
        reasoning_effort: None,
        is_local: true,
    };
    let ticket = EDIT.fetch_add(1, Ordering::Relaxed) + 1;
    w.set_server_busy(true);
    status(w, ru, "Checking the server…", "Проверяем сервер…");
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let outcome = fetch(&endpoint, apply);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if EDIT.load(Ordering::Relaxed) == ticket {
                finish(&w, &shared, &overlay, &before, endpoint, apply, outcome);
            }
        });
    });
}

pub(super) fn wire(
    win: &SettingsWindow,
    cfg: &SharedConfig,
    overlay: &slint::Weak<OverlayBarWindow>,
) {
    let weak = win.as_weak();
    win.on_server_edited(move |source_changed| {
        if let Some(w) = weak.upgrade() {
            invalidate(&w, source_changed);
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
    fn verified_server_switch_sets_only_compatible_routes() {
        let mut c = Config {
            ai_provider: "cloud".into(),
            ai_base_url: "https://bridge.invalid/v1".into(),
            ai_local_base_url: "http://localhost:8080/v1".into(),
            ai_local_model: "old".into(),
            ai_local_prep_model: "old-prep".into(),
            ai_local_bearer: "old-key".into(),
            ai_local_vision: true,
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
        };
        apply_endpoint(&mut c, endpoint.clone());
        assert_eq!(c.ai_provider, "local");
        assert_eq!(c.ai_local_base_url, endpoint.base_url);
        assert_eq!(c.ai_local_model, "manual-alias");
        assert!(c.ai_local_bearer.is_empty() && c.ai_local_prep_model.is_empty());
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
        assert_eq!(draft_key(&c, same, "", false), "synthetic");
        assert_eq!(draft_key(&c, same, "", true), "");
        assert_eq!(draft_key(&c, "https://example.invalid/b/v1", "", false), "");
        assert_eq!(draft_key(&c, "https://other.invalid/a/v1", "", false), "");
        assert_eq!(draft_key(&c, same, " replacement ", false), "replacement");
    }
}
