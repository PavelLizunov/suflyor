//! Reachability guard for Settings in the canonical shared host.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

fn read(relative: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

#[test]
fn canonical_runtime_reaches_the_shared_settings_controller() {
    let host = read("src/bin/overlay_host_windows.rs");
    let settings = read("src/bin/overlay_host/settings_controller.rs");

    assert!(host.contains("#[path = \"overlay_host/settings_controller.rs\"]"));
    assert!(host.contains("open_settings("));
    assert!(settings.contains("pub(crate) fn open_settings("));
    assert!(settings.contains("SettingsWindow::new()"));
    assert!(settings.contains("present_window_stealth_aware(&win, |hwnd|"));
    assert!(settings.contains("win.on_close_clicked"));
}

#[test]
fn overlay_system_audio_probe_uses_the_platform_capture_route() {
    let host = read("src/bin/overlay_host_windows.rs");
    let probe = host
        .split_once("overlay.on_sys_toggle_clicked(move || {")
        .expect("overlay system-audio toggle")
        .1
        .split_once("let peak_dbfs = match samples")
        .expect("overlay system-audio probe result")
        .0;

    assert!(probe.contains("let sys_device = cfg_sys.read().system_capture_device();"));
    assert!(probe.contains("audio::record_sys_blocking(PROBE_DURATION_MS, sys_device)"));
    assert!(!probe.contains(".system_audio_device"));
}

#[test]
fn macos_reports_builtin_apple_vision_without_tesseract_install_actions() {
    let settings = read("src/bin/overlay_host/settings_controller.rs");
    let vision = read("src/bin/overlay_host/settings_vision.rs");
    let ui = read("ui/settings_panel.slint");

    assert!(settings.contains("c.detail = \"Apple Vision\".into()"));
    assert!(settings.contains("cfg!(windows) && c.kind == ComponentKind::Ocr"));
    assert!(settings
        .contains("cfg!(target_os = \"macos\") || overlay_backend::ocr_install::is_installed()"));
    assert!(vision.contains("#[cfg(windows)]\n    {\n        let weak = win.as_weak();\n        win.on_ocr_install_clicked"));
    // OCR is installed only from its Components row, whose macOS detail is
    // "Apple Vision" (checked above); no other Settings tab offers Tesseract.
    assert!(!ui.contains("root.ocr-install-clicked()"));
    assert!(ui.contains("root.component-install(idx)"));
}

#[test]
fn macos_settings_open_manual_setup_without_managed_local_actions() {
    let host = read("src/bin/overlay_host_windows.rs");
    let settings = read("src/bin/overlay_host/settings_controller.rs");
    let ui = read("ui/settings_panel.slint");

    let wizard = read("src/bin/overlay_host/wizard.rs");
    let wizard_ui = read("ui/wizard.slint");
    assert!(host.contains("\n    if first_run {\n"));
    assert!(!host.contains("#[cfg(any(windows, target_os = \"linux\"))]\n    if first_run {"));
    assert!(host.contains("#[path = \"overlay_host/wizard.rs\"]\nmod wizard;"));
    assert!(settings.contains("win.on_open_wizard_clicked(move || {"));
    assert!(wizard.contains(
        "#[cfg(any(not(target_os = \"macos\"), not(feature = \"remote-ui\")))]\n#[path = \"wizard/guided.rs\"]"
    ));
    assert!(wizard.contains("current.system_capture_device()"));
    assert!(wizard.contains("run_mac_system_cue(cancelled.clone(), route)"));
    assert!(wizard_ui.contains("!Platform.is-macos && root.manual-mode"));
    assert!(settings.contains("#[cfg(any(windows, target_os = \"linux\"))]\n    wire_local_ai(&win, cfg, state, overlay_weak);"));
    let sidebar = ui.split_once("navigation := ScrollView").unwrap().0;
    assert!(sidebar.contains("text: @tr(\"Setup wizard\");"));
    assert!(sidebar.contains("root.open-wizard-clicked();"));
    assert!(ui.contains("root.open-subscription-wizard();"));
    let local = ui
        .split_once("// ============================ LOCAL")
        .unwrap()
        .1;
    let (windows, macos) = local
        .split_once("if Platform.is-macos && !root.model-advanced-open : WrapBlock {")
        .unwrap();
    assert!(windows.contains("if !Platform.is-macos : WrapBlock {"));
    assert!(ui.contains("root.model-source-page == 5 && root.now-state != 4 : SettingsCard"));
    assert!(ui.contains("title: @tr(\"Model for answers\")"));
    assert!(ui.contains("if root.show-model-picker : SettingsCard"));
    assert!(settings.contains("open_server_form(win, &cfg.read(), MODEL_OVERVIEW)"));
    for title in ["What the model can do", "Show fine tuning"] {
        assert!(windows.contains(&format!("@tr(\"{title}\")")));
        assert!(!macos
            .split_once("if root.active-tab == 17 : VerticalLayout")
            .unwrap()
            .0
            .contains(&format!("@tr(\"{title}\")")));
    }
    let windows_block = windows
        .split_once("if !Platform.is-macos : WrapBlock {")
        .unwrap()
        .1;
    let mut depth = 1;
    let mut closing = None;
    for (index, ch) in windows_block.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            closing = Some(index + 1);
            break;
        }
    }
    assert!(
        windows_block[closing.expect("Windows wrapper closes")..]
            .trim()
            .is_empty(),
        "all model cards must stay within the Windows wrapper"
    );
    assert_eq!(
        depth, 0,
        "Windows-only model card wrapper must close before macOS fields"
    );
    // A projector download can also be cancelled from the local capabilities card.
    assert!(windows.contains("if root.vision12b-downloading : LocalModelRow {"));
    assert!(!windows.contains("current-index <=> root.local-engine-index"));
    let server = macos.split_once("// ----- switches").unwrap().0;
    assert!(server.contains("text <=> root.ai-local-base-url-input"));
    assert!(server.contains("text <=> root.ai-local-bearer-input"));
    assert!(server.contains("model: root.ai-local-models"));
    assert!(server.contains("root.ai-local-models-refresh();"));
    assert!(!server.contains("LocalModelRow {"));
}

#[test]
fn local_model_cards_keep_jobs_actions_and_async_checks_reachable() {
    let ui = read("ui/settings_panel.slint");
    let controls = read("ui/settings_controls.slint");
    let local = read("src/bin/overlay_host/settings_local_ai.rs");
    let ai = read("src/bin/overlay_host/settings_ai.rs");
    let catalogue = read("src/bin/overlay_host/settings_catalogue.rs");
    assert!(ui.contains("for m[i] in root.catalogue-rows"));
    assert!(ui.contains("cancel-clicked => { root.cancel-local-ai-clicked(); }"));
    assert!(ui.contains("checked <=> root.server-clear-key"));
    for action in [
        "invoke_install_local_ai_clicked",
        "invoke_download_model_clicked",
        "invoke_builtin_model_use",
        "invoke_download_vision12b_clicked",
    ] {
        assert!(
            catalogue.contains(action),
            "catalogue dispatch missing {action}"
        );
    }
    for width in ["width: 96px", "width: 132px", "height: 30px", "height: 6px"] {
        assert!(controls.contains(width));
    }
    assert!(local.contains("std::time::Duration::from_secs(3)"));
    assert!(local.contains("overlay_backend::ai::list_models_endpoint(&endpoint)"));
    assert!(local.contains("if allow_now_refresh && w.get_ai_local_test_result().is_empty()"));
    assert!(local.contains("PENDING_BUILTIN_CHOICE"));
    assert!(local.contains("w.invoke_local_engine_activate(0)"));
    assert!(ai.contains("now_check_is_current(generation)"));
    assert!(ai.contains("w.set_now_state(if working { 1 } else { 3 })"));
}

#[test]
fn windows_can_download_local_assets_without_selecting_local_answers() {
    let ui = read("ui/settings_panel.slint");
    let local = read("src/bin/overlay_host/settings_local_ai.rs");
    let backend = read("../overlay-backend/src/local_ai.rs");
    let controller = read("src/bin/overlay_host/settings_controller.rs");
    let providers = ui
        .split_once("if root.active-tab == 11 : VerticalLayout")
        .unwrap()
        .1;
    let card = providers
        .split_once("if !Platform.is-macos && (root.show-model-catalogue ||")
        .expect("the PC catalogue is available regardless of the selected provider")
        .1
        .split_once("if root.show-model-picker : SettingsCard")
        .unwrap()
        .0;
    for content in [
        "@tr(\"Models on this PC\")",
        "@tr(\"Available to download\")",
        "@tr(\"Connect by address…\")",
        "for m[i] in root.catalogue-rows",
        "root.catalogue-row-use(i)",
        "root.cancel-local-ai-clicked()",
    ] {
        assert!(card.contains(content), "missing catalogue item: {content}");
    }
    assert_eq!(card.matches("LocalModelRow {").count(), 1);
    assert!(!card.contains("ai-provider-changed"));
    let activation = local
        .split_once("let activate_answers = requested_choice.is_some()")
        .unwrap()
        .1;
    assert!(activation.contains("if activate_answers {"));
    assert!(activation.contains("c.ai_provider = \"local\".to_string()"));
    assert!(activation.contains("switch_commits_choice(outcome)"));
    assert!(activation.contains("ModelSwitch::FallbackStarted"));
    assert!(activation.contains("ManagedModel::Fallback12B"));
    assert!(card.contains("root.model-source-page == 3"));
    assert!(card.contains("root.model-source-page == 4"));
    assert!(!card.contains("root.models-installed-only"));
    let download = local
        .split_once("Ok(res) if download_only => {")
        .unwrap()
        .1
        .split_once("Ok(res) => {")
        .unwrap()
        .0;
    assert!(local.contains("c.ai_provider != \"local\""));
    let prepare = local
        .split_once("let installed = overlay_backend::local_ai::install(")
        .unwrap()
        .1
        .split_once("if download_only {")
        .unwrap()
        .1
        .split_once("let stale = !install_routes_unchanged(")
        .unwrap()
        .0;
    let apply_download = prepare
        .find("apply_download_result(&mut next, &res)")
        .unwrap();
    let save = prepare.find("config::save(&next).is_ok()").unwrap();
    let publish = prepare.find("*c = next;").unwrap();
    assert!(apply_download < save && save < publish);
    assert!(prepare.contains("Err(ActivationFailure::Save)"));
    assert!(!prepare.contains("apply_result("));
    assert!(download.contains("w.set_managed_local_server("));
    let now = local
        .split_once("pub(crate) fn refresh_now_answering(")
        .unwrap()
        .1;
    let guard = now.find("if cfg.ai_provider != \"local\"").unwrap();
    assert!(guard < now.find("overlay_backend::ai::list_models").unwrap());
    assert!(now[guard..now.find("overlay_backend::ai::list_models").unwrap()].contains("return;"));
    for forbidden in [
        "local_ai_servers",
        "set_ai_provider_index",
        "set_stt_provider_index",
        "res.servers",
    ] {
        assert!(
            !download.contains(forbidden) && !prepare.contains(forbidden),
            "download-only completion touches {forbidden}"
        );
    }
    assert!(local.contains("c.ai_provider == \"local\" && c.ai_local_quality && !c.deep_lock"));
    assert!(backend.contains("download_only: false"));
    let launch = backend
        .split_once("// ---- launch servers")
        .unwrap()
        .1
        .split_once("let selected_model =")
        .unwrap()
        .0;
    assert_eq!(
        launch
            .matches("if !opts.download_only && !opts.skip_llama")
            .count(),
        2
    );
    let whisper = launch
        .split_once("if !opts.download_only && !opts.skip_whisper {")
        .expect("download-only must skip the Whisper launch")
        .1
        .split_once("\n    }")
        .unwrap()
        .0;
    assert!(whisper.contains("let child = launch_whisper("));
    assert!(whisper.contains("servers.whisper = Some(child)"));
    assert_eq!(launch.matches("launch_whisper(").count(), 1);
    let wait = launch
        .split_once("if let Some(whisper) = servers.whisper.as_mut() {")
        .expect("readiness requires a launched child")
        .1
        .split_once("\n    }")
        .unwrap()
        .0;
    assert!(wait.contains("wait_whisper_ready(whisper,"));
    assert_eq!(launch.matches("wait_whisper_ready(").count(), 1);
    let apply = backend
        .split_once("pub fn apply_download_result")
        .unwrap()
        .1
        .split_once("/// Write the installer's")
        .unwrap()
        .0;
    for provider in ["cfg.ai_provider", "cfg.stt_provider", "cfg.vision_provider"] {
        assert!(!apply.contains(provider));
    }
    assert!(controller.contains("Optional: download ahead of time in AI models"));
    let needed = controller
        .split_once("let needed = match c.kind")
        .unwrap()
        .1
        .split_once("let hint =")
        .unwrap()
        .0;
    assert!(needed.contains("_ => true"));
    assert!(!needed.contains("snap.ai_provider"));
}

#[test]
fn downloaded_models_do_not_trigger_cloud_boot_engine_updates() {
    let host = read("src/bin/overlay_host_windows.rs");
    let guard = host
        .split_once("let update_active_engine = {")
        .unwrap()
        .1
        .split_once("if update_active_engine")
        .unwrap()
        .0;
    assert!(guard.contains("wants_llama(&c)"));
    let choice = read("../overlay-backend/src/local_ai/model_choice.rs");
    let managed = choice
        .split_once("pub fn is_managed_llama_config")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(managed.contains("!is_managed_llama_endpoint(&cfg.ai_local_base_url)"));
    assert!(managed.contains("is_external_catalog_config(cfg)"));
}

#[test]
fn macos_provider_catalogs_and_components_keep_platform_indices_honest() {
    let ai = read("src/bin/overlay_host/settings_ai.rs");
    let settings = read("src/bin/overlay_host/settings_controller.rs");
    let stt = read("src/bin/overlay_host/settings_stt.rs");
    let vision = read("src/bin/overlay_host/settings_vision.rs");
    let ui = read("ui/settings_panel.slint");

    assert!(ai.contains("cfg!(target_os = \"macos\") && idx == 4"));
    assert!(ai.contains("4 => \"codex\""));
    assert!(ai.contains("provider == \"local\" && !cfg!(target_os = \"macos\")"));
    assert!(vision.contains("\"codex\" if !cfg!(target_os = \"macos\") => 6"));
    assert!(vision.contains("\"codex\" => -1"));
    assert!(stt.contains("\"gigaam\" => 1"));
    assert!(vision.contains("\"mlx\" if cfg!(target_os = \"macos\") => 6"));
    assert!(settings.contains("(\"codex\", true) => -1"));
    assert!(vision.contains("cfg!(target_os = \"macos\") && idx == 6"));
    assert!(vision.contains("6 => \"codex\""));
    assert!(settings.contains("ComponentKind::Engine | ComponentKind::LocalModel"));
    assert!(settings.contains("if cfg!(target_os = \"macos\") { 1 } else { 3 }"));
    assert!(settings.contains("c.detail = \"Apple Vision\".into()"));
    assert!(settings.contains("\"whisper\" => !snap.stt_whisper_url.trim().is_empty()"));
    assert!(ui.contains("if !Platform.is-macos && root.model-source-page == 2 && root.cloud-service-index == 3 : WrapBlock"));
    assert!(ui.contains("if !Platform.is-macos && root.vision-provider-index == 6 : WrapBlock"));
    assert!(ui.contains("if root.stt-provider-index == 0 : WrapBlock"));
    assert!(ui.contains("if Platform.is-macos && root.ai-provider-index == -1 : Text"));
    assert!(ui.contains("if Platform.is-macos && root.vision-provider-index < 0 : Text"));
    assert!(ui.contains("@tr(\"Use Apple Core ML — faster on Apple Silicon\")"));
    let (_, custom_model) = ui
        .split_once(
            "if root.stt-provider-index == 1 && root.stt-gigaam-model-index == 0 : WrapBlock",
        )
        .expect("the folder is only available for the custom GigaAM model");
    let (custom_model, _) = custom_model
        .split_once("if root.stt-provider-index == 1 ||")
        .expect("installation controls stay separate from the custom directory");
    for required in [
        "SettingsFieldAction {",
        "action-enabled: !root.stt-gigaam-installing;",
        "root.stt-gigaam-dir-save(root.stt-gigaam-dir-input);",
        "text <=> root.stt-gigaam-dir-input;",
    ] {
        assert!(custom_model.contains(required), "missing {required}");
    }
    let bindings = read("src/bin/overlay_host/hotkeys/bindings.rs");
    assert!(ui.contains("for chord[i] in root.shortcut-labels"));
    for (canonical, mac) in [
        ("Ctrl+", "Control+"),
        ("Alt+", "Option+"),
        ("Super+", "Command+"),
    ] {
        assert!(bindings.contains(&format!("replace(\"{canonical}\", \"{mac}\")")));
    }
    assert!(ui.contains(
        "Microphone device selection. The list comes from the audio devices available to macOS."
    ));
    assert!(ui.contains(
        "Stored in a user-only local credentials file and excluded from configuration exports."
    ));
    assert!(ui.contains(
        "Personal memory is stored locally. Approved items are added to new AI requests"
    ));

    for (source, callback, branch, label) in [
        (
            ai.as_str(),
            "on_ai_provider_changed",
            "if cfg!(target_os = \"macos\") && idx == 4",
            "text",
        ),
        (
            vision.as_str(),
            "on_vision_provider_changed",
            "if cfg!(target_os = \"macos\") && idx == 6",
            "Vision",
        ),
    ] {
        let callback_body = source
            .split_once(callback)
            .unwrap_or_else(|| panic!("missing {label} provider callback"))
            .1;
        let preview_body = callback_body
            .split_once(branch)
            .unwrap_or_else(|| panic!("missing macOS {label} MLX preview branch"))
            .1
            .split_once('}')
            .expect("MLX preview branch must close")
            .0;
        assert_eq!(
            preview_body.trim().trim_start_matches('{').trim(),
            "return;",
            "macOS {label} MLX preview must not mutate or persist provider state"
        );
    }
    let cloud = ui
        .split_once("if Platform.is-macos && root.model-source-page == 2 : SettingsComboBox")
        .unwrap()
        .1
        .split_once("if !Platform.is-macos && root.model-source-page == 2")
        .unwrap()
        .0;
    assert!(cloud.contains("if (root.ai-provider-index != 0)"));
    assert!(!cloud.contains("root.ai-provider-changed(self.current-index)"));
    assert!(ui.contains("clicked => { root.ai-provider-changed(0); }"));
    let server = read("src/bin/overlay_host/settings_server.rs");
    let preview = server
        .split_once("let preview = match page")
        .unwrap()
        .1
        .split_once("win.set_model_search")
        .unwrap()
        .0;
    assert!(preview.contains("3 => 4"));
    assert!(preview.contains("win.set_ai_provider_index(preview)"));
    assert!(!preview.contains("invoke_ai_provider_changed"));
    let vision_binding = ui
        .split_once("current-index <=> root.vision-provider-index;")
        .expect("screenshot provider selection must update the shared index")
        .1
        .split_once('}')
        .expect("screenshot provider handler")
        .0;
    assert!(vision_binding.contains("selected =>"));
    assert!(vision_binding.contains("root.vision-provider-changed(self.current-index);"));

    assert_eq!(
        ui.matches("@tr(\"Version: {}\", root.app-version)").count(),
        1,
        "ui/settings_panel.slint must contain exactly one Version text line"
    );
    let backup = ui
        .split_once("title: @tr(\"Backup and transfer\");")
        .expect("Backup and transfer card title must exist in UI")
        .1
        .split_once("// Phase E6 v28")
        .expect("Backup card content marker must follow its title")
        .0;
    assert!(
        backup.contains("@tr(\"Version: {}\", root.app-version)"),
        "Version text must be inside the platform-neutral Backup card"
    );
}

#[test]
fn model_dropdowns_keep_selected_indices_across_provider_switches() {
    let ui = read("ui/settings_panel.slint");

    assert!(ui.contains(
        "root.ai-model-index = self.current-index;\n                                        root.ai-model-selected(self.current-value);"
    ));
    assert!(ui.contains(
        "root.ai-local-model-index = self.current-index;\n                                            root.ai-local-model-selected(self.current-value);"
    ));
}

#[test]
fn macos_gigaam_is_coreml_backed_and_primary_on_fresh_config() {
    let cargo = read("../overlay-backend/Cargo.toml");
    let stt = read("../overlay-backend/src/stt.rs");
    let config = read("../overlay-backend/src/config.rs");

    assert!(cargo.contains("features = [\"onnx\", \"ort-coreml\"]"));
    assert!(stt.contains("#[cfg(any(windows, target_os = \"macos\", target_os = \"linux\"))]"));
    assert!(stt.contains("transcribe_rs::OrtAccelerator::CoreMl"));
    assert!(config.contains("if cfg!(target_os = \"macos\") {\n        \"gigaam\".into()"));
    assert!(config.contains("gigaam_default_dir(&crate::local_ai::default_root())"));

    let settings = read("src/bin/overlay_host/settings_stt.rs");
    let controller = read("src/bin/overlay_host/settings_controller.rs");
    let ui = read("ui/settings_panel.slint");
    assert!(settings.contains("skip_llama: true,"));
    assert!(settings.contains("skip_whisper: true,"));
    assert!(settings.contains("win.on_stt_gigaam_install("));
    assert!(settings.contains("win.on_stt_gigaam_install_cancel("));
    assert!(settings.contains("installed_gigaam_dir(&cfg.stt_gigaam_dir)"));
    assert!(settings.contains("overlay_backend::stt::validate_gigaam_dir(&dir)?"));
    assert!(ui.contains("root.stt-gigaam-active-index == root.stt-gigaam-model-index"));
    assert!(controller.contains("populate_gigaam_model(win, &c)"));
    assert!(settings.contains("GigaamV4Precision::Int8"));
    assert!(settings.contains("GigaamV4Precision::Int4"));
    // A wizard-started download stays visible until the provider can be selected.
    assert!(ui.contains(concat!(
        "if root.stt-provider-index == 1 || root.stt-gigaam-installing ",
        "|| root.stt-gigaam-install-failed || root.stt-gigaam-install-cancelled : VerticalLayout"
    )));
    assert!(ui.contains("!root.stt-gigaam-installed ? @tr(\"Download / Resume\")"));
    assert!(ui.contains("@tr(\"Use this model\")"));
    assert!(ui.contains("root.stt-gigaam-install-progress"));
}

#[test]
fn macos_mlx_models_are_opt_in_downloads_with_honest_state() {
    let settings = read("src/bin/overlay_host/settings_controller.rs");
    let mlx = read("src/bin/overlay_host/settings_mlx.rs");
    let ui = read("ui/settings_panel.slint");

    assert!(settings.contains("include!(\"settings_mlx.rs\")"));
    assert!(settings.contains("settings_mlx::wire(&win, cfg);"));
    assert!(settings.contains("settings_mlx::populate(win);"));
    assert!(mlx.contains("overlay_backend::mlx_install::install("));
    assert!(mlx.contains("super::super::activate_mlx_model(role.model())"));
    assert!(mlx.contains("cancel.store(true, Ordering::Release)"));
    assert!(ui.contains("@tr(\"Managed MLX text model\")"));
    assert!(ui.contains("@tr(\"Managed MLX Vision model\")"));
    assert!(ui.contains("@tr(\"Download / Resume\")"));
    assert!(ui.contains("@tr(\"Enable for text\")"));
    assert!(ui.contains("@tr(\"Enable for Vision\")"));
    // An installed model can fail on activation or while saving its route.
    // A process that is still active must not mask the failure or block retry.
    for role in ["text", "vision"] {
        let status = ui
            .split_once(&format!("text: root.mlx-{role}-checking ?"))
            .expect("installation status")
            .1
            .split_once(';')
            .expect("end of status binding")
            .0;
        let failed = status.find(&format!("root.mlx-{role}-failed ? @tr(\"Download or activation failed. Retry when ready.\")")).expect("actionable failure");
        for state in ["active", "installed"] {
            assert!(failed < status.find(&format!("root.mlx-{role}-{state} ?")).unwrap());
        }
        assert!(ui.contains(&format!(
            "(!root.mlx-{role}-active || root.mlx-{role}-failed)"
        )));
    }
    assert!(ui.contains("if Platform.is-macos && root.model-source-page == 3 && root.ai-provider-index == 4 : SettingsCard"));
    assert!(ui.contains("if Platform.is-macos && root.vision-provider-index == 6 : SettingsCard"));
    assert!(ui.contains("Download size: 4.52 GiB."));
    assert!(ui.contains("Download size: 1.63 GiB."));
    assert!(ui.contains("@tr(\"{} / {} MB downloaded\""));
    assert_eq!(ui.matches("x: 0;\n                                    y: 0;\n                                    height: parent.height;\n                                    width: parent.width * root.mlx").count(), 2);
    assert!(mlx.contains("format_mebibytes(4_851_993_338)"));
    assert!(mlx.contains("format_mebibytes(1_749_079_691)"));
    assert!(ui.contains("Russian response quality is not guaranteed"));
    assert!(ui.contains("One managed MLX model stays active at a time"));
    assert!(!mlx.contains("install(role.model(), &cancel, &|_, _| {})"));
}

#[test]
fn macos_verified_local_server_reloads_the_screenshot_form() {
    let ai = read("src/bin/overlay_host/settings_ai.rs");
    let apply = ai
        .split_once("pub(crate) fn verify_and_apply_macos_local(")
        .expect("macOS local connection")
        .1
        .split_once("let Some(c) = saved else")
        .expect("publish only after save")
        .1
        .split_once("refresh_macos_found_models")
        .expect("refresh the list after applying")
        .0;
    assert!(apply.contains("set_vision_local_base_url_input(c.vision_local_base_url"));
    assert!(apply.contains("set_vision_local_model_input(c.vision_local_model"));
    assert!(apply.contains("set_vision_local_bearer_input(SharedString::default())"));
}
