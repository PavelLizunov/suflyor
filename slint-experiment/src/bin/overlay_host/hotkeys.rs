//! The UI thread owns registrations for the lifetime of the application.
//! Dispatch by stable command so changing the chord never rewires a tile.
#[path = "hotkeys/bindings.rs"]
mod bindings;
#[path = "hotkeys/editor.rs"]
mod editor;
#[cfg(any(target_os = "linux", test))]
#[path = "hotkeys/hold.rs"]
mod hold;
#[cfg(test)]
#[path = "hotkeys/tests.rs"]
mod tests;
#[cfg(target_os = "linux")]
#[path = "hotkeys/wayland.rs"]
mod wayland;

use super::{HelpWindow, SettingsWindow};
use bindings::{Binding, Chord, Registration};
use overlay_backend::config::SharedConfig;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;

pub(crate) use editor::{cancel, filter, wire};
#[cfg(target_os = "linux")]
pub(crate) use wayland::{take_actions, HOLD};

struct Registry {
    rows: Vec<Binding>,
    os: Option<Platform>,
    config: SharedConfig,
    settings: Option<slint::Weak<SettingsWindow>>,
    help: Option<slint::Weak<HelpWindow>>,
    candidate: Option<Chord>,
}

thread_local! {
    static REGISTRY: RefCell<Option<Registry>> = const { RefCell::new(None) };
}

#[cfg(not(target_os = "linux"))]
type Platform = global_hotkey::GlobalHotKeyManager;
#[cfg(target_os = "linux")]
use wayland::Platform;

#[cfg(not(target_os = "linux"))]
impl Registration for Platform {
    fn register(&self, row: &Binding) -> bool {
        self.register(row.chord.key).is_ok()
    }
    fn unregister(&self, row: &Binding) -> bool {
        self.unregister(row.chord.key).is_ok()
    }
}

fn help_label(row: &Binding, ru: bool) -> String {
    if row.active {
        row.chord.label()
    } else if ru {
        "Недоступно".into()
    } else {
        "Unavailable".into()
    }
}

impl Registry {
    fn install(&mut self) {
        let Some(os) = self.os.as_ref() else { return };
        #[cfg(target_os = "linux")]
        os.install_all(&mut self.rows);
        #[cfg(not(target_os = "linux"))]
        for row in &mut self.rows {
            row.active = Registration::register(os, row);
        }
        for row in &self.rows {
            let label = row.chord.label();
            if row.active {
                eprintln!("[overlay-host] {label} hotkey registered");
            } else {
                eprintln!("[overlay-host] {label} register failed");
            }
        }
    }

    fn labels(&self) -> ModelRc<SharedString> {
        ModelRc::new(VecModel::from(
            self.rows
                .iter()
                .map(|row| SharedString::from(row.chord.label()))
                .collect::<Vec<_>>(),
        ))
    }

    fn help_labels(&self) -> ModelRc<SharedString> {
        let ru = self.config.read().ui_is_ru();
        ModelRc::new(VecModel::from(
            self.rows
                .iter()
                .map(|row| SharedString::from(help_label(row, ru)))
                .collect::<Vec<_>>(),
        ))
    }

    fn settings(&self) -> Option<SettingsWindow> {
        self.settings.as_ref()?.upgrade()
    }

    fn editor(&self) -> Option<SettingsWindow> {
        self.settings().filter(|w| {
            w.get_active_tab() == 2 && w.get_shortcut_edit() >= 0 && w.window().is_visible()
        })
    }
}

// No runtime borrow across Slint callbacks. A diagnostics refresh reads back
// registration state and can run while the settings window is being opened.
fn refresh() {
    REGISTRY.with_borrow(|slot| {
        let Some(reg) = slot else { return };
        if let Some(win) = reg.settings() {
            win.set_shortcut_labels(reg.labels());
            win.set_shortcut_missing(ModelRc::new(VecModel::from(
                reg.rows.iter().map(|r| !r.active).collect::<Vec<_>>(),
            )));
            super::diagnostics::populate_hotkey_status(&win, reg.config.read().ui_is_ru());
        }
        if let Some(win) = reg.help.as_ref().and_then(slint::Weak::upgrade) {
            win.set_shortcut_labels(reg.help_labels());
        }
    });
}

pub(crate) fn attach_help(win: &HelpWindow) {
    REGISTRY.with_borrow_mut(|slot| {
        if let Some(reg) = slot {
            reg.help = Some(win.as_weak());
            win.set_shortcut_labels(reg.help_labels());
        }
    });
}

/// Level, registered keys, failed keys. Keep one word per shortcut for the count.
pub(crate) fn hotkey_diag_row() -> (i32, String, String) {
    REGISTRY.with_borrow(|slot| {
        let Some(reg) = slot else {
            return (3, String::new(), String::new());
        };
        if reg.os.is_none() {
            return (4, String::new(), String::new());
        }
        let mut registered = Vec::new();
        let mut failed = Vec::new();
        for row in &reg.rows {
            if row.active {
                registered.push(row.chord.label());
            } else {
                failed.push(row.chord.label());
            }
        }
        (
            if failed.is_empty() { 0 } else { 4 },
            registered.join(" "),
            failed.join(", "),
        )
    })
}

pub(crate) fn register_hotkeys(config: &SharedConfig) {
    let rows = bindings::load(&config.read().shortcut_overrides);
    let mut reg = Registry {
        rows,
        os: Platform::new().ok(),
        config: config.clone(),
        settings: None,
        help: None,
        candidate: None,
    };
    reg.install();
    REGISTRY.set(Some(reg));
}

/// The caller supplies a stable action, never a user-entered display name.
pub(crate) fn label(command: &str) -> String {
    REGISTRY.with_borrow(|slot| {
        slot.as_ref()
            .and_then(|registry| {
                registry
                    .rows
                    .iter()
                    .find(|r| r.action.command == command)
                    .map(|r| r.chord.label())
            })
            .or_else(|| {
                bindings::ACTIONS
                    .iter()
                    .find(|a| a.command == command)
                    .map(|a| bindings::display(a.default))
            })
            .unwrap_or_default()
    })
}

fn dispatch(row: &Binding) -> Option<&'static str> {
    if let Some(win) = REGISTRY.with_borrow(|slot| slot.as_ref()?.editor()) {
        editor::preview(&win, Some(row.chord.clone()));
        return None;
    }
    Some(row.action.command)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn next_event() -> Option<&'static str> {
    while let Ok(event) = global_hotkey::GlobalHotKeyEvent::receiver().try_recv() {
        if event.state != global_hotkey::HotKeyState::Pressed {
            continue;
        }
        let row = REGISTRY.with_borrow(|slot| {
            slot.as_ref()?
                .rows
                .iter()
                .find(|row| row.active && row.chord.key.id() == event.id)
                .cloned()
        });
        if let Some(command) = row.as_ref().and_then(dispatch) {
            return Some(command);
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn next_event() -> Option<&'static str> {
    wayland::next_event()
}
