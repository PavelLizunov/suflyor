//! Explicit boundaries of the experimental Wayland port.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[test]
fn unavailable_native_features_do_not_fabricate_success() {
    assert!(slint_replay::win32::stealth_supported());
    assert!(slint_replay::win32::set_stealth(slint_replay::win32::HWND(0), true).is_err());
    // Real monitor/capture adapters are exercised only in the live Wayland checks.
}

#[test]
fn remapped_windows_keep_the_application_id_and_first_frame_protection() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let host = std::fs::read_to_string(root.join("src/bin/overlay_host_windows.rs")).unwrap();
    let rules = std::fs::read_to_string(root.join("../scripts/suflyor-hyprland.lua")).unwrap();
    assert!(host.contains("slint::set_xdg_app_id(\"suflyor\")?"));
    let application = rules.split_once("name = \"suflyor-native-app\"").unwrap().1;
    let application = application.split_once("})").unwrap().0;
    assert!(application.contains("class = \"^suflyor$\""));
    assert!(application.contains("no_screen_share = true"));
    let lifecycle =
        std::fs::read_to_string(root.join("src/bin/overlay_host/window_lifecycle.rs")).unwrap();
    assert!(lifecycle.contains("realize_wayland_window(win, attempt, fallback, 50)"));
    assert!(lifecycle.contains("if !window.window().is_visible() || attempt(&window)"));
    assert!(lifecycle.contains("remaining - 1"));
    assert!(lifecycle.contains("global_stealth() || cfg!(target_os = \"linux\")"));
    assert!(lifecycle.contains("hwnd, global_stealth()"));
    // Tiles set the exclusion in the same compositor request as their move.
    let tile = std::fs::read_to_string(root.join("src/bin/overlay_host/tile_window.rs")).unwrap();
    assert!(tile.contains("let stealth = global_stealth();"));
    assert!(tile.contains("native::window::arrange(hwnd.0, x, y, stealth)"));
    let window = std::fs::read_to_string(root.join("src/native/linux/window.rs")).unwrap();
    assert!(window.contains("prop=\\\"no_screen_share\\\""));
}

#[test]
fn question_rule_matches_the_rendered_size_before_saved_position_restore() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let rules = std::fs::read_to_string(root.join("../scripts/suflyor-hyprland.lua")).unwrap();
    let question = rules
        .split_once("name = \"suflyor-native-question\"")
        .unwrap()
        .1;
    let question = question.split_once("})").unwrap().0;
    assert!(question.contains("size = \"480 98\""));
    assert!(!question.contains("size = \"480 112\""));
}

#[test]
fn compositor_reload_restores_bindings_and_refreshes_diagnostics() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let desktop = std::fs::read_to_string(root.join("src/native/linux/desktop.rs")).unwrap();
    let hotkeys =
        std::fs::read_to_string(root.join("src/bin/overlay_host/hotkeys/wayland.rs")).unwrap();
    assert!(desktop.contains(".socket2.sock"));
    assert!(desktop.contains("b\"configreloaded>>\""));
    assert!(hotkeys.contains("\"config-reloaded\" =>"));
    assert!(hotkeys.contains("reg.install();"));
    assert!(hotkeys.contains("refresh();"));
    assert!(hotkeys.contains("row.chord.key.id() == id"));
    assert!(desktop.contains("b[\"description\"].as_str() != Some(owner)"));
    assert!(desktop.contains("[(64, \"SUPER\"), (1, \"SHIFT\"), (4, \"CTRL\"), (8, \"ALT\")]"));
}

#[test]
fn stop_invalidates_manual_requests_before_the_generation_changes() {
    let mut state = slint_replay::runtime_state::SlintRuntime::default();
    let generation = state.session_gen;
    let first = state.session_request_scope();
    let second = state.session_request_scope();
    assert!(state.accepts_request(generation));
    assert!(!state.accepts_request(generation + 1));
    assert!(!first.has_changed().unwrap());
    assert!(!second.has_changed().unwrap());

    state.begin_stop();
    assert_eq!(state.session_gen, generation);
    assert!(!state.accepts_request(generation));
    assert!(first.has_changed().is_err());
    assert!(second.has_changed().is_err());
}

#[test]
fn manual_requests_share_session_boundary_cancellation_without_superseding_each_other() {
    fn body<'a>(source: &'a str, signature: &str, end: &str) -> &'a str {
        source
            .split_once(signature)
            .and_then(|(_, rest)| rest.split_once(end))
            .unwrap_or_else(|| panic!("missing function {signature}"))
            .0
    }
    let asks = include_str!("../src/bin/overlay_host/tile_ask.rs");
    let followups = include_str!("../src/bin/overlay_host/tile_followup.rs");
    let ptt = include_str!("../src/bin/overlay_host/tile_ptt.rs");
    let session = include_str!("../src/slint_session.rs");
    let stream = include_str!("../src/bin/overlay_host/tile_controller.rs");
    let manual = body(asks, "fn run_manual(", "\n}");
    assert!(manual.contains("handle.spawn(until_session_changes(scope, request))"));
    let (_, guarded) = manual
        .split_once("if !state.accepts_request(generation)")
        .unwrap();
    for write in ["state.session_cost_microcents =", "state.last_answer ="] {
        assert!(guarded.contains(write), "unguarded {write}");
    }
    assert!(
        body(asks, "fn fire_f9_ask_inner(", "\n}").contains("stream.start(rt_handle, replace_f9,")
    );
    let start = body(stream, "fn start<", "\n    }");
    assert!(start.contains("let valid = state.accepts_request(target.session_gen)"));
    assert!(start.contains("until_session_changes(scope, request)"));
    let (_, replace) = start.split_once("if valid && replace_f9").unwrap();
    assert!(replace.contains("state.ai_task.replace(task)"));
    assert!(replace.contains("old.abort()"));
    assert!(body(followups, "fn start_tile_followup(", "\n}")
        .contains("stream.start(rt_handle, false,"));
    assert!(body(ptt, "fn fire_ptt_ask(", "\n}").contains("stream.start(rt_handle, false,"));
    for lifecycle in ["fn prepare_session_start", "fn stop_session_with_events"] {
        assert!(
            body(session, lifecycle, "\n}").contains("cancel_session_requests()"),
            "{lifecycle}"
        );
    }
}

#[test]
fn managed_stop_uses_private_quit_and_waits_for_its_main_process() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let installer = std::fs::read_to_string(root.join("../scripts/install-linux.sh")).unwrap();
    assert!(installer.contains("ExecStop=\"%s\""));
    assert!(installer.contains("{host} --command quit 2>/dev/null || exit 0"));
    assert!(installer.contains("kill -0 \"$MAINPID\""));
    assert!(installer.contains("\"$prefix/stop\""));
}

#[test]
fn native_identity_does_not_keep_a_recreated_window_address_claimed() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(root.join("src/native/linux/window.rs")).unwrap();
    assert!(source.contains("native: Weak<slint::winit_030::winit::window::Window>"));
    assert!(source.contains("v.native.strong_count() > 0"));
    assert_eq!(source.matches("native: Arc::downgrade(&native)").count(), 2);
}

#[test]
fn bar_size_uses_compositor_resize_with_stale_toggle_cancellation() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(root.join("src/bin/overlay_host/bar_tray.rs")).unwrap();
    assert!(source.contains("resize_wayland_bar(overlay, w as i32, h as i32, None)"));
    assert!(source.contains("if bar.get_compact_bar() != (width == 680)"));
    assert!(
        source.contains("slint_replay::native::window::resize_move(hwnd.0, x, y, width, height)")
    );
    assert!(source.contains("w == width && h == height"));
    assert!(source.contains("resize_wayland_bar(&o, width, 64, position)"));
    assert!(source.contains("super::pos_on_visible_monitor(*p, &monitors)"));
}

#[test]
#[ignore = "requires an isolated live Wayland worker clipboard"]
fn wayland_clipboard_round_trip() {
    use slint_replay::native::clipboard;
    let saved = clipboard::read_text();
    let text = "Suflyor Wayland clipboard test 123";
    let write = clipboard::set_text(text);
    let read = clipboard::read_text();
    match saved {
        Some(saved) => clipboard::write_text(&saved),
        None => clipboard::clear(),
    }
    assert!(write.is_ok());
    assert_eq!(read.as_deref(), Some(text));
}

// Exercise the actual decoder used by Slint, accessibility and the tray.
// Serialize typed headers in memory. No bus, desktop or session data is involved.
#[test]
fn dbus_header_extensions_preserve_known_fields_and_flags() {
    use zbus::message::{Flags, Header, Type};
    use zbus::zvariant::{serialized::Context, to_bytes, Value, BE, LE};

    for (endian, order) in [(LE, b'l'), (BE, b'B')] {
        let ctx = Context::new_dbus(endian, 0);
        let known = Flags::NoAutoStart as u8;
        let primary = (order, Type::MethodCall, known | 0x80, 1u8, 0u32, 1u32);
        let fields = vec![
            (2u8, Value::from("org.example.App")),
            (10, Value::from(vec![1u32, 2, 3])),
            (255, Value::from("extension")),
            (3, Value::from("Status")),
        ];
        let bytes = to_bytes(ctx, &(primary, fields)).unwrap();
        let (header, used) = bytes.deserialize::<Header<'_>>().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(header.primary().flags().bits(), known);
        assert_eq!(header.interface().unwrap().as_str(), "org.example.App");
        assert_eq!(header.member().unwrap().as_str(), "Status");
    }
}

#[test]
fn dbus_reserved_codes_and_invalid_known_values_still_fail() {
    use zbus::message::{Header, Type};
    use zbus::zvariant::{serialized::Context, to_bytes, Value, LE};

    let ctx = Context::new_dbus(LE, 0);
    let primary = (b'l', Type::MethodCall, 0u8, 1u8, 0u32, 1u32);
    // Zero is reserved. The member field must be a string, and reply serials are nonzero.
    for field in [
        (0u8, Value::from("reserved")),
        (3, Value::from(1u32)),
        (5, Value::from(0u32)),
    ] {
        let bytes = to_bytes(ctx, &(primary, vec![field])).unwrap();
        assert!(bytes.deserialize::<Header<'_>>().is_err());
    }
}
