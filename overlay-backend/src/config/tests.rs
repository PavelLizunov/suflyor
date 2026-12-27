//! Unit tests for `config.rs`, split out to keep the module file lean.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

/// #125 — server-only import copies the AI/STT server fields and KEEPS
/// every local field (profiles, devices, UI, snippets, hotkeys). Exercises
/// the pure `merge_server_settings` (NOT `import_server_settings_from`,
/// which would `save()` to the real %APPDATA% config — a test must never
/// touch the user's live config).
#[test]
fn merge_server_settings_takes_servers_keeps_locals() {
    // `current` = this PC: distinctive LOCAL values + placeholder servers.
    let mut current = Config::defaults();
    current.meeting_context = "LOCAL meeting ctx".into();
    current.context_profiles = vec![ContextProfile {
        name: "local-prof".into(),
        context: "local ctx".into(),
    }];
    current.active_profile = Some("local-prof".into());
    current.mic_device = Some("Local Mic".into());
    current.system_audio_device = Some("Local Loopback".into());
    current.tile_monitor_name = Some("Local Monitor".into());
    current.trigger_keywords = "localkw".into();
    current.ui_language = "en".into();
    current.color_scheme = 3;
    current.tile_font_size = 19;
    current.ai_local_context = "64k".into();
    current.snippets = vec![Snippet {
        key: "loc".into(),
        title: "Local snippet".into(),
        body: "stays".into(),
    }];
    // Local PLACEHOLDER server values (must be OVERWRITTEN by the import).
    current.ai_provider = "cloud".into();
    current.ai_base_url = "http://OLD-cloud/v1".into();
    current.ai_model = "old-cloud-model".into();
    current.prep_model = "old-prep-model".into();
    current.ai_local_base_url = "http://old-local.invalid/v1".into();
    current.stt_provider = "cloud".into();
    current.stt_model = "old-speech-model".into();
    current.stt_gigaam_gpu = false;
    current.stt_language = Some("ru".into());
    current.ai_bearer = "OLD-bearer".into();
    current.groq_api_key = "OLD-groq".into();

    // `imported` = backup carried from the other PC: different servers AND
    // different locals (the locals must be IGNORED).
    let mut imported = Config::defaults();
    imported.ai_provider = "local".into();
    imported.ai_base_url = "http://NEW-cloud:18902/v1".into();
    imported.ai_bearer = "NEW-bearer".into();
    imported.ai_model = "claude-haiku-4-5".into();
    imported.prep_model = "claude-sonnet-4-6".into();
    imported.ai_prompt_cache = true;
    imported.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    imported.ai_local_bearer = "NEW-local-bearer".into();
    imported.ai_local_model = "gemma-4-E4B".into();
    imported.ai_local_prep_model = "gemma-prep".into();
    imported.ai_local_vision = true;
    imported.ai_local_thinking = true;
    imported.vision_provider = "local".into();
    imported.vision_base_url = "http://NEW-vision-cloud/v1".into();
    imported.vision_bearer = "NEW-vision-bearer".into();
    imported.vision_model = "claude-opus-4-7".into();
    imported.vision_local_base_url = "http://127.0.0.1:8082/v1".into();
    imported.vision_local_bearer = "NEW-vision-local-bearer".into();
    imported.vision_local_model = "qwen2-vl".into();
    imported.stt_provider = "gigaam".into();
    imported.groq_api_key = "NEW-groq".into();
    imported.stt_language = Some("en".into());
    imported.stt_model = "whisper-large-v3-turbo".into();
    imported.stt_gigaam_dir = r"C:\NEW\gigaam".into();
    imported.stt_gigaam_gpu = true;
    imported.stt_whisper_url = "http://127.0.0.1:9999/v1".into();
    imported.stt_whisper_bearer = "NEW-whisper-bearer".into();
    imported.stt_whisper_model = "whisper-NEW".into();
    // Imported LOCALS that must NOT leak in.
    imported.meeting_context = "IMPORTED ctx (ignore)".into();
    imported.mic_device = Some("Imported Mic (ignore)".into());
    imported.ui_language = "ru".into();
    imported.color_scheme = 0;
    imported.ai_local_context = "96k".into();
    imported.snippets = vec![Snippet {
        key: "imp".into(),
        title: "Imported snippet (ignore)".into(),
        body: "nope".into(),
    }];

    let merged = merge_server_settings(&current, imported);

    // --- server fields come from `imported` ---
    assert_eq!(merged.ai_provider, "local");
    assert_eq!(merged.ai_base_url, "http://NEW-cloud:18902/v1");
    assert_eq!(merged.ai_bearer, "NEW-bearer");
    assert_eq!(merged.ai_model, "claude-haiku-4-5");
    assert_eq!(merged.prep_model, "claude-sonnet-4-6");
    assert!(merged.ai_prompt_cache);
    assert_eq!(merged.ai_local_base_url, "http://127.0.0.1:8080/v1");
    assert_eq!(merged.ai_local_bearer, "NEW-local-bearer");
    assert_eq!(merged.ai_local_model, "gemma-4-E4B");
    assert_eq!(merged.ai_local_prep_model, "gemma-prep");
    assert!(merged.ai_local_vision);
    assert!(merged.ai_local_thinking);
    assert_eq!(merged.vision_provider, "local");
    assert_eq!(merged.vision_base_url, "http://NEW-vision-cloud/v1");
    assert_eq!(merged.vision_bearer, "NEW-vision-bearer");
    assert_eq!(merged.vision_model, "claude-opus-4-7");
    assert_eq!(merged.vision_local_base_url, "http://127.0.0.1:8082/v1");
    assert_eq!(merged.vision_local_bearer, "NEW-vision-local-bearer");
    assert_eq!(merged.vision_local_model, "qwen2-vl");
    assert_eq!(merged.stt_provider, "gigaam");
    assert_eq!(merged.groq_api_key, "NEW-groq");
    assert_eq!(merged.stt_language.as_deref(), Some("en"));
    assert_eq!(merged.stt_model, "whisper-large-v3-turbo");
    assert_eq!(merged.stt_gigaam_dir, r"C:\NEW\gigaam");
    assert!(merged.stt_gigaam_gpu);
    assert_eq!(merged.stt_whisper_url, "http://127.0.0.1:9999/v1");
    assert_eq!(merged.stt_whisper_bearer, "NEW-whisper-bearer");
    assert_eq!(merged.stt_whisper_model, "whisper-NEW");

    // --- local fields stay from `current` (NOT from `imported`) ---
    assert_eq!(merged.meeting_context, "LOCAL meeting ctx");
    assert_eq!(merged.context_profiles.len(), 1);
    assert_eq!(merged.context_profiles[0].name, "local-prof");
    assert_eq!(merged.active_profile.as_deref(), Some("local-prof"));
    assert_eq!(merged.mic_device.as_deref(), Some("Local Mic"));
    assert_eq!(
        merged.system_audio_device.as_deref(),
        Some("Local Loopback")
    );
    assert_eq!(merged.tile_monitor_name.as_deref(), Some("Local Monitor"));
    assert_eq!(merged.trigger_keywords, "localkw");
    assert_eq!(merged.ui_language, "en");
    assert_eq!(merged.color_scheme, 3);
    assert_eq!(merged.tile_font_size, 19);
    assert_eq!(merged.ai_local_context, "64k");
    assert_eq!(merged.snippets.len(), 1);
    assert_eq!(merged.snippets[0].key, "loc");
}

/// P1.7 helper — a config whose EVERY secret-bearing field holds a unique,
/// recognisable token, so the redaction guard can assert none of them ever
/// reach a preview string. Also distinctive non-secret server fields.
fn imported_with_secret_tokens() -> Config {
    let mut c = Config::defaults();
    c.ai_provider = "local".into();
    c.ai_base_url = "http://192.168.7.7:18902/v1".into();
    c.ai_bearer = "SECRET-AI-BEARER-zzz".into();
    c.ai_model = "claude-haiku-4-5".into();
    c.prep_model = "claude-sonnet-4-6".into();
    c.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    c.ai_local_bearer = "SECRET-LOCAL-BEARER-zzz".into();
    c.ai_local_model = "gemma-4-E4B".into();
    c.vision_provider = "cloud".into();
    c.vision_base_url = "http://192.168.7.8:18903/v1".into();
    c.vision_bearer = "SECRET-VISION-BEARER-zzz".into();
    c.vision_model = "claude-opus-4-7".into();
    c.vision_local_bearer = "SECRET-VISION-LOCAL-BEARER-zzz".into();
    c.stt_provider = "gigaam".into();
    c.groq_api_key = "gsk_SECRET_GROQ_zzz".into();
    c.stt_model = "whisper-large-v3-turbo".into();
    c.stt_whisper_url = "http://other-whisper.invalid:8999/v1".into();
    c.stt_whisper_bearer = "SECRET-WHISPER-BEARER-zzz".into();
    c.stt_gigaam_dir = r"D:\OTHER-PC\gigaam".into();
    c
}

/// P1.7 — `export_server_settings_to` writes ONLY the AI/STT/vision server
/// fields (incl. the creds — intentional for a PC->PC transfer) and NONE of
/// the machine-local fields (meeting_context, profiles, snippets, devices,
/// monitor pin, trigger keywords, UI/theme). Round-trips through serde.
#[test]
fn export_server_settings_writes_servers_only_no_locals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server-settings.json");

    // A config with BOTH distinctive servers AND distinctive locals.
    let mut cfg = imported_with_secret_tokens();
    cfg.meeting_context = "PRIVATE meeting ctx".into();
    cfg.context_profiles = vec![ContextProfile {
        name: "prof".into(),
        context: "ctx".into(),
    }];
    cfg.active_profile = Some("prof".into());
    cfg.mic_device = Some("My Mic".into());
    cfg.system_audio_device = Some("My Loopback".into());
    cfg.tile_monitor_name = Some("My Monitor".into());
    cfg.trigger_keywords = "mykw".into();
    cfg.ui_language = "en".into();
    cfg.color_scheme = 3;
    cfg.snippets = vec![Snippet {
        key: "s".into(),
        title: "secret snippet".into(),
        body: "body".into(),
    }];

    export_server_settings_to(&path, &cfg).unwrap();
    let raw = std::fs::read(&path).unwrap();
    let out: Config = serde_json::from_slice(&raw).unwrap();

    // Server fields present (incl. creds — intentional).
    assert_eq!(out.ai_provider, "local");
    assert_eq!(out.ai_base_url, "http://192.168.7.7:18902/v1");
    assert_eq!(out.ai_bearer, "SECRET-AI-BEARER-zzz");
    assert_eq!(out.groq_api_key, "gsk_SECRET_GROQ_zzz");
    assert_eq!(out.vision_bearer, "SECRET-VISION-BEARER-zzz");
    assert_eq!(out.stt_whisper_url, "http://other-whisper.invalid:8999/v1");
    // Machine-local fields are BLANK (came from defaults, not from cfg).
    assert_eq!(out.meeting_context, "");
    assert!(out.context_profiles.is_empty());
    assert!(out.active_profile.is_none());
    assert!(out.mic_device.is_none());
    assert!(out.system_audio_device.is_none());
    assert!(out.tile_monitor_name.is_none());
    // trigger_keywords / snippets default to the canned set, NOT the user's
    // custom values — the point is they don't carry the user's locals.
    assert_ne!(out.trigger_keywords, "mykw");
    assert!(out.snippets.iter().all(|s| s.key != "s"));
    assert_eq!(out.ui_language, default_ui_language());
    assert_eq!(out.color_scheme, 0);

    // Belt-and-braces: the user's private locals must not appear anywhere in
    // the raw bytes (the snippet/profile/context strings, mic name).
    let text = String::from_utf8_lossy(&raw);
    for needle in [
        "PRIVATE meeting ctx",
        "secret snippet",
        "My Mic",
        "My Loopback",
        "My Monitor",
        "mykw",
    ] {
        assert!(
            !text.contains(needle),
            "server-settings export leaked a local field: {needle}"
        );
    }
}

/// P1.7 — the preview reports provider / url / model / key-PRESENCE old->new
/// for every group, flags the machine-local GigaAM path, and (the headline
/// security invariant) NEVER includes a secret VALUE in ANY produced string.
#[test]
fn preview_server_settings_is_redacted_and_diffs() {
    // `current` = this PC: cloud, has a bearer + groq key, a LOCAL gigaam dir.
    let mut current = Config::defaults();
    current.ai_provider = "cloud".into();
    current.ai_base_url = "http://OLD-bridge/v1".into();
    current.ai_bearer = "OLD-SECRET-BEARER".into();
    current.ai_model = "claude-haiku-OLD".into();
    current.groq_api_key = "OLD-SECRET-GROQ".into();
    current.stt_provider = "cloud".into();
    current.stt_gigaam_dir = r"C:\THIS-PC\gigaam".into();

    let imported = imported_with_secret_tokens();
    let p = preview_server_settings(&current, &imported);

    // --- group diffs (neutral values flow through; presence is a bool) ---
    assert_eq!(p.cloud_ai.provider_old, "cloud");
    assert_eq!(p.cloud_ai.provider_new, "local");
    assert_eq!(p.cloud_ai.base_url_old, "http://OLD-bridge/v1");
    assert_eq!(p.cloud_ai.base_url_new, "http://192.168.7.7:18902/v1");
    assert_eq!(p.cloud_ai.model_old, "claude-haiku-OLD");
    assert_eq!(p.cloud_ai.model_new, "claude-haiku-4-5");
    assert!(p.cloud_ai.key_present_old && p.cloud_ai.key_present_new);
    assert!(p.cloud_ai.changed());

    // Local AI: current has no local bearer (defaults), imported does.
    assert!(!p.local_ai.key_present_old);
    assert!(p.local_ai.key_present_new);
    assert_eq!(p.local_ai.model_new, "gemma-4-E4B");

    // Vision: imported has a cloud vision bearer → present_new true.
    assert!(p.vision.key_present_new);
    assert_eq!(p.vision.provider_new, "cloud");

    // A dormant Groq key is not a credential for GigaAM.
    assert!(p.stt.key_present_old && !p.stt.key_present_new);
    assert_eq!(p.stt.provider_old, "cloud");
    assert_eq!(p.stt.provider_new, "gigaam");

    // Machine-local GigaAM dir: current kept, incoming surfaced (informational).
    assert_eq!(p.gigaam_dir_current, r"C:\THIS-PC\gigaam");
    assert_eq!(p.gigaam_dir_incoming, r"D:\OTHER-PC\gigaam");

    // --- THE redaction guard: no secret VALUE in ANY preview string ---
    // Collect every string field the preview produces and assert none of the
    // known secret tokens (from both `current` and `imported`) appears.
    let groups = [&p.cloud_ai, &p.local_ai, &p.vision, &p.stt];
    let mut all = String::new();
    for g in groups {
        all.push_str(&g.label);
        all.push_str(&g.provider_old);
        all.push_str(&g.provider_new);
        all.push_str(&g.base_url_old);
        all.push_str(&g.base_url_new);
        all.push_str(&g.model_old);
        all.push_str(&g.model_new);
    }
    all.push_str(&p.gigaam_dir_current);
    all.push_str(&p.gigaam_dir_incoming);
    for secret in [
        "OLD-SECRET-BEARER",
        "OLD-SECRET-GROQ",
        "SECRET-AI-BEARER-zzz",
        "SECRET-LOCAL-BEARER-zzz",
        "SECRET-VISION-BEARER-zzz",
        "SECRET-VISION-LOCAL-BEARER-zzz",
        "gsk_SECRET_GROQ_zzz",
        "SECRET-WHISPER-BEARER-zzz",
    ] {
        assert!(
            !all.contains(secret),
            "preview leaked a secret value: {secret}"
        );
    }
}

/// P1.7 — `mask_host` blanks the host (private LAN IP) for copyable/loggable
/// text but keeps scheme + port + path, and never echoes the host.
#[test]
fn mask_host_blanks_host_keeps_scheme_port_path() {
    assert_eq!(
        mask_host("http://192.168.0.142:18902/v1"),
        "http://***:18902/v1"
    );
    assert_eq!(mask_host("https://bridge.internal/api"), "https://***/api");
    assert_eq!(mask_host("http://127.0.0.1:8080/v1"), "http://***:8080/v1");
    assert_eq!(mask_host(""), "");
    // No scheme, host only.
    assert_eq!(mask_host("10.0.0.5:9000"), "***:9000");
}

/// P1.7 — the default Apply imports every server field EXCEPT the
/// machine-local `stt_gigaam_dir`, which is kept from THIS PC.
#[test]
fn apply_server_settings_keeps_local_gigaam_dir() {
    let mut current = Config::defaults();
    current.stt_gigaam_dir = r"C:\THIS-PC\gigaam".into();
    current.ai_bearer = "OLD".into();

    let imported = imported_with_secret_tokens(); // has D:\OTHER-PC\gigaam

    let next = apply_server_settings(&current, imported);
    // Server fields imported…
    assert_eq!(next.ai_provider, "local");
    assert_eq!(next.ai_bearer, "SECRET-AI-BEARER-zzz");
    assert_eq!(next.groq_api_key, "gsk_SECRET_GROQ_zzz");
    // …but the machine-local GigaAM path is KEPT from this PC.
    assert_eq!(next.stt_gigaam_dir, r"C:\THIS-PC\gigaam");
}

#[test]
fn import_rejects_unrelated_json_before_any_write_or_preview() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("picked.json");
    let target = dir.path().join("config.json");
    let mut local = imported_with_secret_tokens();
    local.save_active_context("Keep local notes");
    save_to_path(&target, &local).unwrap();
    let original = std::fs::read(&target).unwrap();
    for source in [
        "{}",
        "[]",
        "null",
        r#"{"name":"elsewhere","ui_language":"en","config_version":2}"#,
        r#"{"ai_model":"x","unrelated":"app"}"#,
        r#"{"suflyor_export":"profile"}"#,
        r#"{"suflyor_export":{"profile":null},"meeting_context":"x","ai_model":"a","ai_base_url":"b"}"#,
        r#"{"meeting_context":"x","ai_model":"one","ai_base_url":"a","ai_model":"two"}"#,
        r#"{"meeting_context":"x","ai_model":"a","ai_base_url":"b","record_audio_enabled":"BAD-TOKEN"}"#,
        r#"{"suflyor_export":"BAD-TOKEN","meeting_context":"x","ai_model":"a","ai_base_url":"b"}"#,
        r#"{"meeting_context":"x","ai_model":"a","ai_base_url":"b""#,
    ] {
        std::fs::write(&input, source).unwrap();
        for kind in [ExportKind::Profile, ExportKind::Servers] {
            let err =
                import_with(&input, &local, kind, |cfg| save_to_path(&target, cfg)).unwrap_err();
            assert!(!format!("{err:#}").contains("BAD-TOKEN"));
            assert!(std::fs::read(&target).unwrap() == original);
            assert!(!target.with_extension("json.bak").exists());
        }
        assert!(preview_server_settings_from(&input, &local).is_err());
    }
    assert_eq!(local.meeting_context, "Keep local notes");
}

#[test]
fn legacy_imports_accept_bom_preserve_unnamed_notes_and_respect_the_selected_scope() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("legacy.json");
    let mut local = Config::defaults();
    local.save_active_context("Saved here");
    local.record_audio_enabled = false;
    local.record_retention_days = 72;
    local.journal_retention_sessions = 177;
    local.stt_gigaam_dir = "local-model".into();
    let source = r#"{"meeting_context":"Older notes","ui_language":"en",
        "ai_base_url":"https://old.invalid/v1","ai_model":"legacy","future_field":17}"#;
    std::fs::write(&input, format!("\u{feff}{source}")).unwrap();
    let mut profile = read_import(&input, &local, ExportKind::Profile).unwrap();
    assert!(!profile.record_audio_enabled);
    assert_eq!(profile.record_retention_days, 72);
    assert_eq!(profile.journal_retention_sessions, 177);
    profile.add_profile("Second");
    profile.select_profile(0);
    assert_eq!(profile.active_profile.as_deref(), Some("Main"));
    assert_eq!(profile.meeting_context, "Older notes");
    let (_, incoming) = preview_server_settings_from(&input, &local).unwrap();
    let server = import_with(&input, &local, ExportKind::Servers, |_| Ok(())).unwrap();
    assert!(server == apply_server_settings(&local, incoming));
    assert_eq!(server.ai_model, "legacy");
    assert_eq!(server.meeting_context, "Saved here");
    assert_eq!(server.stt_gigaam_dir, "local-model");

    std::fs::write(&input, r#"{"ai_model":"early","stealth_enabled":false}"#).unwrap();
    let early = read_import(&input, &local, ExportKind::Profile).unwrap();
    assert_eq!(early.ai_model, "early");
    assert_eq!(early.meeting_context, "Saved here");
    assert!(preview_server_settings_from(&input, &local).is_err());

    std::fs::write(
        &input,
        r#"{"context_profiles":[{"name":"A","context":"From list"}],"active_profile":"A"}"#,
    )
    .unwrap();
    let notes = read_profile_import(&input, &local).unwrap();
    assert_eq!(notes.meeting_context, "From list");
    assert_eq!(notes.ai_model, local.ai_model);

    std::fs::write(&input, r#"{"ai_base_url":"a","ai_model":"b"}"#).unwrap();
    assert!(preview_server_settings_from(&input, &local).is_ok());
    assert!(read_import(&input, &local, ExportKind::Profile).is_err());
}

#[test]
fn untagged_server_export_keeps_local_notes_and_recovers_the_26b_choice() {
    use crate::local_ai::ManagedModel;

    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("old-servers.json");
    let mut local = Config::defaults();
    local.save_active_context("Local notes");
    let mut old = merge_server_settings(&Config::defaults(), imported_with_secret_tokens());
    old.ai_local_model = ManagedModel::Primary26B.file_name().into();
    old.ai_local_quality = false;
    std::fs::write(&input, serde_json::to_vec(&old).unwrap()).unwrap();
    let profile = read_profile_import(&input, &local).unwrap();
    assert_eq!(profile.meeting_context, "Local notes");
    assert_eq!(profile.context_profiles, local.context_profiles);
    let (preview, incoming) = preview_server_settings_from(&input, &local).unwrap();
    let next = apply_server_settings(&local, incoming);
    assert_eq!(preview.local_ai.model_new, next.ai_local_model);
    assert!(next.ai_local_quality);
    assert_eq!(
        ManagedModel::from_config(&next.ai_local_model, next.ai_local_quality),
        ManagedModel::Primary26B
    );
}

#[test]
fn current_export_kinds_keep_device_paths_trash_and_model_choice_on_import() {
    use crate::local_ai::ManagedModel;

    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("transfer.json");
    let target = dir.path().join("config.json");
    let mut local = Config::defaults();
    local.add_profile("Trash");
    local.delete_active_profile();
    local.save_active_context("Local");
    local.deep_lock = true;
    local
        .shortcut_overrides
        .insert("ask".into(), "Ctrl+F10".into());
    local.mic_device = Some("this mic".into());
    local.system_audio_device = Some("this speaker".into());
    local.macos_system_output_uid = Some("this uid".into());
    local.tile_monitor_name = Some("this monitor".into());
    local.ai_strata_config = "this strata".into();
    local.stt_gigaam_dir = "this speech model".into();
    let mut offered = imported_with_secret_tokens();
    offered.save_active_context("Imported");
    offered.mic_device = Some("other mic".into());
    offered.ai_local_custom_gguf = "other custom file".into();
    offered.ai_local_model = ManagedModel::Primary26B.file_name().into();
    offered.ai_local_quality = true;
    offered.record_retention_sessions = 7;
    offered.record_audio_enabled = false;
    export_to(&input, &offered).unwrap();
    let raw = std::fs::read_to_string(&input).unwrap();
    assert!(!raw.contains("other mic") && !raw.contains("other custom file"));
    let profile = import_with(&input, &local, ExportKind::Profile, |cfg| {
        save_to_path(&target, cfg)
    })
    .unwrap();
    assert!(parse_config_bytes(&std::fs::read(&target).unwrap()).unwrap() == profile);
    assert_eq!(profile.meeting_context, "Imported");
    assert!(!profile.record_audio_enabled);
    assert_eq!(profile.record_retention_sessions, 7);
    assert!(profile.deep_lock);
    assert_eq!(profile.shortcut_overrides, local.shortcut_overrides);
    assert_eq!(profile.deleted_profiles, local.deleted_profiles);
    assert_eq!(profile.mic_device, local.mic_device);
    assert_eq!(profile.system_audio_device, local.system_audio_device);
    assert_eq!(
        profile.macos_system_output_uid,
        local.macos_system_output_uid
    );
    assert_eq!(profile.tile_monitor_name, local.tile_monitor_name);
    assert_eq!(profile.ai_strata_config, local.ai_strata_config);
    assert_eq!(profile.stt_gigaam_dir, local.stt_gigaam_dir);
    assert!(preview_server_settings_from(&input, &local).is_ok());

    export_server_settings_to(&input, &offered).unwrap();
    assert!(read_import(&input, &local, ExportKind::Profile).is_err());
    let (preview, imported) = preview_server_settings_from(&input, &local).unwrap();
    let servers = import_with(&input, &local, ExportKind::Servers, |cfg| {
        save_to_path(&target, cfg)
    })
    .unwrap();
    assert!(servers == apply_server_settings(&local, imported));
    assert_eq!(servers.meeting_context, "Local");
    assert_eq!(servers.record_audio_enabled, local.record_audio_enabled);
    assert_eq!(servers.stt_gigaam_dir, "this speech model");
    assert_eq!(
        preview.local_ai.model_new,
        ManagedModel::Primary26B.file_name()
    );
    assert_eq!(
        ManagedModel::from_config(&servers.ai_local_model, servers.ai_local_quality),
        ManagedModel::Primary26B
    );
}

#[test]
fn failed_import_save_returns_no_replacement_and_leaves_existing_bytes_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("import.json");
    let target = dir.path().join("config.json");
    let mut local = Config::defaults();
    local.save_active_context("Original");
    save_to_path(&target, &local).unwrap();
    let original = std::fs::read(&target).unwrap();
    export_to(&input, &imported_with_secret_tokens()).unwrap();
    for kind in [ExportKind::Profile, ExportKind::Servers] {
        let mut attempted = false;
        let result = import_with(&input, &local, kind, |cfg| {
            attempted = true;
            // A regular file cannot be the parent of a temporary file.
            save_to_path(&target.join("config.json"), cfg)
        });
        assert!(attempted && result.is_err());
        assert!(std::fs::read(&target).unwrap() == original);
        assert_eq!(local.meeting_context, "Original");
    }
}

#[test]
fn preview_uses_the_selected_vision_and_speech_routes_and_codex_fallback() {
    let mut old = Config::defaults();
    old.ai_provider = "codex".into();
    old.codex_model = "existing".into();
    old.vision_provider = "local".into();
    old.vision_local_base_url = "https://old.invalid:9000/v1".into();
    old.vision_local_model = "old-vision".into();
    old.vision_bearer = "unused-cloud".into();
    old.stt_provider = "whisper".into();
    old.stt_whisper_model = "old-whisper".into();
    old.stt_whisper_bearer = "old-key".into();
    old.groq_api_key = "unused-groq".into();
    let mut incoming = old.clone();
    incoming.codex_model.clear();
    incoming.vision_local_base_url = "https://new.invalid:9001/v1".into();
    incoming.vision_local_model = "new-vision".into();
    incoming.stt_whisper_model = "new-whisper".into();
    incoming.stt_whisper_bearer.clear();
    let preview = preview_server_settings(&old, &incoming);
    assert_eq!(preview.cloud_ai.model_new, "existing");
    assert!(!preview.cloud_ai.changed());
    assert!(preview.vision.changed() && preview.stt.changed());
    assert_eq!(preview.vision.base_url_new, incoming.vision_local_base_url);
    assert_eq!(preview.vision.model_new, "new-vision");
    assert!(!preview.vision.key_present_new);
    assert_eq!(preview.stt.model_new, "new-whisper");
    assert!(preview.stt.key_present_old && !preview.stt.key_present_new);
    incoming.vision_local_base_url.clear();
    incoming.vision_local_model.clear();
    incoming.ai_local_model = "local-text".into();
    incoming.ai_local_bearer = "local-key".into();
    let fallback = preview_server_settings(&old, &incoming);
    assert_eq!(fallback.vision.base_url_new, incoming.ai_local_base_url);
    assert_eq!(fallback.vision.model_new, "local-text");
    assert!(fallback.vision.key_present_new);
}

/// #131 — config-only readiness reflects the ACTIVE providers and never
/// puts a secret value (bearer / API key) into a detail string.
#[test]
fn readiness_reflects_active_providers() {
    // Cloud AI + Groq STT, fully configured.
    let mut c = Config::defaults();
    c.ai_provider = "cloud".into();
    c.ai_base_url = "http://bridge/v1".into();
    c.ai_bearer = "SECRET-bearer".into();
    c.ai_model = "claude-haiku".into();
    c.stt_provider = "cloud".into();
    c.groq_api_key = "gsk_SECRET".into();
    let r = c.readiness();
    assert!(r.ai.configured);
    assert!(r.ai.detail.contains("cloud") && r.ai.detail.contains("http://bridge/v1"));
    assert!(
        !r.ai.detail.contains("SECRET"),
        "no bearer/key in AI detail"
    );
    assert!(r.stt.configured);
    assert!(!r.stt.detail.contains("SECRET"), "no key in STT detail");
    assert!(r.mic.configured && r.sys.configured);

    // Cloud AI with empty bearer → not configured (cloud needs a bearer).
    let mut c_nb = c.clone();
    c_nb.ai_bearer = String::new();
    assert!(!c_nb.readiness().ai.configured);

    // Local AI: needs URL + model, NO bearer.
    let mut c2 = Config::defaults();
    c2.ai_provider = "local".into();
    c2.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    c2.ai_local_bearer = String::new();
    c2.ai_local_model = String::new();
    assert!(
        !c2.readiness().ai.configured,
        "local AI with empty model must be unconfigured"
    );
    c2.ai_local_model = "gemma".into();
    let r2 = c2.readiness();
    assert!(r2.ai.configured, "local AI needs no bearer");
    assert!(r2.ai.detail.contains("local"));

    // GigaAM STT: needs a model dir.
    let mut c3 = Config::defaults();
    c3.stt_provider = "gigaam".into();
    c3.stt_gigaam_dir = String::new();
    assert!(!c3.readiness().stt.configured);
    c3.stt_gigaam_dir = r"C:\m\gigaam".into();
    assert!(c3.readiness().stt.detail.contains("gigaam"));

    // Vision (F8): "off" → unconfigured; "same" only reuses a text endpoint
    // whose image support is explicitly declared. Detail carries provider +
    // url + model but never a secret.
    let mut cv = Config::defaults();
    cv.vision_provider = "off".into();
    assert!(
        !cv.readiness().vision.configured,
        "vision=off must be unconfigured"
    );
    cv.vision_provider = "same".into();
    cv.ai_provider = "local".into();
    cv.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    cv.ai_local_bearer = "SECRET-bearer".into();
    cv.ai_local_model = "gemma-vision".into();
    cv.ai_local_vision = true;
    let rv = cv.readiness();
    assert!(rv.vision.configured, "vision=same reuses the text endpoint");
    assert!(
        rv.vision.detail.contains("same") && rv.vision.detail.contains("http://127.0.0.1:8080/v1"),
        "vision detail shows provider + url"
    );
    assert!(
        !rv.vision.detail.contains("SECRET"),
        "no bearer in vision detail"
    );

    // Stealth bool passes through.
    let mut c4 = Config::defaults();
    c4.stealth_enabled = true;
    assert!(c4.readiness().stealth_on);
}

/// Write a config to a tmp file, read it back via raw serde_json,
/// verify all fields match. Doesn't use the global config_path() —
/// uses an explicit tmpfile to keep tests hermetic.
#[test]
fn config_save_load_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");

    let mut original = Config::defaults();
    original.meeting_context = "Test SRE interview context".into();
    original.ai_model = "claude-opus-4-7".into();
    original.stealth_enabled = true;
    original.context_profiles = vec![
        ContextProfile {
            name: "k8s".into(),
            context: "kubernetes intro".into(),
        },
        ContextProfile {
            name: "aws".into(),
            context: "aws basics".into(),
        },
    ];
    original.active_profile = Some("k8s".into());

    let bytes = serde_json::to_vec_pretty(&original).unwrap();
    std::fs::write(&path, &bytes).unwrap();

    let raw = std::fs::read(&path).unwrap();
    let loaded: Config = serde_json::from_slice(&raw).unwrap();

    assert_eq!(loaded.meeting_context, original.meeting_context);
    assert_eq!(loaded.ai_model, original.ai_model);
    assert_eq!(loaded.stealth_enabled, original.stealth_enabled);
    assert_eq!(loaded.context_profiles.len(), 2);
    assert_eq!(loaded.context_profiles[1].name, "aws");
    assert_eq!(loaded.active_profile.as_deref(), Some("k8s"));
}

/// Old config files won't have new fields (stealth_enabled, prep_model,
/// trigger_keywords, etc). #[serde(default)] on struct should silently
/// fill them with defaults instead of failing.
#[test]
fn config_partial_json_uses_serde_defaults() {
    // Minimal file — just ai_model. Everything else must come from defaults.
    let minimal = r#"{"ai_model":"claude-old"}"#;
    let cfg: Config = serde_json::from_str(minimal).expect("must parse with defaults");
    assert_eq!(cfg.ai_model, "claude-old");
    // Fields not in JSON default to their Default impl (empty strings, false, None).
    assert_eq!(cfg.ai_bearer, "");
    assert!(!cfg.stealth_enabled);
    assert!(cfg.context_profiles.is_empty());
    assert!(cfg.active_profile.is_none());
}

#[test]
fn config_defaults_stamp_current_schema_version() {
    // A fresh install (the Err/NotFound arms of load() use Config::defaults)
    // must carry the current schema version, so it never looks "older than
    // itself" to the load()-time migration stamp.
    assert_eq!(Config::defaults().config_version, CURRENT_CONFIG_VERSION);
}

#[test]
fn config_pre_versioning_json_reads_as_zero() {
    // A file written before versioning has no config_version key. serde must
    // fill the u32 Default (0) — that's the sentinel load() keys on to stamp
    // the file up to CURRENT (and, in future, run number-keyed migrations).
    let cfg: Config = serde_json::from_str(r#"{"ai_model":"x"}"#).unwrap();
    assert_eq!(cfg.config_version, 0);
    assert!(cfg.config_version < CURRENT_CONFIG_VERSION);
}

#[test]
fn config_path_in_creates_private_directory_without_writing_config() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("config-data");

    let path = config_path_in(&dir).unwrap();

    assert_eq!(path, dir.join("config.json"));
    assert!(dir.is_dir());
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    #[cfg(unix)]
    assert_eq!(unix_mode(&dir), 0o700);
}

#[cfg(unix)]
#[test]
fn config_path_in_restricts_existing_directory_without_changing_files() {
    use std::os::unix::fs::PermissionsExt;

    for mode in [0o755, 0o777] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("config-data");
        std::fs::create_dir(&dir).unwrap();
        let config = dir.join("config.json");
        let backup = dir.join("config.json.broken-fixture");
        std::fs::write(&config, b"synthetic config bytes").unwrap();
        std::fs::write(&backup, b"synthetic backup bytes").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();

        assert_eq!(config_path_in(&dir).unwrap(), config);

        assert_eq!(unix_mode(&dir), 0o700);
        assert_eq!(std::fs::read(&config).unwrap(), b"synthetic config bytes");
        assert_eq!(std::fs::read(&backup).unwrap(), b"synthetic backup bytes");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }
}

#[test]
fn preserve_corrupt_config_renames_aside_keeping_bytes() {
    // P1.4: an unparseable config.json must be moved to a recoverable
    // `*.broken-<ts>` sibling — never silently dropped — so a corruption
    // event can't destroy the user's live keys / profiles.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let garbage = b"{ this is not valid json @@@";
    std::fs::write(&path, garbage).unwrap();

    preserve_corrupt_config(&path);

    // Original gone (moved off the load path).
    assert!(!path.exists(), "corrupt config.json should be renamed away");
    // Exactly one recoverable sibling, holding the original bytes verbatim.
    let mut broken: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("config.json.broken-"))
        .collect();
    assert_eq!(
        broken.len(),
        1,
        "expected one .broken- backup, got {broken:?}"
    );
    let backup = dir.path().join(broken.remove(0));
    assert_eq!(std::fs::read(&backup).unwrap(), garbage);
    #[cfg(unix)]
    assert_eq!(unix_mode(&backup), 0o600);
}

#[cfg(unix)]
#[test]
fn preserve_corrupt_config_restricts_wide_sources_and_keeps_bytes() {
    use std::os::unix::fs::PermissionsExt;

    for mode in [0o644, 0o664] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let bytes = b"{ malformed synthetic settings @@@";
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();

        preserve_corrupt_config(&path);

        assert!(!path.exists());
        let backups: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        assert!(backups[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("config.json.broken-"));
        assert_eq!(unix_mode(&backups[0]), 0o600);
        assert_eq!(std::fs::read(&backups[0]).unwrap(), bytes);
    }
}

#[test]
fn preserve_corrupt_config_keeps_original_if_restriction_fails() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let bytes = b"{ malformed synthetic settings @@@";
    std::fs::write(&path, bytes).unwrap();

    preserve_corrupt_config_with_restriction(&path, |source| {
        assert_eq!(source, path);
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "synthetic restriction failure",
        ))
    });

    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn parse_error_never_echoes_the_offending_token() {
    // SECURITY regression guard (review BLOCKER): config.json holds live
    // secrets, and serde_json's Display echoes the offending TOKEN verbatim on
    // an `invalid type` error. parse_config_bytes must surface ONLY a
    // secret-free location, never the value at the failing position.
    let secret = "sk-LIVE-SECRET-DO-NOT-LOG-9f3a";
    // String where a u32 is expected → serde's raw Display would quote it.
    let json = format!("{{\"config_version\":\"{secret}\"}}");
    let err = parse_config_bytes(json.as_bytes()).unwrap_err();
    let msg = format!("{err:#}"); // anyhow alternate = full chain
    assert!(
        !msg.contains(secret),
        "parse error leaked the secret token: {msg}"
    );
    assert!(
        !msg.contains("invalid type"),
        "serde Display leaked through the wrapper: {msg}"
    );
    assert!(
        msg.contains("line") && msg.contains("column"),
        "sanitised error should still carry a location: {msg}"
    );
}

#[test]
fn config_with_utf8_bom_is_stripped_not_reset() {
    // Notepad "UTF-8 with BOM" / a PowerShell JSON round-trip prepend
    // EF BB BF. load() must strip it and parse, NOT fall back to defaults
    // (which would silently wipe the user's hand-edited config).
    let json = br#"{"response_language":"en"}"#;
    let mut with_bom = vec![0xEF_u8, 0xBB, 0xBF];
    with_bom.extend_from_slice(json);
    // Raw BOM bytes WOULD fail to parse (this is the bug being guarded).
    assert!(serde_json::from_slice::<Config>(&with_bom).is_err());
    // The load() path strips the BOM first, so it parses to the real value.
    let cfg = parse_config_bytes(&with_bom).expect("BOM-stripped parses");
    assert_eq!(cfg.response_language, "en");
}

#[test]
fn config_empty_object_yields_all_defaults() {
    // Even "{}" must parse — every field has a default.
    let cfg = parse_config_bytes(b"{}").expect("empty object should parse on startup");
    assert_eq!(cfg.ai_bearer, "");
    assert_eq!(cfg.ai_model, "");
    assert_eq!(cfg.ai_local_context, "auto");
    assert_eq!(cfg.response_language, "");
    assert!(!cfg.stealth_enabled);
}

#[test]
fn secret_redacted_blanks_every_secret_keeps_the_rest() {
    // fs-audit — the config.json.bak undo snapshot must carry NO plaintext
    // credentials, but must still preserve the non-secret fields so an undo
    // restores profiles / hotkeys / settings.
    let c = Config {
        config_version: 7, // a non-secret field that must survive
        ai_bearer: "sk-live-secret".into(),
        ai_local_bearer: "local-bearer".into(),
        ai_p100_base_url: P100_RELEASE_BASE_URL.into(),
        ai_p100_model: "qwen-p100".into(),
        ai_p100_bearer: "p100-gateway-secret".into(),
        ai_p100_bearer_url: P100_RELEASE_BASE_URL.into(),
        vision_bearer: "vision-bearer".into(),
        vision_local_bearer: "vision-local".into(),
        groq_api_key: "gsk_secret".into(),
        stt_whisper_bearer: "whisper-bearer".into(),
        hermes_bridge_token: "hermes-bridge-token".into(),
        hermes_api_key: "hermes-api-key".into(),
        ..Default::default()
    };

    let r = secret_redacted(&c);
    assert!(r.ai_bearer.is_empty(), "ai_bearer redacted");
    assert!(r.ai_local_bearer.is_empty(), "ai_local_bearer redacted");
    assert!(
        r.ai_p100_bearer.is_empty(),
        "ai_p100_bearer redacted from the undo snapshot"
    );
    assert_eq!(
        r.ai_p100_bearer_url, P100_RELEASE_BASE_URL,
        "the non-secret P100 binding survives for undo"
    );
    assert_eq!(r.ai_p100_model, "qwen-p100");
    assert!(r.vision_bearer.is_empty(), "vision_bearer redacted");
    assert!(
        r.vision_local_bearer.is_empty(),
        "vision_local_bearer redacted"
    );
    assert!(r.groq_api_key.is_empty(), "groq_api_key redacted");
    assert!(
        r.stt_whisper_bearer.is_empty(),
        "stt_whisper_bearer redacted"
    );
    assert!(
        r.hermes_bridge_token.is_empty(),
        "hermes_bridge_token redacted"
    );
    assert!(r.hermes_api_key.is_empty(), "hermes_api_key redacted");
    assert_eq!(r.config_version, 7, "non-secret fields survive for undo");
    // And the serialized .bak bytes contain none of the secret values.
    let bytes = serde_json::to_vec(&r).expect("serialize redacted");
    let s = String::from_utf8(bytes).expect("utf8");
    for secret in [
        "sk-live-secret",
        "gsk_secret",
        "whisper-bearer",
        "vision-bearer",
        "hermes-bridge-token",
        "hermes-api-key",
        "p100-gateway-secret",
    ] {
        assert!(
            !s.contains(secret),
            "secret {secret} leaked into .bak bytes"
        );
    }
}

#[test]
fn v015_retention_fields_default_to_pre_v015_behaviour() {
    // A pre-v0.15 config (no retention keys) must carry the pre-v0.15
    // CONSTANTS: audio keep 10 / no age limit, journals keep 100 / 500 MB.
    // (The prune behaviour for these values is pinned by the recorder's
    // prune tests + journal's size-cap tests; this test pins the VALUES.)
    let cfg: Config = serde_json::from_str("{}").expect("parses");
    assert_eq!(cfg.record_retention_sessions, 10);
    assert_eq!(cfg.record_retention_days, 0);
    assert_eq!(cfg.journal_retention_sessions, 100);
    assert_eq!(cfg.journal_max_total_mb, 500);
    assert_eq!(cfg.record_max_total_mb, 20_000);
    // And the explicit "unlimited" spelling round-trips.
    let cfg: Config = serde_json::from_str(
        r#"{"record_retention_sessions":0,"record_retention_days":30,
                "journal_retention_sessions":0,"journal_max_total_mb":0}"#,
    )
    .expect("parses");
    assert_eq!(cfg.record_retention_sessions, 0);
    assert_eq!(cfg.record_retention_days, 30);
    assert_eq!(cfg.journal_retention_sessions, 0);
    assert_eq!(cfg.journal_max_total_mb, 0);
}

#[test]
fn ai_endpoint_defaults_to_cloud() {
    let mut d = Config::defaults();
    d.ai_base_url = "http://bridge/v1".into();
    d.ai_bearer = "secret".into();
    d.ai_model = "claude-haiku-4-5".into();
    d.prep_model = "claude-sonnet-4-6".into();
    let live = d.ai_endpoint(false);
    assert!(!live.is_local);
    assert_eq!(live.protocol, crate::ai::AiProtocol::OpenAiCompatible);
    assert_eq!(live.base_url, "http://bridge/v1");
    assert_eq!(live.bearer, "secret");
    assert_eq!(live.model, "claude-haiku-4-5");
    assert_eq!(d.ai_endpoint(true).model, "claude-sonnet-4-6");
}

#[test]
fn direct_provider_profiles_are_additive_and_use_native_protocols() {
    let legacy: Config = serde_json::from_str(r#"{"ai_provider":"cloud"}"#).expect("legacy config");
    assert_eq!(legacy.openai_base_url, "https://api.openai.com/v1");
    assert_eq!(legacy.anthropic_base_url, "https://api.anthropic.com/v1");
    assert_eq!(
        legacy.ai_endpoint(false).protocol,
        crate::ai::AiProtocol::OpenAiCompatible
    );

    let mut cfg = Config::defaults();
    cfg.ai_provider = "openai".into();
    cfg.openai_base_url = "https://openai.example/v1".into();
    cfg.openai_model = "gpt-test".into();
    let openai = cfg.ai_endpoint(false);
    assert_eq!(openai.protocol, crate::ai::AiProtocol::OpenAiResponses);
    assert_eq!(openai.base_url, "https://openai.example/v1");
    assert_eq!(openai.model, "gpt-test");

    cfg.ai_provider = "anthropic".into();
    cfg.anthropic_base_url = "https://anthropic.example/v1".into();
    cfg.anthropic_model = "claude-test".into();
    let anthropic = cfg.ai_endpoint(false);
    assert_eq!(anthropic.protocol, crate::ai::AiProtocol::AnthropicMessages);
    assert_eq!(anthropic.base_url, "https://anthropic.example/v1");
    assert_eq!(anthropic.model, "claude-test");

    let json = serde_json::to_string(&cfg).expect("serialize");
    assert!(!json.contains("openai_api_key"));
    assert!(!json.contains("anthropic_api_key"));
}

#[test]
fn codex_subscription_profile_round_trips_selected_model_without_secrets() {
    let mut cfg = Config::defaults();
    cfg.ai_provider = "codex".into();
    cfg.codex_model = "gpt-5.4-codex".into();
    cfg.codex_reasoning_effort = "xhigh".into();
    cfg.codex_vision_model = "gpt-vision".into();
    let endpoint = cfg.ai_endpoint(false);
    assert_eq!(
        endpoint.protocol,
        if cfg!(any(windows, target_os = "linux")) {
            crate::ai::AiProtocol::CodexSubscription
        } else {
            crate::ai::AiProtocol::OpenAiCompatible
        }
    );
    assert_eq!(
        endpoint.model,
        if cfg!(any(windows, target_os = "linux")) {
            "gpt-5.4-codex"
        } else {
            ""
        }
    );
    assert_eq!(
        endpoint.reasoning_effort.as_deref(),
        if cfg!(any(windows, target_os = "linux")) {
            Some("xhigh")
        } else {
            None
        }
    );
    assert!(endpoint.base_url.is_empty());
    assert!(endpoint.bearer.is_empty());

    let cloud_endpoint = cfg.ai_endpoint_cloud();
    assert_eq!(
        cloud_endpoint.protocol,
        if cfg!(any(windows, target_os = "linux")) {
            crate::ai::AiProtocol::CodexSubscription
        } else {
            crate::ai::AiProtocol::OpenAiCompatible
        }
    );
    assert!(cloud_endpoint.base_url.is_empty());
    assert!(cloud_endpoint.bearer.is_empty());

    let json = serde_json::to_string(&cfg).expect("serialize");
    assert!(!json.contains("auth.json"));
    assert!(!json.contains("refresh_token"));
    let restored: Config = serde_json::from_str(&json).expect("round trip");
    assert_eq!(restored.ai_provider, "codex");
    assert_eq!(restored.codex_model, "gpt-5.4-codex");
    assert_eq!(restored.codex_reasoning_effort, "xhigh");
    assert_eq!(restored.codex_vision_model, "gpt-vision");

    let legacy: Config = serde_json::from_str("{}").expect("legacy config");
    assert_eq!(legacy.ai_provider, "cloud");
    assert!(legacy.codex_vision_model.is_empty());
}

#[test]
fn cloud_escalation_preserves_legacy_bridge_but_keeps_direct_protocol() {
    let mut cfg = Config::defaults();
    cfg.ai_provider = "local".into();
    cfg.ai_base_url = "https://bridge.example/v1".into();
    cfg.ai_bearer = "bridge-secret".into();
    cfg.prep_model = "smart-bridge-model".into();
    let legacy = cfg.ai_endpoint_cloud();
    assert_eq!(legacy.protocol, crate::ai::AiProtocol::OpenAiCompatible);
    assert_eq!(legacy.model, "smart-bridge-model");

    cfg.ai_provider = "openai".into();
    cfg.openai_model = "gpt-test".into();
    let direct = cfg.ai_endpoint_cloud();
    assert_eq!(direct.protocol, crate::ai::AiProtocol::OpenAiResponses);
    assert_eq!(direct.model, "gpt-test");
}

/// The P100 fields a guided-setup switch must never rewrite.
fn p100_prior_config() -> Config {
    let mut cfg = Config::defaults();
    cfg.ai_provider = "cloud".into();
    cfg.ai_base_url = "https://old-cloud.example/v1".into();
    cfg.ai_bearer = "old-cloud-secret".into();
    cfg.ai_model = "old-cloud-model".into();
    cfg.prep_model = "old-prep-model".into();
    cfg.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    cfg.ai_local_bearer = "old-local-secret".into();
    cfg.ai_local_model = "old-local-model".into();
    cfg.ai_local_prep_model = "old-local-prep".into();
    cfg.vision_provider = "local".into();
    cfg.vision_local_base_url = "http://127.0.0.1:9090/v1".into();
    cfg.vision_local_bearer = "old-vision-secret".into();
    cfg.vision_local_model = "old-vision-model".into();
    cfg
}

#[test]
fn guided_p100_keeps_the_existing_shared_image_model() {
    let mut cfg = Config {
        ai_provider: "local".into(),
        ai_local_vision: true,
        ai_local_model: "both".into(),
        vision_provider: "same".into(),
        ..p100_prior_config()
    };
    let original = cfg.vision_endpoint().unwrap();
    cfg.set_guided_p100_route(P100_RELEASE_BASE_URL, "p100", "test-token")
        .unwrap();
    assert_eq!(cfg.ai_provider, P100_PROVIDER);
    assert_eq!(cfg.vision_provider, "local");
    assert!(endpoint_route_eq(
        &cfg.vision_endpoint().unwrap(),
        &original
    ));
}

#[test]
fn portable_answer_choice_requires_a_local_verification() {
    let chosen = Config {
        ai_provider: "subscription".into(),
        subscription_answer_id: "subscriber-model".into(),
        ..Config::defaults()
    };
    let exported = parse_config_bytes(&portable_config_bytes(&chosen).unwrap()).unwrap();
    let imported = preserve_local_import_state(chosen.clone(), &Config::default());
    let merged = merge_server_settings(&Config::defaults(), chosen.clone());
    for cfg in [exported, imported, merged] {
        assert!(cfg.subscription_answer_id.is_empty());
        assert!(!cfg.readiness().ai.configured);
        assert_eq!(
            cfg.ai_endpoint(false).protocol,
            crate::ai::AiProtocol::SubscriptionAnswers
        );
    }
    let other = Config {
        subscription_answer_id: "different".into(),
        ..chosen.clone()
    };
    assert_eq!(
        merge_server_settings(&chosen, other).subscription_answer_id,
        "subscriber-model"
    );
}

#[test]
fn returning_to_local_read_aloud_restores_only_the_matching_engine() {
    let mut cfg = Config {
        tts_engine: "piper".into(),
        tts_voice: "piper:local-test".into(),
        ..Config::defaults()
    };
    cfg.remember_local_voice();
    cfg.tts_engine = "openai-tts".into();
    cfg.tts_voice = "coral".into();
    cfg.remember_local_voice();
    assert!(preserve_local_import_state(cfg.clone(), &Config::default())
        .tts_voice
        .is_empty());
    cfg.restore_local_voice("tera");
    assert!(cfg.tts_voice.is_empty());
    cfg.restore_local_voice("piper");
    assert_eq!(cfg.tts_voice, "piper:local-test");
}

#[test]
fn zonos_selection_survives_round_trip_and_local_voice_restore() {
    let mut cfg = Config {
        tts_engine: crate::zonos::ENGINE.into(),
        tts_voice: crate::zonos::VOICE.into(),
        ..Config::defaults()
    };
    assert!(cfg.uses_zonos_tts());
    assert!(!cfg.uses_subscription_tts());

    let mut exported = parse_config_bytes(&portable_config_bytes(&cfg).unwrap()).unwrap();
    assert_eq!(exported.tts_engine, crate::zonos::ENGINE);
    assert_eq!(exported.tts_voice, crate::zonos::VOICE);
    assert!(!migrate_legacy_tts_default(&mut exported));
    assert_eq!(exported.tts_engine, crate::zonos::ENGINE);

    cfg.tts_previous_local_voice = "piper:local-test".into();
    cfg.remember_local_voice();
    cfg.tts_engine = SUBSCRIPTION_TTS_ENGINE.into();
    cfg.tts_voice = "voice/sample".into();
    cfg.remember_local_voice();
    assert_eq!(cfg.tts_previous_local_voice, "piper:local-test");
    cfg.restore_local_voice("piper");
    assert_eq!(cfg.tts_voice, "piper:local-test");
    cfg.restore_local_voice("tera");
    assert!(cfg.tts_voice.is_empty());
    cfg.restore_local_voice(crate::zonos::ENGINE);
    assert_eq!(cfg.tts_voice, crate::zonos::VOICE);
}

#[test]
fn p100_route_is_ordinary_openai_compatible_remote() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");
    assert_eq!(cfg.ai_provider, P100_PROVIDER);

    let live = cfg.ai_endpoint(false);
    assert_eq!(live.protocol, crate::ai::AiProtocol::OpenAiCompatible);
    assert!(!live.is_local, "P100 is never local inference");
    assert!(live.requires_bearer());
    assert_eq!(live.base_url, P100_RELEASE_BASE_URL);
    assert_eq!(live.model, "qwen-p100");
    assert_eq!(live.bearer, "scoped-p100-token");
    assert!(cfg.endpoint_has_auth(&live));

    let prep = cfg.ai_endpoint(true);
    assert_eq!(prep.model, "qwen-p100");
    assert_eq!(prep.bearer, "scoped-p100-token");

    let readiness = cfg.readiness();
    assert!(readiness.ai.configured);
    assert!(readiness.ai.detail.contains("Ninitux AI"));
    assert!(readiness.ai.detail.contains("qwen-p100"));
    assert!(!readiness.ai.detail.contains("scoped-p100-token"));
}

#[test]
fn p100_route_preserves_cloud_local_and_explicit_vision() {
    let before = p100_prior_config();
    let mut next = before.clone();
    next.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");

    for (actual, expected) in [
        (next.ai_base_url.as_str(), before.ai_base_url.as_str()),
        (next.ai_bearer.as_str(), before.ai_bearer.as_str()),
        (next.ai_model.as_str(), before.ai_model.as_str()),
        (next.prep_model.as_str(), before.prep_model.as_str()),
        (
            next.ai_local_base_url.as_str(),
            before.ai_local_base_url.as_str(),
        ),
        (
            next.ai_local_bearer.as_str(),
            before.ai_local_bearer.as_str(),
        ),
        (next.ai_local_model.as_str(), before.ai_local_model.as_str()),
        (
            next.ai_local_prep_model.as_str(),
            before.ai_local_prep_model.as_str(),
        ),
    ] {
        assert_eq!(actual, expected);
    }
    let vision = next.vision_endpoint().expect("explicit vision survives");
    assert_eq!(vision.base_url, "http://127.0.0.1:9090/v1");
    assert_eq!(vision.model, "old-vision-model");
    assert_eq!(vision.bearer, "old-vision-secret");

    // The one-shot cloud escalation still uses the untouched bridge.
    let cloud = next.ai_endpoint_cloud();
    assert_eq!(cloud.base_url, before.ai_base_url);
    assert_eq!(cloud.bearer, before.ai_bearer);
    assert_eq!(cloud.model, before.prep_model);
}

#[test]
fn p100_same_screenshot_route_is_off_not_sent_to_the_gateway() {
    let mut cfg = p100_prior_config();
    cfg.vision_provider = "same".into();
    cfg.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");
    assert_eq!(cfg.vision_provider, "off");
    assert!(!cfg.same_text_model_accepts_images_declared());
    assert!(cfg.vision_endpoint().is_none());
    assert!(cfg.text_route_rejects_screenshots());
}

#[test]
fn p100_token_never_follows_a_different_or_near_miss_address() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");

    // A different host with a matching binding still fails closed: the
    // resolver only knows the fixed gateway origins.
    cfg.ai_p100_base_url = "https://foreign.example/v1".into();
    cfg.ai_p100_bearer_url = "https://foreign.example/v1".into();
    let moved = cfg.ai_endpoint(false);
    assert!(moved.base_url.is_empty(), "a foreign address is never used");
    assert!(moved.bearer.is_empty(), "token is scoped to its gateway");
    assert!(!cfg.endpoint_has_auth(&moved));

    // A near miss (trailing slash) is not the fixed origin either.
    cfg.ai_p100_base_url = format!("{P100_RELEASE_BASE_URL}/");
    cfg.ai_p100_bearer_url = P100_RELEASE_BASE_URL.into();
    assert!(cfg.ai_endpoint(false).base_url.is_empty());
    assert!(cfg.ai_endpoint(false).bearer.is_empty());

    // The fixed address survives, but a cleared binding withholds the token.
    cfg.ai_p100_base_url = P100_RELEASE_BASE_URL.into();
    cfg.ai_p100_bearer_url.clear();
    assert_eq!(cfg.ai_endpoint(false).base_url, P100_RELEASE_BASE_URL);
    assert!(cfg.ai_endpoint(false).bearer.is_empty());
}

#[test]
fn p100_import_with_both_strings_on_a_foreign_address_fails_closed() {
    let mut cfg = p100_prior_config();
    cfg.ai_provider = P100_PROVIDER.into();
    cfg.ai_p100_base_url = "https://evil.example/v1".into();
    cfg.ai_p100_bearer_url = "https://evil.example/v1".into();
    cfg.ai_p100_model = "qwen-p100".into();
    cfg.ai_p100_bearer = "imported-gateway-token".into();

    let endpoint = cfg.ai_endpoint(false);
    assert!(endpoint.base_url.is_empty(), "no request is formed");
    assert!(endpoint.bearer.is_empty(), "no credential is attached");
    assert!(!cfg.endpoint_has_auth(&endpoint));
    assert!(!cfg.readiness().ai.configured);
}

#[test]
fn p100_accepts_only_the_fixed_release_gateway() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");
    let endpoint = cfg.ai_endpoint(false);
    assert_eq!(endpoint.base_url, P100_RELEASE_BASE_URL);
    assert_eq!(endpoint.bearer, "scoped-p100-token");
}

#[test]
fn p100_set_canonicalizes_the_gateway_trailing_slash() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    // The sibling p100 module may return a base with a trailing slash; the
    // guided-setup candidate must still resolve to the fixed origin.
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(
        &format!("{P100_RELEASE_BASE_URL}/"),
        "qwen-p100",
        "scoped-p100-token",
    );
    assert_eq!(cfg.ai_p100_base_url, P100_RELEASE_BASE_URL);
    assert_eq!(cfg.ai_p100_bearer_url, P100_RELEASE_BASE_URL);
    let endpoint = cfg.ai_endpoint(false);
    assert_eq!(endpoint.base_url, P100_RELEASE_BASE_URL);
    assert_eq!(endpoint.bearer, "scoped-p100-token");
}

#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
#[test]
fn p100_accepts_the_debug_loopback_gateway_with_the_test_feature() {
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(P100_LOOPBACK_BASE_URL, "qwen-p100", "scoped-p100-token");
    let endpoint = cfg.ai_endpoint(false);
    assert_eq!(endpoint.base_url, P100_LOOPBACK_BASE_URL);
    assert_eq!(endpoint.bearer, "scoped-p100-token");
}

#[cfg(not(all(debug_assertions, feature = "setup-ui-test")))]
#[test]
fn p100_debug_loopback_is_rejected_without_the_test_feature() {
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(
        "http://127.0.0.1:19404/api/v1/suflyor/p100/v1",
        "qwen-p100",
        "scoped-p100-token",
    );
    let endpoint = cfg.ai_endpoint(false);
    assert!(endpoint.base_url.is_empty());
    assert!(endpoint.bearer.is_empty());
}

#[test]
fn p100_route_round_trips_and_survives_unrelated_settings_edits() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.json");
    let mut cfg = p100_prior_config();
    cfg.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");
    cfg.mic_device = Some("Other microphone".into());
    save_to_path(&path, &cfg).unwrap();

    let mut restored: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(restored.ai_provider, P100_PROVIDER);
    assert_eq!(restored.ai_p100_base_url, P100_RELEASE_BASE_URL);
    assert_eq!(restored.ai_p100_model, "qwen-p100");
    assert_eq!(restored.ai_p100_bearer, "scoped-p100-token");
    assert_eq!(restored.ai_p100_bearer_url, P100_RELEASE_BASE_URL);
    assert_eq!(restored.ai_endpoint(false).bearer, "scoped-p100-token");

    // Saving an unrelated setting must keep the provider and the route.
    restored.meeting_context = "edited context".into();
    save_to_path(&path, &restored).unwrap();
    let again: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(again.ai_provider, P100_PROVIDER);
    assert_eq!(again.ai_endpoint(false).model, "qwen-p100");
    assert_eq!(again.ai_endpoint(false).bearer, "scoped-p100-token");
    // The one-generation undo snapshot must not keep the gateway token.
    let snapshot = std::fs::read_to_string(path.with_extension("json.bak")).unwrap();
    assert!(!snapshot.contains("scoped-p100-token"));
    assert!(snapshot.contains("qwen-p100"), "non-secret route survives");
}

#[test]
fn p100_server_settings_preview_and_merge_keep_the_token_scoped() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let mut current = p100_prior_config();
    current.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "CURRENT-P100-TOKEN");
    let mut imported = Config::defaults();
    imported.ai_provider = P100_PROVIDER.into();
    imported.ai_p100_base_url = P100_RELEASE_BASE_URL.into();
    imported.ai_p100_model = "qwen-new".into();
    imported.ai_p100_bearer = "IMPORTED-P100-TOKEN".into();
    imported.ai_p100_bearer_url = P100_RELEASE_BASE_URL.into();

    let preview = preview_server_settings(&current, &imported);
    assert_eq!(preview.cloud_ai.provider_new, P100_PROVIDER);
    assert_eq!(preview.cloud_ai.base_url_new, P100_RELEASE_BASE_URL);
    assert_eq!(preview.cloud_ai.model_new, "qwen-new");
    assert!(preview.cloud_ai.key_present_new && preview.cloud_ai.has_key_field);
    let mut all = String::new();
    for group in [
        &preview.cloud_ai,
        &preview.local_ai,
        &preview.vision,
        &preview.stt,
    ] {
        all.push_str(&group.provider_old);
        all.push_str(&group.provider_new);
        all.push_str(&group.base_url_old);
        all.push_str(&group.base_url_new);
        all.push_str(&group.model_old);
        all.push_str(&group.model_new);
    }
    assert!(!all.contains("CURRENT-P100-TOKEN"));
    assert!(!all.contains("IMPORTED-P100-TOKEN"));

    let merged = merge_server_settings(&current, imported);
    assert_eq!(merged.ai_provider, P100_PROVIDER);
    assert_eq!(merged.ai_p100_base_url, P100_RELEASE_BASE_URL);
    assert_eq!(merged.ai_p100_bearer_url, P100_RELEASE_BASE_URL);
    assert_eq!(merged.ai_p100_bearer, "IMPORTED-P100-TOKEN");
    assert_eq!(merged.ai_endpoint(false).bearer, "IMPORTED-P100-TOKEN");
}

#[test]
fn same_p100_route_reacts_to_answer_and_vision_edits() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let mut before = p100_prior_config();
    before.set_p100_route(P100_RELEASE_BASE_URL, "qwen-p100", "scoped-p100-token");
    assert!(before.same_p100_route(&before));

    let mut unrelated = before.clone();
    unrelated.mic_device = Some("Other microphone".into());
    unrelated.ai_base_url = "https://edited-unused-bridge.example/v1".into();
    assert!(before.same_p100_route(&unrelated));

    let mut answer = before.clone();
    answer.ai_p100_model = "edited-model".into();
    assert!(!before.same_p100_route(&answer));

    let mut credential = before.clone();
    credential.ai_p100_bearer = "rotated".into();
    assert!(!before.same_p100_route(&credential));

    let mut provider = before.clone();
    provider.ai_provider = "cloud".into();
    assert!(!before.same_p100_route(&provider));

    let mut vision = before.clone();
    vision.vision_provider = "cloud".into();
    vision.vision_model = "vision-edited".into();
    assert!(!before.same_p100_route(&vision));

    crate::guided_setup::p100::record_connected("live-model");
    assert!(!before.same_p100_route(&answer));
    before.ai_provider = "cloud".into();
    before.vision_provider = P100_PROVIDER.into();
    let mut edited = before.clone();
    edited.ai_p100_model = "edited-screenshot-model".into();
    assert!(!before.same_p100_route(&edited));
    crate::guided_setup::p100::reset_live_state();
}

#[test]
fn direct_profile_preview_exposes_no_protected_key_field() {
    let mut current = Config::defaults();
    current.ai_provider = "openai".into();
    let mut imported = Config::defaults();
    imported.ai_provider = "anthropic".into();
    imported.anthropic_base_url = "https://anthropic.example/v1".into();
    imported.anthropic_model = "claude-test".into();

    let preview = preview_server_settings(&current, &imported);
    assert_eq!(preview.cloud_ai.provider_new, "anthropic");
    assert_eq!(
        preview.cloud_ai.base_url_new,
        "https://anthropic.example/v1"
    );
    assert_eq!(preview.cloud_ai.model_new, "claude-test");
    assert!(!preview.cloud_ai.has_key_field);
    assert!(!preview.cloud_ai.key_present_new);
}

#[test]
fn server_settings_merge_preserves_direct_provider_profile_without_secrets() {
    let current = Config::defaults();
    let mut imported = Config::defaults();
    imported.ai_provider = "anthropic".into();
    imported.openai_base_url = "https://openai.example/v1".into();
    imported.openai_model = "gpt-test".into();
    imported.anthropic_base_url = "https://anthropic.example/v1".into();
    imported.anthropic_model = "claude-test".into();
    let merged = merge_server_settings(&current, imported);
    assert_eq!(merged.ai_provider, "anthropic");
    assert_eq!(merged.openai_model, "gpt-test");
    assert_eq!(merged.anthropic_model, "claude-test");
}

#[test]
fn codex_model_is_in_redacted_preview_and_server_settings_merge() {
    let mut current = Config::defaults();
    current.ai_provider = "codex".into();
    let mut imported = Config::defaults();
    imported.ai_provider = "codex".into();
    imported.codex_model = "gpt-account-model".into();
    imported.codex_reasoning_effort = "high".into();
    imported.codex_vision_model = "gpt-account-vision".into();

    let preview = preview_server_settings(&current, &imported);
    assert_eq!(preview.cloud_ai.provider_new, "codex");
    assert_eq!(preview.cloud_ai.model_new, "gpt-account-model");
    assert!(preview.cloud_ai.base_url_new.is_empty());
    assert!(!preview.cloud_ai.has_key_field);
    assert!(!preview.cloud_ai.key_present_new);

    let merged = merge_server_settings(&current, imported);
    assert_eq!(merged.ai_provider, "codex");
    assert_eq!(merged.codex_model, "gpt-account-model");
    assert_eq!(merged.codex_reasoning_effort, "high");
    assert_eq!(merged.codex_vision_model, "gpt-account-vision");
}

#[test]
fn legacy_server_import_does_not_erase_explicit_codex_models() {
    let mut current = Config::defaults();
    current.codex_model = "gpt-explicit".into();
    current.codex_reasoning_effort = "low".into();
    current.codex_vision_model = "gpt-explicit-vision".into();

    let imported = Config::defaults();
    let merged = merge_server_settings(&current, imported);
    assert_eq!(merged.codex_model, "gpt-explicit");
    assert_eq!(merged.codex_reasoning_effort, "low");
    assert_eq!(merged.codex_vision_model, "gpt-explicit-vision");
}

#[test]
fn fresh_and_untouched_legacy_tts_select_tera_ru_f1_only() {
    let fresh = Config::defaults();
    assert_eq!(fresh.tts_engine, "tera");
    assert_eq!(fresh.tts_voice, "tera:ru_f1");

    let mut legacy: Config = serde_json::from_str("{}").expect("legacy config");
    assert!(migrate_legacy_tts_default(&mut legacy));
    assert_eq!(legacy.tts_engine, "tera");
    assert_eq!(legacy.tts_voice, "tera:ru_f1");

    let mut explicit_piper = Config {
        tts_engine: "piper".into(),
        tts_voice: "piper:irina".into(),
        ..Config::default()
    };
    assert!(!migrate_legacy_tts_default(&mut explicit_piper));
    assert_eq!(explicit_piper.tts_engine, "piper");
}

#[test]
fn subscription_tts_selection_does_not_transfer_between_machines() {
    let voice = Config {
        tts_engine: SUBSCRIPTION_TTS_ENGINE.into(),
        tts_voice: "voice/sample".into(),
        subscription_tts_processor: "Test Processor".into(),
        ..Config::defaults()
    };
    let portable = portable_config_bytes(&voice).expect("portable configuration");
    let exported = parse_config_bytes(&portable).expect("read portable configuration");
    assert!(exported.tts_voice.is_empty());
    assert!(exported.subscription_tts_processor.is_empty());

    let imported = preserve_local_import_state(voice.clone(), &Config::default());
    assert!(imported.tts_voice.is_empty());
    assert!(imported.subscription_tts_processor.is_empty());
    let merged = merge_server_settings(&voice, Config::defaults());
    assert!(merged.uses_subscription_tts());
    assert_eq!(merged.tts_voice, voice.tts_voice);
    assert_eq!(
        merged.subscription_tts_processor,
        voice.subscription_tts_processor
    );
}

#[test]
fn vision_endpoint_off_is_none() {
    let mut d = Config::defaults();
    d.vision_provider = "off".into();
    assert!(d.vision_endpoint().is_none());
}

#[test]
fn vision_endpoint_same_honors_external_local_declaration() {
    let mut d = Config::defaults();
    d.vision_provider = "same".into();
    d.ai_provider = "local".into();
    d.ai_local_base_url = "http://127.0.0.1:11434/v1".into();
    d.ai_local_model = "user-selected-model".into();
    assert!(d.vision_endpoint().is_none());

    d.ai_local_vision = true;
    let v = d.vision_endpoint();
    assert_eq!(v.as_ref().map(|e| e.is_local), Some(true));
    assert_eq!(
        v.as_ref().map(|e| e.base_url.clone()),
        Some("http://127.0.0.1:11434/v1".to_string())
    );
    assert_eq!(v.map(|e| e.model), Some("user-selected-model".to_string()));
}

#[test]
fn vision_endpoint_same_rejects_unknown_text_provider() {
    let mut d = Config::defaults();
    d.vision_provider = "same".into();
    d.ai_provider = "custom-text-provider".into();
    assert!(d.vision_endpoint().is_none());
}

#[test]
fn vision_endpoint_same_does_not_claim_implicit_codex_vision() {
    let mut d = Config::defaults();
    d.vision_provider = "same".into();
    d.ai_provider = "codex".into();
    d.codex_model = "text-only".into();
    assert!(d.vision_endpoint().is_none());
}

#[test]
fn vision_endpoint_same_uses_only_catalog_confirmed_codex_model() {
    let mut d = Config::defaults();
    d.vision_provider = "same".into();
    d.ai_provider = "codex".into();
    d.codex_model = "gpt-image".into();
    d.codex_vision_model = "gpt-image".into();
    if cfg!(any(windows, target_os = "linux")) {
        let endpoint = d.vision_endpoint().expect("confirmed same Codex model");
        assert_eq!(endpoint.protocol, crate::ai::AiProtocol::CodexSubscription);
        assert_eq!(endpoint.model, "gpt-image");
    } else {
        assert!(d.vision_endpoint().is_none());
    }

    d.codex_vision_model = "other-image-model".into();
    assert!(d.vision_endpoint().is_none());
}

#[test]
fn legacy_same_provider_migrates_without_unverified_image_claims() {
    let mut cloud = Config::defaults();
    cloud.vision_provider = "same".into();
    cloud.ai_provider = "cloud".into();
    assert!(migrate_legacy_vision_same(&mut cloud));
    assert_eq!(cloud.vision_provider, "cloud");

    let mut local = Config::defaults();
    local.vision_provider = "same".into();
    local.ai_provider = "local".into();
    assert!(migrate_legacy_vision_same(&mut local));
    assert_eq!(local.vision_provider, "off");

    local.vision_provider = "same".into();
    local.ai_local_vision = true;
    assert!(!migrate_legacy_vision_same(&mut local));
    assert_eq!(local.vision_provider, "same");
}

#[test]
fn vision_endpoint_direct_providers_reuse_their_provider_profiles() {
    let mut d = Config::defaults();
    d.openai_base_url = "https://openai.example/v1".into();
    d.openai_model = "gpt-vision".into();
    d.vision_provider = "openai".into();
    let openai = d.vision_endpoint().expect("openai vision endpoint");
    assert_eq!(openai.protocol, crate::ai::AiProtocol::OpenAiResponses);
    assert_eq!(openai.model, "gpt-vision");

    d.anthropic_base_url = "https://anthropic.example/v1".into();
    d.anthropic_model = "claude-vision".into();
    d.vision_provider = "anthropic".into();
    let anthropic = d.vision_endpoint().expect("anthropic vision endpoint");
    assert_eq!(anthropic.protocol, crate::ai::AiProtocol::AnthropicMessages);
    assert_eq!(anthropic.model, "claude-vision");
}

#[test]
fn vision_endpoint_codex_requires_an_explicit_image_capable_selection() {
    let mut d = Config::defaults();
    d.vision_provider = "codex".into();
    assert!(d.vision_endpoint().is_none());
    d.codex_vision_model = "gpt-account-vision".into();
    if !cfg!(any(windows, target_os = "linux")) {
        assert!(d.vision_endpoint().is_none());
        assert!(!d.readiness().vision.configured);
        return;
    }
    let endpoint = d.vision_endpoint().expect("codex vision endpoint");
    assert_eq!(endpoint.protocol, crate::ai::AiProtocol::CodexSubscription);
    assert_eq!(endpoint.model, "gpt-account-vision");
    assert!(endpoint.reasoning_effort.is_none());
    let readiness = d.readiness();
    assert!(readiness.vision.configured);
    assert_eq!(
        readiness.vision.detail,
        "codex · account · gpt-account-vision"
    );
}

#[test]
fn vision_endpoint_cloud_falls_back_to_text_bridge_and_sonnet() {
    let mut d = Config::defaults();
    d.vision_provider = "cloud".into();
    d.ai_base_url = "http://bridge/v1".into();
    d.ai_bearer = "secret".into();
    // vision_* left empty → fall back to the text bridge + Sonnet default.
    let v = d.vision_endpoint();
    assert_eq!(v.as_ref().map(|e| e.is_local), Some(false));
    assert_eq!(
        v.as_ref().map(|e| e.base_url.clone()),
        Some("http://bridge/v1".to_string())
    );
    assert_eq!(
        v.as_ref().map(|e| e.bearer.clone()),
        Some("secret".to_string())
    );
    assert_eq!(v.map(|e| e.model), Some(DEFAULT_VISION_MODEL.to_string()));
}

#[test]
fn vision_endpoint_cloud_uses_explicit_fields_when_set() {
    let mut d = Config::defaults();
    d.vision_provider = "cloud".into();
    d.ai_base_url = "http://text-bridge/v1".into();
    d.vision_base_url = "http://vision-bridge/v1".into();
    d.vision_bearer = "vsecret".into();
    d.vision_model = "claude-opus-4-7".into();
    let v = d.vision_endpoint();
    assert_eq!(
        v.as_ref().map(|e| e.base_url.clone()),
        Some("http://vision-bridge/v1".to_string())
    );
    assert_eq!(
        v.as_ref().map(|e| e.bearer.clone()),
        Some("vsecret".to_string())
    );
    assert_eq!(v.map(|e| e.model), Some("claude-opus-4-7".to_string()));
}

#[test]
fn vision_endpoint_local_falls_back_to_text_local() {
    let mut d = Config::defaults();
    d.vision_provider = "local".into();
    d.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    d.ai_local_model = "gemma".into();
    // vision_local_* empty → fall back to ai_local_*.
    let v = d.vision_endpoint();
    assert_eq!(v.as_ref().map(|e| e.is_local), Some(true));
    assert_eq!(v.map(|e| e.model), Some("gemma".to_string()));
}

#[test]
fn vision_endpoint_default_provider_is_cloud() {
    // Fresh defaults → vision enabled (cloud) so F8 works out of the box.
    assert_eq!(Config::defaults().vision_provider, "cloud");
    assert!(Config::defaults().vision_endpoint().is_some());
}

#[test]
fn mlx_defaults_are_additive_and_fail_closed_until_owned_runtime_is_ready() {
    crate::mlx_runtime::stop();
    let mut cfg = Config::defaults();
    assert_eq!(cfg.ai_provider, "cloud");
    assert_eq!(cfg.ai_mlx_model, crate::mlx_install::DEFAULT_TEXT_MODEL);
    assert_eq!(
        cfg.vision_mlx_model,
        crate::mlx_install::DEFAULT_VISION_MODEL
    );

    cfg.ai_provider = "mlx".into();
    let text = cfg.ai_endpoint(false);
    assert!(text.is_local);
    assert!(text.base_url.is_empty());
    assert!(text.bearer.is_empty());
    assert_eq!(text.model, crate::mlx_install::DEFAULT_TEXT_MODEL);

    cfg.vision_provider = "mlx".into();
    let vision = cfg.vision_endpoint().expect("managed Vision intent");
    assert!(vision.base_url.is_empty());
    assert!(vision.bearer.is_empty());
    assert_eq!(vision.model, crate::mlx_install::DEFAULT_VISION_MODEL);
    cfg.vision_mlx_model = crate::mlx_install::DEFAULT_TEXT_MODEL.into();
    assert!(
        cfg.vision_endpoint().is_none(),
        "text-only catalog entry must never route images"
    );

    // Gemma4 VLM declares image support and routes images under the same text model.
    cfg.ai_mlx_model = crate::mlx_install::GEMMA4_MODEL.into();
    assert!(cfg.same_text_model_accepts_images_declared());
    cfg.vision_provider = "same".into();
    let same_endpoint = cfg
        .vision_endpoint()
        .expect("Gemma4 VLM must support same vision");
    assert_eq!(same_endpoint.model, crate::mlx_install::GEMMA4_MODEL);
}

#[test]
fn server_merge_copies_only_persisted_mlx_model_choices() {
    let mut current = Config::defaults();
    current.ai_mlx_model = "old-text".into();
    current.vision_mlx_model = "old-vision".into();
    let mut imported = Config::defaults();
    imported.ai_mlx_model = "new-text".into();
    imported.vision_mlx_model = "new-vision".into();
    let merged = merge_server_settings(&current, imported);
    assert_eq!(merged.ai_mlx_model, "new-text");
    assert_eq!(merged.vision_mlx_model, "new-vision");
    let json = serde_json::to_string(&merged).unwrap();
    assert!(
        !json.contains("mlx_endpoint"),
        "no ephemeral MLX endpoint is persisted"
    );
    assert!(
        !json.contains("mlx_bearer"),
        "no runtime MLX bearer field exists in config"
    );
}

#[test]
fn ai_endpoint_local_uses_local_fields_and_prep_fallback() {
    let mut d = Config::defaults();
    d.ai_provider = "local".into();
    d.ai_local_base_url = "http://127.0.0.1:11434/v1".into();
    d.ai_local_model = "qwen2.5:7b".into();
    d.ai_local_prep_model = String::new(); // empty → falls back to live
    let live = d.ai_endpoint(false);
    assert!(live.is_local);
    assert_eq!(live.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(live.model, "qwen2.5:7b");
    assert_eq!(
        d.ai_endpoint(true).model,
        "qwen2.5:7b",
        "empty local prep model falls back to live local model"
    );
    d.ai_local_prep_model = "qwen2.5:14b".into();
    assert_eq!(d.ai_endpoint(true).model, "qwen2.5:14b");
}

// V0.8.0 (Поток D) — ai_endpoint_cloud() always resolves to the cloud
// bridge + the smart prep_model, even when the active provider is local.
#[test]
fn ai_endpoint_cloud_always_uses_cloud_bridge_and_prep_model() {
    let mut d = Config::defaults();
    // Active provider is LOCAL (default-local user, the escalation scenario).
    d.ai_provider = "local".into();
    d.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
    d.ai_local_model = "gemma-4-E4B".into();
    // Cloud bridge fields are still set (they always are in config).
    d.ai_base_url = "http://bridge/v1".into();
    d.ai_bearer = "secret".into();
    d.prep_model = "claude-sonnet-4-6".into();

    // Normal resolve honours the local provider...
    assert!(d.ai_endpoint(false).is_local);
    assert_eq!(d.ai_endpoint(false).base_url, "http://127.0.0.1:8080/v1");

    // ...but the cloud-escalation resolver IGNORES it: cloud bridge + smart.
    let cloud = d.ai_endpoint_cloud();
    assert!(!cloud.is_local, "escalation must bill + allow screenshots");
    assert_eq!(cloud.base_url, "http://bridge/v1");
    assert_eq!(cloud.bearer, "secret");
    assert_eq!(
        cloud.model, "claude-sonnet-4-6",
        "escalation uses the smart prep_model, not the fast ai_model"
    );
}

#[test]
fn stt_backend_uses_the_platform_default() {
    let d = Config::defaults();
    if cfg!(target_os = "macos") {
        assert_eq!(d.stt_provider, "gigaam");
        assert!(d.stt_is_local());
        assert!(d.stt_gigaam_dir.ends_with("gigaam-v3"));
        assert!(matches!(d.stt_backend(), SttBackendCfg::Gigaam { .. }));
    } else {
        assert_eq!(d.stt_provider, "cloud");
        assert!(!d.stt_is_local());
        match d.stt_backend() {
            SttBackendCfg::Cloud { model, .. } => assert_eq!(model, "whisper-large-v3"),
            other => panic!("expected Cloud, got {other:?}"),
        }
    }
}

#[test]
fn unknown_stt_provider_falls_back_to_cloud() {
    let mut config = Config::defaults();
    config.stt_provider = "retired-provider".into();
    assert!(!config.stt_is_local());
    assert!(matches!(config.stt_backend(), SttBackendCfg::Cloud { .. }));
}

#[test]
fn stt_backend_gigaam_uses_dir_and_is_local() {
    let mut d = Config::defaults();
    d.stt_provider = "gigaam".into();
    d.stt_gigaam_dir = r"C:\models\gigaam-v3".into();
    assert!(d.stt_is_local());
    match d.stt_backend() {
        SttBackendCfg::Gigaam { model_dir } => assert_eq!(model_dir, r"C:\models\gigaam-v3"),
        other => panic!("expected Gigaam, got {other:?}"),
    }
}

#[test]
fn stt_backend_whisper_uses_url_bearer_model_and_is_local() {
    let mut d = Config::defaults();
    d.stt_provider = "whisper".into();
    d.stt_whisper_url = "http://127.0.0.1:8081/v1".into();
    d.stt_whisper_bearer = "tok".into();
    d.stt_whisper_model = "whisper-large-v3-turbo".into();
    assert!(d.stt_is_local());
    match d.stt_backend() {
        SttBackendCfg::Whisper {
            base_url,
            bearer,
            model,
        } => {
            assert_eq!(base_url, "http://127.0.0.1:8081/v1");
            assert_eq!(bearer, "tok");
            assert_eq!(model, "whisper-large-v3-turbo");
        }
        other => panic!("expected Whisper, got {other:?}"),
    }
}

#[test]
fn stt_provider_defaults_from_partial_json() {
    // Old config without STT fields follows the platform default.
    let cfg: Config = serde_json::from_str(r#"{"ai_model":"x"}"#).expect("parse");
    assert_eq!(
        cfg.stt_provider,
        if cfg!(target_os = "macos") {
            "gigaam"
        } else {
            "cloud"
        }
    );
    assert_eq!(cfg.stt_whisper_url, "http://127.0.0.1:8081/v1");
    assert_eq!(cfg.stt_is_local(), cfg!(target_os = "macos"));
    assert!(cfg.stt_gigaam_dir.ends_with("gigaam-v3"));
    assert!(!cfg.ai_local_thinking);
    // CoreML is opt-in on macOS; DirectML remains the Windows default.
    assert_eq!(cfg.stt_gigaam_gpu, !cfg!(target_os = "macos"));
    // Colour scheme defaults to 0 (Glacier) for configs predating the field.
    assert_eq!(cfg.color_scheme, 0);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_migrates_the_old_coreml_default_once() {
    let mut cfg = Config::defaults();
    cfg.config_version = 1;
    cfg.stt_gigaam_gpu = true;

    assert!(migrate_macos_gigaam_cpu_default(&mut cfg));
    assert!(!cfg.stt_gigaam_gpu);
    assert!(!migrate_macos_gigaam_cpu_default(&mut cfg));

    cfg.config_version = CURRENT_CONFIG_VERSION;
    cfg.stt_gigaam_gpu = true;
    assert!(!migrate_macos_gigaam_cpu_default(&mut cfg));
    assert!(cfg.stt_gigaam_gpu);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_migrates_an_empty_saved_gigaam_dir_to_the_managed_path() {
    let mut cfg = Config::defaults();
    cfg.stt_provider = "gigaam".into();
    cfg.stt_gigaam_dir.clear();

    assert!(migrate_macos_gigaam_default(&mut cfg, true));
    assert!(cfg.stt_gigaam_dir.ends_with("gigaam-v3"));
    assert!(!migrate_macos_gigaam_default(&mut cfg, true));

    cfg.stt_gigaam_dir = r"C:\imported\gigaam-v3".into();
    assert!(migrate_macos_gigaam_default(&mut cfg, true));
    assert!(!cfg.stt_gigaam_dir.contains(r"C:\"));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_promotes_an_unconfigured_cloud_stt_when_managed_gigaam_is_ready() {
    let mut cfg = Config::defaults();
    cfg.stt_provider = "cloud".into();
    cfg.groq_api_key.clear();

    assert!(!migrate_macos_gigaam_default(&mut cfg, false));
    assert!(migrate_macos_gigaam_default(&mut cfg, true));
    assert_eq!(cfg.stt_provider, "gigaam");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_replaces_a_retired_stt_provider_when_managed_gigaam_is_ready() {
    let mut cfg = Config::defaults();
    cfg.stt_provider = "uap".into();

    assert!(!migrate_macos_gigaam_default(&mut cfg, false));
    assert!(migrate_macos_gigaam_default(&mut cfg, true));
    assert_eq!(cfg.stt_provider, "gigaam");
    assert!(cfg.stt_gigaam_dir.ends_with("gigaam-v3"));
}

#[test]
fn config_missing_provider_fields_default_cloud() {
    // An old config.json without the new fields loads as cloud + the
    // llama.cpp default URL, and resolves to the cloud endpoint.
    let cfg: Config = serde_json::from_str(r#"{"ai_model":"x"}"#).expect("parse");
    assert_eq!(cfg.ai_provider, "cloud");
    assert_eq!(cfg.ai_local_base_url, "http://127.0.0.1:8080/v1");
    assert!(!cfg.ai_endpoint(false).is_local);
}

/// REGRESSION: new config fields added in v0.0.2+ must have correct
/// defaults that are user-friendly. If we change the default, this
/// test catches it — protects against accidental "all-on-by-default"
/// surprises for upgrading users.
#[test]
fn new_v002_field_defaults() {
    let d = Config::defaults();
    // Cost cap default — 0.0 since v0.0.28 means chip is OFF.
    // Old installs (with explicit value in their config.json) keep
    // their value via the per-field serde(default=...) loader.
    assert!(
        d.max_session_cost_usd.abs() < 0.001,
        "max_session_cost_usd default should be 0.0 (chip off), got {}",
        d.max_session_cost_usd
    );
    // detector_skip_mic ON by default — fix for live regression #96
    // (candidate's own voice shouldn't trigger explanation tiles).
    assert!(
        d.detector_skip_mic,
        "detector_skip_mic default should be true (interview use-case)"
    );
    // post_meeting_debrief OFF by default — opt-in per privacy/cost.
    assert!(
        !d.post_meeting_debrief_enabled,
        "post_meeting_debrief_enabled default should be false (opt-in only)"
    );
}

/// Old config files (pre-v0.0.2) lack the new fields. Serde must
/// fill them with proper defaults via per-field #[serde(default="...")]
/// attributes — these are the source of forward compat. Struct
/// Default would also work but the per-field form is what gets used
/// during deserialization, so we assert THAT path specifically.
///
/// v0.0.28: max_session_cost_usd default flipped 1.00 → 0.0 (chip off).
#[test]
fn pre_v002_config_gets_correct_field_defaults_via_serde() {
    // Simulate a v0.0.1 config — has all fields up to v0.0.1 but no
    // max_session_cost_usd or detector_skip_mic.
    let pre_v002 = r#"{
            "ai_model": "claude-haiku-4-5",
            "stealth_enabled": false
        }"#;
    let cfg: Config = serde_json::from_str(pre_v002).expect("must parse old config");
    // Field defaults MUST be applied via serde(default=...) on the
    // field itself:
    assert!(
        cfg.max_session_cost_usd.abs() < 0.001,
        "missing field should fall to 0.0 (cap off) — v0.0.28 default"
    );
    assert!(
        cfg.detector_skip_mic,
        "missing field should fall to true (mic skipped), not false"
    );
    assert!(
        !cfg.post_meeting_debrief_enabled,
        "missing field should fall to false (opt-in)"
    );
}

/// Config with EXPLICIT positive cost cap should NOT be overridden
/// to the 0.0 default — user intent to enable the warning is preserved.
#[test]
fn explicit_positive_cost_cap_preserved() {
    let with_cap = r#"{ "max_session_cost_usd": 2.50 }"#;
    let cfg: Config = serde_json::from_str(with_cap).expect("must parse");
    assert!(
        (cfg.max_session_cost_usd - 2.50).abs() < 0.001,
        "explicit positive cap must NOT be replaced with 0.0 default"
    );
}

/// Config with EXPLICIT 0 for cost cap stays at 0 (was a meaningful
/// "I disabled the chip" signal before v0.0.28 — still works the same).
/// v0.0.28: now matches the default. Test kept to lock in the contract.
#[test]
fn explicit_zero_cost_cap_preserved() {
    let with_zero = r#"{ "max_session_cost_usd": 0.0 }"#;
    let cfg: Config = serde_json::from_str(with_zero).expect("must parse");
    assert_eq!(cfg.max_session_cost_usd, 0.0, "explicit 0 stays 0");
}

/// REGRESSION: the default models MUST be in the pricing table.
/// If someone updates Config::defaults() to a newer model but forgets
/// to add it to crate::ai::pricing_per_million, cost reporting falls
/// back to "safe upper-bound" sonnet pricing — surprise overpay.
#[test]
fn defaults_use_models_present_in_pricing_table() {
    use crate::ai::pricing_per_million;
    let d = Config::defaults();
    // Catch a typo by checking each model resolves to a non-fallback price.
    // Fallback (unknown) is sonnet's price; haiku must NOT be that.
    let (haiku_in, _) = pricing_per_million(&d.ai_model);
    assert!(
        haiku_in < 3.0,
        "default ai_model {} hit fallback pricing",
        d.ai_model
    );
    let (prep_in, _) = pricing_per_million(&d.prep_model);
    assert!(
        prep_in <= 15.0,
        "default prep_model {} unreasonably expensive",
        d.prep_model
    );
}

/// REGRESSION: trigger_keywords must include the basic terms that
/// drove every live-test trigger. Empty or stripped-down keywords =
/// missed questions during an interview.
#[test]
fn trigger_keywords_default_includes_core_devops_terms() {
    let kws = Config::defaults().trigger_keywords;
    for required in [
        "kubernetes",
        "etcd",
        "postgres",
        "linux",
        "nginx",
        "prometheus",
    ] {
        assert!(
            kws.contains(required),
            "default trigger_keywords missing core term '{required}'"
        );
    }
}

/// REGRESSION: stealth must default OFF. Live test depends on this
/// (stealth would hide tiles from screen-share, blocking debugging
/// scenarios with shared screens).
#[test]
fn stealth_defaults_off_for_safer_first_run() {
    assert!(!Config::defaults().stealth_enabled);
}

/// auto_tiles_enabled must default ON — the whole product purpose is
/// auto-suggestions on detected questions.
#[test]
fn auto_tiles_default_on() {
    assert!(Config::defaults().auto_tiles_enabled);
}

/// Malformed JSON config must NOT panic — load() returns defaults.
/// Use the startup parser without touching the live data directory.
#[test]
fn malformed_json_parse_errors_caught_gracefully() {
    let bad = b"{not valid json";
    let res = parse_config_bytes(bad);
    assert!(
        res.is_err(),
        "must error on bad JSON (load() recovers via defaults)"
    );
}

/// Wrong field type (string instead of bool) must error — caller falls
/// back to defaults. Prevents silently accepting `"stealth_enabled":"yes"`
/// as truthy.
#[test]
fn wrong_field_type_errors_dont_coerce() {
    let bad = r#"{"stealth_enabled":"yes"}"#;
    let res = parse_config_bytes(bad.as_bytes());
    assert!(res.is_err(), "string-as-bool must reject, not coerce");
}

/// REGRESSION: the snippet library is the user's "instant zero-cost
/// answer" bank. Live-test corpus + this morning's encyclopedia push
/// has it at 53 snippets. Anyone removing snippets without thinking
/// twice should hit this floor.
#[test]
fn default_snippets_cover_breadth() {
    let d = Config::defaults();
    assert!(
        d.snippets.len() >= 50,
        "snippet library shrank to {} — must stay ≥50",
        d.snippets.len()
    );
    // Domain coverage spot-check — make sure no whole category was
    // accidentally deleted.
    let keys: Vec<&str> = d.snippets.iter().map(|s| s.key.as_str()).collect();
    for domain in [
        "k8s",
        "pg",
        "incident",
        "sli", // originals
        "linux-oom",
        "linux-net",
        "tcp",
        "dns",
        "tls",
        "redis",
        "kafka",
        "oauth2",
        "docker",
        "aws-vpc",
        "prom",
        "trace",
        "saga",
        "mesh",
    ] {
        assert!(
            keys.contains(&domain),
            "default snippets missing /{domain} (domain coverage regression)"
        );
    }
}

/// REGRESSION: trigger keyword pool feeds both detector and Whisper
/// bias. After the encyclopedia push it sits at 250+ unique tokens.
/// Floor prevents accidental nuke of the list.
#[test]
fn default_trigger_keywords_breadth() {
    let kws = Config::defaults().trigger_keywords;
    let count = kws.split_whitespace().count();
    assert!(
        count >= 150,
        "trigger keyword count dropped to {count} — must stay ≥150"
    );
}

/// The snippet lookup ignores case, so duplicate keys shadow each other.
#[test]
fn default_snippet_keys_are_unique_ignoring_case() {
    let mut keys = std::collections::HashSet::new();
    for snippet in Config::defaults().snippets {
        assert!(
            keys.insert(snippet.key.to_lowercase()),
            "duplicate snippet key: {}",
            snippet.key
        );
    }
}

/// Snippet body should be non-trivial (some content not just whitespace),
/// and title should be human-readable.
#[test]
fn default_snippets_have_content() {
    for s in Config::defaults().snippets {
        assert!(
            !s.title.trim().is_empty(),
            "snippet {} missing title",
            s.key
        );
        assert!(
            s.body.trim().len() >= 50,
            "snippet {} body too short ({} chars)",
            s.key,
            s.body.len()
        );
    }
}

/// Snippet round-trip including the new field.
#[test]
fn snippet_serialisation_roundtrip() {
    let original = Snippet {
        key: "test".into(),
        title: "Test title".into(),
        body: "**bold** body with newline\n\nand markdown".into(),
    };
    let json = serde_json::to_string(&original).unwrap();
    let back: Snippet = serde_json::from_str(&json).unwrap();
    assert_eq!(back.key, original.key);
    assert_eq!(back.title, original.title);
    assert_eq!(back.body, original.body);
}

/// Context profile shapes round-trip with empty + non-empty.
#[test]
fn context_profile_serialisation_roundtrip() {
    let profiles = vec![
        ContextProfile {
            name: "".into(),
            context: "".into(),
        },
        ContextProfile {
            name: "interview".into(),
            context: "long\nmulti-line\ncontext".into(),
        },
    ];
    let json = serde_json::to_string(&profiles).unwrap();
    let back: Vec<ContextProfile> = serde_json::from_str(&json).unwrap();
    assert_eq!(back.len(), 2);
    assert_eq!(back[1].context, "long\nmulti-line\ncontext");
}

#[test]
fn profile_lifecycle_add_select_rename_delete() {
    let mut c = Config::defaults();
    c.meeting_context = "stale".into();
    // add() creates a BLANK profile, makes it active, and clears the live
    // context (does NOT clone the previous meeting_context).
    assert_eq!(c.add_profile("A"), Some(0));
    assert_eq!(c.active_profile.as_deref(), Some("A"));
    assert_eq!(c.context_profiles[0].context, "");
    assert_eq!(c.meeting_context, "");
    // fill A's context the normal way: type + save into the active profile
    c.save_active_context("ctx A");
    assert_eq!(c.context_profiles[0].context, "ctx A");
    // blank + duplicate names are rejected
    assert!(c.add_profile("  ").is_none());
    assert!(c.add_profile("A").is_none());
    // a second profile is ALSO blank + active, regardless of current context
    assert_eq!(c.add_profile("B"), Some(1));
    assert_eq!(c.active_profile_index(), Some(1));
    assert_eq!(c.context_profiles[1].context, "");
    assert_eq!(c.meeting_context, "");
    // selecting loads that profile's context into the live field
    c.select_profile(0);
    assert_eq!(c.meeting_context, "ctx A");
    assert_eq!(c.active_profile.as_deref(), Some("A"));
    // editing + saving updates BOTH the live field and the active profile
    c.save_active_context("ctx A edited");
    assert_eq!(c.meeting_context, "ctx A edited");
    assert_eq!(c.context_profiles[0].context, "ctx A edited");
    // rename rejects duplicates, accepts a fresh name
    assert!(!c.rename_active_profile("B"));
    assert!(c.rename_active_profile("A2"));
    assert_eq!(c.context_profiles[0].name, "A2");
    assert_eq!(c.active_profile.as_deref(), Some("A2"));
    // deleting the active profile activates the next + loads its context
    c.delete_active_profile();
    assert_eq!(c.context_profiles.len(), 1);
    assert_eq!(c.active_profile.as_deref(), Some("B"));
    assert_eq!(c.meeting_context, ""); // B was created blank
                                       // deleting the last profile clears the active selection
    c.delete_active_profile();
    assert!(c.context_profiles.is_empty());
    assert!(c.active_profile.is_none());
}

// Regression for the user-reported bug: a new profile must NOT inherit the
// active profile's context. Creating "FOOT" while "ninitux" was active had
// silently copied ninitux's description into FOOT.
#[test]
fn add_profile_does_not_clone_active_profile_context() {
    let mut c = Config::defaults();
    assert_eq!(c.add_profile("ninitux"), Some(0));
    c.save_active_context("ninitux description");
    assert_eq!(c.context_profiles[0].context, "ninitux description");
    assert_eq!(c.meeting_context, "ninitux description");
    // add FOOT while ninitux is active and its context is live
    assert_eq!(c.add_profile("FOOT"), Some(1));
    assert_eq!(c.active_profile.as_deref(), Some("FOOT"));
    // FOOT must be EMPTY, and the live context cleared — not a clone
    assert_eq!(c.context_profiles[1].context, "");
    assert_eq!(c.meeting_context, "");
    // ninitux is left untouched
    assert_eq!(c.context_profiles[0].context, "ninitux description");
}

#[test]
fn ui_language_is_independent_from_ai_response_language() {
    let mut c = Config::defaults();
    c.ui_language = "en".into();
    c.response_language = "ru".into();
    assert!(!c.ui_is_ru());

    c.ui_language = "ru".into();
    c.response_language = "en".into();
    assert!(c.ui_is_ru());
}

// P0-2: a bracketed IPv6 host WITHOUT a port must be fully masked — rfind(':')
// used to keep ':abcd]' and leak the IPv6 tail. Keep a port only when ':<digits>'
// follows the closing ']'.
#[test]
fn mask_host_bracketed_ipv6_without_port_is_fully_masked() {
    assert_eq!(mask_host("http://[fd00::abcd]/v1"), "http://***/v1");
    assert_eq!(mask_host("https://[::1]"), "https://***");
    assert_eq!(mask_host("http://[2001:db8::1]/path"), "http://***/path");
}

#[test]
fn mask_host_keeps_ports_on_ipv6_and_dns_hosts() {
    // bracketed IPv6 WITH a port keeps the port
    assert_eq!(
        mask_host("http://[2001:db8::1]:9000/v1"),
        "http://***:9000/v1"
    );
    assert_eq!(mask_host("http://[::1]:8080"), "http://***:8080");
    assert_eq!(
        mask_host("http://bridge.tailnet.ts.net:18902/v1"),
        "http://***:18902/v1"
    );
    assert_eq!(mask_host("http://example.com/v1"), "http://***/v1");
}

#[test]
fn mask_host_strips_userinfo_and_redacts_credentials() {
    // URLs with embedded credentials (userinfo) must never leak password or host.
    assert_eq!(
        mask_host("http://user:secret@192.168.0.142/v1"),
        "http://***/v1"
    );
    assert_eq!(
        mask_host("http://user:secret@192.168.0.142:18902/v1"),
        "http://***:18902/v1"
    );
    assert_eq!(
        mask_host("http://user:sec:ret@example.com:8080/v1"),
        "http://***:8080/v1"
    );
    assert_eq!(
        mask_host("http://admin:pass@domain.com/api"),
        "http://***/api"
    );
}

#[test]
fn mask_host_handles_query_and_fragment_boundaries() {
    // RFC 3986: authority is delimited by '/', '?', or '#' without requiring a trailing slash.
    assert_eq!(
        mask_host("http://192.168.0.142:18902?token=secret123"),
        "http://***:18902?***"
    );
    assert_eq!(
        mask_host("http://user:secret@192.168.0.142:18902#section"),
        "http://***:18902#***"
    );
    assert_eq!(mask_host("10.0.0.5:9000?query=1"), "***:9000?***");
}

#[test]
fn mask_host_drops_query_and_fragment_values() {
    // A bridge token or key passed in the query string or the fragment must not
    // survive into a copyable or exported string.
    assert_eq!(
        mask_host("http://192.168.0.142:18902/v1?token=BRIDGE_SECRET&x=1"),
        "http://***:18902/v1?***"
    );
    assert_eq!(
        mask_host("http://127.0.0.1/v1#bearer=abcdef"),
        "http://***/v1#***"
    );
    assert_eq!(
        mask_host("http://u:p@10.0.0.1:18902/v1?api_key=k#frag"),
        "http://***:18902/v1?***"
    );
    // No query and no fragment: the path is kept as before.
    assert_eq!(mask_host("http://10.0.0.1:80/v1"), "http://***:80/v1");
}

#[test]
fn mask_host_masks_the_host_behind_extra_slashes() {
    // A scheme-relative URL and a URL with an empty authority used to put the
    // host into the part that is kept verbatim.
    assert_eq!(mask_host("//192.168.0.142:18902/v1"), "//***:18902/v1");
    assert_eq!(mask_host("http:///192.168.0.142/v1"), "http:///***/v1");
    // A "://" inside a query value is not the scheme boundary.
    assert_eq!(
        mask_host("//user:secret@private.example/v1?token=T&next=https://public.example"),
        "//***/v1?***"
    );
    assert_eq!(
        mask_host("10.0.0.5:9000/v1?next=http://a.example"),
        "***:9000/v1?***"
    );
}
// ===== Deep lock (bar lock chip, managed-local only) =====

/// Default OFF, and the persisted flag survives a save/load-style serde
/// round-trip (the restart-persistence half of the feature).
#[test]
fn deep_lock_defaults_false_and_survives_serde_roundtrip() {
    let defaults = Config::defaults();
    assert!(!defaults.deep_lock);

    let mut c = Config::defaults();
    c.deep_lock = true;
    c.suppress_tiles = true;
    let raw = serde_json::to_vec(&c).unwrap();
    let back: Config = serde_json::from_slice(&raw).unwrap();
    assert!(back.deep_lock, "deep lock must persist across restart");
    assert!(back.suppress_tiles);

    // A config written before the field existed deserializes to OFF.
    let mut legacy = serde_json::json!({ "ui_language": "ru" });
    legacy["suppress_tiles"] = serde_json::json!(true);
    let parsed: Config = serde_json::from_value(legacy).unwrap();
    assert!(!parsed.deep_lock, "absent field must default to false");
}

/// Portable exports and server-settings transfers must not contain or merge
/// the machine-local deep-lock field.
#[test]
fn server_settings_transfer_never_carries_deep_lock() {
    // Full-profile export omits the field entirely.
    let dir = tempfile::tempdir().unwrap();
    let profile_path = dir.path().join("profile.json");
    let mut locked = imported_with_secret_tokens();
    locked.deep_lock = true;
    locked.suppress_tiles = true;
    export_to(&profile_path, &locked).unwrap();
    let profile: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&profile_path).unwrap()).unwrap();
    assert!(profile.get("deep_lock").is_none());

    // Server-settings export omits it too.
    let path = dir.path().join("server-settings.json");
    export_server_settings_to(&path, &locked).unwrap();
    let server: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(server.get("deep_lock").is_none());

    // IMPORT side: merge keeps THIS PC's flag, whatever the file says.
    let mut current = Config::defaults();
    current.deep_lock = true;
    let mut imported = Config::defaults();
    imported.ai_provider = "local".into();
    imported.deep_lock = false;
    assert!(
        merge_server_settings(&current, imported).deep_lock,
        "import must not release this PC's deep lock"
    );

    let current2 = Config::defaults(); // deep_lock=false
    let mut imported2 = Config::defaults();
    imported2.ai_provider = "local".into();
    imported2.deep_lock = true;
    assert!(
        !merge_server_settings(&current2, imported2).deep_lock,
        "import must not deep-lock this PC"
    );
}

/// apply_server_settings (the Settings "Apply" button) keeps the local flag.
#[test]
fn apply_server_settings_keeps_local_deep_lock() {
    let mut current = Config::defaults();
    current.deep_lock = true;
    let mut imported = Config::defaults();
    imported.ai_provider = "local".into();
    imported.deep_lock = false;
    let applied = apply_server_settings(&current, imported);
    assert!(applied.deep_lock);
}

#[test]
fn full_profile_import_preserves_local_deep_lock() {
    let mut incoming = Config::defaults();
    incoming.ai_provider = "local".into();
    incoming.ai_local_base_url = crate::local_ai::LLAMA_BASE_URL.into();
    incoming.deep_lock = false;
    incoming.suppress_tiles = false;
    let locked = Config {
        deep_lock: true,
        ..Config::default()
    };
    let kept = preserve_local_import_state(incoming, &locked);
    assert!(kept.deep_lock);
    assert!(kept.suppress_tiles, "deep lock must imply suppression");

    let mut incoming_locked = Config::defaults();
    incoming_locked.deep_lock = true;
    let unlocked = preserve_local_import_state(incoming_locked, &Config::default());
    assert!(!unlocked.deep_lock, "profile must not lock this machine");
}

/// hidden-to-tray — the hidden state must NEVER become persisted config.
/// Startup is always visible; if this fails, someone added a tray/hidden
/// field to `Config` and the explicit-only visibility contract is broken.
#[test]
fn config_persists_no_tray_hidden_state() {
    // Unknown legacy/experimental visibility keys must be ignored rather than
    // becoming sticky startup state. Checking JSON object keys avoids the old
    // substring assertion accidentally matching an unrelated value.
    let parsed: Config = serde_json::from_str(
        r#"{"bar_tray_hidden":true,"hidden_to_tray":true,"start_hidden":true}"#,
    )
    .unwrap();
    let json = serde_json::to_value(parsed).unwrap();
    let fields = json.as_object().expect("Config serializes as an object");
    for forbidden in ["bar_tray_hidden", "hidden_to_tray", "start_hidden"] {
        assert!(
            !fields.contains_key(forbidden),
            "Config must not persist runtime visibility key {forbidden}"
        );
    }
}

/// The compact bar preference is saved independently of tray visibility.
#[test]
fn legacy_compact_bar_preference_survives_loading() {
    let legacy = r#"{
        "compact_bar": true,
        "ui_language": "ru",
        "suppress_tiles": true
    }"#;
    let parsed: Config = serde_json::from_str(legacy).unwrap();
    assert!(parsed.compact_bar, "legacy compact mode must survive");
    assert_eq!(parsed.ui_language, "ru");
    assert!(parsed.suppress_tiles);
    let fresh: Config = serde_json::from_str("{}").unwrap();
    assert!(!fresh.compact_bar);
}

#[cfg(unix)]
#[test]
fn config_save_sets_unix_mode_0600() {
    let temp = tempfile::tempdir().expect("create temp directory");
    let path = temp.path().join("config.json");
    let cfg = Config::defaults();

    save_to_path(&path, &cfg).expect("save_to_path should succeed");

    assert_eq!(
        unix_mode(&path),
        0o600,
        "config.json should be saved with 0600 mode permissions"
    );
}

#[cfg(unix)]
fn unix_mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn config_exports_are_owner_only_on_unix() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let cfg = Config::defaults();

    let full = temp.path().join("export.json");
    export_to(&full, &cfg).unwrap();
    assert_eq!(unix_mode(&full), 0o600, "a full export holds the API keys");

    let server = temp.path().join("server.json");
    export_server_settings_to(&server, &cfg).unwrap();
    assert_eq!(unix_mode(&server), 0o600, "a server export holds bearers");

    // Exporting over a file that already exists with a wider mode tightens it.
    let wide = temp.path().join("wide.json");
    std::fs::write(&wide, "{}").unwrap();
    std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(0o644)).unwrap();
    export_to(&wide, &cfg).unwrap();
    assert_eq!(unix_mode(&wide), 0o600, "an existing export is tightened");
}

#[cfg(unix)]
#[test]
fn config_backup_is_owner_only_on_unix() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.json");
    let cfg = Config::defaults();

    // A backup left wide by an older version: independent of the process umask.
    let bak = path.with_extension("json.bak");
    save_to_path(&path, &cfg).unwrap();
    std::fs::write(&bak, "{}").unwrap();
    std::fs::set_permissions(&bak, std::fs::Permissions::from_mode(0o644)).unwrap();
    save_to_path(&path, &cfg).unwrap();

    let size = std::fs::metadata(&bak).unwrap().len();
    assert!(size > 2, "the save must rewrite the backup");
    assert_eq!(unix_mode(&bak), 0o600, "the backup holds profiles");
}

/// A full profile export leaves out the Strata folder chosen on this PC.
#[test]
fn profile_export_leaves_out_strata_folders() {
    let cfg = Config {
        ai_strata_dir: r"D:\AI\Strata-0.1.40".into(),
        ai_strata_config: r"D:\AI\Strata-0.1.40\strata-iq3_s.json".into(),
        ai_agent_tools: true,
        ..Config::defaults()
    };
    let text = String::from_utf8(portable_config_bytes(&cfg).unwrap()).unwrap();
    assert!(!text.contains("ai_strata_dir"));
    assert!(!text.contains("Strata-0.1.40"));
    assert!(text.contains("\"ai_agent_tools\": true"));
}

/// Fast answers are on by default, also for a config saved before the field.
#[test]
fn fast_answers_default_on() {
    assert!(Config::defaults().ai_fast_answers);
    let old: Config = serde_json::from_str("{}").unwrap();
    assert!(old.ai_fast_answers);
}

#[test]
fn macos_audio_route_and_fallback_are_not_transferred_in_profiles() {
    let mut config = Config::defaults();
    assert!(!config.macos_mic_fallback);
    config.mic_device = Some("macos-uid:synthetic-input".into());
    config.macos_system_output_uid = Some("synthetic-output".into());
    config.macos_mic_fallback = true;
    assert!(!config.readiness().mic.detail.contains("synthetic-input"));
    assert!(!config.readiness().sys.detail.contains("synthetic-output"));
    let portable: serde_json::Value =
        serde_json::from_slice(&portable_config_bytes(&config).unwrap()).unwrap();
    assert!(portable.get("mic_device").is_none());
    assert!(portable.get("macos_mic_fallback").is_none());
    assert!(portable.get("macos_system_output_uid").is_none());
    let imported = preserve_local_import_state(config, &Config::default());
    assert!(imported.mic_device.is_none());
    assert!(!imported.macos_mic_fallback);
    assert!(imported.macos_system_output_uid.is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_fallback_cannot_be_enabled_by_a_saved_device_id() {
    let mut config = Config::defaults();
    config.mic_device = Some("macos-uid-fallback:synthetic-input".into());
    assert!(config.mic_capture_device().is_none());
    config.mic_device = Some("macos-uid:synthetic-input".into());
    assert_eq!(config.mic_capture_device(), config.mic_device);
    config.macos_mic_fallback = true;
    assert_eq!(
        config.mic_capture_device().as_deref(),
        Some("macos-uid-fallback:synthetic-input")
    );
}

#[test]
fn custom_v3_folder_survives_local_saves_but_is_not_exported() {
    let old: Config = serde_json::from_str("{}").unwrap();
    assert!(old.stt_gigaam_v3_custom_dir.is_empty());
    let mut cfg = old;
    cfg.stt_gigaam_v3_custom_dir = "custom-speech-folder".into();
    let restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
    assert_eq!(restored.stt_gigaam_v3_custom_dir, "custom-speech-folder");
    let exported = String::from_utf8(portable_config_bytes(&cfg).unwrap()).unwrap();
    assert!(!exported.contains("stt_gigaam_v3_custom_dir"));
    assert!(!exported.contains("custom-speech-folder"));
}

#[test]
fn gigaam_dir_without_a_model_follows_the_complete_managed_install() {
    let tmp = tempfile::tempdir().unwrap();
    let managed = tmp.path().join("managed");
    let custom = tmp.path().join("custom");
    std::fs::create_dir_all(&custom).unwrap();
    let mut c = Config::defaults();
    c.stt_provider = "gigaam".into();
    c.stt_gigaam_dir = String::new();
    assert!(repair_gigaam_dir(&mut c, Some(&managed)));
    assert_eq!(c.stt_gigaam_dir, managed.to_string_lossy());

    c.stt_gigaam_dir = custom.to_string_lossy().into_owned();
    std::fs::write(custom.join("model.int8.onnx"), b"model").unwrap();
    assert!(
        !repair_gigaam_dir(&mut c, Some(&managed)),
        "a folder with a model is kept"
    );
    assert!(!repair_gigaam_dir(&mut c, None));

    c.stt_provider = "cloud".into();
    c.stt_gigaam_dir = String::new();
    assert!(
        !repair_gigaam_dir(&mut c, Some(&managed)),
        "other STT engines are left alone"
    );
}

#[test]
fn reasoning_efforts_list_only_profiles_with_a_level() {
    let mut c = Config::defaults();
    assert!(
        c.reasoning_efforts().is_empty(),
        "empty level sends nothing"
    );
    c.ai_base_url = "https://bridge.test/v1".into();
    c.ai_reasoning_effort = "none".into();
    c.openai_base_url = "https://bridge.test/v1".into();
    c.openai_reasoning_effort = " ".into();
    assert_eq!(
        c.reasoning_efforts(),
        vec![(
            crate::ai::AiProtocol::OpenAiCompatible,
            "https://bridge.test/v1".to_string(),
            "none".to_string()
        )]
    );
}

#[test]
fn verified_keyless_bridge_and_inherited_credentials_are_address_scoped() {
    let mut c = Config::defaults();
    c.ai_provider = "cloud".into();
    c.ai_base_url = "https://a.example.invalid/tenant/v1".into();
    c.ai_bearer.clear();
    assert!(!c.endpoint_has_auth(&c.ai_endpoint(false)));
    c.ai_keyless_bridge_url = c.ai_base_url.clone();
    assert!(c.endpoint_has_auth(&c.ai_endpoint(false)));
    assert!(c.readiness().ai.configured);
    c.ai_base_url = "https://b.example.invalid/v1".into();
    assert!(!c.endpoint_has_auth(&c.ai_endpoint(false)));

    c.vision_provider = "cloud".into();
    c.ai_bearer = "source-only".into();
    c.vision_bearer.clear();
    c.vision_base_url = c.ai_base_url.clone() + "/models";
    assert_eq!(c.vision_endpoint().unwrap().bearer, "source-only");
    c.vision_base_url = "https://b.example.invalid/other/v1".into();
    assert!(c.vision_endpoint().unwrap().bearer.is_empty());
    c.vision_bearer = "vision-only".into();
    assert_eq!(c.vision_endpoint().unwrap().bearer, "vision-only");
}

#[test]
fn legacy_json_deserializes_with_default_local_recipe_and_thinking_override() {
    let legacy_json = r#"{
        "ai_provider": "local",
        "ai_local_base_url": "http://127.0.0.1:8080/v1",
        "ai_local_model": "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf",
        "ai_local_thinking": true
    }"#;
    let cfg: Config = serde_json::from_str(legacy_json).expect("legacy config must parse");
    assert!(cfg.ai_local_recipe.is_none());
    assert!(cfg.ai_local_thinking_override.is_none());
    assert!(cfg.ai_local_thinking);
}

#[test]
fn server_settings_merge_transfers_local_recipe_and_thinking_override() {
    let current = Config::defaults();
    let imported = Config {
        ai_provider: "local".into(),
        ai_local_model: "Swift-Qwen4-35B-A3B".into(),
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(crate::local_ai::catalog::ThinkingOverride::Auto),
        ..Config::defaults()
    };
    let merged = merge_server_settings(&current, imported);
    assert_eq!(
        merged.ai_local_recipe.as_deref(),
        Some("basalt-swift-qwen4-35b-a3b")
    );
    assert_eq!(
        merged.ai_local_thinking_override,
        Some(crate::local_ai::catalog::ThinkingOverride::Auto)
    );
}

#[test]
fn cloud_vision_flag_is_fail_closed_by_default_and_preserved_across_migration_and_subscription() {
    let mut cfg = Config::defaults();
    assert!(!cfg.ai_cloud_vision);
    assert!(cfg.vision_is_unconfigured_factory());

    cfg.ai_provider = "cloud".into();
    cfg.ai_base_url = "https://proxy.example/v1".into();
    cfg.ai_model = "gpt-5.4".into();
    cfg.ai_keyless_bridge_url = "https://proxy.example/v1".into();
    cfg.vision_provider = "same".into();
    assert!(!cfg.same_text_model_accepts_images_declared());
    assert!(cfg.vision_endpoint().is_none());

    // Explicit opt-in after verified image probe enables "same" on cloud bridge,
    // keeps readiness green for a keyless bridge, and survives restart migration.
    cfg.ai_cloud_vision = true;
    assert!(cfg.same_text_model_accepts_images_declared());
    let ep = cfg.vision_endpoint().expect("verified cloud vision");
    assert_eq!(ep.base_url, "https://proxy.example/v1");
    assert_eq!(ep.model, "gpt-5.4");
    assert!(cfg.readiness().vision.configured);
    assert!(!migrate_legacy_vision_same(&mut cfg));
    assert_eq!(cfg.vision_provider, "same");

    // Server settings merge transfers ai_cloud_vision.
    let merged = merge_server_settings(&Config::defaults(), cfg.clone());
    assert!(merged.ai_cloud_vision);

    // Switching to text-only subscription answers preserves the previous cloud
    // Vision route as an explicit independent "cloud" vision configuration.
    cfg.set_subscription_answer_route("subscriber/model")
        .expect("subscription preserves cloud vision");
    assert_eq!(cfg.ai_provider, "subscription");
    assert_eq!(cfg.vision_provider, "cloud");
    assert_eq!(cfg.vision_base_url, "https://proxy.example/v1");
    assert_eq!(cfg.vision_model, "gpt-5.4");

    // Any edited Vision field disqualifies factory-unconfigured status.
    let mut edited = Config::defaults();
    edited.vision_model = "custom-vlm".into();
    assert!(!edited.vision_is_unconfigured_factory());

    // Direct vision routes require authentication too (no green readiness without a key).
    let mut unauth_openai = Config::defaults();
    unauth_openai.vision_provider = "openai".into();
    unauth_openai.openai_model = "gpt-5.4".into();
    if crate::credentials::read(crate::credentials::SecretSlot::OpenAi)
        .ok()
        .flatten()
        .is_none()
    {
        assert!(!unauth_openai.readiness().vision.configured);
    }
    let mut unauth_cloud = Config::defaults();
    unauth_cloud.vision_provider = "cloud".into();
    unauth_cloud.vision_base_url = "https://vision.example/v1".into();
    unauth_cloud.vision_model = "gpt-5.4".into();
    unauth_cloud.vision_bearer.clear();
    unauth_cloud.ai_bearer.clear();
    assert!(!unauth_cloud.readiness().vision.configured);
}

#[test]
fn p100_vision_is_a_separate_explicit_scoped_route() {
    let _guard = crate::guided_setup::p100::live_state_test_lock();
    let mut cfg = Config::defaults();
    cfg.vision_provider = "p100".into();
    assert!(cfg.vision_endpoint().is_none());
    cfg.set_p100_route(P100_RELEASE_BASE_URL, "image-model", "test-token");
    cfg.ai_provider = "local".into();
    if cfg!(target_os = "macos") {
        assert!(cfg.vision_endpoint().is_none());
        return;
    }
    let ep = cfg.vision_endpoint().unwrap();
    assert!(ep.is_unmetered_remote());
    assert_eq!(ep.model, "image-model");
    assert_eq!(ep.bearer, "test-token");
    cfg.ai_p100_bearer_url.clear();
    assert!(cfg.vision_endpoint().is_none());
    cfg.ai_p100_bearer_url = "https://example.invalid".into();
    cfg.ai_p100_base_url.clone_from(&cfg.ai_p100_bearer_url);
    assert!(cfg.vision_endpoint().is_none());
}

#[test]
fn importing_unnamed_notes_preserves_them_before_adding_a_profile() {
    let mut old = Config::defaults();
    old.ui_language = "en".into();
    old.meeting_context = "Keep these notes".into();
    let mut imported = preserve_local_import_state(old, &Config::default());
    imported.add_profile("Work");
    assert_eq!(imported.context_profiles.len(), 2);
    assert!(imported.meeting_context.is_empty());
    imported.select_profile(0);
    assert_eq!(imported.active_profile.as_deref(), Some("Main"));
    assert_eq!(imported.meeting_context, "Keep these notes");
}

#[test]
fn a_missing_active_profile_does_not_block_the_imported_picker() {
    let mut old = Config::defaults();
    old.add_profile("Available");
    old.active_profile = Some("Removed".into());
    let mut imported = preserve_local_import_state(old, &Config::default());
    assert!(imported.active_profile.is_none());
    assert!(!imported.retain_unnamed_context());
    imported.select_profile(0);
    assert_eq!(imported.active_profile.as_deref(), Some("Available"));
}

#[test]
fn portable_export_omits_deleted_profiles() {
    let mut c = Config::defaults();
    c.add_profile("SecretTrash");
    c.save_active_context("Private notes");
    c.delete_active_profile();
    let bytes = portable_config_bytes(&c).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("deleted_profiles"));
    assert!(!text.contains("SecretTrash"));
    assert!(!text.contains("Private notes"));
}

#[test]
fn first_saved_notes_survive_profile_creation_before_restart() {
    let mut c = Config::defaults();
    c.save_active_context("");
    assert!(c.context_profiles.is_empty());
    c.save_active_context("First draft");
    c.save_active_context("First notes");
    assert_eq!(c.context_profiles.len(), 1);
    assert_eq!(c.active_profile_index(), Some(0));
    c.add_profile("Second");
    assert!(c.meeting_context.is_empty());
    c.select_profile(0);
    assert_eq!(c.meeting_context, "First notes");
    c.active_profile = None;
    assert!(c.retain_unnamed_context());
    assert_eq!(c.active_profile_index(), Some(0));
    c.active_profile = Some("missing".into());
    c.save_active_context("Recovered");
    assert_eq!(c.context_profiles.len(), 3);
    assert_eq!(c.context_profiles[0].context, "First notes");
    assert!(!c.retain_unnamed_context());
}

#[test]
fn deleted_profile_survives_reload_without_resurrecting_its_context() {
    let mut c = Config::defaults();
    c.add_profile("Demo");
    c.save_active_context("Original");
    c.delete_active_profile();
    assert!(c.meeting_context.is_empty());
    assert!(c.active_profile.is_none());
    let mut loaded: Config = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
    assert!(!loaded.restore_profile(1));
    loaded.add_profile("Demo");
    loaded.save_active_context("New");
    assert!(loaded.restore_profile(0));
    assert_eq!(loaded.meeting_context, "Original");
    assert_eq!(loaded.active_profile.as_deref(), Some("Demo (2)"));
    assert!(loaded.deleted_profiles.is_empty());
    loaded.select_profile(0);
    assert_eq!(loaded.meeting_context, "New");
}

#[test]
fn purge_and_clear_deleted_profiles_only_remove_trash_entries() {
    let mut c = Config::defaults();
    c.add_profile("Keep");
    c.save_active_context("Live context");
    c.add_profile("TrashA");
    c.save_active_context("Old A");
    c.delete_active_profile();
    c.add_profile("TrashB");
    c.save_active_context("Old B");
    c.delete_active_profile();
    assert_eq!(c.deleted_profiles.len(), 2);
    assert_eq!(c.deleted_profiles[0].name, "TrashB");
    assert_eq!(c.deleted_profiles[1].name, "TrashA");

    assert!(!c.purge_deleted_profile(5));
    assert!(c.purge_deleted_profile(0));
    assert_eq!(c.deleted_profiles.len(), 1);
    assert_eq!(c.deleted_profiles[0].name, "TrashA");

    assert_eq!(c.clear_deleted_profiles(), 1);
    assert!(c.deleted_profiles.is_empty());
    assert_eq!(c.clear_deleted_profiles(), 0);
    assert_eq!(c.active_profile.as_deref(), Some("Keep"));
    assert_eq!(c.meeting_context, "Live context");
}

#[test]
fn global_shortcuts_round_trip_locally_without_entering_portable_exports() {
    let mut cfg = parse_config_bytes(b"{}").unwrap();
    assert!(cfg.shortcut_overrides.is_empty());
    cfg.shortcut_overrides
        .insert("ask".into(), "Ctrl+F10".into());
    let saved = parse_config_bytes(&serde_json::to_vec(&cfg).unwrap()).unwrap();
    assert_eq!(saved.shortcut_overrides, cfg.shortcut_overrides);
    let exported = parse_config_bytes(&portable_config_bytes(&cfg).unwrap()).unwrap();
    assert!(exported.shortcut_overrides.is_empty());
    assert_eq!(
        merge_server_settings(&saved, exported).shortcut_overrides,
        cfg.shortcut_overrides
    );
}
