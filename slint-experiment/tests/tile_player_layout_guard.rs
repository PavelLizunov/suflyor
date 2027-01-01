//! Pins the compact Horizon-style read-aloud transport hierarchy.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

#[test]
fn active_player_keeps_status_transport_and_secondary_controls_separate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tile = fs::read_to_string(root.join("ui/tile.slint")).expect("read tile.slint");
    let start = tile
        .find("if root.speak-active : Rectangle")
        .expect("active player section");
    let end = tile[start..]
        .find("// ===== Follow-up input")
        .map(|offset| start + offset)
        .expect("section after active player");
    let player = &tile[start..end];

    assert!(player.contains("height: root.tight ? 34px : 60px;"));
    assert!(player.contains("padding-top: root.tight ? 2px : Metrics.space-sm;"));
    assert!(player.contains("padding-bottom: root.tight ? 2px : Metrics.space-sm;"));
    assert!(tile.contains("root.speak-loading ? @tr(\"Preparing voice...\")"));
    assert!(tile.contains("root.speak-paused ? @tr(\"Paused\")"));
    assert_eq!(tile.matches("@tr(\"Stop reading aloud\")").count(), 1);
    let status = player.find("text: root.read-status;").expect("status row");
    let transport = player
        .find("transport := HorizontalLayout")
        .expect("transport");
    let secondary = player
        .find("secondary := HorizontalLayout")
        .expect("secondary controls");
    assert!(status < transport && transport < secondary);
    assert!(player.contains("label: \"-10\";"));
    assert!(player.contains("primary: true;"));
    assert!(player.contains("label: \"+15\";"));
    assert!(player.contains("border-radius: 15px;"));
}

#[test]
fn tile_conversation_fixes_stay_wired() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tile = fs::read_to_string(root.join("ui/tile.slint")).expect("read tile.slint");
    let overlay =
        fs::read_to_string(root.join("ui/overlay_bar.slint")).expect("read overlay_bar.slint");
    let host = fs::read_to_string(root.join("src/bin/overlay_host_windows.rs"))
        .expect("read overlay_host_windows.rs");

    let selection = tile
        .split_once("if root.select-mode && !root.capture-pending : WholeAnswerSelection {")
        .expect("whole-answer selection leaves space for the capture editor")
        .1
        .split_once("\n            }")
        .unwrap()
        .0;
    assert!(selection.contains("text: root.select-text;"));
    assert!(selection.contains("root.capture-selection(-1, a, c);"));
    let scroller = tile
        .split_once("component WholeAnswerSelection inherits ScrollView {")
        .expect("scrollable whole-answer selection")
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(scroller.contains("answer := SelectableText"));
    assert!(scroller.contains("page-height: root.visible-height;"));
    assert!(scroller.contains("cursor-moved(y) =>"));
    assert!(scroller.contains("root.capture(anchor, cursor);"));
    assert!(tile.contains("block.kind == 5 && block.lang == \"user\""));
    assert!(overlay.contains("callback restore-tile-clicked();"));
    let dialog = include_str!("../src/bin/overlay_host/tile_followup.rs");
    let read = include_str!("../src/bin/overlay_host/read_aloud.rs");
    assert!(host.contains("wire_answer_dialog("));
    assert!(read.contains("wire_answer_dialog("));
    assert!(dialog.contains("tile.on_followup_submitted"));
    assert!(dialog.contains("wire_voice_followup(tile,"));
    assert!(read.contains("LAST_CLOSED_READ_TILE"));
    assert!(host.contains("overlay.on_restore_tile_clicked"));
    assert!(host.contains("LAST_CLOSED_READ_TILE"));
}

#[test]
fn user_bubble_height_invariants_are_guarded() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tile = fs::read_to_string(root.join("ui/tile.slint")).expect("read tile.slint");
    let start = tile
        .find("if block.kind == 5 && block.lang == \"user\"")
        .expect("user bubble block definition");
    let end = tile[start..]
        .find("if block.kind == 5 && block.lang != \"user\"")
        .map(|offset| start + offset)
        .expect("block after user bubble");
    let block = &tile[start..end];

    assert!(block.contains("height: user-layout.preferred-height;"));
    assert!(block.contains("vertical-stretch: 0;"));
    assert!(block.contains("user-layout := VerticalLayout"));
}
