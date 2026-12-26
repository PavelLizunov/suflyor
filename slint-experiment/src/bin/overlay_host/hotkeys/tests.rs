#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::bindings::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

#[derive(Default)]
struct Mock {
    owned: RefCell<HashSet<u32>>,
    reject: Cell<Option<u32>>,
    stuck: Cell<Option<u32>>,
    lost_ack: Cell<Option<u32>>,
}

impl Registration for Mock {
    fn register(&self, row: &Binding) -> bool {
        let id = row.chord.key.id();
        self.reject.get() != Some(id) && self.owned.borrow_mut().insert(id)
    }
    fn unregister(&self, row: &Binding) -> bool {
        let id = row.chord.key.id();
        self.stuck.get() != Some(id)
            && self.owned.borrow_mut().remove(&id)
            && self.lost_ack.get() != Some(id)
    }
    fn recover_after_unregister_error(&self, old: &Binding) -> bool {
        let intact = self.owned.borrow().contains(&old.chord.key.id());
        intact || self.register(old)
    }
}

fn setup() -> (Vec<Binding>, Mock) {
    let os = Mock::default();
    let mut rows = load(&Overrides::new());
    for row in &mut rows {
        row.active = os.register(row);
        assert!(row.active);
    }
    (rows, os)
}

#[test]
fn defaults_are_unique_and_every_action_can_be_replaced_and_restored() {
    let (mut rows, os) = setup();
    assert_eq!(rows.len(), if cfg!(target_os = "linux") { 16 } else { 13 });
    assert_eq!(rows.len(), ACTIONS.len());
    let mut saved = Overrides::from([("future-action".into(), "F21".into())]);
    for i in 0..rows.len() {
        let old = rows[i].chord.clone();
        let new = Chord::parse("Ctrl+Shift+K").unwrap();
        let command = rows[i].action.command;
        replace(&mut rows, i, new.clone(), &os, |all| {
            store(all, &mut saved);
            true
        })
        .unwrap();
        assert!(!os.owned.borrow().contains(&old.key.id()));
        assert!(os.owned.borrow().contains(&new.key.id()));
        let restarted = load(&saved);
        assert_eq!(restarted[i].chord, new);
        assert_eq!(restarted[i].action.command, command);
        replace(&mut rows, i, old, &os, |all| {
            store(all, &mut saved);
            true
        })
        .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved["future-action"], "F21");
    }
}

#[test]
fn parsing_uses_physical_keys_and_keeps_normal_typing_and_copy_available() {
    for raw in [
        "",
        "А",
        "Shift+A",
        "C",
        "Escape",
        "Ctrl+V",
        "Command+C",
        "Ctrl+X",
        "Ctrl+Shift+Z",
        "Super+Shift+Z",
        "Command+Shift+Z",
        "Alt+F4",
        "Super+L",
        "Ctrl+Enter",
        "Alt+Tab",
        "F25",
        "Ctrl+",
        "F1+F2",
        "Space",
    ] {
        assert!(Chord::parse(raw).is_none(), "{raw}");
    }
    for (raw, expected) in [
        ("alt+shift+digit1", "Shift+Alt+1"),
        ("control+KeyB", "Ctrl+B"),
        ("super+space", "Super+Space"),
        ("Win+Shift+K", "Super+Shift+K"),
        ("F12", "F12"),
        ("Ctrl+Shift+F20", "Ctrl+Shift+F20"),
    ] {
        let chord = Chord::parse(raw).unwrap();
        assert_eq!(chord.text, expected);
        assert_eq!(Chord::parse(&chord.label()).unwrap(), chord);
    }
}

#[test]
fn restart_keeps_swaps_but_rejects_corrupt_chains() {
    let mut map = Overrides::from([("ask".into(), "F3".into()), ("reask".into(), "F9".into())]);
    let rows = load(&map);
    assert_eq!(rows[0].chord.text, "F3");
    assert_eq!(rows[2].chord.text, "F9");
    map.insert("reask".into(), "F6".into());
    map.insert("search".into(), "Ctrl+C".into());
    assert!(load(&map).iter().all(|r| r.chord.text == r.action.default));
}

#[test]
fn duplicate_or_os_refusal_never_releases_the_old_key_or_saves() {
    let (mut rows, os) = setup();
    let before = os.owned.borrow().clone();
    let taken = rows[1].chord.clone();
    assert_eq!(
        replace(&mut rows, 0, taken, &os, |_| panic!()),
        Err(Failure::Conflict(1))
    );
    let new = Chord::parse("Ctrl+K").unwrap();
    os.reject.set(Some(new.key.id()));
    assert_eq!(
        replace(&mut rows, 0, new.clone(), &os, |_| panic!()),
        Err(Failure::Unavailable)
    );
    os.reject.set(None);
    os.stuck.set(Some(rows[0].chord.key.id()));
    assert_eq!(
        replace(&mut rows, 0, new, &os, |_| panic!()),
        Err(Failure::Unavailable)
    );
    assert_eq!(*os.owned.borrow(), before);
    assert_eq!(rows[0].chord.text, "F9");
}

#[test]
fn failed_save_rolls_back_both_os_and_ui_and_reports_failed_recovery() {
    let (mut rows, os) = setup();
    let before = os.owned.borrow().clone();
    let new = Chord::parse("Ctrl+K").unwrap();
    assert_eq!(
        replace(&mut rows, 0, new.clone(), &os, |_| false),
        Err(Failure::Save)
    );
    assert_eq!(*os.owned.borrow(), before);
    assert!(rows[0].active);
    os.reject.set(Some(rows[0].chord.key.id()));
    assert_eq!(
        replace(&mut rows, 0, new.clone(), &os, |_| false),
        Err(Failure::Restore)
    );
    assert_eq!(rows[0].chord.text, "F9");
    assert!(!rows[0].active);
    replace(&mut rows, 0, new, &os, |_| true).unwrap();
    assert!(rows[0].active);
}

#[test]
fn retrying_an_inactive_shortcut_registers_it_again() {
    let mut rows = load(&Overrides::new());
    let os = Mock::default();
    let same = rows[0].chord.clone();
    replace(&mut rows, 0, same.clone(), &os, |_| true).unwrap();
    assert!(rows[0].active);
    replace(&mut rows, 0, same, &os, |_| panic!()).unwrap();
    assert_eq!(os.owned.borrow().len(), 1);
}

#[test]
fn lost_unbind_reply_recovers_the_old_key_or_makes_the_same_key_retryable() {
    let (mut rows, os) = setup();
    let before = os.owned.borrow().clone();
    let old = rows[0].chord.clone();
    let new = Chord::parse("Ctrl+K").unwrap();
    os.lost_ack.set(Some(old.key.id()));
    assert_eq!(
        replace(&mut rows, 0, new.clone(), &os, |_| panic!()),
        Err(Failure::Unavailable)
    );
    assert_eq!(*os.owned.borrow(), before);
    assert_eq!(rows[0].chord, old);
    assert!(rows[0].active);

    // Another application wins the old key during the failed readback.
    os.reject.set(Some(old.key.id()));
    assert_eq!(
        replace(&mut rows, 0, new.clone(), &os, |_| panic!()),
        Err(Failure::Restore)
    );
    assert!(!os.owned.borrow().contains(&new.key.id()));
    assert!(!os.owned.borrow().contains(&old.key.id()));
    assert_eq!(rows[0].chord, old);
    assert!(!rows[0].active);

    os.reject.set(None);
    replace(&mut rows, 0, old, &os, |_| true).unwrap();
    assert!(rows[0].active);
    assert_eq!(*os.owned.borrow(), before);
}
