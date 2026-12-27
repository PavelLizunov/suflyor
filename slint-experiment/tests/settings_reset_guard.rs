//! Reused-window reset guard (added 2026-06-14 from the regression-risk audit).
//!
//! The Settings window is REUSED, not recreated, so any transient `*-status` /
//! `*-result` string property survives the next open and describes a STALE
//! action unless `populate_token_status` clears it on every open. That is the
//! project's self-documented #1 recurring regression (CLAUDE.md "recurring UI
//! bug shapes" #1 — the user's lingering "Готово: умная модель (12B)"). The only
//! defense was a hand-maintained list of `set_*(blank())` calls; every new
//! control with a `*-result` property was one forgotten line away from bringing
//! the bug back.
//!
//! This test turns that invariant into a gate: every `*-status` / `*-result`
//! STRING property declared in `ui/settings_panel.slint` must have a matching
//! `set_<name>(` inside `populate_token_status` (which runs on every open, incl.
//! the reuse path). Pure file parse, no UI build — same style as i18n_guard.rs.
//!
//! If this fails: add `win.set_<name>(blank());` (or a fresh reseed) to
//! `populate_token_status` in `settings_controller.rs` for the named property.
//!
//! Scope notes:
//! - Only `settings_panel.slint` (the reused window). Tiles/palette are created
//!   fresh each time, so they have no stale-state invariant.
//! - Only `-status` / `-result` STRING props (the transient text-result naming
//!   convention). Worker-owned in-flight BOOLs (`*_downloading`/`*_updating`) are
//!   deliberately reset by their worker's terminal callback, NOT by populate, so
//!   they are out of scope (including them would false-positive).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)] // test asserts

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use std::fs;
use std::path::Path;

#[test]
fn profile_selection_follows_the_committed_index_even_on_rejection_and_model_reset() {
    let ui = include_str!("../ui/settings_panel.slint");
    let picker = ui
        .split("component HostComboBox inherits SettingsComboBox {")
        .nth(1)
        .expect("host-controlled picker")
        .split("\n}")
        .next()
        .unwrap();
    for prop in ["host-index", "model", "current-index"] {
        assert!(
            picker.contains(&format!("changed {prop} =>")),
            "reconcile {prop}"
        );
    }
    assert!(picker.contains("root.current-index = root.host-index;"));
    assert!(picker.contains("root.current-value ="));
    let profile = ui
        .split("if root.profile-names.length > 0 : HostComboBox {")
        .nth(1)
        .expect("profile picker")
        .split("selected =>")
        .next()
        .unwrap();
    assert!(profile.contains("model: root.profile-names;"));
    assert!(profile.contains("host-index: root.active-profile-index;"));
    assert!(!ui.contains("current-index <=> root.active-profile-index"));
}

/// Every `in-out property <string> NAME` whose NAME ends in `-status`/`-result`.
fn transient_string_props(slint_src: &str) -> Vec<String> {
    const MARKER: &str = "in-out property <string> ";
    let mut out = Vec::new();
    for line in slint_src.lines() {
        let Some(rest) = line.trim_start().strip_prefix(MARKER) else {
            continue;
        };
        // NAME runs until the first `:` (has a default), `;` (no default), or ws.
        let name: String = rest
            .chars()
            .take_while(|c| !matches!(c, ':' | ';' | ' ' | '\t'))
            .collect();
        if name.ends_with("-status") || name.ends_with("-result") {
            out.push(name);
        }
    }
    out
}

/// Extract the `populate_token_status` function body (its source slice). Runs
/// from the fn signature to the next top-level `fn`/`pub fn`/`pub(crate) fn`
/// (column-0, i.e. a sibling item) or to EOF. Good enough for a substring scan.
fn populate_body(rs_src: &str) -> &str {
    function_body(rs_src, "populate_token_status")
}

fn function_body<'a>(rs_src: &'a str, name: &str) -> &'a str {
    let signature = format!("fn {name}(");
    let start = rs_src
        .find(&signature)
        .expect("population function not found");
    let after = &rs_src[start..];
    // The first byte after the signature; search for the next top-level item.
    let body = &after[signature.len()..];
    let mut end = body.len();
    for marker in ["\nfn ", "\npub fn ", "\npub(crate) fn "] {
        if let Some(i) = body.find(marker) {
            end = end.min(i);
        }
    }
    &body[..end]
}

/// The three population routines are top-level functions with no return type.
/// Tokens discard comments. Discard literals as well, including raw strings
/// that might contain examples of the very calls we are looking for.
fn reopen_code(source: &str, name: &str) -> String {
    fn without_literals(tokens: TokenStream) -> TokenStream {
        tokens
            .into_iter()
            .filter_map(|token| match token {
                TokenTree::Literal(_) => None,
                TokenTree::Group(g) => Some(TokenTree::Group(Group::new(
                    g.delimiter(),
                    without_literals(g.stream()),
                ))),
                other => Some(other),
            })
            .collect()
    }
    let items: Vec<_> = source
        .parse::<TokenStream>()
        .expect("parse Rust source")
        .into_iter()
        .collect();
    for item in items.windows(4) {
        if let [TokenTree::Ident(keyword), TokenTree::Ident(function), TokenTree::Group(args), TokenTree::Group(body)] =
            item
        {
            if keyword == "fn"
                && function == name
                && args.delimiter() == Delimiter::Parenthesis
                && body.delimiter() == Delimiter::Brace
            {
                return without_literals(body.stream()).to_string().replace(' ', "");
            }
        }
    }
    panic!("missing population routine {name}");
}

#[test]
fn commented_out_or_quoted_resets_do_not_count() {
    let source = r##"
        fn populate_token_status() {
            // win.set_stt_test_result(blank());
            /* nested /* comment */ win.set_stt_test_result(blank()); */
            let example = r#"win.set_stt_test_result(blank());"#;
            if idle { win . set_mic_test_result (blank()); }
        }
        fn unrelated() { win.set_stt_test_result(blank()); }
    "##;
    let code = reopen_code(source, "populate_token_status");
    assert!(!code.contains("win.set_stt_test_result("));
    assert!(code.contains("win.set_mic_test_result("));
}

#[test]
fn every_transient_status_prop_is_reset_on_reopen() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let slint = fs::read_to_string(root.join("ui/settings_panel.slint"))
        .expect("read ui/settings_panel.slint");
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs"))
        .expect("read settings_controller.rs");
    let mut body = reopen_code(&rs, "populate_token_status");
    // Follow the exact helpers called on reopen, not unrelated action setters.
    for (call, module, function) in [
        (
            "super::settings_model_speed::refresh(win,&c);",
            "settings_model_speed",
            "refresh",
        ),
        (
            "super::settings_dialogs::populate_storage(win);",
            "settings_dialogs",
            "populate_storage",
        ),
    ] {
        assert!(body.contains(call), "missing reopen delegation: {call}");
        let helper = fs::read_to_string(root.join(format!("src/bin/overlay_host/{module}.rs")))
            .expect("read delegated population helper");
        body.push_str(&reopen_code(&helper, function));
    }

    let mut missing: Vec<String> = Vec::new();
    for prop in transient_string_props(&slint) {
        // Slint hyphen-name -> Rust setter: `ai-bearer-status` -> `set_ai_bearer_status(`.
        let setter = format!("win.set_{}(", prop.replace('-', "_"));
        if !body.contains(&setter) {
            missing.push(format!(
                "{prop} (expected `{setter}` in populate_token_status)"
            ));
        }
    }

    assert!(
        missing.is_empty(),
        "Settings `*-status`/`*-result` props NOT reset on reopen — they will \
         show a STALE value from the previous open (the project's #1 regression \
         class). Add a reset to populate_token_status for:\n{}",
        missing
            .iter()
            .map(|m| format!("  {m}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn local_model_cards_reset_their_non_status_state_on_reopen() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs"))
        .expect("read settings_controller.rs");
    let body = populate_body(&rs);
    for setter in [
        "set_now_title(",
        "set_now_detail(",
        "set_now_state(",
        "set_now_notice(",
        "set_local_hardware_line(",
        "set_local_connect_open(",
        "set_local_connect_auto(",
        "set_local_download_profile(",
        "set_local_strata_job(",
        "set_local_choice_status(",
    ] {
        assert!(
            body.contains(setter),
            "missing local model card reset: {setter}"
        );
    }
    assert!(body.contains("if !win.get_quality_downloading()"));
    assert!(body.contains("if !win.get_strata_busy()"));
}

#[test]
fn settings_close_preserves_the_window_and_active_download_state() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs")).unwrap();
    let close = rs
        .split_once("win.on_close_clicked(move || {")
        .unwrap()
        .1
        .split_once("// Phase E6 v26")
        .unwrap()
        .0;
    assert!(close.contains("w.hide()"));
    assert!(
        !close.contains("borrow_mut() = None"),
        "close must retain the worker callback target"
    );
    let body = populate_body(&rs);
    let active = body
        .split_once("let local_job_active =")
        .unwrap()
        .1
        .split_once("if !local_job_active {")
        .unwrap()
        .0;
    for flag in [
        "get_local_ai_installing()",
        "get_quality_downloading()",
        "get_model_switching()",
        "get_vision12b_downloading()",
        "get_engine_updating()",
        "get_strata_busy()",
    ] {
        assert!(active.contains(flag), "missing active job: {flag}");
    }
    let idle_reset = body
        .split_once("if !local_job_active {")
        .unwrap()
        .1
        .split_once("    }")
        .unwrap()
        .0;
    assert!(idle_reset.contains("set_local_ai_status(blank())"));
    assert!(idle_reset.contains("set_quality_status(blank())"));
    assert!(!body.contains("set_local_ai_installing(false)"));
    assert!(!body.contains("set_local_ai_progress(0.0)"));
}

#[test]
fn tab_changes_reset_the_shared_content_scroll() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ui = fs::read_to_string(root.join("ui/settings_panel.slint")).unwrap();
    assert!(ui.contains("content-scroll := ScrollView {"));
    let tab_change = ui.split_once("changed active-tab => {").unwrap().1;
    let tab_change = tab_change.split_once("    }").unwrap().0;
    assert!(tab_change.contains("content-scroll.viewport-y = 0;"));
    assert!(tab_change.contains("if root.active-tab == 4 { root.backup-status-requested(); }"));
    for title in [
        "Profile + context",
        "Coaching",
        "STT",
        "Auto-tiles",
        "Knowledge base",
        "Hotkeys",
        "Diagnostics",
        "Components",
    ] {
        assert!(!ui.contains(&format!("title: @tr(\"{title}\");")));
    }
    // The updater has one explicit card heading; other tabs use the page title.
    assert_eq!(ui.matches("title: @tr(\"Updates\");").count(), 1);
    assert!(!ui.contains("Tip: Save writes"));
}

#[test]
fn component_actions_have_equal_width_and_hermes_has_no_primary_action() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ui = fs::read_to_string(root.join("ui/settings_panel.slint")).unwrap();
    let components = ui
        .split_once("if root.active-tab == 15 : VerticalLayout {")
        .unwrap()
        .1
        .split_once("if root.active-tab == 7 : VerticalLayout {")
        .unwrap()
        .0;
    for label in ["Open", "Install"] {
        assert!(components.contains(&format!(
            "width: 132px;\n                                        text: @tr(\"{label}\");"
        )));
    }
    let hermes = ui
        .split_once("if root.active-tab == 16 : VerticalLayout {")
        .unwrap()
        .1
        .split_once("if root.active-tab == 12 : VerticalLayout {")
        .unwrap()
        .0;
    assert!(!hermes.contains("primary: true"));
}

#[test]
fn language_changes_refresh_key_presence_without_resetting_other_results() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs")).unwrap();
    let language = rs
        .split_once("win.on_language_selected")
        .unwrap()
        .1
        .split_once("// Colour-scheme switch")
        .unwrap()
        .0;
    assert!(language.contains("key_presence_statuses(&snap)"));
    assert!(language.contains("set_groq_api_key_status(SharedString::from(groq))"));
    assert!(!language.contains("populate_token_status("));
    assert!(populate_body(&rs).contains("key_presence_statuses(&c)"));
}

#[test]
fn hermes_fold_and_kb_count_are_reseeded_on_every_open() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs")).unwrap();
    let body = populate_body(&rs);
    assert!(body.contains("win.set_hermes_more_open(false)"));
    assert!(body.contains("win.set_kb_entry_count(overlay_backend::kb::all().len() as i32)"));
    assert!(body.contains("populate_backup_status(win, &c)"));
}

#[test]
fn reorganised_tabs_keep_their_controls_and_shared_palette() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ui = fs::read_to_string(root.join("ui/settings_panel.slint")).unwrap();
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs")).unwrap();
    let tab = |index: i32| {
        ui.split_once(&format!(
            "if root.active-tab == {index} : VerticalLayout {{"
        ))
        .unwrap()
        .1
        .split("if root.active-tab == ")
        .next()
        .unwrap()
    };
    assert!(!tab(0).contains("root.tile-body-opacity"));
    let interface = tab(3);
    assert_eq!(interface.matches("SettingsCard {").count(), 1);
    assert!(
        interface.find("root.tile-monitors").unwrap()
            < interface.find("root.tile-body-opacity").unwrap()
    );
    assert!(interface.contains("root.tile-body-opacity-changed(v)"));
    assert!(!interface.contains("@tr(\"Scheme:\")"));
    let audio = tab(6);
    let microphone = audio
        .split_once("@tr(\"Microphone\")")
        .unwrap()
        .1
        .split_once("@tr(\"System audio - headphones / speakers\")")
        .unwrap()
        .0;
    assert!(microphone.contains("root.audio-devices-refresh()"));
    let storage = audio.split_once("title: @tr(\"Storage\")").unwrap().1;
    for callback in [
        "record-audio-changed",
        "retention-changed",
        "open-recordings-clicked",
        "journal-retention-changed",
    ] {
        assert!(storage.contains(&format!("root.{callback}(")));
    }
    let hermes = tab(16);
    let (connect, advanced) = hermes
        .split_once("if root.hermes-more-open : WrapBlock")
        .unwrap();
    for callback in [
        "hermes-bridge-toggled",
        "hermes-plugin-install",
        "hermes-api-setup",
        "hermes-api-test",
    ] {
        assert!(connect.contains(&format!("root.{callback}(")));
    }
    let advanced = advanced
        .split_once("title: @tr(\"What you get after setup\")")
        .unwrap()
        .0;
    assert_eq!(advanced.matches("text: @tr(\"Save\")").count(), 2);
    for callback in [
        "hermes-bridge-host-save",
        "hermes-bridge-port-save",
        "hermes-bridge-regen-token",
        "hermes-api-url-save",
        "hermes-api-key-save",
    ] {
        assert!(advanced.contains(&format!("root.{callback}(")));
    }
    assert!(tab(9).contains("root.kb-open-clicked()"));
    assert!(rs.contains("super::open_palette(&palette, &tiles, &state, &overlay)"));
    let hermes_rs =
        fs::read_to_string(root.join("src/bin/overlay_host/settings_hermes.rs")).unwrap();
    assert!(hermes_rs.contains("w.invoke_backup_status_requested()"));
}

/// Sanity: the parser actually found the known transient props (so a future
/// refactor that breaks the scan can't make the guard vacuously pass).
#[test]
fn parser_finds_the_known_transient_props() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let slint = fs::read_to_string(root.join("ui/settings_panel.slint"))
        .expect("read ui/settings_panel.slint");
    let props = transient_string_props(&slint);
    assert!(
        props.len() >= 10,
        "expected the Settings panel to declare many *-status/*-result props, \
         found {} — the parser or the .slint changed shape: {props:?}",
        props.len()
    );
    assert!(
        props.iter().any(|p| p == "engine-update-status"),
        "expected engine-update-status among the transient props; got {props:?}"
    );
}

/// The Updates tab's "a check found a release" state is bool/url, NOT a
/// `*-status`/`*-result` string, so the scan above deliberately skips it. But it
/// is the SAME stale-on-reopen class (CLAUDE.md recurring bug #1): if a check
/// surfaced "⬇ Update now" and the user reopens Settings, populate_token_status
/// must clear `update-available` / `update-checking` / `update-download-url`, or
/// the reused window shows a stale offer for a release whose URL it may no longer
/// hold, or a check button stuck on "Checking…" (audit Q2). Unlike the in-flight
/// worker bools (`*_downloading`/`*_updating`, reset by their worker callback),
/// these three are check-RESULT state and must be reset by populate. This is a
/// fixed, named list (not the generic scan) because these specific props are the
/// known gap the string-convention scan can't see.
#[test]
fn updates_tab_check_result_is_reset_on_reopen() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rs = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs"))
        .expect("read settings_controller.rs");
    let body = populate_body(&rs);

    let missing: Vec<&str> = [
        "\n    win.set_update_status(blank());",
        "\n    win.set_update_available(false);",
        "\n    win.set_update_checking(false);",
        "\n    win.set_update_download_url(blank());",
        "\n    super::settings_updates_macos::reset(win);",
    ]
    .into_iter()
    .filter(|setter| !body.contains(setter))
    .collect();

    assert!(
        missing.is_empty(),
        "Updates-tab check result NOT reset on reopen — a stale \"⬇ Update now\" \
         button / \"Checking…\" state will survive the next Settings open (same \
         class as the user's lingering \"Готово\"). Add to populate_token_status: \
         {missing:?}"
    );
}
