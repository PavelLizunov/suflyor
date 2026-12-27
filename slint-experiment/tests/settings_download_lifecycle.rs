//! Settings must keep an in-flight job's text, progress and cancellation when hidden.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use slint::ComponentHandle;
use slint_replay::ui;

#[test]
fn retained_windows_cannot_be_revealed_after_close_by_native_setup() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let controller =
        std::fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs")).unwrap();
    let close = controller
        .split_once("win.on_close_clicked(move || {")
        .unwrap()
        .1
        .split_once("// Keep the instance alive")
        .unwrap()
        .0;
    assert!(close.contains("force_hide(w.window())"));
    assert!(controller.contains("position.x <= -30000 || position.y <= -30000"));
    assert!(controller.contains("present_window_stealth_aware(existing,"));
    for (path, guard) in [
        (
            "src/bin/overlay_host/window_lifecycle.rs",
            "if !w.window().is_visible()",
        ),
        (
            "src/bin/overlay_host/tile_window.rs",
            "if !t.window().is_visible()",
        ),
    ] {
        let source = std::fs::read_to_string(root.join(path)).unwrap();
        assert!(
            source.contains(guard),
            "deferred native setup needs a close guard: {path}"
        );
    }
}

#[test]
fn tile_native_setup_retries_mapping_without_reviving_a_closed_window() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(root.join("src/bin/overlay_host/tile_window.rs")).unwrap();
    let setup = source
        .split_once("pub(crate) fn apply_tile_hwnd_with_monitor(tile: &TileWindow) {")
        .unwrap()
        .1;
    assert!(setup.contains("super::realize_with_retries(tile, attempt, fallback)"));
    assert!(setup.contains("if !t.window().is_visible() {\n            return true;"));
    assert!(
        setup.contains("let Ok(hwnd) = grab_hwnd(t.window()) else {\n            return false;")
    );
    assert!(setup.contains("set_stealth(hwnd, global_stealth())"));
}

#[test]
fn tile_close_does_not_depend_on_a_destroyed_native_surface() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for (relative, helper) in [
        ("src/bin/overlay_host_windows.rs", "wire_answer_close("),
        ("src/bin/overlay_host/tile_ask.rs", "wire_answer_close("),
        ("src/bin/overlay_host/tile_ptt.rs", "present_answer_tile("),
        ("src/bin/overlay_host/read_aloud.rs", "wire_tile_close("),
        (
            "src/bin/overlay_host/vision_capture.rs",
            "present_answer_tile(",
        ),
        (
            "src/bin/overlay_host/aux_windows/archive.rs",
            "wire_tile_close(",
        ),
    ] {
        let source = std::fs::read_to_string(root.join(relative)).unwrap();
        assert!(
            !source.contains("let close_hwnd ="),
            "surface-dependent close: {relative}"
        );
        assert!(source.contains(helper), "missing shared close: {relative}");
    }
    let window = include_str!("../src/bin/overlay_host/tile_window.rs");
    let close = window
        .split_once("fn wire_tile_close(")
        .unwrap()
        .1
        .split_once("fn place_tile(")
        .unwrap()
        .0;
    assert!(close.contains("item.get_sequence() != sequence"));
    assert!(!close.contains("grab_hwnd("));
    assert!(close.contains("owner.cancel_tile_request(&tile)"));
    assert!(close.contains("owner.drop_conversation(tile.get_convo_id())"));
}

#[test]
fn closing_a_vision_tile_aborts_its_registered_request() {
    let source = include_str!("../src/bin/overlay_host/vision_capture.rs");
    let controller = include_str!("../src/bin/overlay_host/tile_controller.rs");
    let dialog = include_str!("../src/bin/overlay_host/tile_ask.rs");
    let present = dialog
        .split_once("fn present_answer_tile(")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(present.contains("wire_tile_drag(tile)"));
    assert!(present.contains("wire_answer_close(tile, bridge, tiles)"));
    let (ocr, vision) = source
        .split_once("let weak_ocr = tile.as_weak()")
        .unwrap()
        .1
        .split_once("let stream = TileStream::new(")
        .unwrap();
    assert!(ocr.contains("super::register_tile_stream(tile_id, task.abort_handle())"));
    assert!(ocr.contains("!super::tile_task_is_current(tile_id, task_id)"));
    assert!(vision.contains("stream.start(rt_handle, false,"));
    assert!(controller.contains("super::register_tile_stream(target.tile_id, task.abort_handle())"));
    assert!(controller.contains("super::tile_task_is_current(self.tile_id, id)"));
    let cancel = controller
        .split_once("fn cancel_tile_request(")
        .unwrap()
        .1
        .split_once("fn cancel_pending_tiles(")
        .unwrap()
        .0;
    assert!(cancel.contains("super::abort_tile_stream(id)"));
    assert!(cancel.contains("super::stop_if_speaking(tile)"));
    assert!(controller.contains("if self.in_flight.swap(false, Ordering::SeqCst)"));
    let (drop, _) = controller
        .split_once("impl Drop for TileStream")
        .and_then(|(_, tail)| tail.split_once("\n}"))
        .unwrap();
    assert!(drop.contains("self.finish_in_flight();"));
}

#[test]
fn hidden_settings_keep_download_and_shared_status_until_completion() {
    i_slint_backend_testing::init_no_event_loop();
    let win = ui::SettingsWindow::new().unwrap();
    win.show().unwrap();
    win.set_strata_status("Previous Strata result".into());
    win.set_strata_vision_job(1);
    win.set_strata_vision_status("Strata Vision: 300 / 907 MB".into());
    win.set_strata_vision_progress(0.33);
    win.set_local_ai_installing(true);
    win.set_local_ai_progress(0.42);
    win.set_local_ai_status("Gemma: 2688 / 6405 MB".into());
    slint::platform::update_timers_and_animations();
    let cancel_called = std::rc::Rc::new(std::cell::Cell::new(false));
    let cancelled = cancel_called.clone();
    win.on_cancel_local_ai_clicked(move || cancelled.set(true));
    win.hide().unwrap();
    // A retained window and its live job fields survive without another event.
    win.show().unwrap();
    assert!(win.get_local_ai_installing());
    assert_eq!(win.get_strata_vision_job(), 1);
    assert_eq!(
        win.get_strata_vision_status(),
        "Strata Vision: 300 / 907 MB"
    );
    assert_eq!(win.get_strata_vision_progress(), 0.33);
    assert_eq!(win.get_local_ai_progress(), 0.42);
    assert_eq!(win.get_local_ai_status(), "Gemma: 2688 / 6405 MB");
    assert_eq!(win.get_local_choice_status(), "Gemma: 2688 / 6405 MB");
    win.invoke_cancel_local_ai_clicked();
    assert!(cancel_called.get());
    win.set_local_ai_installing(false);
    win.set_local_ai_status("Cancelled".into());
    // Slint's changed handlers are dispatched on the next event-loop turn.
    slint::platform::update_timers_and_animations();
    assert!(!win.get_local_ai_installing());
    assert_eq!(win.get_local_choice_status(), "Cancelled");
}
