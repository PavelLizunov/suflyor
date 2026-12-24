//! StatusNotifierItem restore/control surface for the native Wayland app.

use ksni::blocking::TrayMethods;

pub struct Status {
    ru: bool,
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
        let labels = if self.ru {
            ["Показать", "Настройки", "Пауза", "Завершить"]
        } else {
            ["Show", "Settings", "Pause", "Quit"]
        };
        labels
            .into_iter()
            .zip(["show", "settings", "pause", "quit"])
            .map(|(label, command)| {
                ksni::menu::StandardItem {
                    label: label.into(),
                    activate: Box::new(move |_| {
                        let _ = super::desktop::send_command(command);
                    }),
                    ..Default::default()
                }
                .into()
            })
            .collect()
    }
}
pub struct Guard(ksni::blocking::Handle<Status>);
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
    Status { ru }
        .spawn()
        .map(Guard)
        .map_err(|_| "native status watcher unavailable".into())
}
