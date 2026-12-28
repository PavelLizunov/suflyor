//! The order is shared with the two shortcut lists. Commands are stable IPC
//! identifiers, even when their original physical keys have been reassigned.
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub(super) struct Action {
    pub name: &'static str,
    pub command: &'static str,
    pub default: &'static str,
    #[cfg(target_os = "linux")]
    pub release: Option<&'static str>,
}

const fn action(name: &'static str, command: &'static str, default: &'static str) -> Action {
    Action {
        name,
        command,
        default,
        #[cfg(target_os = "linux")]
        release: None,
    }
}

pub(super) const ACTIONS: &[Action] = &[
    action("ask", "f9", "F9"),
    action("ask-cloud", "sf9", "Shift+F9"),
    action("reask", "f3", "F3"),
    action("manual-tile", "f6", "F6"),
    action("screenshot", "f8", "F8"),
    action("translate", "sf8", "Shift+F8"),
    action("screenshot-ocr", "cf8", "Ctrl+F8"),
    action("read-selection", "sa1", "Shift+Alt+1"),
    action("read-region", "sa2", "Shift+Alt+2"),
    action("pause-reading", "sa3", "Shift+Alt+3"),
    action("search", "f4", "F4"),
    action("help", "f1", "F1"),
    action("archive", "f7", "F7"),
    #[cfg(target_os = "linux")]
    Action {
        release: Some("ptt-mic-up"),
        ..action("ptt-mic", "ptt-mic-down", "Super+F9")
    },
    #[cfg(target_os = "linux")]
    Action {
        release: Some("ptt-sys-up"),
        ..action("ptt-system", "ptt-sys-down", "Super+Shift+F9")
    },
    #[cfg(target_os = "linux")]
    action("show-bar", "show", "Super+F10"),
    #[cfg(target_os = "linux")]
    action("pause-session", "pause", "Super+Shift+F2"),
];

pub(super) type Overrides = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Chord {
    pub key: HotKey,
    pub text: String,
}

impl Chord {
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() > 64 || !raw.is_ascii() {
            return None;
        }
        let key = raw.replace("Win+", "Super+").parse::<HotKey>().ok()?;
        let code = key.key.to_string();
        let function = code
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n));
        let name = code
            .strip_prefix("Key")
            .or_else(|| code.strip_prefix("Digit"))
            .unwrap_or(&code);
        let modified = key
            .mods
            .intersects(Modifiers::CONTROL | Modifiers::SUPER | Modifiers::ALT);
        let character = name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric();
        if !function && !(modified && (character || key.key == Code::Space)) {
            return None;
        }
        // Reserving a common edit shortcut globally would break both text
        // entry in other apps and Suflyor's own synthetic copy operation.
        if (key.mods == Modifiers::CONTROL || key.mods == Modifiers::SUPER)
            && matches!(
                key.key,
                Code::KeyA | Code::KeyC | Code::KeyV | Code::KeyX | Code::KeyY | Code::KeyZ
            )
            || (key.key == Code::KeyZ
                && (key.mods == (Modifiers::CONTROL | Modifiers::SHIFT)
                    || key.mods == (Modifiers::SUPER | Modifiers::SHIFT)))
            || (key.mods == Modifiers::ALT && key.key == Code::F4)
            || (key.mods == Modifiers::SUPER && matches!(key.key, Code::KeyL | Code::KeyQ))
        {
            return None;
        }
        let mut text = String::new();
        for (flag, label) in [
            (Modifiers::SUPER, "Super+"),
            (Modifiers::CONTROL, "Ctrl+"),
            (Modifiers::SHIFT, "Shift+"),
            (Modifiers::ALT, "Alt+"),
        ] {
            if key.mods.contains(flag) {
                text.push_str(label);
            }
        }
        text.push_str(name);
        Some(Self { key, text })
    }

    pub fn label(&self) -> String {
        display(&self.text)
    }

    #[cfg(target_os = "linux")]
    pub fn hyprland(&self) -> String {
        let mut parts = Vec::new();
        for (flag, name) in [
            (Modifiers::SUPER, "SUPER"),
            (Modifiers::SHIFT, "SHIFT"),
            (Modifiers::CONTROL, "CTRL"),
            (Modifiers::ALT, "ALT"),
        ] {
            if self.key.mods.contains(flag) {
                parts.push(name);
            }
        }
        parts.push(self.text.rsplit('+').next().unwrap_or_default());
        parts.join(" + ")
    }
}

pub(super) fn display(text: &str) -> String {
    if cfg!(target_os = "macos") {
        text.replace("Ctrl+", "Control+")
            .replace("Alt+", "Option+")
            .replace("Super+", "Command+")
    } else if cfg!(windows) {
        text.replace("Super+", "Win+")
    } else {
        text.to_owned()
    }
}

#[derive(Clone, Debug)]
pub(super) struct Binding {
    pub action: Action,
    pub chord: Chord,
    pub active: bool,
    // A delayed Hyprland sender must identify the exact installation, not
    // just the physical chord, which can recur after a reload or an undo.
    #[cfg(target_os = "linux")]
    pub registration: u64,
}

pub(super) fn load(saved: &Overrides) -> Vec<Binding> {
    let mut rows: Vec<_> = ACTIONS
        .iter()
        .filter_map(|&action| {
            let chord = saved
                .get(action.name)
                .and_then(|s| Chord::parse(s))
                .or_else(|| Chord::parse(action.default))?;
            Some(Binding {
                action,
                chord,
                active: false,
                #[cfg(target_os = "linux")]
                registration: 0,
            })
        })
        .collect();
    // Validate as a set: legitimate swaps survive restart. A corrupt override
    // that collides with a default cannot steal that action's only key.
    for _ in 0..rows.len() {
        let mut changed = false;
        for i in 0..rows.len() {
            if rows[i].chord.text != rows[i].action.default
                && rows.iter().enumerate().any(|(j, r)| {
                    // A saved shortcut from before session pause existed wins
                    // over its new default. Wayland leaves pause unregistered.
                    let new_default =
                        r.action.name == "pause-session" && r.chord.text == r.action.default;
                    j != i && !new_default && r.chord == rows[i].chord
                })
            {
                if let Some(default) = Chord::parse(rows[i].action.default) {
                    rows[i].chord = default;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    rows
}

pub(super) trait Registration {
    fn register(&self, row: &Binding) -> bool;
    fn unregister(&self, row: &Binding) -> bool;

    /// A native unregister refusal leaves the old registration in place.
    /// Hyprland has a separate readback, so a failure can also mean that
    /// the operation succeeded and only its confirmation was lost.
    fn recover_after_unregister_error(&self, _old: &Binding) -> bool {
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Conflict(usize),
    Unavailable,
    Save,
    Restore,
}

pub(super) fn conflict(rows: &[Binding], index: usize, chord: &Chord) -> Option<usize> {
    rows.iter()
        .enumerate()
        .position(|(i, r)| i != index && r.chord == *chord)
}

pub(super) fn replace(
    rows: &mut [Binding],
    index: usize,
    chord: Chord,
    os: &impl Registration,
    persist: impl FnOnce(&[Binding]) -> bool,
) -> Result<(), Failure> {
    if let Some(other) = conflict(rows, index, &chord) {
        return Err(Failure::Conflict(other));
    }
    let old = rows.get(index).ok_or(Failure::Unavailable)?.clone();
    if old.active && old.chord == chord {
        return Ok(());
    }
    let new = Binding {
        action: old.action,
        chord,
        active: true,
        #[cfg(target_os = "linux")]
        registration: super::wayland::next_registration(),
    };
    if !os.register(&new) {
        return Err(Failure::Unavailable);
    }
    if old.active && !os.unregister(&old) {
        let removed = os.unregister(&new);
        let restored = os.recover_after_unregister_error(&old);
        rows[index].active = restored;
        return Err(if removed && restored {
            Failure::Unavailable
        } else {
            Failure::Restore
        });
    }
    rows[index] = new;
    if !persist(rows) {
        let removed = os.unregister(&rows[index]);
        let restored = !old.active || os.register(&old);
        rows[index] = old;
        rows[index].active &= restored;
        return Err(if removed && restored {
            Failure::Save
        } else {
            Failure::Restore
        });
    }
    Ok(())
}

pub(super) fn store(rows: &[Binding], saved: &mut Overrides) {
    for row in rows {
        if row.chord.text == row.action.default {
            saved.remove(row.action.name);
        } else {
            saved.insert(row.action.name.into(), row.chord.text.clone());
        }
    }
}
