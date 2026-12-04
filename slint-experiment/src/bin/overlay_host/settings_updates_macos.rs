use super::{ComponentHandle, SettingsWindow};
use overlay_backend::update::macos::{self, MacUpdate, Release};
use std::cell::RefCell;
use std::future::Future;

thread_local! {
    static UPDATER: RefCell<Updater> = const { RefCell::new(Updater {
        generation: 0,
        active: None,
        offer: None,
    }) };
}

#[derive(Clone, Copy)]
enum Operation {
    Check,
    Download,
}

#[derive(Default)]
struct Updater {
    generation: u64,
    active: Option<Operation>,
    offer: Option<MacUpdate>,
}

impl Updater {
    fn reset(&mut self) -> Option<Operation> {
        self.generation = self.generation.wrapping_add(1);
        self.offer = None;
        self.active
    }

    fn start(&mut self, operation: Operation) -> Option<(u64, Option<MacUpdate>)> {
        if self.active.is_some() {
            return None;
        }
        let offer = self.offer.take();
        if matches!(operation, Operation::Download) && offer.is_none() {
            return None;
        }
        self.active = Some(operation);
        Some((self.generation, offer))
    }

    fn finish(&mut self, generation: u64) -> bool {
        self.active = None;
        self.generation == generation
    }
}

fn is_ru(window: &SettingsWindow) -> bool {
    window.get_ui_language_index() == 0
}

fn localized<T>(ru: bool, english: T, russian: T) -> T {
    if ru {
        russian
    } else {
        english
    }
}

fn status_for(release: &Release, ru: bool) -> String {
    match release {
        Release::Current(version) => localized(ru,
            format!("No newer stable release (latest: {version})."),
            format!("Более новой стабильной версии нет (последняя: {version}).")),
        Release::NoImage(version) => localized(ru,
            format!("Version {version} has no disk image for this Mac. Check the GitHub releases page for a manual update."),
            format!("Для этого Mac нет образа диска версии {version}. Варианты ручного обновления можно проверить на странице релизов GitHub.")),
        Release::NoChecksum(version) => localized(ru,
            format!("The publisher has not provided a usable checksum for the {version} disk image. No download was started. Check the GitHub releases page for a manual update."),
            format!("Издатель не предоставил пригодную контрольную сумму для образа версии {version}. Загрузка не начата. Варианты ручного обновления можно проверить на странице релизов GitHub.")),
        Release::Available(update) => localized(ru,
            format!("Version {} is available for this Mac.", update.version()),
            format!("Для этого Mac доступна версия {}.", update.version())),
    }
}

fn show(window: &SettingsWindow, en: &str, ru: &str) {
    window.set_update_status(localized(is_ru(window), en, ru).into());
}

fn show_progress(window: &SettingsWindow, operation: Operation) {
    window.set_update_checking(true);
    window.set_update_available(false);
    match operation {
        Operation::Check => show(window, "Checking for updates…", "Проверка обновлений…"),
        Operation::Download => show(
            window,
            "Downloading and verifying the disk image…",
            "Загрузка и проверка образа диска…",
        ),
    }
}

pub(super) fn reset(window: &SettingsWindow) {
    if let Some(operation) = UPDATER.with(|updater| updater.borrow_mut().reset()) {
        show_progress(window, operation);
    }
}

fn run<T>(work: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

fn spawn<T: Send + 'static>(
    window: &SettingsWindow,
    generation: u64,
    phase: &'static str,
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
    complete: impl FnOnce(&SettingsWindow, anyhow::Result<T>) + Send + 'static,
) {
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let result = work();
        if let Err(error) = &result {
            diag!(
                "update: macOS {phase} failed: {}",
                macos::failure_kind(error)
            );
        }
        let _ = slint::invoke_from_event_loop(move || {
            let current = UPDATER.with(|updater| updater.borrow_mut().finish(generation));
            if let Some(window) = weak.upgrade() {
                window.set_update_checking(false);
                if current {
                    complete(&window, result);
                } else {
                    window.set_update_status(Default::default());
                }
            }
        });
    });
}

pub(super) fn wire(window: &SettingsWindow) {
    let weak = window.as_weak();
    window.on_check_updates_clicked(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let Some((generation, _)) =
            UPDATER.with(|updater| updater.borrow_mut().start(Operation::Check))
        else {
            return;
        };
        show_progress(&window, Operation::Check);
        spawn(
            &window,
            generation,
            "check",
            || run(macos::check_latest(env!("CARGO_PKG_VERSION"))),
            |window, result| match result {
                Ok(release) => {
                    window.set_update_status(status_for(&release, is_ru(window)).into());
                    if let Release::Available(offer) = release {
                        UPDATER.with(|updater| updater.borrow_mut().offer = Some(offer));
                        window.set_update_available(true);
                    }
                }
                Err(_) => show(
                    window,
                    "Could not check for updates. Check your connection and try again.",
                    "Не удалось проверить обновления. Проверьте подключение и повторите попытку.",
                ),
            },
        );
    });

    let weak = window.as_weak();
    window.on_install_update_clicked(move || {
        let Some(window) = weak.upgrade() else { return; };
        if !window.get_update_available() { return; }
        let Some((generation, Some(update))) = UPDATER.with(|updater| updater.borrow_mut().start(Operation::Download)) else { return; };
        show_progress(&window, Operation::Download);
        spawn(&window, generation, "download or open", move || run(update.open_disk_image()), |window, result| {
            match result {
                Ok(()) => show(window,
                    "Disk image handed to macOS. To install, quit Suflyor and drag the new app into Applications.",
                    "Образ передан macOS. Чтобы обновиться, закройте Суфлёр и перетащите новую версию в папку «Программы»."),
                Err(_) => show(window,
                    "Could not verify or open the disk image. Check for updates and try again.",
                    "Не удалось проверить или открыть образ диска. Повторите проверку обновлений и попробуйте ещё раз."),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopen_discards_stale_result_without_starting_a_second_operation() {
        let mut updater = Updater::default();
        assert!(updater.start(Operation::Download).is_none());
        assert!(updater.start(Operation::Check).is_some());
        assert!(matches!(updater.reset(), Some(Operation::Check)));
        assert!(updater.start(Operation::Check).is_none());
        assert!(!updater.finish(0));
        assert!(updater.start(Operation::Check).is_some());
        assert!(updater.finish(1));
    }

    #[test]
    fn unoffered_updates_explain_why_and_point_to_github_in_both_languages() {
        for (release, english, russian) in [
            (
                Release::NoImage("1.2.3".into()),
                "disk image",
                "образа диска",
            ),
            (
                Release::NoChecksum("1.2.3".into()),
                "checksum",
                "контрольную сумму",
            ),
        ] {
            for (ru, reason) in [(false, english), (true, russian)] {
                let status = status_for(&release, ru);
                assert!(status.contains(reason));
                assert!(status.contains("1.2.3"));
                assert!(status.contains("GitHub"));
            }
        }
    }
}
