//! Reachability guard for global hotkeys in the canonical shared host.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

fn read(relative: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

#[test]
fn canonical_runtime_registers_and_polls_all_product_hotkeys() {
    let host = read("src/bin/overlay_host_windows.rs");
    let hotkeys = read("src/bin/overlay_host/hotkeys.rs");

    assert!(host.contains("#[path = \"overlay_host/hotkeys.rs\"]"));
    assert!(host.contains("register_hotkeys(&cfg);"));
    assert!(host.contains("hotkey_poll.start("));
    assert!(host.contains("TimerMode::Repeated"));
    assert!(host.contains("hotkeys::next_event()"));
    assert!(hotkeys
        .contains("while let Ok(event) = global_hotkey::GlobalHotKeyEvent::receiver().try_recv()"));
    assert!(host.contains("open_text_ask("));

    let bindings = read("src/bin/overlay_host/hotkeys/bindings.rs");
    for (label, command) in [
        ("F1", "f1"),
        ("F3", "f3"),
        ("F4", "f4"),
        ("F6", "f6"),
        ("F7", "f7"),
        ("F8", "f8"),
        ("Shift+F8", "sf8"),
        ("Ctrl+F8", "cf8"),
        ("F9", "f9"),
        ("Shift+F9", "sf9"),
        ("Shift+Alt+1", "sa1"),
        ("Shift+Alt+2", "sa2"),
        ("Shift+Alt+3", "sa3"),
    ] {
        assert!(
            bindings.contains(&format!("\"{command}\", \"{label}\"")),
            "missing {label}"
        );
        assert!(
            host.contains(&format!("command == \"{command}\"")),
            "unreachable {command}"
        );
    }
    assert!(hotkeys.contains("row.active && row.chord.key.id() == event.id"));
    assert!(hotkeys.contains("editor::preview(&win, Some(row.chord.clone()))"));
}
