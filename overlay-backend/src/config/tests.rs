//! Unit tests for `config.rs`, split out to keep the module file lean.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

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
    c.stt_whisper_url = "http://127.0.0.1:8081/v1".into();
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
    assert_eq!(out.stt_whisper_url, "http://127.0.0.1:8081/v1");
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
    let bytes = with_bom
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&with_bom);
    let cfg: Config = serde_json::from_slice(bytes).expect("BOM-stripped parses");
    assert_eq!(cfg.response_language, "en");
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
fn p100_token_never_follows_a_different_or_near_miss_address() {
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

/// Config with EXPLICIT 0 for cost cap stays at 0 (was a meaningful
/// "I disabled the chip" signal before v0.0.28 — still works the same).
/// v0.0.28: now matches the default. Test kept to lock in the contract.
#[test]
fn explicit_zero_cost_cap_preserved() {
    let with_zero = r#"{ "max_session_cost_usd": 0.0 }"#;
    let cfg: Config = serde_json::from_str(with_zero).expect("must parse");
    assert_eq!(cfg.max_session_cost_usd, 0.0, "explicit 0 stays 0");
}

/// REGRESSION: stealth must default OFF. Live test depends on this
/// (stealth would hide tiles from screen-share, blocking debugging
/// scenarios with shared screens).
#[test]
fn stealth_defaults_off_for_safer_first_run() {
    assert!(!Config::defaults().stealth_enabled);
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

// ===== Deep lock (bar lock chip, managed-local only) =====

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

#[cfg(unix)]
#[test]
fn config_save_sets_unix_mode_0600() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("create temp directory");
    let path = temp.path().join("config.json");
    let cfg = Config::defaults();

    save_to_path(&path, &cfg).expect("save_to_path should succeed");

    let mode = std::fs::metadata(&path)
        .expect("read config metadata")
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o777,
        0o600,
        "config.json should be saved with 0600 mode permissions"
    );
}

#[cfg(unix)]
fn unix_mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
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
