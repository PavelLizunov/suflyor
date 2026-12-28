//! Compositor bindings use the same registry as the native shortcut editor.
//! Each installation gets a fresh identity, even if the chord did not change.
use super::{dispatch, hold::Hold, refresh, Binding, Registration, REGISTRY};
use slint_replay::native::desktop;
use std::cell::{Cell, RefCell};
use std::hash::BuildHasher;
use std::time::{Duration, Instant};

pub(super) struct Platform;

// The socket name survives a restart. Start each process at a random offset,
// then give every installed chord (both edges) its own monotonically changing id.
thread_local! {
    static REGISTRATION: Cell<u64> = Cell::new(
        std::collections::hash_map::RandomState::new().hash_one(std::process::id())
    );
}

pub(super) fn next_registration() -> u64 {
    let next = REGISTRATION.get().wrapping_add(1);
    REGISTRATION.set(next);
    next
}

fn renew_registrations(rows: &mut [Binding]) {
    for row in rows {
        row.registration = next_registration();
    }
}

fn specs(rows: &[Binding]) -> Vec<(String, String)> {
    let mut keys = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        // The editor can resolve an old override of the new pause default.
        // Never send two commands on one press.
        if rows[..index].iter().any(|other| other.chord == row.chord) {
            continue;
        }
        let spec = row.chord.hyprland();
        let prefix = format!("key-{}-{}", row.registration, row.chord.key.id());
        keys.push((spec.clone(), format!("{prefix}-{}", row.action.command)));
        if let Some(release) = row.action.release {
            keys.push((format!("{spec}@release"), format!("{prefix}-{release}")));
        }
    }
    keys
}

impl Platform {
    pub(super) fn new() -> Result<Self, Box<dyn std::error::Error>> {
        desktop::listen()?;
        Ok(Self)
    }

    pub(super) fn install_all(&self, rows: &mut [Binding]) {
        renew_registrations(rows);
        let installed = desktop::install_bindings(&specs(rows), true).unwrap_or_default();
        for row in rows {
            row.active = specs(std::slice::from_ref(row))
                .iter()
                .all(|(_, cmd)| installed.contains(cmd));
        }
    }
}

impl Registration for Platform {
    fn register(&self, row: &Binding) -> bool {
        let bindings = specs(std::slice::from_ref(row));
        let installed = desktop::install_bindings(&bindings, false).unwrap_or_default();
        if bindings.iter().all(|(_, cmd)| installed.contains(cmd)) {
            true
        } else {
            // A partial down/up pair cannot record a complete question.
            let _ = desktop::uninstall_binding(&row.chord.hyprland());
            false
        }
    }

    fn unregister(&self, row: &Binding) -> bool {
        desktop::uninstall_binding(&row.chord.hyprland()).is_ok()
    }

    fn recover_after_unregister_error(&self, old: &Binding) -> bool {
        let required = specs(std::slice::from_ref(old));
        match desktop::bindings_intact(&required) {
            Ok(true) => true,
            Ok(false) => self.register(old),
            // Do not unbind anything if ownership cannot be checked.
            Err(_) => false,
        }
    }
}

thread_local! {
    static ACTIONS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    pub(crate) static HOLD: RefCell<Hold> = RefCell::new(Hold::default());
    static CAPTURE_ENDED: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(crate) fn take_actions() -> Vec<String> {
    ACTIONS.with_borrow_mut(std::mem::take)
}

fn queue(command: String) {
    ACTIONS.with_borrow_mut(|v| v.push(command));
}

pub(super) fn held(index: usize) -> bool {
    super::bindings::ACTIONS
        .get(index)
        .and_then(|a| a.release)
        .is_some_and(|release| HOLD.with_borrow(|h| h.release == Some(release)))
}

pub(super) fn end_capture() {
    // Hyprland execs the small --command sender. Ignore a late press from
    // the editor but always finish a hold which started before it was opened.
    CAPTURE_ENDED.set(Some(Instant::now()));
}

fn is_hold_edge(command: &str) -> bool {
    matches!(
        command,
        "ptt-mic-down" | "ptt-mic-up" | "ptt-sys-down" | "ptt-sys-up"
    )
}

#[derive(Clone, Copy)]
struct KeyEvent<'a> {
    name: &'a str,
    source: Option<(u64, u32)>,
}

impl<'a> KeyEvent<'a> {
    fn parse(command: &'a str) -> Option<Self> {
        let Some(key) = command.strip_prefix("key-") else {
            // Older versions used untagged PTT senders. A delayed one cannot
            // safely be paired with a release in this process.
            if is_hold_edge(command) {
                return None;
            }
            return Some(Self {
                name: command,
                source: None,
            });
        };
        let (registration, rest) = key.split_once('-')?;
        let (id, name) = rest.split_once('-')?;
        Some(Self {
            name,
            source: Some((registration.parse().ok()?, id.parse().ok()?)),
        })
    }

    fn matches(self, row: &Binding) -> bool {
        (row.action.command == self.name || row.action.release == Some(self.name))
            && self.source.is_none_or(|(registration, id)| {
                row.registration == registration && row.chord.key.id() == id
            })
    }
}

fn route(command: String) -> Option<&'static str> {
    let event = KeyEvent::parse(&command)?;
    let name = event.name;
    if matches!(name, "show" | "pause") && event.source.is_none() {
        queue(command); // tray action
        return None;
    }
    let row = REGISTRY.with_borrow(|slot| {
        slot.as_ref()?
            .rows
            .iter()
            .find(|row| event.matches(row))
            .cloned()
    });
    let Some(row) = row else {
        if event.source.is_none() {
            queue(command);
        }
        return None;
    };
    if let Some(release) = row.action.release.filter(|&key| key == name) {
        if HOLD.with_borrow_mut(|h| h.up(release, Instant::now())) {
            queue(release.into());
        }
        return None;
    }
    if event.source.is_some()
        && (!row.active
            || CAPTURE_ENDED
                .get()
                .is_some_and(|end| end.elapsed() < Duration::from_millis(150)))
    {
        return None;
    }
    let action = dispatch(&row)?;
    if let Some(release) = row.action.release {
        if HOLD.with_borrow_mut(|h| h.down(release, Instant::now())) {
            queue(action.into());
        }
    } else if matches!(action, "show" | "pause") {
        queue(action.into());
    } else {
        return Some(action);
    }
    None
}

fn cancel_interrupted_hold() {
    // Do this synchronously, before the recorder can finish and submit a
    // partial question. The panel timer may not have started a queued press.
    if HOLD.with_borrow_mut(Hold::on_reload) {
        ACTIONS.with_borrow_mut(|actions| {
            actions.retain(|cmd| !is_hold_edge(cmd));
        });
    }
}

pub(super) fn next_event() -> Option<&'static str> {
    for _ in 0..64 {
        let command = desktop::receive()?;
        match command.as_str() {
            "config-reloaded" => {
                cancel_interrupted_hold();
                REGISTRY.with_borrow_mut(|slot| {
                    if let Some(reg) = slot {
                        reg.install();
                    }
                });
                refresh();
                #[cfg(feature = "remote-ui")]
                queue(command);
            }
            _ => {
                if let Some(name) = route(command) {
                    return Some(name);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::super::bindings;
    use super::*;

    #[test]
    fn session_pause_is_one_press_and_preserves_an_older_binding() {
        let chord = "Super+Shift+F2";
        let defaults = bindings::load(&bindings::Overrides::new());
        let pause = defaults
            .iter()
            .find(|r| r.action.command == "pause")
            .unwrap();
        assert_eq!(pause.chord.text, chord);
        assert_eq!(specs(&defaults).len(), 19);
        assert!(pause.action.release.is_none());
        assert!(route("pause".into()).is_none());
        assert_eq!(take_actions(), ["pause"]);

        let saved = bindings::Overrides::from([("help".into(), chord.into())]);
        let rows = bindings::load(&saved);
        let keys = specs(&rows);
        let occupied: Vec<_> = keys
            .iter()
            .filter(|(key, _)| key == "SUPER + SHIFT + F2")
            .collect();
        assert_eq!(occupied.len(), 1);
        assert!(occupied[0].1.ends_with("-f1"));
        assert!(!keys.iter().any(|(_, cmd)| cmd.ends_with("-pause")));
        let pause = rows.iter().find(|r| r.action.command == "pause").unwrap();
        assert_eq!(super::super::help_label(pause, true), "Недоступно");
        assert_eq!(super::super::help_label(pause, false), "Unavailable");
    }

    #[test]
    fn reload_drops_an_undelivered_press_without_dropping_other_commands() {
        let now = Instant::now();
        assert!(HOLD.with_borrow_mut(|h| h.down("ptt-mic-up", now)));
        queue("ptt-mic-down".into());
        queue("settings".into());
        cancel_interrupted_hold();
        cancel_interrupted_hold();
        assert_eq!(take_actions(), vec!["settings"]);
        assert!(HOLD.with_borrow_mut(|h| h.down("ptt-sys-up", now)));
        assert!(HOLD.with_borrow_mut(|h| h.up("ptt-sys-up", now)));
        queue("ptt-sys-up".into());
        cancel_interrupted_hold();
        assert_eq!(take_actions(), vec!["ptt-sys-up"]);
    }

    #[test]
    fn old_senders_cannot_start_or_stop_recording_after_reload_or_restart() {
        let mut rows = bindings::load(&bindings::Overrides::new());
        let seed = REGISTRATION.replace(100);
        for row in rows.iter_mut().filter(|row| row.action.release.is_some()) {
            // Represent an earlier process with the same keys, then reload twice.
            row.registration = u64::MAX;
            let mut stale = specs(std::slice::from_ref(row));
            for _ in 0..2 {
                renew_registrations(std::slice::from_mut(row));
                let fresh = specs(std::slice::from_ref(row));
                assert_eq!(fresh.len(), 2);
                for (_, cmd) in &stale {
                    assert!(!KeyEvent::parse(cmd).unwrap().matches(row));
                }
                for (_, cmd) in &fresh {
                    assert!(cmd.len() <= 80);
                    assert!(KeyEvent::parse(cmd).unwrap().matches(row));
                }
                stale.extend(fresh);
            }
        }
        REGISTRATION.set(seed);
        assert!(KeyEvent::parse("key-42-ptt-mic-down").is_none());
        for cmd in ["ptt-mic-up", "ptt-mic-down", "ptt-sys-up", "ptt-sys-down"] {
            assert!(KeyEvent::parse(cmd).is_none());
        }
        for cmd in ["show", "settings", "tray-online", "f8", "sa1", "quit"] {
            assert!(KeyEvent::parse(cmd).unwrap().source.is_none());
        }
    }
}
