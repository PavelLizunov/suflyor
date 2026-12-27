//! Server transfers preview the proposed changes before applying them.
//! Full profiles use the same invalidation and commit rules in settings_controller.
//! The preview hides hosts, paths and secret values. The exported file includes keys.
use super::{
    msg_refresh_after_import, refresh_lock_chip, ComponentHandle, OverlayBarWindow, Rc, RefCell,
    SettingsWindow, SharedString,
};
use overlay_backend::config::{self, Config, SharedConfig};
use std::cell::Cell;

/// The window outlives its native picker. Closing it or choosing another
/// import invalidates both the previous preview and any delayed picker result.
#[derive(Default)]
pub(super) struct PendingImport {
    generation: Cell<u64>,
    servers: RefCell<Option<(Config, Config)>>,
}

impl PendingImport {
    pub(super) fn reset(&self, win: &SettingsWindow) -> u64 {
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        *self.servers.borrow_mut() = None;
        win.set_server_preview_ready(false);
        win.set_profile_io_result(SharedString::default());
        next
    }

    pub(super) fn is_current(&self, request: u64) -> bool {
        self.generation.get() == request
    }

    fn take_preview(&self, win: &SettingsWindow) -> Option<(Config, Config)> {
        let ready = win.get_server_preview_ready();
        win.set_server_preview_ready(false);
        self.servers.take().filter(|_| ready)
    }
}

/// Check the exact snapshot, including credentials hidden in the preview.
/// Keep the write lock from comparison through persistence and publication.
pub(super) fn commit_import(
    shared: &SharedConfig,
    before: &Config,
    next: Config,
    persist: impl FnOnce(&Config) -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    let mut current = shared.write();
    if *current != *before {
        return Ok(false);
    }
    persist(&next)?;
    *current = next;
    Ok(true)
}

pub(super) fn stale_import(ru: bool) -> &'static str {
    if ru {
        "Настройки изменились. Выберите файл заново и проверьте изменения."
    } else {
        "Settings changed. Select the file again and review the changes."
    }
}

pub(super) fn cancelled_import(ru: bool) -> &'static str {
    if ru {
        "Импорт отменён"
    } else {
        "Import cancelled"
    }
}

pub(crate) fn wire_import_export(
    win: &SettingsWindow,
    cfg: &SharedConfig,
    pending: &Rc<PendingImport>,
    overlay_weak: &slint::Weak<OverlayBarWindow>,
) {
    let export = |servers_only| {
        let cfg = cfg.clone();
        let weak = win.as_weak();
        move || {
            let snapshot = cfg.read().clone();
            let ru = snapshot.ui_is_ru();
            let title = match (servers_only, ru) {
                (true, true) => "Экспорт серверных настроек AI/STT с API-ключами",
                (true, false) => "Export AI/STT server settings with API keys",
                (false, true) => "Экспорт настроек Суфлёра с API-ключами",
                (false, false) => "Export Suflyor settings with API keys",
            };
            let dialog = rfd::AsyncFileDialog::new()
                .set_title(title)
                .set_file_name(if servers_only {
                    "suflyor-server-settings.json"
                } else {
                    "suflyor-settings.json"
                })
                .add_filter("JSON", &["json"]);
            let weak = weak.clone();
            super::settings_dialogs::pick(
                dialog,
                super::settings_dialogs::Kind::Save,
                move |picked| {
                    let Some(w) = weak.upgrade() else { return };
                    let result = picked.map(|path| {
                        if servers_only {
                            config::export_server_settings_to(&path, &snapshot)
                        } else {
                            config::export_to(&path, &snapshot)
                        }
                    });
                    let msg = match (result, ru) {
                        (None, true) => "Экспорт отменён",
                        (None, false) => "Export cancelled",
                        (Some(Ok(())), true) if servers_only => {
                            "Серверные настройки экспортированы."
                        }
                        (Some(Ok(())), false) if servers_only => "Server settings exported.",
                        (Some(Ok(())), true) => "Настройки экспортированы.",
                        (Some(Ok(())), false) => "Settings exported.",
                        (Some(Err(_)), true) => {
                            "Не удалось записать файл. Выберите другую папку и повторите экспорт."
                        }
                        (Some(Err(_)), false) => {
                            "Could not write the file. Choose another folder and export again."
                        }
                    };
                    w.set_profile_io_result(msg.into());
                },
            );
        }
    };
    win.on_export_profile_clicked(export(false));
    win.on_export_server_settings_clicked(export(true));

    // The preview is held separately from the live config until Apply.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let pending = pending.clone();
        win.on_import_server_settings_clicked(move || {
            let Some(win) = weak.upgrade() else { return };
            let request = pending.reset(&win);
            let snapshot = cfg_c.read().clone();
            let ru = snapshot.ui_is_ru();
            let dialog = rfd::AsyncFileDialog::new()
                .set_title(if ru {
                    "Импорт серверных настроек (только AI/STT) из резервной копии"
                } else {
                    "Import server settings (AI/STT only) from a backup"
                })
                .add_filter("JSON", &["json"]);
            let weak = weak.clone();
            let pending = pending.clone();
            let cfg_c = cfg_c.clone();
            super::settings_dialogs::pick(dialog, super::settings_dialogs::Kind::File, move |picked| {
                let Some(w) = weak.upgrade() else { return };
                if !pending.is_current(request) {
                    return;
                }
                let Some(path) = picked else {
                    w.set_profile_io_result(cancelled_import(ru).into());
                    return;
                };
                if *cfg_c.read() != snapshot {
                    w.set_profile_io_result(stale_import(ru).into());
                    return;
                }
                // Read + parse + build the redacted preview. The parse error stays
                // value-free (parse_config_bytes inside). No save happens yet.
                match overlay_backend::config::preview_server_settings_from(&path, &snapshot) {
                    Ok((preview, imported)) => {
                        apply_server_preview(&w, &preview, ru);
                        *pending.servers.borrow_mut() = Some((snapshot, imported));
                        w.set_server_preview_ready(true);
                        w.set_profile_io_result(SharedString::from(if ru {
                            "Проверьте изменения ниже и нажмите «Применить серверные настройки»."
                        } else {
                            "Review the changes below, then click 'Apply server settings'."
                        }));
                    }
                    Err(_) => {
                        eprintln!("[overlay-host] server import preview failed");
                        w.set_profile_io_result(SharedString::from(if ru {
                            "Серверные настройки не прочитаны: файл не читается или это не экспорт настроек Суфлёра. Выберите экспортированный .json и нажмите «Импортировать серверные настройки» ещё раз."
                        } else {
                            "Server settings not read: the file cannot be read or is not a Suflyor settings export. Pick the exported .json file, then press Import server settings again."
                        }));
                    }
                }
            });
        });
    }

    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        let pending = pending.clone();
        let overlay = overlay_weak.clone();
        win.on_apply_server_settings_clicked(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            let Some((before, imported)) = pending.take_preview(&w) else {
                return;
            };
            let merged = config::apply_server_settings(&before, imported);
            let msg = match commit_import(&cfg_c, &before, merged, config::save) {
                Ok(true) => {
                    msg_refresh_after_import(&w, &cfg_c, &before);
                    if let Some(o) = overlay.upgrade() {
                        refresh_lock_chip(&o, &cfg_c);
                    }
                    if ru {
                        "Серверные настройки применены. Профили, устройства, интерфейс, фрагменты и путь к GigaAM сохранены. Для полного применения перезапустите приложение."
                    } else {
                        "Server settings applied. Local profiles, devices, UI, snippets and the GigaAM path were kept. Restart the app for full effect."
                    }
                }
                Ok(false) => stale_import(ru),
                Err(_) if ru => "Не удалось сохранить серверные настройки. Проверьте свободное место и повторите импорт.",
                Err(_) => "Could not save server settings. Check free disk space and import again.",
            };
            w.set_profile_io_result(SharedString::from(msg));
        });
    }

    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        let pending = pending.clone();
        win.on_cancel_server_settings_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            pending.reset(&w);
            w.set_profile_io_result(cancelled_import(cfg_c.read().ui_is_ru()).into());
        });
    }
}

/// Show only key presence and masked URLs in the copyable preview.
pub(crate) fn apply_server_preview(
    win: &SettingsWindow,
    p: &overlay_backend::config::ServerSettingsPreview,
    ru: bool,
) {
    let [cloud, local, vision, stt, gigaam] = server_preview_lines(p, ru);
    win.set_server_preview_cloud(SharedString::from(cloud));
    win.set_server_preview_local(SharedString::from(local));
    win.set_server_preview_vision(SharedString::from(vision));
    win.set_server_preview_stt(SharedString::from(stt));
    win.set_server_preview_gigaam(SharedString::from(gigaam));
}

fn server_preview_lines(
    p: &overlay_backend::config::ServerSettingsPreview,
    ru: bool,
) -> [String; 5] {
    // "value" or "—" for an empty string; localized presence marker for a key.
    let v = |s: &str| {
        let t = s.trim();
        if t.is_empty() {
            "—".to_string()
        } else {
            t.to_string()
        }
    };
    let key = |present: bool| match (present, ru) {
        (true, true) => "задан",
        (true, false) => "set",
        (false, _) => "—",
    };
    let line = |g: &overlay_backend::config::PreviewGroup| -> String {
        // Mask the host in the URL portion (copyable text) — keeps scheme/port/
        // path, blanks the private LAN IP. Provider + model are non-secret.
        let url_old = overlay_backend::config::mask_host(&g.base_url_old);
        let url_new = overlay_backend::config::mask_host(&g.base_url_new);
        if ru {
            let label = match g.label.as_str() {
                "Cloud AI" => "Облачный AI",
                "Local AI" => "Локальный AI",
                "Vision" => "Скриншоты",
                label => label,
            };
            format!(
                "{label}: провайдер {} → {} | URL {} → {} | модель {} → {} | ключ {} → {}",
                v(&g.provider_old),
                v(&g.provider_new),
                v(&url_old),
                v(&url_new),
                v(&g.model_old),
                v(&g.model_new),
                key(g.key_present_old),
                key(g.key_present_new),
            )
        } else {
            format!(
                "{}: provider {} -> {} | url {} -> {} | model {} -> {} | key {} -> {}",
                g.label,
                v(&g.provider_old),
                v(&g.provider_new),
                v(&url_old),
                v(&url_new),
                v(&g.model_old),
                v(&g.model_new),
                key(g.key_present_old),
                key(g.key_present_new),
            )
        }
    };
    // A path from a different PC may contain another account name, even
    // after replacing this machine's home folder. Neither path is needed here.
    let gig = if p.gigaam_dir_incoming.trim().is_empty() && p.gigaam_dir_current.trim().is_empty() {
        String::new()
    } else if ru {
        "Путь к модели GigaAM на этом компьютере сохранится.".into()
    } else {
        "The GigaAM model path on this computer will be kept.".into()
    };
    [
        line(&p.cloud_ai),
        line(&p.local_ai),
        line(&p.vision),
        line(&p.stt),
        gig,
    ]
}

#[cfg(test)]
mod tests {
    use super::{cancelled_import, commit_import, server_preview_lines};
    use overlay_backend::config::{self, Config, PreviewGroup, ServerSettingsPreview};

    #[test]
    fn server_preview_localizes_fields_and_key_presence() {
        let preview = ServerSettingsPreview {
            cloud_ai: PreviewGroup {
                label: "Cloud AI".into(),
                provider_old: "cloud".into(),
                provider_new: "local".into(),
                key_present_new: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            server_preview_lines(&preview, false)[0],
            "Cloud AI: provider cloud -> local | url — -> — | model — -> — | key — -> set"
        );
        assert_eq!(
            server_preview_lines(&preview, true)[0],
            "Облачный AI: провайдер cloud → local | URL — → — | модель — → — | ключ — → задан"
        );
        assert!(server_preview_lines(&preview, true)[4].is_empty());
    }

    #[test]
    fn preview_hides_both_home_directories_and_localizes_cancellation() {
        let preview = ServerSettingsPreview {
            gigaam_dir_current: r"C:\Users\local-name\model".into(),
            gigaam_dir_incoming: "/home/remote-name/other-model".into(),
            ..Default::default()
        };
        for ru in [false, true] {
            let redacted = &server_preview_lines(&preview, ru)[4];
            assert!(redacted.contains("GigaAM"));
            assert!(!redacted.contains("local-name") && !redacted.contains("remote-name"));
        }
        assert_eq!(cancelled_import(true), "Импорт отменён");
        assert_eq!(cancelled_import(false), "Import cancelled");
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn a_cancelled_superseded_or_hidden_preview_cannot_be_applied_twice(
    ) -> Result<(), slint::PlatformError> {
        i_slint_backend_testing::init_no_event_loop();
        let win = super::SettingsWindow::new()?;
        let pending = super::PendingImport::default();
        let request = pending.reset(&win);
        let stage = || {
            *pending.servers.borrow_mut() = Some((Config::default(), Config::default()));
            win.set_server_preview_ready(true);
        };
        stage();
        let next = pending.reset(&win);
        assert!(!pending.is_current(request));
        assert!(pending.is_current(next));
        assert!(!win.get_server_preview_ready());
        assert!(pending.take_preview(&win).is_none());
        stage();
        win.set_server_preview_ready(false);
        assert!(pending.take_preview(&win).is_none());
        stage();
        assert!(pending.take_preview(&win).is_some());
        assert!(!win.get_server_preview_ready());
        assert!(pending.take_preview(&win).is_none());
        Ok(())
    }

    #[test]
    fn stale_or_failed_import_never_replaces_live_settings() -> anyhow::Result<()> {
        let before = Config {
            ai_bearer: "initial".into(),
            ..Config::default()
        };
        let shared = config::shared_from(before.clone());
        let replacement = Config {
            ai_model: "new-model".into(),
            ..Config::default()
        };
        shared.write().ai_bearer = "rotated".into();
        let mut attempted = false;
        assert!(!commit_import(
            &shared,
            &before,
            replacement.clone(),
            |_| {
                attempted = true;
                Ok(())
            }
        )?);
        assert!(!attempted);
        let current = shared.read().clone();
        assert_eq!(current.ai_bearer, "rotated");
        assert!(commit_import(&shared, &current, replacement.clone(), |_| {
            anyhow::bail!("synthetic write error")
        })
        .is_err());
        assert!(*shared.read() == current);
        assert!(commit_import(
            &shared,
            &current,
            replacement.clone(),
            |next| {
                assert!(shared.try_read().is_none());
                assert!(next == &replacement);
                Ok(())
            }
        )?);
        assert!(*shared.read() == replacement);
        Ok(())
    }
}
