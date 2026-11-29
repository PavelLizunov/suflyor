//! Source-level regression guard for the explicit lock-mode menu.
#![allow(clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

#[test]
fn lock_menu_is_a_top_level_window_and_hides_deep_for_external_ai() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = fs::read_to_string(root.join("ui/overlay_bar.slint")).expect("read overlay bar");
    let menu = fs::read_to_string(root.join("ui/lock_mode_menu.slint")).expect("read lock menu");
    let lock_chip = source
        .split("component LockChip inherits Rectangle {")
        .nth(1)
        .and_then(|rest| rest.split("// Active-indicator chip").next())
        .expect("find LockChip component");

    for label in ["Unlocked", "Listening", "Unload local AI"] {
        assert!(menu.contains(&format!("@tr(\"{label}\")")));
    }
    assert!(menu.contains("mode-color: Theme.warning;"));
    assert!(menu.contains("mode-color: Theme.danger;"));
    assert!(source.contains("in property <color> mode-color: Theme.text-secondary;"));
    assert!(source.contains("background: root.current ? root.mode-color.with-alpha(0.14)"));
    assert!(menu.contains("inherits Window"));
    assert!(menu.contains("if !root.show-tile-idle && root.managed : LockModeMenuRow"));
    assert!(source.contains("callback menu-opened(length, length);"));
    assert!(!lock_chip.contains("PopupWindow"));
    assert!(source.contains("callback lock-mode-selected(int);"));
}

#[test]
fn tile_timer_uses_its_own_menu_callback_and_preserves_live_status() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let bar = fs::read_to_string(root.join("ui/overlay_bar.slint")).expect("read overlay bar");
    let menu = fs::read_to_string(root.join("ui/lock_mode_menu.slint")).expect("read bar menu");
    let host = fs::read_to_string(root.join("src/bin/overlay_host_windows.rs")).expect("read host");

    for (start, end) in [
        ("// ===== Live status row =====", "// ===== Compact bar"),
        (
            "// ── Live-status footer",
            "// First honest production surface",
        ),
    ] {
        let footer = bar
            .split_once(start)
            .and_then(|(_, suffix)| suffix.split_once(end))
            .map(|(footer, _)| footer)
            .expect("find live footer");
        assert!(footer.contains("root.active-stack + root.tok-per-sec"));
        assert!(footer.contains("root.last-transcript-line"));
        assert!(!footer.contains("tile-idle"));
    }
    assert_eq!(bar.matches(" : TileIdleMenuChip {").count(), 2);
    for (start, end) in [
        (
            "if !root.compact-bar && !root.bootstrap-mode : VerticalLayout {",
            "// ===== Live status row =====",
        ),
        ("// ===== Compact bar", "// ── Live-status footer"),
    ] {
        let actions = bar
            .split_once(start)
            .and_then(|(_, suffix)| suffix.split_once(end))
            .map(|(actions, _)| actions)
            .expect("find bar actions");
        let after_clock = actions
            .split_once(" : TileIdleMenuChip {")
            .map(|(_, suffix)| suffix)
            .expect("find clock chip");
        let next_control = after_clock
            .lines()
            .map(str::trim)
            .skip_while(|line| *line != "}")
            .skip(1)
            .find(|line| !line.is_empty() && !line.starts_with("//"));
        assert_eq!(next_control, Some("LockChip {"));
    }
    assert!(menu.contains("[5, 10, 15, 30, 60, 0]"));
    assert!(menu.contains("root.tile-idle-selected(preset);"));
    let selection = host
        .split_once("menu.on_tile_idle_selected")
        .and_then(|(_, suffix)| suffix.split_once("menu.on_dismissed"))
        .map(|(selection, _)| selection)
        .expect("find native timer selection handler");
    assert!(selection.contains("bar.invoke_tile_idle_seconds_changed(seconds);"));
    assert!(!selection.contains("invoke_lock_mode_selected"));
}
