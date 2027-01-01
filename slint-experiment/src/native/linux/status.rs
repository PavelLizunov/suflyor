//! StatusNotifierItem restore/control surface for the native Wayland app.

use ksni::blocking::TrayMethods;
use std::sync::Arc;

pub struct Status {
    ru: bool,
    running: bool,
    paused: bool,
}
impl ksni::Tray for Status {
    fn id(&self) -> String {
        "suflyor".into()
    }
    fn title(&self) -> String {
        "Suflyor".into()
    }
    fn icon_name(&self) -> String {
        "audio-input-microphone".into()
    }
    fn watcher_online(&self) {
        let _ = super::desktop::send_command("tray-online");
    }
    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        let _ = super::desktop::send_command("tray-offline");
        true
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = super::desktop::send_command("show");
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let pause = match (self.ru, self.running && self.paused) {
            (true, true) => "Продолжить",
            (true, false) => "Пауза",
            (false, true) => "Resume",
            (false, false) => "Pause",
        };
        let labels = if self.ru {
            ["Показать", "Настройки", pause, "Завершить"]
        } else {
            ["Show", "Settings", pause, "Quit"]
        };
        labels
            .into_iter()
            .zip(["show", "settings", "pause", "quit"])
            .map(|(label, command)| {
                ksni::menu::StandardItem {
                    label: label.into(),
                    enabled: command != "pause" || self.running,
                    activate: Box::new(move |state: &mut Self| {
                        if command != "pause" || state.running {
                            let _ = super::desktop::send_command(command);
                        }
                    }),
                    ..Default::default()
                }
                .into()
            })
            .collect()
    }
}
pub struct Guard(Arc<ksni::blocking::Handle<Status>>);

impl Guard {
    /// Keep D-Bus acknowledgements off the UI thread. A watch channel
    /// coalesces rapid transitions and a single consumer preserves order.
    pub fn session_updates(
        &self,
        rt: &tokio::runtime::Handle,
    ) -> tokio::sync::watch::Sender<(bool, bool, bool)> {
        let handle = self.0.clone();
        let (send, mut recv) = tokio::sync::watch::channel((false, false, false));
        rt.spawn(async move {
            while recv.changed().await.is_ok() {
                let (running, paused, russian) = *recv.borrow_and_update();
                let tray = handle.clone();
                let updated = tokio::task::spawn_blocking(move || {
                    tray.update(|item| {
                        item.ru = russian;
                        item.running = running;
                        item.paused = running && paused;
                    })
                })
                .await;
                if !matches!(updated, Ok(Some(()))) {
                    break;
                }
            }
        });
        send
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _shutdown = self.0.shutdown();
        // A stalled session bus must not strand application exit/relaunch.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while !self.0.is_closed() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
pub fn install(ru: bool) -> Result<Guard, String> {
    Status {
        ru,
        running: false,
        paused: false,
    }
    .spawn()
    .map(|handle| Guard(Arc::new(handle)))
    .map_err(|_| "native status watcher unavailable".into())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use ksni::Tray;
    #[test]
    fn restore_controls_are_present_in_both_languages() {
        for ru in [false, true] {
            let mut item = Status {
                ru,
                running: false,
                paused: false,
            };
            let menu = item.menu();
            assert_eq!(menu.len(), 4);
            let ksni::MenuItem::Standard(first) = &menu[0] else {
                panic!("missing restore action")
            };
            assert_eq!(first.label, if ru { "Показать" } else { "Show" });
            for (running, paused) in [(false, false), (true, false), (true, true), (false, true)] {
                item.running = running;
                item.paused = paused;
                let ksni::MenuItem::Standard(command) = &item.menu()[2] else {
                    panic!("missing pause action")
                };
                assert_eq!(command.enabled, running);
                let resume = running && paused;
                assert_eq!(
                    command.label,
                    match (ru, resume) {
                        (true, true) => "Продолжить",
                        (true, false) => "Пауза",
                        (false, true) => "Resume",
                        (false, false) => "Pause",
                    }
                );
            }
        }
    }
}
