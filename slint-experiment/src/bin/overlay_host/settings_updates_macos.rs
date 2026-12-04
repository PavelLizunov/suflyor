use super::{ComponentHandle, SettingsWindow, SharedString};
use overlay_backend::update::macos::{self, MacUpdate, Release};
use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

fn localized(window: &SettingsWindow, en: &str, ru: &str) -> SharedString {
    if window.get_ui_language_index() == 0 {
        ru.into()
    } else {
        en.into()
    }
}

fn show(window: &SettingsWindow, en: &str, ru: &str) {
    window.set_update_status(localized(window, en, ru));
}

fn run<T>(work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

fn show_release(
    selection: &RefCell<Option<MacUpdate>>,
    window: &SettingsWindow,
    result: anyhow::Result<Release>,
) {
    window.set_update_checking(false);
    match result {
        Ok(Release::Current(version)) => show(window,
            &format!("No newer stable release (latest: {version})."),
            &format!("Более новой стабильной версии нет (последняя: {version}).")),
        Ok(Release::NoImage(version)) => show(window,
            &format!("Version {version} has no disk image for this Mac."),
            &format!("Для этого Mac нет образа диска версии {version}.")),
        Ok(Release::NoChecksum(version)) => show(window,
            &format!("The disk image for {version} has no valid checksum. No download was started."),
            &format!("Для образа диска версии {version} нет корректной контрольной суммы. Загрузка не начата.")),
        Ok(Release::Available(update)) => {
            let version = update.version();
            show(window, &format!("Version {version} is available for this Mac."),
                &format!("Для этого Mac доступна версия {version}."));
            selection.replace(Some(update));
            window.set_update_available(true);
        }
        Err(_) => show(window, "Could not check for updates. Check your connection and try again.",
            "Не удалось проверить обновления. Проверьте подключение и повторите попытку."),
    }
}

pub(super) fn wire(window: &SettingsWindow) {
    let selection = Rc::new(RefCell::new(None));
    let weak = window.as_weak();
    let complete = selection.clone();
    window.on_check_updates_clicked(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        if window.get_update_checking() {
            return;
        }
        complete.replace(None);
        window.set_update_checking(true);
        window.set_update_available(false);
        show(&window, "Checking for updates…", "Проверка обновлений…");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let weak = weak.clone();
        let completed_selection = complete.clone();
        if slint::spawn_local(async move {
            let result = receiver.await.unwrap_or_else(|error| Err(error.into()));
            if let Some(window) = weak.upgrade() {
                show_release(&completed_selection, &window, result);
            }
        })
        .is_err()
        {
            show_release(
                &complete,
                &window,
                Err(anyhow::anyhow!("could not run update check")),
            );
            return;
        }
        std::thread::spawn(move || {
            let _ = sender.send(run(macos::check_latest(env!("CARGO_PKG_VERSION"))));
        });
    });

    let weak = window.as_weak();
    window.on_install_update_clicked(move || {
        let Some(window) = weak.upgrade() else { return; };
        if window.get_update_checking() || !window.get_update_available() { return; }
        let Some(update) = selection.borrow_mut().take() else { return; };
        window.set_update_checking(true);
        window.set_update_available(false);
        show(&window, "Downloading and verifying the disk image…", "Загрузка и проверка образа диска…");
        let weak = weak.clone();
        std::thread::spawn(move || {
            let opened = run(update.open_disk_image()).is_ok();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = weak.upgrade() else { return; };
                window.set_update_checking(false);
                if opened {
                    show(&window,
                        "Disk image handed to macOS. To install, quit Suflyor and drag the new app into Applications.",
                        "Образ передан macOS. Чтобы обновиться, закройте Суфлёр и перетащите новую версию в папку «Программы».");
                } else {
                    show(&window,
                        "Could not download, verify, or open the disk image. Suflyor stayed open. Check for updates to try again.",
                        "Не удалось загрузить, проверить или открыть образ диска. Суфлёр не закрыт. Проверьте обновления, чтобы повторить попытку.");
                }
            });
        });
    });
}
