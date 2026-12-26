//! Both the Slint keyboard filter and the Omarchy client use these callbacks.
//! Only the host decides which chord can be registered and persisted.
use super::{bindings, refresh, Chord, SettingsWindow, REGISTRY};
use bindings::Failure;
use slint::winit_030::winit::{
    event::{ElementState, WindowEvent},
    keyboard::{KeyCode, ModifiersState, PhysicalKey},
};
use slint::ComponentHandle;

pub(crate) fn wire(win: &SettingsWindow) {
    REGISTRY.with_borrow_mut(|slot| {
        if let Some(reg) = slot {
            reg.settings = Some(win.as_weak());
        }
    });
    let weak = win.as_weak();
    win.on_shortcut_begin(move |i| {
        let Some(win) = weak.upgrade() else { return };
        let Some(action) = bindings::ACTIONS.get(i as usize) else {
            return;
        };
        if win.get_active_tab() != 2 || !win.window().is_visible() {
            return;
        }
        cancel(&win);
        win.set_shortcut_standard(bindings::display(action.default).into());
        win.set_shortcut_edit(i);
    });
    let weak = win.as_weak();
    win.on_shortcut_input(move |input| {
        if let Some(win) = weak.upgrade() {
            preview(&win, Chord::parse(&input));
        }
    });
    let weak = win.as_weak();
    win.on_shortcut_default(move || {
        if let Some(win) = weak.upgrade() {
            let chord = bindings::ACTIONS
                .get(win.get_shortcut_edit() as usize)
                .and_then(|action| Chord::parse(action.default));
            preview(&win, chord);
        }
    });
    let weak = win.as_weak();
    win.on_shortcut_cancel(move || {
        if let Some(win) = weak.upgrade() {
            cancel(&win);
        }
    });
    let weak = win.as_weak();
    win.on_shortcut_apply(move || {
        if let Some(win) = weak.upgrade() {
            apply(&win);
        }
    });
    refresh();
}

pub(crate) fn cancel(win: &SettingsWindow) {
    if win.get_shortcut_edit() >= 0 {
        // A registered key may have been consumed by the OS just before
        // Escape/Enter, before the next 50ms dispatch tick. Never replay it.
        #[cfg(not(target_os = "linux"))]
        while global_hotkey::GlobalHotKeyEvent::receiver()
            .try_recv()
            .is_ok()
        {}
        #[cfg(target_os = "linux")]
        super::wayland::end_capture();
    }
    REGISTRY.with_borrow_mut(|slot| {
        if let Some(reg) = slot {
            reg.candidate = None;
        }
    });
    win.set_shortcut_edit(-1);
    win.set_shortcut_conflict(-1);
    win.set_shortcut_error(0);
    win.set_shortcut_preview("".into());
    win.set_shortcut_standard("".into());
}

pub(super) fn preview(win: &SettingsWindow, chord: Option<Chord>) {
    let index = win.get_shortcut_edit();
    if index < 0 || win.get_active_tab() != 2 {
        return;
    }
    let mut error = 0;
    let mut conflict = -1;
    let label = chord.as_ref().map(Chord::label).unwrap_or_default();
    REGISTRY.with_borrow_mut(|slot| {
        let Some(reg) = slot else { return };
        reg.candidate = None;
        match chord {
            Some(chord) => {
                if let Some(other) = bindings::conflict(&reg.rows, index as usize, &chord) {
                    error = 2;
                    conflict = other as i32;
                } else {
                    reg.candidate = Some(chord);
                }
            }
            None => error = 1,
        }
    });
    win.set_shortcut_preview(label.into());
    win.set_shortcut_conflict(conflict);
    win.set_shortcut_error(error);
}

fn apply(win: &SettingsWindow) {
    let index = win.get_shortcut_edit();
    if index < 0 || win.get_active_tab() != 2 || !win.window().is_visible() {
        return;
    }
    #[cfg(target_os = "linux")]
    if super::wayland::held(index as usize) {
        win.set_shortcut_error(6);
        return;
    }
    let result = REGISTRY.with_borrow_mut(|slot| {
        let reg = slot.as_mut()?;
        let chord = reg.candidate.clone()?;
        let Some(os) = reg.os.as_ref() else {
            return Some(Err(Failure::Unavailable));
        };
        Some(bindings::replace(
            &mut reg.rows,
            index as usize,
            chord,
            os,
            |rows| {
                let mut current = reg.config.write();
                let mut next = current.clone();
                bindings::store(rows, &mut next.shortcut_overrides);
                if overlay_backend::config::save(&next).is_err() {
                    return false;
                }
                current.shortcut_overrides = next.shortcut_overrides;
                true
            },
        ))
    });
    match result {
        None => return,
        Some(Ok(())) => cancel(win),
        Some(Err(Failure::Conflict(other))) => {
            win.set_shortcut_conflict(other as i32);
            win.set_shortcut_error(2);
        }
        Some(Err(Failure::Unavailable)) => win.set_shortcut_error(3),
        Some(Err(Failure::Save)) => win.set_shortcut_error(4),
        Some(Err(Failure::Restore)) => win.set_shortcut_error(5),
    }
    refresh();
}

thread_local! {
    static MODIFIERS: std::cell::Cell<ModifiersState> = const { std::cell::Cell::new(ModifiersState::empty()) };
}

/// Only intercept events in Settings while the editor is open. Slint must
/// keep seeing modifier releases, including after Escape and focus loss.
pub(crate) fn filter(window: &slint::Window, event: &WindowEvent) -> bool {
    if !matches!(
        event,
        WindowEvent::ModifiersChanged(_)
            | WindowEvent::Focused(false)
            | WindowEvent::KeyboardInput { .. }
    ) {
        return false;
    }
    let Some(win) = REGISTRY
        .with_borrow(|slot| slot.as_ref()?.settings())
        .filter(|w| std::ptr::eq(w.window(), window))
    else {
        return false;
    };
    match event {
        WindowEvent::ModifiersChanged(mods) => MODIFIERS.set(mods.state()),
        WindowEvent::Focused(false) => {
            MODIFIERS.set(ModifiersState::empty());
            if win.get_shortcut_edit() >= 0 {
                cancel(&win);
            }
        }
        WindowEvent::KeyboardInput {
            event,
            is_synthetic: false,
            ..
        } if win.get_active_tab() == 2 && win.get_shortcut_edit() >= 0 => {
            let PhysicalKey::Code(code) = event.physical_key else {
                return true;
            };
            if matches!(
                code,
                KeyCode::ControlLeft
                    | KeyCode::ControlRight
                    | KeyCode::AltLeft
                    | KeyCode::AltRight
                    | KeyCode::ShiftLeft
                    | KeyCode::ShiftRight
                    | KeyCode::SuperLeft
                    | KeyCode::SuperRight
            ) {
                return false;
            }
            if event.state == ElementState::Pressed && !event.repeat {
                match code {
                    KeyCode::Escape => cancel(&win),
                    KeyCode::Enter | KeyCode::NumpadEnter => apply(&win),
                    _ => {
                        let mods = MODIFIERS.get();
                        let mut input = String::new();
                        if mods.super_key() {
                            input.push_str("Super+");
                        }
                        if mods.control_key() {
                            input.push_str("Ctrl+");
                        }
                        if mods.shift_key() {
                            input.push_str("Shift+");
                        }
                        if mods.alt_key() {
                            input.push_str("Alt+");
                        }
                        input.push_str(&format!("{code:?}"));
                        preview(&win, Chord::parse(&input));
                    }
                }
            }
            return true;
        }
        _ => {}
    }
    false
}
