//! Compositor bindings use the same registry as the native shortcut editor.
//! The key id distinguishes a delayed old process from the new assignment.
use super::{dispatch, hold::Hold, refresh, Binding, Registration, REGISTRY};
use slint_replay::native::desktop;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

pub(super) struct Platform;

fn specs(rows: &[Binding]) -> Vec<(String, String)> {
    let mut keys = Vec::new();
    for row in rows {
        let spec = row.chord.hyprland();
        let id = row.chord.key.id();
        keys.push((spec.clone(), format!("key-{id}-{}", row.action.command)));
        if let Some(release) = row.action.release {
            keys.push((format!("{spec}@release"), format!("key-{id}-{release}")));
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

fn route(command: String) -> Option<&'static str> {
    let generated = command.strip_prefix("key-").and_then(|s| s.split_once('-'));
    let (id, name) = if let Some((id, name)) = generated {
        (Some(id.parse::<u32>().ok()?), name)
    } else {
        (None, command.as_str())
    };
    if name == "show" && id.is_none() {
        queue(command); // tray action
        return None;
    }
    let row = REGISTRY.with_borrow(|slot| {
        slot.as_ref()?
            .rows
            .iter()
            .find(|row| {
                (row.action.command == name || row.action.release == Some(name))
                    && id.is_none_or(|id| row.chord.key.id() == id)
            })
            .cloned()
    });
    let Some(row) = row else {
        if id.is_none() {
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
    if id.is_some()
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
    } else if action == "show" {
        queue(action.into());
    } else {
        return Some(action);
    }
    None
}

pub(super) fn next_event() -> Option<&'static str> {
    for _ in 0..64 {
        let command = desktop::receive()?;
        match command.as_str() {
            "config-reloaded" => {
                // A replacement binding cannot receive the old key-up.
                // Process cancellation after any earlier queued press.
                if HOLD.with_borrow(|h| h.release.is_some()) {
                    queue("ptt-cancel".into());
                }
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
