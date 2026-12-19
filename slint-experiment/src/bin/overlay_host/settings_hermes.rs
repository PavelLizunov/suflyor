//! Settings → Hermes tab (ТЗ 2026-07-09, `docs/goal-hermes-integration-2026-07-09.md`).
//!
//! Two directions:
//! - **Bridge** (Hermes → suflyor): a loopback `overlay_backend::bridge` server the
//!   local Hermes agent reads from. Toggle starts/stops it LIVE; port + token are
//!   editable; a button mints a fresh token. Off by default; no token ⇒ won't start.
//! - **Hermes API** (suflyor → Hermes): url + key for the agent's OpenAI-compatible
//!   server, a connection test, and «Подготовить профиль» — a slow agentic call that
//!   researches a seed line into a new active call-profile (never on the live path).
//!
//! The running bridge handle lives in a thread-local (the Settings window is
//! reused/dropped, the bridge must outlive it) — mirrors `transcript_player`'s
//! PLAYER slot. `apply_bridge_state` is the single start/stop entry: called at
//! boot (auto-start when enabled) and by the toggle.

use super::{ComponentHandle, SettingsWindow, SharedString};
use overlay_backend::bridge::{self, BridgeHandle};
use overlay_backend::hermes_install::{HermesError, PluginInstalled};
use std::cell::RefCell;

thread_local! {
    /// The single live bridge server, `Some` while running. Started at boot if
    /// `hermes_bridge_enabled`, and toggled from Settings.
    static BRIDGE: RefCell<Option<BridgeHandle>> = const { RefCell::new(None) };
}

/// Localized status line reflecting the LIVE bridge state (thread-local handle), for the
/// Settings label. Used by `populate_token_status` on every (re)open so the label
/// is never stale, and by the seed in `wire_hermes_settings`.
pub(crate) fn current_bridge_status(host: &str, port: u16, ru: bool) -> String {
    bridge_status_label(BRIDGE.with(|b| b.borrow().is_some()), host, port, ru)
}

fn bridge_status_label(running: bool, host: &str, port: u16, ru: bool) -> String {
    if running {
        let h = if host.trim().is_empty() {
            "127.0.0.1"
        } else {
            host.trim()
        };
        let on = if ru { "включён" } else { "on" };
        format!("{on} · {h}:{port}")
    } else if ru {
        "выключен".to_string()
    } else {
        "off".to_string()
    }
}

fn bridge_error_label(error: &str, ru: bool) -> String {
    let prefix = if ru { "ошибка" } else { "error" };
    format!("{prefix}: {error}")
}

fn bridge_port_error_label(ru: bool) -> &'static str {
    if ru {
        "порт: нужно число 1–65535"
    } else {
        "port: enter a number 1–65535"
    }
}

/// Button labels as `settings_panel.slint` and `ru.po` show them, for "press … again".
const INSTALL_PLUGIN_BUTTON: (&str, &str) =
    ("Install plugin in Hermes", "Установить плагин в Hermes");
const API_SETUP_BUTTON: (&str, &str) = ("Get key from local Hermes", "Ключ из локального Hermes");

/// Status after "Install plugin in Hermes"; without the bridge it also asks to turn it on.
fn plugin_installed_label(done: &PluginInstalled, bridge_on: bool, ru: bool) -> String {
    let status = match (done, ru) {
        (PluginInstalled::Enabled, true) => {
            "Готово: плагин установлен и включён — перезапустите Hermes"
        }
        (PluginInstalled::Enabled, false) => "Plugin installed and enabled — restart Hermes",
        (PluginInstalled::Updated, true) => {
            "Готово: плагин обновлён (уже включён) — перезапустите Hermes"
        }
        (PluginInstalled::Updated, false) => "Plugin updated (already enabled) — restart Hermes",
        (PluginInstalled::FilesOnly, true) => {
            "Файлы плагина установлены. Выполните hermes plugins enable suflyor или добавьте suflyor в plugins.enabled в файле config.yaml Hermes, затем перезапустите Hermes."
        }
        (PluginInstalled::FilesOnly, false) => {
            "Plugin files installed. Run hermes plugins enable suflyor or add suflyor to plugins.enabled in Hermes config.yaml, then restart Hermes."
        }
    };
    match (bridge_on, ru) {
        (true, _) => status.to_string(),
        (false, true) => format!("{status} · включите «Мост для Hermes» выше"),
        (false, false) => format!("{status} · enable the Hermes bridge above"),
    }
}

/// A Hermes file error: the cause, then the button (`(en, ru)` label) to press again.
fn hermes_error_label(error: &HermesError, button: (&str, &str), ru: bool) -> String {
    let (en_b, ru_b) = button;
    // Settings can be screen-shared: show the home folder masked, as Diagnostics does.
    let shown =
        |p: &std::path::Path| super::diagnostics::redact_user_home(&p.display().to_string());
    match (error, ru) {
        (HermesError::NotFound(Some(home)), true) => format!(
            "Hermes не найден: нет папки {}. Установите Hermes и нажмите «{ru_b}» ещё раз.",
            shown(home)
        ),
        (HermesError::NotFound(Some(home)), false) => format!(
            "Hermes not found: there is no {} folder. Install Hermes, then press {en_b} again.",
            shown(home)
        ),
        (HermesError::NotFound(None), true) => format!(
            "Hermes не найден: не задан домашний каталог. Укажите HERMES_HOME и нажмите «{ru_b}» ещё раз."
        ),
        (HermesError::NotFound(None), false) => format!(
            "Hermes not found: no home folder is set. Set HERMES_HOME, then press {en_b} again."
        ),
        (HermesError::Io(path, e), true) => format!(
            "Нет доступа к {}: {e}. Проверьте права на файл и нажмите «{ru_b}» ещё раз.",
            shown(path)
        ),
        (HermesError::Io(path, e), false) => format!(
            "Cannot access {}: {e}. Check the file permissions, then press {en_b} again.",
            shown(path)
        ),
        (HermesError::UnsupportedConfig, true) => format!(
            "config.yaml в Hermes нестандартный: впишите platforms.api_server.extra.key вручную и нажмите «{ru_b}» ещё раз."
        ),
        (HermesError::UnsupportedConfig, false) => format!(
            "Hermes config.yaml has an unusual layout: add platforms.api_server.extra.key by hand, then press {en_b} again."
        ),
    }
}

/// Start or stop the bridge to match `cfg.hermes_bridge_enabled`. Idempotent:
/// stops any running instance first, then (re)starts when enabled. Returns a
/// short localized status line for the Settings label (safe to show; no secrets).
/// Call at boot and whenever the toggle / port / token changes.
pub(crate) fn apply_bridge_state(cfg: &overlay_backend::config::SharedConfig) -> String {
    // Always stop the current one first (so a port/token edit re-binds cleanly).
    BRIDGE.with(|b| {
        if let Some(h) = b.borrow_mut().take() {
            h.stop();
        }
    });
    let (enabled, ru) = {
        let c = cfg.read();
        (c.hermes_bridge_enabled, c.ui_language == "ru")
    };
    if !enabled {
        return bridge_status_label(false, "", 0, ru);
    }
    match bridge::start(cfg.clone()) {
        Ok(handle) => {
            let (host, port) = {
                let c = cfg.read();
                (c.hermes_bridge_host.clone(), c.hermes_bridge_port)
            };
            BRIDGE.with(|b| *b.borrow_mut() = Some(handle));
            current_bridge_status(&host, port, ru)
        }
        Err(e) => bridge_error_label(&e, ru),
    }
}

/// Wire the Settings → Hermes tab. Mirrors `wire_ai_settings`: seed the fields
/// from config, and each callback writes config + saves (+ re-applies the bridge
/// where relevant). All heavy work (the profile-prep call) runs off-thread.
pub(crate) fn wire_hermes_settings(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) {
    // -- seed fields from config --
    {
        let c = cfg.read();
        win.set_hermes_bridge_enabled(c.hermes_bridge_enabled);
        win.set_hermes_bridge_port(SharedString::from(c.hermes_bridge_port.to_string()));
        win.set_hermes_bridge_token(SharedString::from(c.hermes_bridge_token.clone()));
        win.set_hermes_bridge_host(SharedString::from(c.hermes_bridge_host.clone()));
        win.set_hermes_bridge_remote(!bridge::is_loopback_host(&c.hermes_bridge_host));
        win.set_hermes_api_url(SharedString::from(c.hermes_api_url.clone()));
        win.set_hermes_api_key(SharedString::from(c.hermes_api_key.clone()));
    }
    // Reflect the CURRENT live state (boot may have started it already).
    let (host, port, ru) = {
        let c = cfg.read();
        (
            c.hermes_bridge_host.clone(),
            c.hermes_bridge_port,
            c.ui_language == "ru",
        )
    };
    win.set_hermes_bridge_status(SharedString::from(current_bridge_status(&host, port, ru)));

    // -- toggle: persist + start/stop live --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_bridge_toggled(move |on| {
            {
                let mut c = cfg_c.write();
                c.hermes_bridge_enabled = on;
                // Minting on first enable saves a click: a blank token would just
                // refuse to start.
                if on && c.hermes_bridge_token.trim().is_empty() {
                    c.hermes_bridge_token = bridge::generate_token();
                }
                let _ = overlay_backend::config::save(&c);
            }
            let status = apply_bridge_state(&cfg_c);
            if let Some(w) = weak.upgrade() {
                w.set_hermes_bridge_token(SharedString::from(
                    cfg_c.read().hermes_bridge_token.clone(),
                ));
                w.set_hermes_bridge_status(SharedString::from(status));
            }
        });
    }

    // -- port save (re-applies the bridge if running) --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_bridge_port_save(move |txt| {
            let Ok(port) = txt.trim().parse::<u16>() else {
                if let Some(w) = weak.upgrade() {
                    w.set_hermes_bridge_status(SharedString::from(bridge_port_error_label(
                        cfg_c.read().ui_language == "ru",
                    )));
                }
                return;
            };
            {
                let mut c = cfg_c.write();
                c.hermes_bridge_port = port;
                let _ = overlay_backend::config::save(&c);
            }
            let status = apply_bridge_state(&cfg_c);
            if let Some(w) = weak.upgrade() {
                w.set_hermes_bridge_status(SharedString::from(status));
            }
        });
    }

    // -- regenerate token (re-applies if running) --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_bridge_regen_token(move || {
            let token = bridge::generate_token();
            {
                let mut c = cfg_c.write();
                c.hermes_bridge_token = token.clone();
                let _ = overlay_backend::config::save(&c);
            }
            let status = apply_bridge_state(&cfg_c);
            if let Some(w) = weak.upgrade() {
                w.set_hermes_bridge_token(SharedString::from(token));
                w.set_hermes_bridge_status(SharedString::from(status));
            }
        });
    }

    // -- «Установить плагин в Hermes» (ТЗ 2026-07-10: установка ТОЛЬКО из
    // приложения — файлы + .env + config.yaml, см. hermes_install.rs) --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_plugin_install(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_hermes_plugin_install_status(SharedString::from(if ru {
                "Установка…"
            } else {
                "Installing…"
            }));
            // The .env write needs a real token — mint on first use, exactly
            // like the enable-toggle does.
            let (host, port, token, bridge_on) = {
                let mut c = cfg_c.write();
                if c.hermes_bridge_token.trim().is_empty() {
                    c.hermes_bridge_token = bridge::generate_token();
                    let _ = overlay_backend::config::save(&c);
                }
                (
                    c.hermes_bridge_host.clone(),
                    c.hermes_bridge_port,
                    c.hermes_bridge_token.clone(),
                    c.hermes_bridge_enabled,
                )
            };
            w.set_hermes_bridge_token(SharedString::from(token.clone()));
            let url = overlay_backend::hermes_install::bridge_url_for_env(&host, port);
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                let msg = match overlay_backend::hermes_install::install_plugin(&url, &token) {
                    Ok(done) => plugin_installed_label(&done, bridge_on, ru),
                    Err(e) => hermes_error_label(&e, INSTALL_PLUGIN_BUTTON, ru),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_res.upgrade() {
                        w.set_hermes_plugin_install_status(SharedString::from(msg));
                    }
                });
            });
        });
    }

    // -- bind host save (re-applies the bridge if running; updates the warning) --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_bridge_host_save(move |txt| {
            let host = txt.trim().to_string();
            {
                let mut c = cfg_c.write();
                c.hermes_bridge_host = host.clone();
                let _ = overlay_backend::config::save(&c);
            }
            let status = apply_bridge_state(&cfg_c);
            if let Some(w) = weak.upgrade() {
                w.set_hermes_bridge_remote(!bridge::is_loopback_host(&host));
                w.set_hermes_bridge_status(SharedString::from(status));
            }
        });
    }

    // -- Hermes API url/key save --
    {
        let cfg_c = cfg.clone();
        win.on_hermes_api_url_save(move |txt| {
            let mut c = cfg_c.write();
            c.hermes_api_url = txt.trim().to_string();
            let _ = overlay_backend::config::save(&c);
        });
    }
    {
        let cfg_c = cfg.clone();
        win.on_hermes_api_key_save(move |txt| {
            let mut c = cfg_c.write();
            c.hermes_api_key = txt.trim().to_string();
            let _ = overlay_backend::config::save(&c);
        });
    }

    // -- «Ключ из локального Hermes» (тестер не обязан знать, что такое
    // API_SERVER_KEY): включает platforms.api_server в конфиге ЛОКАЛЬНОГО
    // Hermes, создаёт/читает ключ и вписывает его в suflyor. --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_api_setup(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_hermes_api_setup_status(SharedString::from(if ru {
                "Настройка…"
            } else {
                "Setting up…"
            }));
            let cfg_save = cfg_c.clone();
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                let result = overlay_backend::hermes_install::ensure_api_server();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak_res.upgrade() else { return };
                    match result {
                        Ok((key, changed)) => {
                            {
                                let mut c = cfg_save.write();
                                c.hermes_api_key = key.clone();
                                let _ = overlay_backend::config::save(&c);
                            }
                            w.set_hermes_api_key(SharedString::from(key));
                            w.invoke_backup_status_requested();
                            w.set_hermes_api_setup_status(SharedString::from(if changed {
                                if ru {
                                    "API-сервер включён, ключ сохранён — перезапустите Hermes"
                                } else {
                                    "API server enabled, key saved — restart Hermes"
                                }
                            } else {
                                if ru {
                                    "Ключ из Hermes сохранён"
                                } else {
                                    "Key from Hermes saved"
                                }
                            }));
                        }
                        Err(e) => {
                            let text = hermes_error_label(&e, API_SETUP_BUTTON, ru);
                            w.set_hermes_api_setup_status(SharedString::from(text));
                        }
                    }
                });
            });
        });
    }

    // -- connection test. NOT ai::test_connection (10s timeout): the Hermes
    // gateway runs a FULL agentic turn even for a 1-token ping (huge system
    // prompt → slow prefill), so 10s false-negatives on a healthy setup.
    // ai::complete carries the 180s budget the agent path actually needs. --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_hermes_api_test(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_hermes_api_test_result(SharedString::from(if ru {
                "Проверка… (может занять пару минут)"
            } else {
                "Checking… (may take a couple of minutes)"
            }));
            let (url, key) = {
                let c = cfg_c.read();
                (c.hermes_api_url.clone(), c.hermes_api_key.clone())
            };
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                let messages = vec![overlay_backend::ai::ChatMessage {
                    role: "user".to_string(),
                    content: overlay_backend::ai::MessageContent::Text(
                        "Ответь одним словом: ok".to_string(),
                    ),
                }];
                let msg = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => match rt.block_on(overlay_backend::ai::complete(
                        &url,
                        &key,
                        "hermes-agent",
                        messages,
                        16,
                    )) {
                        Ok(_) => if ru {
                            "Агент ответил"
                        } else {
                            "Agent replied"
                        }
                        .to_string(),
                        Err(e) => super::status_copy::connection_failed(ru, &format!("{e:#}")),
                    },
                    Err(e) => super::status_copy::check_not_started(ru, &e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_res.upgrade() {
                        w.set_hermes_api_test_result(SharedString::from(msg));
                    }
                });
            });
        });
    }

    // -- «Подготовить профиль» (P3): seed line → Hermes → new active profile --
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        win.on_hermes_prepare_profile(move |seed| {
            let ru = cfg_c.read().ui_is_ru();
            let seed = seed.trim().to_string();
            let Some(w) = weak.upgrade() else { return };
            if seed.is_empty() {
                w.set_hermes_profile_status(SharedString::from(if ru {
                    "Введите компанию и роль"
                } else {
                    "Enter the company and role"
                }));
                return;
            }
            w.set_hermes_profile_status(SharedString::from(if ru {
                "Hermes готовит профиль… (это может занять время)"
            } else {
                "Hermes is preparing a profile… (this may take a while)"
            }));
            use std::sync::atomic::Ordering;
            if busy.swap(true, Ordering::AcqRel) {
                return;
            }
            let busy = busy.clone();
            let (url, key, original) = {
                let c = cfg_c.read();
                (
                    c.hermes_api_url.clone(),
                    c.hermes_api_key.clone(),
                    (c.active_profile.clone(), c.meeting_context.clone()),
                )
            };
            let shared = cfg_c.clone();
            let weak = w.as_weak();
            std::thread::spawn(move || {
                let result = run_prepare_profile(&url, &key, &seed, ru);
                let _ = weak.upgrade_in_event_loop(move |w| {
                    busy.store(false, Ordering::Release);
                    let message = match result {
                        Ok(text) => {
                            let mut c = shared.write();
                            let activate = w.get_hermes_profile_seed().trim() == seed
                                && !super::profile_editor_in_use(&w)
                                && original.0 == c.active_profile
                                && original.1 == c.meeting_context;
                            match save_prepared_profile(
                                &mut c,
                                &seed,
                                text,
                                activate,
                                overlay_backend::config::save,
                            ) {
                                Ok(name) if activate => {
                                    super::refresh_profiles(&w, &c);
                                    if ru {
                                        format!("Активный профиль — {name}")
                                    } else {
                                        format!("Active profile — {name}")
                                    }
                                }
                                Ok(name) => {
                                    super::refresh_profile_names(&w, &c);
                                    if ru {
                                        format!("Профиль «{name}» сохранён отдельно.")
                                    } else {
                                        format!("Profile “{name}” saved separately.")
                                    }
                                }
                                Err(_) => if ru {
                                    "Не удалось сохранить профиль."
                                } else {
                                    "Could not save the profile."
                                }
                                .to_owned(),
                            }
                        }
                        Err(message) => message,
                    };
                    w.set_hermes_profile_status(message.into());
                });
            });
        });
    }
}

/// The seed can repeat or share a truncated prefix with a hand-written
/// profile. Reuse identical results and never replace a different context.
fn save_prepared_profile(
    c: &mut overlay_backend::config::Config,
    seed: &str,
    text: String,
    activate: bool,
    persist: impl FnOnce(&overlay_backend::config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<String> {
    let mut next = c.clone();
    let base = profile_name_from_seed(seed);
    let index = next
        .context_profiles
        .iter()
        .position(|p| {
            p.context == text
                && (p.name == base
                    || p.name
                        .strip_prefix(&base)
                        .and_then(|s| s.strip_prefix(" ("))
                        .and_then(|s| s.strip_suffix(')'))
                        .is_some_and(|suffix| suffix.parse::<usize>().is_ok()))
        })
        .unwrap_or_else(|| {
            next.context_profiles
                .push(overlay_backend::config::ContextProfile {
                    name: next.unique_profile_name(&base),
                    context: text,
                });
            next.context_profiles.len() - 1
        });
    if activate {
        next.select_profile(index);
    }
    let name = next.context_profiles[index].name.clone();
    persist(&next)?;
    *c = next;
    Ok(name)
}

fn run_prepare_profile(url: &str, key: &str, seed: &str, ru: bool) -> Result<String, String> {
    let prompt = format!(
        "Ты помогаешь подготовиться к рабочему созвону/собеседованию. По вводной ниже \
         собери КОМПАКТНУЮ справку-контекст (на русском), которую ассистент будет \
         использовать как фон при ответах: о компании/продукте, вероятных темах и \
         терминах, на что обратить внимание. Без воды, маркдаун-списками. Вводная:\n\n{seed}"
    );
    let messages = vec![overlay_backend::ai::ChatMessage {
        role: "user".to_string(),
        content: overlay_backend::ai::MessageContent::Text(prompt),
    }];
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| super::status_copy::check_not_started(ru, &error))?;
    // A thinking model needs enough room for the visible answer.
    match rt.block_on(overlay_backend::ai::complete(
        url,
        key,
        "hermes-agent",
        messages,
        8000,
    )) {
        Ok(text) if !text.trim().is_empty() => Ok(text),
        Ok(_) => Err(if ru {
            "Hermes вернул пустой ответ"
        } else {
            "Hermes returned an empty answer"
        }
        .to_owned()),
        Err(_) => Err(if ru {
            "Hermes не смог подготовить профиль. Проверьте подключение."
        } else {
            "Hermes could not prepare the profile. Check the connection."
        }
        .to_owned()),
    }
}

/// A profile name from the seed's first line: trimmed, ≤ 48 chars, never blank.
fn profile_name_from_seed(seed: &str) -> String {
    let first = seed.lines().next().unwrap_or(seed).trim();
    let name: String = first.chars().take(48).collect();
    if name.is_empty() {
        "Созвон (Hermes)".to_string()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bridge_error_label, bridge_port_error_label, bridge_status_label, current_bridge_status,
        hermes_error_label, plugin_installed_label, profile_name_from_seed, HermesError,
        PluginInstalled, API_SETUP_BUTTON, INSTALL_PLUGIN_BUTTON,
    };

    #[test]
    fn hermes_errors_name_the_cause_and_the_button() {
        let missing = HermesError::NotFound(Some(std::path::PathBuf::from("/home/u/.hermes")));
        assert_eq!(
            hermes_error_label(&missing, INSTALL_PLUGIN_BUTTON, false),
            "Hermes not found: there is no /home/u/.hermes folder. Install Hermes, then press Install plugin in Hermes again."
        );
        assert_eq!(
            hermes_error_label(&missing, INSTALL_PLUGIN_BUTTON, true),
            "Hermes не найден: нет папки /home/u/.hermes. Установите Hermes и нажмите «Установить плагин в Hermes» ещё раз."
        );
        let odd = HermesError::UnsupportedConfig;
        assert!(hermes_error_label(&odd, API_SETUP_BUTTON, true)
            .ends_with("нажмите «Ключ из локального Hermes» ещё раз."));
        assert!(hermes_error_label(&odd, API_SETUP_BUTTON, false)
            .ends_with("press Get key from local Hermes again."));
    }

    #[test]
    fn plugin_status_follows_ui_language() {
        assert_eq!(
            plugin_installed_label(&PluginInstalled::Updated, true, false),
            "Plugin updated (already enabled) — restart Hermes"
        );
        assert_eq!(
            plugin_installed_label(&PluginInstalled::Enabled, false, true),
            "Готово: плагин установлен и включён — перезапустите Hermes · включите «Мост для Hermes» выше"
        );
    }

    #[test]
    fn files_only_plugin_status_gives_the_same_enable_steps_in_both_languages() {
        for ru in [false, true] {
            let text = plugin_installed_label(&PluginInstalled::FilesOnly, true, ru);
            assert!(text.contains("hermes plugins enable suflyor"));
            assert!(text.contains("suflyor") && text.contains("plugins.enabled"));
            assert!(text.contains("config.yaml"));
            assert!(text.ends_with(if ru {
                "перезапустите Hermes."
            } else {
                "restart Hermes."
            }));
        }
    }

    #[test]
    fn bridge_status_follows_ui_language() {
        assert_eq!(
            bridge_status_label(true, "localhost", 9123, true),
            "включён · localhost:9123"
        );
        assert_eq!(
            bridge_status_label(true, "localhost", 9123, false),
            "on · localhost:9123"
        );
        assert_eq!(
            bridge_status_label(false, "localhost", 9123, true),
            "выключен"
        );
        assert_eq!(bridge_status_label(false, "localhost", 9123, false), "off");
        assert_eq!(
            bridge_status_label(true, "  ", 9123, true),
            "включён · 127.0.0.1:9123"
        );
        assert_eq!(
            bridge_status_label(true, "  ", 9123, false),
            "on · 127.0.0.1:9123"
        );
        assert_eq!(
            bridge_status_label(true, " localhost ", 9123, false),
            "on · localhost:9123"
        );
        assert_eq!(current_bridge_status("localhost", 9123, true), "выключен");
        assert_eq!(current_bridge_status("localhost", 9123, false), "off");
    }

    #[test]
    fn bridge_errors_have_both_ui_languages() {
        assert_eq!(bridge_error_label("test", true), "ошибка: test");
        assert_eq!(bridge_error_label("test", false), "error: test");
        assert_eq!(bridge_port_error_label(true), "порт: нужно число 1–65535");
        assert_eq!(
            bridge_port_error_label(false),
            "port: enter a number 1–65535"
        );
    }

    #[test]
    fn a_late_result_keeps_the_active_profile_and_a_failed_save_changes_nothing(
    ) -> anyhow::Result<()> {
        let mut c = overlay_backend::config::Config::defaults();
        c.add_profile("Review");
        c.save_active_context("My notes");
        let save = |cfg: &mut _, activate| {
            super::save_prepared_profile(cfg, "Review", "Prepared".into(), activate, |_| Ok(()))
        };
        assert_eq!(save(&mut c, false)?, "Review (2)");
        assert_eq!(c.meeting_context, "My notes");
        assert_eq!(c.active_profile.as_deref(), Some("Review"));
        let failed = super::save_prepared_profile(&mut c, "New", "New notes".into(), true, |_| {
            anyhow::bail!("write failed")
        });
        assert!(failed.is_err());
        assert_eq!(c.context_profiles.len(), 2);
        assert_eq!(c.meeting_context, "My notes");
        assert_eq!(save(&mut c, true)?, "Review (2)");
        assert_eq!(c.context_profiles.len(), 2);
        assert_eq!(c.meeting_context, "Prepared");
        assert_eq!(c.context_profiles[0].context, "My notes");
        Ok(())
    }

    #[test]
    fn profile_name_derivation() {
        assert_eq!(
            profile_name_from_seed("Собес в Яндекс, SRE"),
            "Собес в Яндекс, SRE"
        );
        assert_eq!(
            profile_name_from_seed("  Первая строка\nвторая\nтретья  "),
            "Первая строка"
        );
        assert_eq!(profile_name_from_seed("   "), "Созвон (Hermes)");
        // Long line is capped to 48 chars.
        assert_eq!(profile_name_from_seed(&"я".repeat(100)).chars().count(), 48);
    }
}
