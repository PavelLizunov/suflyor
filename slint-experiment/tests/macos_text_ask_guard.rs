//! Reachability and native clipboard guards for the canonical macOS runtime.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

fn read(relative: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

#[test]
fn canonical_runtime_is_shared_and_reaches_text_ask() {
    let wrapper = read("src/bin/overlay_host.rs");
    let host = read("src/bin/overlay_host_windows.rs");
    let windows = read("src/bin/overlay_host/aux_windows.rs");
    let text_ask = read("src/bin/overlay_host/aux_windows/text_ask.rs");

    assert!(wrapper.contains("#[cfg(any(windows, target_os = \"macos\", target_os = \"linux\"))]"));
    assert!(wrapper.contains("include!(\"overlay_host_windows.rs\");"));
    assert!(host.contains("#[path = \"overlay_host/aux_windows.rs\"]"));
    assert!(host.contains("open_text_ask("));
    assert!(windows.contains("#[path = \"aux_windows/text_ask.rs\"]"));
    assert!(text_ask.contains("fn open_text_ask("));
    assert!(text_ask.contains("TextAskWindow::new()"));
}

#[test]
fn macos_clipboard_copy_keeps_its_native_contracts() {
    let obj_c = read("src/native/macos/clipboard.m");
    for symbol in [
        "NSPasteboard",
        "initWithBytes",
        "NSUTF8StringEncoding",
        "CGEventSourceFlagsState",
        "AXIsProcessTrusted()",
        "CGEventCreateKeyboardEvent(NULL, 8, true)",
        "CGEventPost(kCGHIDEventTap",
    ] {
        assert!(
            obj_c.contains(symbol),
            "missing native clipboard seam: {symbol}"
        );
    }
    assert!(!obj_c.contains("stringWithUTF8String"));

    let adapter = read("src/native/macos/clipboard.rs");
    for signature in [
        "pub fn set_text(text: &str) -> Result<(), String>",
        "pub fn read_text() -> Option<String>",
        "pub fn clear()",
        "pub fn copy_modifiers_released() -> bool",
        "pub fn send_command_c() -> bool",
    ] {
        assert!(
            adapter.contains(signature),
            "missing adapter API: {signature}"
        );
    }
    assert!(!adapter.contains("logging::line"));

    let routing = read("src/win32.rs");
    assert!(routing.contains("crate::native::clipboard::send_command_c()"));
    assert!(routing.contains("crate::native::clipboard::read_text()"));

    let host = read("src/bin/overlay_host_windows.rs");
    let read_aloud = read("src/bin/overlay_host/read_aloud.rs");
    assert!(host.contains("let needs_native_copy = !copy_in_own_window(&windows)"));
    assert!(host.contains("if needs_native_copy && !slint_replay::win32::send_ctrl_c()"));
    assert!(read_aloud.contains("with_winit_window(|w| w.has_focus())"));
    assert!(read_aloud.contains("focused(&windows.settings)"));
    assert!(read_aloud.contains("Key::Control.into()"));
    let selection = host
        .split_once("command == \"sa1\"")
        .unwrap()
        .1
        .split_once("command == \"sa2\"")
        .unwrap()
        .0;
    assert!(!selection.contains("clipboard_clear("));
    let (_, after_capture) = selection
        .split_once("SelectionClipboard::capture()")
        .unwrap();
    let (_, after_copy) = after_capture.split_once("send_ctrl_c()").unwrap();
    let (_, restored) = after_copy.split_once("saved.finish()").unwrap();
    assert!(restored.contains("spawn_text_tile("));
    assert!(host.contains("Accessibility permission is required"));
}

#[test]
fn selection_copy_brackets_c_with_balanced_command_transitions() {
    let source = read("src/native/macos/clipboard.m");
    let (_, body) = source
        .split_once("int32_t suflyor_macos_send_command_c(")
        .unwrap();
    let mut rest = body;
    for step in [
        "AXIsProcessTrusted()",
        "CGEventCreateKeyboardEvent(NULL, 55, true)",
        "CGEventCreateKeyboardEvent(NULL, 8, true)",
        "CGEventCreateKeyboardEvent(NULL, 8, false)",
        "CGEventCreateKeyboardEvent(NULL, 55, false)",
        "if (ready)",
        "CGEventSetType(events[0], kCGEventFlagsChanged)",
        "CGEventSetType(events[3], kCGEventFlagsChanged)",
        "CGEventSetFlags(events[i], i == 3 ? 0 : kCGEventFlagMaskCommand)",
        "CGEventPost(kCGHIDEventTap, events[i])",
        "CFRelease(events[i])",
    ] {
        rest = rest
            .split_once(step)
            .unwrap_or_else(|| panic!("missing or out-of-order copy step: {step}"))
            .1;
    }
}
