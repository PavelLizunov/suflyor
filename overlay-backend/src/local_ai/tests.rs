//! Unit tests for `local_ai.rs`, split out to keep the module file lean.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use std::process::{Child, Command};
#[cfg(windows)]
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc,
    thread,
};

fn asset(name: &str) -> GhAsset {
    GhAsset {
        name: name.to_string(),
        browser_download_url: format!("https://example/{name}"),
        size: 123,
    }
}

#[test]
fn ready_switch_outcomes_include_fallback_and_rollback() {
    assert!(switch_has_ready_server(ModelSwitch::Switched));
    assert!(switch_has_ready_server(ModelSwitch::FallbackStarted));
    assert!(switch_has_ready_server(ModelSwitch::RolledBack));
    for outcome in [
        ModelSwitch::PortBusy,
        ModelSwitch::TargetUnavailable,
        ModelSwitch::HardwareUnsupported,
        ModelSwitch::FailedToStart,
    ] {
        assert!(!switch_has_ready_server(outcome));
    }
}

fn long_running_child() -> Child {
    #[cfg(windows)]
    {
        Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 > NUL"])
            .spawn()
            .unwrap()
    }
    #[cfg(not(windows))]
    {
        Command::new("sh").args(["-c", "sleep 30"]).spawn().unwrap()
    }
}

fn process_is_running(pid: u32) -> bool {
    let pid = pid.to_string();
    #[cfg(windows)]
    {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .is_ok_and(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .any(|field| field == pid.as_str())
            })
    }
    #[cfg(not(windows))]
    {
        Command::new("kill")
            .args(["-0", &pid])
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[test]
fn failed_install_cleanup_terminates_server_children() {
    let child = long_running_child();
    let pid = child.id();
    let mut cleanup = InstallServerCleanup::default();
    cleanup.llama = Some(child);

    drop(cleanup);

    assert!(
        !process_is_running(pid),
        "server child {pid} survived cleanup"
    );
}

#[test]
fn llama_readiness_requires_nonempty_text_message_content() {
    assert!(llama_reply_has_text_content(
        r#"{"choices":[{"message":{"content":"ok"}}]}"#
    ));
    for reply in [
        r#"{"choices":[{"message":{"content":""}}]}"#,
        r#"{"choices":[{"message":{"content":" \n\t "}}]}"#,
        r#"{"choices":[{"message":{}}]}"#,
        r#"{"choices":[{"message":{"content":[]}}]}"#,
        r#"{"choices":[]}"#,
        r#"{"choices":"present but not an array"}"#,
        "not JSON",
    ] {
        assert!(
            !llama_reply_has_text_content(reply),
            "must reject a non-textual or empty completion: {reply}"
        );
    }
}

#[cfg(windows)]
fn mark_sparse(file: &std::fs::File) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    #[link(name = "kernel32")]
    extern "system" {
        #[link_name = "DeviceIoControl"]
        fn device_io_control(
            handle: RawHandle,
            control_code: u32,
            input: *mut c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            bytes_returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }

    let mut bytes_returned = 0_u32;
    // SAFETY: `file` owns this synchronous handle for the whole call; no
    // ownership is transferred and every optional buffer is intentionally null.
    let succeeded = unsafe {
        device_io_control(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn make_complete(path: &Path, size: u64) {
    let file = std::fs::File::create(path).unwrap();
    #[cfg(windows)]
    mark_sparse(&file)
        .unwrap_or_else(|error| panic!("mark sparse test fixture {}: {error}", path.display()));
    file.set_len(size).unwrap();
}

fn local_result(quality: bool, vision: bool) -> LocalAiResult {
    LocalAiResult {
        ai_local_model: if quality {
            GEMMA26_FILE.to_string()
        } else {
            GEMMA_FILE.to_string()
        },
        ai_local_quality: quality,
        ai_local_vision: vision,
        hardware_profile: if quality {
            HardwareModelProfile::Primary26Vram8
        } else {
            HardwareModelProfile::Fallback12B
        },
        stt_gigaam_dir: "C:\\root\\gigaam-v3".to_string(),
        on_gpu: true,
        cuda_version: Some("13.3".to_string()),
        servers: Vec::new(),
    }
}

#[test]
fn owner_primary_coordinates_and_sha_are_exact() {
    assert_eq!(
        GEMMA_URL,
        "https://huggingface.co/unsloth/gemma-4-12B-it-qat-GGUF/resolve/980b060c40a8539ac159e0501a3e0f66a6365af3/gemma-4-12B-it-qat-UD-Q4_K_XL.gguf"
    );
    assert_eq!(
        GEMMA_SHA256,
        "90fd44e29e0d7cffeb0fd00dc73cfdab9ed0b0e95306ecf7821ea634c940c370"
    );
    assert_eq!(GEMMA_SIZE, 6_716_356_800);
    assert_eq!(
        GEMMA26_URL,
        "https://huggingface.co/unsloth/gemma-4-26B-A4B-it-GGUF/resolve/c099eb4/gemma-4-26B-A4B-it-UD-Q2_K_XL.gguf"
    );
    assert_eq!(GEMMA26_FILE, "gemma-4-26B-A4B-it-UD-Q2_K_XL.gguf");
    assert_eq!(
        GEMMA26_SHA256,
        "2a1d26dfe6ea00a467940a5728316af6edb366bbdba950d65b85d232392fb658"
    );
    assert_eq!(
        MMPROJ26_URL,
        "https://huggingface.co/unsloth/gemma-4-26B-A4B-it-GGUF/resolve/c099eb4/mmproj-F16.gguf"
    );
    assert_eq!(MMPROJ26_SIZE, 1_193_058_784);
    assert_eq!(
        MMPROJ26_SHA256,
        "418a6d8723067cd712235facbbc5cba6c8fbbd413fc1292d2aace5a027d5a42f"
    );
}

/// Any explicit managed model is selected only when complete.
#[test]
fn pick_llama_gguf_uses_explicit_model_only_when_present() {
    let dir = Path::new("C:/root/llama.cpp");
    let fallback = dir.join(GEMMA_FILE);
    let legacy = dir.join(LEGACY_GEMMA_FILE);
    let primary = dir.join(GEMMA26_FILE);
    assert_eq!(
        pick_llama_gguf(dir, ManagedModel::Primary26B, true),
        primary
    );
    assert_eq!(
        pick_llama_gguf(dir, ManagedModel::Primary26B, false),
        fallback
    );
    assert_eq!(pick_llama_gguf(dir, ManagedModel::Legacy4B, true), legacy);
    assert_eq!(
        pick_llama_gguf(dir, ManagedModel::Fallback12B, true),
        fallback
    );
}

/// UI presence is an O(1) size check: Settings must never hash the 10.5-GB
/// model. Exact SHA-256 validation is covered separately at the launch boundary.
#[test]
fn quality_model_present_rejects_wrong_sizes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("llama.cpp")).unwrap();
    assert!(!quality_model_present(root), "absent file → not present");
    std::fs::write(quality_gguf_path(root), b"partial").unwrap();
    assert!(!quality_model_present(root), "truncated file → not present");
    make_complete(&quality_gguf_path(root), GEMMA26_SIZE + 1);
    assert!(!quality_model_present(root), "oversized file → not present");
}

#[test]
fn stat_only_presence_accepts_an_exact_size_fixture_without_hashing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("llama.cpp")).unwrap();
    let fixture = quality_gguf_path(root);
    make_complete(&fixture, GEMMA26_SIZE);
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x0000_0200;
        let metadata = std::fs::metadata(&fixture).unwrap();
        assert_eq!(metadata.len(), GEMMA26_SIZE);
        assert_ne!(
            metadata.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE,
            0,
            "large test fixture must remain sparse"
        );
    }
    assert!(quality_model_present(root));
}

#[test]
fn fallback_presence_rejects_the_old_1472_byte_short_size() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    let path = llama_dir.join(GEMMA_FILE);
    make_complete(&path, GEMMA_SIZE - 1_472);
    assert!(!fallback_model_present(tmp.path()));
    make_complete(&path, GEMMA_SIZE);
    assert!(fallback_model_present(tmp.path()));
}

#[test]
fn pinned_presence_rejects_same_size_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("model.gguf");
    const PRIMARY_SHA: &str = "986a1b7135f4986150aa5fa0028feeaa66cdaf3ed6a00a355dd86e042f7fb494";
    std::fs::write(&path, b"primary").unwrap();
    assert!(pinned_file_matches(&path, 7, PRIMARY_SHA));
    std::fs::write(&path, b"corrupt").unwrap();
    assert_eq!(file_len(&path), 7, "fixture must keep the same byte length");
    assert!(!pinned_file_matches(&path, 7, PRIMARY_SHA));
}

#[test]
fn rejected_same_size_primary_is_removed_for_redownload() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("primary.gguf");
    std::fs::write(&path, b"corrupt").unwrap();
    assert_eq!(file_len(&path), 7, "fixture must be exact-size");

    discard_rejected_pinned_file(&path, 7);

    assert!(
        !path.exists(),
        "a SHA-rejected exact-size primary must not hide re-download"
    );
}

#[test]
fn quality_gguf_path_is_under_llama_dir() {
    let p = quality_gguf_path(Path::new("C:/root"));
    assert!(p.ends_with(GEMMA26_FILE));
    assert!(p.to_string_lossy().contains("llama.cpp"));
}

/// A persisted 26B choice whose file vanished resolves to and persists 12B,
/// while a stale prep-model id is removed from the managed single-model server.
#[test]
fn persisted_primary_falls_back_to_12b_when_missing() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(
        active_local_model_name(tmp.path(), ManagedModel::Fallback12B),
        GEMMA_FILE
    );
    assert_eq!(
        active_local_model_name(tmp.path(), ManagedModel::Primary26B),
        GEMMA_FILE
    );
    assert!(!effective_local_quality(tmp.path(), true));

    let mut cfg = crate::config::Config {
        ai_local_base_url: "http://[::1]:8080/v1/".to_string(),
        ai_local_model: GEMMA26_FILE.to_string(),
        ai_local_prep_model: "stale-prep".to_string(),
        ai_local_quality: true,
        ai_local_vision: true,
        vision_provider: "same".to_string(),
        ..Default::default()
    };
    assert!(repair_managed_model_state(&mut cfg, tmp.path()));
    assert_eq!(cfg.ai_local_base_url, LLAMA_BASE_URL);
    assert!(!cfg.ai_local_quality);
    assert_eq!(cfg.ai_local_model, GEMMA_FILE);
    assert!(cfg.ai_local_prep_model.is_empty());
    assert!(!cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "off");
    assert!(!repair_managed_model_state(&mut cfg, tmp.path()));
}

#[test]
fn managed_primary_uses_only_its_matching_projector() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    make_complete(&llama_dir.join(GEMMA26_FILE), GEMMA26_SIZE);
    make_complete(&llama_dir.join(MMPROJ26_FILE), MMPROJ26_SIZE);
    std::fs::write(
        llama_dir.join(".llama-build"),
        format!("b{GEMMA26_MIN_BUILD}"),
    )
    .unwrap();
    let mut cfg = crate::config::Config {
        ai_local_base_url: LLAMA_BASE_URL.to_string(),
        ai_local_model: GEMMA26_FILE.to_string(),
        ai_local_quality: true,
        ai_local_vision: true,
        vision_provider: "same".to_string(),
        ..Default::default()
    };

    assert!(local_vision_enabled(&cfg, tmp.path()));
    assert!(!repair_managed_model_state(&mut cfg, tmp.path()));
    assert!(cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "same");
}

/// Without the matching projector, selecting "Same as text model above" must
/// still be repaired so F8 is not routed to a text-only server.
#[test]
fn managed_primary_repairs_same_vision_provider_after_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    make_complete(&llama_dir.join(GEMMA26_FILE), GEMMA26_SIZE);
    let mut cfg = crate::config::Config {
        ai_local_base_url: LLAMA_BASE_URL.to_string(),
        ai_local_model: GEMMA26_FILE.to_string(),
        ai_local_quality: true,
        vision_provider: "same".to_string(),
        ..Default::default()
    };

    assert!(repair_managed_model_state(&mut cfg, tmp.path()));
    assert_eq!(cfg.vision_provider, "off");
    assert!(cfg.vision_endpoint().is_none());
}

#[test]
fn local_vision_toggle_enables_f8_route_for_ready_12b() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    make_complete(&llama_dir.join(GEMMA_FILE), GEMMA_SIZE);
    make_complete(&llama_dir.join(MMPROJ_FILE), MMPROJ_SIZE);
    std::fs::write(
        llama_dir.join(".llama-build"),
        format!("b{GEMMA4UV_MIN_BUILD}"),
    )
    .unwrap();
    let mut cfg = crate::config::Config {
        ai_provider: "local".to_string(),
        ai_local_base_url: LLAMA_BASE_URL.to_string(),
        ai_local_model: GEMMA_FILE.to_string(),
        vision_provider: "off".to_string(),
        ..Default::default()
    };

    assert!(local_vision_available(&cfg, tmp.path()));
    set_local_vision(&mut cfg, tmp.path(), true);
    assert!(cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "same");
    assert!(cfg.vision_endpoint().is_some());

    set_local_vision(&mut cfg, tmp.path(), false);
    assert!(!cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "off");
}

#[test]
fn custom_gguf_validation_and_repair_are_machine_local() {
    let tmp = tempfile::tempdir().unwrap();
    let good = tmp.path().join("my-model.GGUF");
    let bad = tmp.path().join("bad.gguf");
    std::fs::write(&good, b"GGUFfixture").unwrap();
    std::fs::write(&bad, b"nope").unwrap();

    assert_eq!(
        valid_custom_gguf_path(&good.to_string_lossy()),
        Some(good.clone())
    );
    assert!(valid_custom_gguf_path(&bad.to_string_lossy()).is_none());
    assert!(valid_custom_gguf_path("relative.gguf").is_none());

    let mut cfg = crate::config::Config {
        ai_local_base_url: LLAMA_BASE_URL.to_string(),
        ai_local_model: "stale".to_string(),
        ai_local_custom_gguf: good.to_string_lossy().into_owned(),
        ai_local_quality: true,
        ai_local_vision: true,
        vision_provider: "same".to_string(),
        ..Default::default()
    };
    assert!(repair_managed_model_state(&mut cfg, tmp.path()));
    assert_eq!(cfg.ai_local_custom_gguf, good.to_string_lossy());
    assert_eq!(cfg.ai_local_model, "my-model.GGUF");
    assert!(!cfg.ai_local_quality);
    assert!(!cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "off");
    assert!(!local_vision_available(&cfg, tmp.path()));

    std::fs::remove_file(good).unwrap();
    assert!(repair_managed_model_state(&mut cfg, tmp.path()));
    assert!(cfg.ai_local_custom_gguf.is_empty());
    assert_eq!(cfg.ai_local_model, GEMMA_FILE);
}

#[test]
fn legacy_4b_install_survives_upgrade_until_12b_is_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    make_complete(&llama_dir.join(LEGACY_GEMMA_FILE), LEGACY_GEMMA_SIZE);

    assert!(base_model_present(tmp.path()));
    assert_eq!(
        active_local_model_name(tmp.path(), ManagedModel::Fallback12B),
        LEGACY_GEMMA_FILE
    );
    assert_eq!(
        active_local_model_name(tmp.path(), ManagedModel::Primary26B),
        LEGACY_GEMMA_FILE
    );

    let mut cfg = crate::config::Config {
        ai_local_base_url: "http://localhost:8080/v1".to_string(),
        ai_local_model: GEMMA26_FILE.to_string(),
        ai_local_prep_model: "stale-prep".to_string(),
        ai_local_quality: true,
        ai_local_vision: true,
        vision_provider: "same".to_string(),
        ..Default::default()
    };
    assert!(repair_managed_model_state(&mut cfg, tmp.path()));
    assert_eq!(cfg.ai_local_base_url, LLAMA_BASE_URL);
    assert!(!cfg.ai_local_quality);
    assert_eq!(cfg.ai_local_model, LEGACY_GEMMA_FILE);
    assert!(cfg.ai_local_prep_model.is_empty());
    assert!(!local_vision_available(&cfg, tmp.path()));
    assert!(!cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "off");

    make_complete(&llama_dir.join(GEMMA_FILE), GEMMA_SIZE);
    assert!(
        !repair_managed_model_state(&mut cfg, tmp.path()),
        "an explicit 4B selection must survive after 12B is installed"
    );
    assert_eq!(cfg.ai_local_model, LEGACY_GEMMA_FILE);
}

#[test]
fn engine_verification_uses_complete_legacy_4b_until_12b_exists() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();

    assert!(complete_fallback_llama_gguf(&llama_dir).is_none());

    let legacy = llama_dir.join(LEGACY_GEMMA_FILE);
    make_complete(&legacy, LEGACY_GEMMA_SIZE);
    assert_eq!(complete_fallback_llama_gguf(&llama_dir), Some(legacy));

    let current = llama_dir.join(GEMMA_FILE);
    make_complete(&current, GEMMA_SIZE);
    assert_eq!(complete_fallback_llama_gguf(&llama_dir), Some(current));
}

#[test]
fn selecting_local_provider_repairs_managed_state_before_prep_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::Config {
        ai_provider: "cloud".to_string(),
        ai_local_base_url: "http://[::1]:8080/v1".to_string(),
        ai_local_model: GEMMA26_FILE.to_string(),
        ai_local_prep_model: "stale-prep".to_string(),
        ai_local_quality: true,
        ..Default::default()
    };

    assert!(select_local_provider(&mut cfg, tmp.path()));
    assert_eq!(cfg.ai_provider, "local");
    assert_eq!(cfg.ai_local_base_url, LLAMA_BASE_URL);
    assert_eq!(cfg.ai_local_model, GEMMA_FILE);
    assert!(cfg.ai_local_prep_model.is_empty());
    assert_eq!(cfg.ai_endpoint(true).model, GEMMA_FILE);
}

/// The bar must show the fast vs smart model distinctly. Pin the friendly
/// label against the actual pinned GGUF constants.
#[test]
fn local_model_label_distinguishes_fallback_and_primary() {
    assert_eq!(local_model_label(GEMMA_FILE), "Gemma 12B");
    assert_eq!(local_model_label(GEMMA26_FILE), "Gemma 26B-A4B");
    assert_eq!(local_model_label("GEMMA-4-12B-IT.gguf"), "Gemma 12B");
    // A Gemma file with no size token → bare "Gemma" (never empty).
    assert_eq!(local_model_label("gemma-it.gguf"), "Gemma");
    // Non-Gemma local model → first filename token, never empty.
    assert_eq!(local_model_label("qwen2.5-7b-instruct.gguf"), "qwen2");
    assert_eq!(local_model_label(""), "—");
    assert_eq!(local_model_label("Qwen-14B.gguf"), "Qwen");
    assert_eq!(local_model_label("Mistral-12B.gguf"), "Mistral");
    assert_eq!(local_model_label(LEGACY_GEMMA_FILE), "Gemma 4B");
}

/// Each managed model gets only its matching complete projector on a compatible
/// engine build.
#[test]
fn mmproj_attach_rules_are_model_specific() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(mmproj_for_model(dir, &dir.join(GEMMA_FILE)).is_none());
    make_complete(&dir.join(MMPROJ_FILE), MMPROJ_SIZE);
    assert!(mmproj_for_model(dir, &dir.join(GEMMA_FILE)).is_none());
    std::fs::write(dir.join(".llama-build"), format!("b{GEMMA4UV_MIN_BUILD}")).unwrap();
    assert_eq!(
        mmproj_for_model(dir, &dir.join(GEMMA_FILE)),
        Some(dir.join(MMPROJ_FILE))
    );
    make_complete(&dir.join(MMPROJ26_FILE), MMPROJ26_SIZE);
    std::fs::write(dir.join(".llama-build"), format!("b{GEMMA26_MIN_BUILD}")).unwrap();
    assert_eq!(
        mmproj_for_model(dir, &dir.join(GEMMA26_FILE)),
        Some(dir.join(MMPROJ26_FILE))
    );
    // Non-Gemma model never gets a Gemma projector.
    assert!(mmproj_for_model(dir, &dir.join("qwen2.5-7b.gguf")).is_none());
}

#[test]
fn primary_model_requires_the_tested_llama_build() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(!llama_build_supports_26b(tmp.path()));
    std::fs::write(
        tmp.path().join(".llama-build"),
        format!("b{}", GEMMA26_MIN_BUILD - 1),
    )
    .unwrap();
    assert!(!llama_build_supports_26b(tmp.path()));
    std::fs::write(
        tmp.path().join(".llama-build"),
        format!("b{GEMMA26_MIN_BUILD}"),
    )
    .unwrap();
    assert!(llama_build_supports_26b(tmp.path()));
}

/// The owner matrix is minimum-RAM based: each VRAM tier keeps its profile at
/// the documented minimum and at any larger RAM value, while insufficient or
/// missing inputs stay `Unknown` (never promoted into a stronger profile).
#[test]
fn owner_hardware_matrix_is_minimum_ram() {
    use HardwareModelProfile::*;
    let cases: &[(Option<u64>, Option<u64>, HardwareModelProfile)] = &[
        // Exact minimums.
        (Some(8), Some(16), Fallback12B),
        (Some(8), Some(32), Primary26Vram8),
        (Some(12), Some(24), Primary26Vram12),
        (Some(16), Some(32), Primary26Vram16),
        // Extra RAM beyond the minimum keeps the tier (monotonic).
        (Some(8), Some(64), Primary26Vram8),
        (Some(12), Some(64), Primary26Vram12),
        (Some(16), Some(64), Primary26Vram16),
        // 8 VRAM with RAM inside the 16..31 fallback band.
        (Some(8), Some(24), Fallback12B),
        // Insufficient RAM for the VRAM tier.
        (Some(16), Some(24), Unknown),
        (Some(12), Some(16), Unknown),
        (Some(8), Some(8), Unknown),
        // Missing inputs.
        (None, Some(32), Unknown),
        (Some(16), None, Unknown),
        (None, None, Unknown),
    ];
    for (vram, ram, want) in cases {
        assert_eq!(
            select_hardware_model_profile(*vram, *ram),
            *want,
            "vram={vram:?} ram={ram:?}"
        );
    }
}

/// Tester regression: 16 GiB VRAM + 64 GiB RAM must flow through discovery to
/// Primary26Vram16 (previously rejected as Unknown), keeping Auto compact at
/// 16K while K96 and the profile ceiling both reach 96K.
#[test]
fn tester_16vram_64ram_gets_primary26_and_full_context() {
    let profile = hardware_profile_from_discovery(Some(16), Some(64));
    assert_eq!(profile, HardwareModelProfile::Primary26Vram16);
    assert!(primary_26b_allowed(profile));
    assert_eq!(profile.context_tokens(false), 98_304);
    assert_eq!(
        LocalContextPreset::Auto.context_tokens(profile, false),
        16_384
    );
    assert_eq!(
        LocalContextPreset::K96.context_tokens(profile, false),
        98_304
    );
}

#[test]
fn vram_release_uses_the_largest_dedicated_adapter_and_requires_a_drop() {
    assert_eq!(
        parse_nvidia_memory_mib("512, 8192\n1537, 16384\n"),
        Some((1537, 16384))
    );
    assert_eq!(parse_nvidia_memory_mib("not available\n"), None);
    assert!(vram_has_released(8192, Some(2048)));
    assert!(vram_has_released(8192, Some(8128)));
    assert!(!vram_has_released(8192, Some(8129)));
    assert!(!vram_has_released(8192, Some(8192)));
    assert!(!vram_has_released(8192, None));
    assert!(vram_is_at_baseline(2048, Some(2112)));
    assert!(!vram_is_at_baseline(2048, Some(2113)));
    assert!(!vram_is_at_baseline(2048, None));
}

#[test]
fn only_confirmed_profiles_allow_manual_primary_selection() {
    assert!(!primary_26b_allowed(HardwareModelProfile::Unknown));
    assert!(!primary_26b_allowed(HardwareModelProfile::Fallback12B));
    assert!(primary_26b_allowed(HardwareModelProfile::Primary26Vram8));
    assert!(primary_26b_allowed(HardwareModelProfile::Primary26Vram12));
    assert!(primary_26b_allowed(HardwareModelProfile::Primary26Vram16));
}

#[test]
fn discovery_normalizes_near_nominal_nvidia_vram_and_system_ram() {
    use HardwareModelProfile::*;
    for (vram, ram, expected) in [
        (Some(8), 32, Primary26Vram8),
        (Some(12), 24, Primary26Vram12),
        (Some(16), 32, Primary26Vram16),
        (None, 32, Unknown), // No NVIDIA memory reading.
        // An integrated GPU can reserve 1 GiB of installed RAM.
        (Some(16), 31, Primary26Vram16),
        (Some(8), 31, Primary26Vram8),
        (Some(12), 31, Primary26Vram12),
        (Some(8), 15, Fallback12B),
        // A card can report 1 GiB less than its nominal capacity.
        (Some(15), 32, Primary26Vram16),
        (Some(11), 32, Primary26Vram12),
        (Some(7), 16, Fallback12B),
        (Some(6), 32, Unknown),
    ] {
        assert_eq!(
            hardware_profile_from_discovery(vram, Some(ram)),
            expected,
            "vram={vram:?}, ram={ram}"
        );
    }
}

#[test]
fn normalization_snaps_near_nominal_readings_to_approved_tiers() {
    // VRAM: ±1 GiB around each approved tier (8, 12, 16).
    assert_eq!(normalize_vram_gib(7), 8);
    assert_eq!(normalize_vram_gib(8), 8);
    assert_eq!(normalize_vram_gib(9), 8);
    assert_eq!(normalize_vram_gib(11), 12);
    assert_eq!(normalize_vram_gib(12), 12);
    assert_eq!(normalize_vram_gib(13), 12);
    assert_eq!(normalize_vram_gib(15), 16);
    assert_eq!(normalize_vram_gib(16), 16);
    assert_eq!(normalize_vram_gib(17), 16);

    // RAM: ±1 GiB around each approved tier (16, 24, 32).
    assert_eq!(normalize_ram_gib(15), 16);
    assert_eq!(normalize_ram_gib(16), 16);
    assert_eq!(normalize_ram_gib(17), 16);
    assert_eq!(normalize_ram_gib(23), 24);
    assert_eq!(normalize_ram_gib(24), 24);
    assert_eq!(normalize_ram_gib(25), 24);
    assert_eq!(normalize_ram_gib(31), 32);
    assert_eq!(normalize_ram_gib(32), 32);
    assert_eq!(normalize_ram_gib(33), 32);
}

#[test]
fn normalization_never_promotes_clearly_smaller_hardware() {
    for vram in [4, 6, 10, 14, 18] {
        assert_eq!(normalize_vram_gib(vram), vram);
    }
    for ram in [14, 22, 26, 30, 34] {
        assert_eq!(normalize_ram_gib(ram), ram);
    }
}

#[test]
fn vulkan_detection_ignores_a_software_adapter_beside_a_real_gpu() {
    let software = "GPU0:\n deviceType = PHYSICAL_DEVICE_TYPE_CPU\n deviceName = llvmpipe";
    assert!(!vulkan_has_hardware(software));
    assert!(!vulkan_has_hardware("GPU0:\n deviceName = lavapipe"));
    for kind in ["DISCRETE_GPU", "INTEGRATED_GPU"] {
        let hardware = format!("GPU1:\n deviceType = PHYSICAL_DEVICE_TYPE_{kind}");
        assert!(vulkan_has_hardware(&format!("{hardware}\n{software}")));
        assert!(vulkan_has_hardware(&format!("{software}\n{hardware}")));
    }
}

#[test]
fn strongest_adapter_vram_normalizes_correctly() {
    // Multi-GPU nvidia-smi output: iGPU (512 MiB) + dGPU (16384 MiB).
    // parse_nvidia_memory_mib picks the strongest (max total).
    let (used, total) = parse_nvidia_memory_mib("128, 512\n1024, 16384\n").unwrap();
    assert_eq!((used, total), (1024, 16384));
    // Same GiB conversion as detect_nvidia_vram_gib: round-to-nearest.
    let vram_gib = vram_mib_to_gib(total);
    assert_eq!(vram_mib_to_gib(15 * 1024 + 511), 15);
    assert_eq!(vram_mib_to_gib(15 * 1024 + 512), 16);
    assert_eq!(vram_gib, 16);
    assert_eq!(normalize_vram_gib(vram_gib), 16);

    // Strongest adapter reports 15360 MiB (some 16 GiB cards underreport).
    let (_, total_under) = parse_nvidia_memory_mib("256, 512\n900, 15360\n").unwrap();
    let vram_under = vram_mib_to_gib(total_under);
    assert_eq!(vram_under, 15, "15360 MiB rounds to 15 GiB");
    assert_eq!(
        normalize_vram_gib(vram_under),
        16,
        "15 GiB snaps back to the 16 GiB tier"
    );
}

#[test]
fn launcher_uses_fixed_context_with_the_confirmed_hardware_matrix() {
    let cases = [
        (
            HardwareModelProfile::Fallback12B,
            false,
            LocalContextPreset::K32,
            "32768",
            "34",
            None,
            false,
        ),
        (
            HardwareModelProfile::Primary26Vram8,
            false,
            LocalContextPreset::K32,
            "32768",
            "99",
            Some("20"),
            false,
        ),
        (
            HardwareModelProfile::Primary26Vram8,
            true,
            LocalContextPreset::K64,
            "32768",
            "99",
            Some("20"),
            true,
        ),
        (
            HardwareModelProfile::Primary26Vram12,
            false,
            LocalContextPreset::K64,
            "65536",
            "99",
            Some("8"),
            false,
        ),
        (
            HardwareModelProfile::Primary26Vram12,
            true,
            LocalContextPreset::K96,
            "65536",
            "99",
            Some("8"),
            true,
        ),
        (
            HardwareModelProfile::Primary26Vram16,
            true,
            LocalContextPreset::K96,
            "98304",
            "99",
            None,
            false,
        ),
    ];
    for (profile, prep, preset, context, ngl, ncmoe, q8) in cases {
        let args = llama_server_args("model.gguf", "alias", None, false, profile, preset, prep);
        assert!(args.windows(2).any(|pair| pair == ["-c", context]));
        assert!(args.windows(2).any(|pair| pair == ["-ngl", ngl]));
        assert!(args.windows(2).any(|pair| pair == ["-np", "1"]));
        assert!(args.iter().any(|arg| arg == "--no-mmap"));
        assert_eq!(
            args.windows(2)
                .find(|pair| pair.first().is_some_and(|arg| arg == "-ncmoe"))
                .and_then(|pair| pair.get(1))
                .map(String::as_str),
            ncmoe
        );
        assert_eq!(args.iter().any(|arg| arg == "-ctk"), q8);
        assert_eq!(args.iter().any(|arg| arg == "-ctv"), q8);
    }

    let unknown = llama_server_args(
        "model.gguf",
        "alias",
        Some("vision.gguf"),
        false,
        HardwareModelProfile::Unknown,
        LocalContextPreset::Auto,
        false,
    );
    #[cfg(windows)]
    assert!(!unknown.iter().any(|arg| arg == "-ngl"));
    #[cfg(target_os = "macos")]
    assert!(unknown.windows(2).any(|pair| pair == ["-ngl", "99"]));
    assert!(unknown.windows(2).any(|pair| pair == ["--alias", "alias"]));
    let cpu = llama_server_args(
        "model.gguf",
        "alias",
        None,
        true,
        HardwareModelProfile::Unknown,
        LocalContextPreset::Auto,
        false,
    );
    assert!(cpu.windows(2).any(|pair| pair == ["-ngl", "0"]));
}

#[test]
fn context_presets_are_compact_clamped_and_stable() {
    let known = HardwareModelProfile::Primary26Vram16;
    let weak = HardwareModelProfile::Unknown;
    assert_eq!(
        LocalContextPreset::Auto.context_tokens(known, false),
        16_384
    );
    assert_eq!(LocalContextPreset::Auto.context_tokens(weak, false), 8_192);
    assert_eq!(LocalContextPreset::K96.context_tokens(known, true), 98_304);
    assert_eq!(LocalContextPreset::K96.context_tokens(weak, true), 8_192);

    for (index, value) in ["auto", "8k", "16k", "32k", "64k", "96k"]
        .into_iter()
        .enumerate()
    {
        let preset = LocalContextPreset::from_config(value);
        assert_eq!(preset.index(), index as i32);
        assert_eq!(LocalContextPreset::from_index(index as i32), preset);
        assert_eq!(preset.as_config(), value);
    }
    assert_eq!(
        LocalContextPreset::from_config("invalid"),
        LocalContextPreset::Auto
    );
    assert_eq!(LocalContextPreset::K8.estimated_vram_delta_mib(known), -168);
    assert_eq!(
        LocalContextPreset::K96.estimated_vram_delta_mib(known),
        1_687
    );
    assert_eq!(
        ManagedModel::from_config(LEGACY_GEMMA_FILE, false),
        ManagedModel::Legacy4B
    );
    assert_eq!(
        ManagedModel::from_config(GEMMA_FILE, true),
        ManagedModel::Primary26B
    );
    assert_eq!(ManagedModel::from_index(0).index(), 0);
    assert_eq!(ManagedModel::from_index(1).index(), 1);
    assert_eq!(ManagedModel::from_index(2).index(), 2);
    assert!(
        estimated_total_vram_mib(ManagedModel::Legacy4B, LocalContextPreset::Auto, known)
            < estimated_total_vram_mib(ManagedModel::Fallback12B, LocalContextPreset::Auto, known)
    );
    assert!(
        estimated_total_vram_mib(ManagedModel::Primary26B, LocalContextPreset::K8, known)
            < estimated_total_vram_mib(ManagedModel::Primary26B, LocalContextPreset::K96, known)
    );
}

#[test]
fn vision_memory_warning_is_explicitly_unknown() {
    let root = Path::new("C:/root");
    let primary = local_model_resource_warning(root, LLAMA_BASE_URL, GEMMA26_FILE);
    let fallback = local_model_resource_warning(root, LLAMA_BASE_URL, GEMMA_FILE);
    let legacy = local_model_resource_warning(root, LLAMA_BASE_URL, LEGACY_GEMMA_FILE);
    assert!(primary.contains("Память для vision: неизвестно"));
    assert!(fallback.contains("Память для vision: неизвестно"));
    assert!(legacy.contains("Память для vision: неизвестно"));
}

#[test]
fn managed_endpoint_accepts_ipv4_hostname_and_ipv6_loopback_only() {
    for endpoint in [
        "http://127.0.0.1:8080/v1",
        "http://localhost:8080/v1/",
        "http://[::1]:8080/v1",
    ] {
        assert!(is_managed_llama_endpoint(endpoint), "{endpoint}");
    }
    for endpoint in [
        "https://localhost:8080/v1",
        "http://127.0.0.1:11434/v1",
        "http://10.0.0.8:8080/v1",
        "http://[::2]:8080/v1",
    ] {
        assert!(!is_managed_llama_endpoint(endpoint), "{endpoint}");
    }
}

#[test]
fn whisper_autostart_requires_the_bundled_unauthenticated_route() {
    let mut cfg = crate::config::Config {
        stt_provider: "whisper".into(),
        ..Default::default()
    };
    for address in [
        WHISPER_BASE_URL,
        "http://localhost:8081/v1/",
        "http://[::1]:8081/v1",
    ] {
        cfg.stt_whisper_url = address.into();
        assert!(is_managed_whisper_config(&cfg));
    }
    for address in [
        "http://speech.invalid:8081/v1",
        "http://localhost:8081/tenant/v1",
        "http://localhost:8081/v1?model=custom",
        "https://localhost:8081/v1",
        "http://localhost:9090/host:8081/v1",
        "http://localhost:8080/v1",
    ] {
        cfg.stt_whisper_url = address.into();
        assert!(!is_managed_whisper_config(&cfg));
    }
    cfg.stt_whisper_url = WHISPER_BASE_URL.into();
    cfg.stt_whisper_bearer = "external-fixture".into();
    assert!(!is_managed_whisper_config(&cfg));
    cfg.stt_whisper_bearer.clear();
    cfg.stt_provider = "cloud".into();
    assert!(!is_managed_whisper_config(&cfg));
}

#[test]
fn strict_readiness_rejects_http_errors_wrong_model_and_malformed_choices() {
    let models = r#"{"data":[{"id":"gemma-26"}]}"#;
    let completion = r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#;
    assert!(expected_model_is_ready(
        true, models, "gemma-26", true, completion
    ));
    assert!(!expected_model_is_ready(
        false, models, "gemma-26", true, completion
    ));
    assert!(!expected_model_is_ready(
        true, models, "gemma-12", true, completion
    ));
    assert!(!expected_model_is_ready(
        true,
        models,
        "gemma-26",
        true,
        r#"{"choices":[{}]}"#
    ));
}

#[cfg(windows)]
fn spawn_stale_llama_server(
    expected: &'static str,
) -> (String, mpsc::Sender<()>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (stop_tx, stop_rx) = mpsc::channel();
    let server = thread::spawn(move || loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let mut request = [0_u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let body = if request[..read].starts_with(b"GET /v1/models") {
                    format!(r#"{{"data":[{{"id":"{expected}"}}]}}"#)
                } else {
                    r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#.to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if stop_rx.recv_timeout(Duration::from_millis(10)).is_ok() {
                    return;
                }
            }
            Err(_) => return,
        }
    });
    (base_url, stop_tx, server)
}

/// A stale listener may still advertise the requested model and answer a
/// completion after the freshly launched server loses the bind race. Install
/// readiness must reject that reply because its own child has already exited.
#[cfg(windows)]
#[test]
fn strict_readiness_rejects_stale_server_after_new_child_exits() {
    const EXPECTED: &str = "newly-launched-model";
    let (base_url, stop, server) = spawn_stale_llama_server(EXPECTED);
    let models_url = format!("{base_url}/models");
    let completion_url = format!("{base_url}/chat/completions");
    let probe_deadline = Instant::now() + Duration::from_secs(2);
    let (models, completion) = loop {
        let models = curl_success_body(&["-f", "-sS", "--max-time", "1", &models_url]);
        let completion = curl_success_body(&[
            "-f",
            "-sS",
            "--max-time",
            "1",
            "-X",
            "POST",
            &completion_url,
            "-H",
            "Content-Type: application/json",
            "-d",
            r#"{"model":"newly-launched-model","messages":[{"role":"user","content":"hi"}],"max_tokens":1}"#,
        ]);
        if expected_model_is_ready(
            models.is_some(),
            models.as_deref().unwrap_or_default(),
            EXPECTED,
            completion.is_some(),
            completion.as_deref().unwrap_or_default(),
        ) || Instant::now() >= probe_deadline
        {
            break (models, completion);
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        expected_model_is_ready(
            models.is_some(),
            models.as_deref().unwrap_or_default(),
            EXPECTED,
            completion.is_some(),
            completion.as_deref().unwrap_or_default(),
        ),
        "models={models:?} completion={completion:?}"
    );

    let mut child = spawn_exiting_child();
    let _ = child.wait();
    let mut children = [child];
    assert!(
        !wait_for_expected_model_at(
            &base_url,
            EXPECTED,
            Duration::from_secs(1),
            &mut children[0]
        ),
        "a stale exact-model response must not verify an exited new child"
    );
    let _ = stop.send(());
    server.join().unwrap();
}

fn spawn_exiting_child() -> Child {
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "exit 0"]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        command
    };
    command.spawn().unwrap()
}

#[test]
fn failed_llama_without_a_listener_is_stopped_without_touching_whisper() {
    let llama = long_running_child();
    let pid = llama.id();
    let mut servers = InstallServerCleanup {
        llama: Some(llama),
        whisper: Some(long_running_child()),
    };
    servers.stop_llama();
    assert!(!process_is_running(pid));
    assert!(servers.whisper.as_mut().is_some_and(launched_llama_alive));
    assert!(servers.llama.is_none());
}

#[test]
fn cancel_after_launch_takes_priority_over_readiness() {
    let mut servers = InstallServerCleanup {
        llama: Some(long_running_child()),
        whisper: Some(spawn_exiting_child()),
    };
    let cancel = AtomicBool::new(true);
    assert_eq!(
        servers
            .llama_ready("unused", &cancel)
            .unwrap_err()
            .to_string(),
        CANCEL_SENTINEL
    );
    assert_eq!(
        wait_whisper_ready(
            servers.whisper.as_mut().unwrap(),
            Duration::from_secs(30),
            &cancel
        )
        .unwrap_err()
        .to_string(),
        CANCEL_SENTINEL
    );
    assert_eq!(
        verify_gpu_offload(0, &cancel).unwrap_err().to_string(),
        CANCEL_SENTINEL
    );
}

#[test]
fn http_readiness_distinguishes_a_warming_llama_from_a_foreign_listener() {
    assert!(llama_response_is_live(
        "{\"data\":[{\"id\":\"model\"}]}\n200"
    ));
    assert!(llama_response_is_live(
        "{\"error\":{\"message\":\"Loading model\"}}\n503"
    ));
    for response in [
        "not found\n404",
        "running\n200",
        "{}\n503",
        "{\"data\":[]}\n200",
        "{\"data\":[{\"id\":\" \"}]}\n200",
        "{\"data\":[{\"id\":\"model\"}]}\n404",
    ] {
        assert!(!llama_response_is_live(response), "{response}");
    }
    assert!(http_success("200"));
    assert!(http_success("204"));
    for status in ["000", "301", "404", "503", ""] {
        assert!(!http_success(status));
    }
}

#[test]
fn rollback_records_the_effective_model_and_original_context() {
    let tmp = tempfile::tempdir().unwrap();
    let llama = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama).unwrap();
    make_complete(&llama.join(GEMMA_FILE), GEMMA_SIZE);
    let old = ManagedLlamaChoice::new(true, LocalContextPreset::K32);
    let actual = effective_llama_choice(tmp.path(), &old);
    assert_eq!(
        actual,
        ManagedLlamaChoice::new(false, LocalContextPreset::K32)
    );
    assert_eq!(
        rollback_outcome(&old, &actual),
        ModelSwitch::FallbackStarted
    );
    assert_eq!(rollback_outcome(&actual, &actual), ModelSwitch::RolledBack);
}

#[test]
fn disk_preflight_counts_only_the_missing_part_of_a_resumed_download() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("partial");
    assert_eq!(remaining_bytes(&file, 100), 100);
    std::fs::write(&file, [0_u8; 90]).unwrap();
    assert_eq!(remaining_bytes(&file, 100), 10);
    assert_eq!(remaining_bytes(&file, 90), 0);
    assert_eq!(remaining_bytes(&file, 75), 0);
}

#[test]
fn find_exe_accepts_a_native_name_and_skips_a_directory_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(tmp.path(), tmp.path().join("loop")).unwrap();
    std::fs::write(bin.join("llama-server"), b"fixture").unwrap();
    assert_eq!(
        find_exe(tmp.path(), "LLAMA-SERVER.EXE"),
        Some(bin.join("llama-server"))
    );
    assert_eq!(find_exe(tmp.path(), "absent"), None);
}

#[test]
fn build_tag_parses_with_or_without_b() {
    assert_eq!(parse_build_tag("b9626"), Some(9626));
    assert_eq!(parse_build_tag("  b9626\n"), Some(9626));
    assert_eq!(parse_build_tag("9626"), Some(9626));
    assert_eq!(parse_build_tag(""), None);
    assert_eq!(parse_build_tag("master"), None);
}

/// The engine-update throttle: no engine → never (install()'s job); engine
/// present + no stamp → check now; fresh stamp → wait; stale stamp → check.
#[test]
fn engine_update_throttle() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let llama = root.join("llama.cpp");
    std::fs::create_dir_all(&llama).unwrap();
    // No llama-server.exe yet → updater stays out of the way.
    assert!(!should_check_engine_update(root));
    // Pretend an engine is installed.
    std::fs::write(llama.join("llama-server.exe"), b"x").unwrap();
    // No .update-check stamp → check now.
    assert!(should_check_engine_update(root));
    // A fresh stamp → within the throttle window → skip.
    std::fs::write(llama.join(".update-check"), now_unix().to_string()).unwrap();
    assert!(!should_check_engine_update(root));
    // A stamp older than the interval → check again.
    let stale = now_unix().saturating_sub(ENGINE_UPDATE_THROTTLE_SECS + 1);
    std::fs::write(llama.join(".update-check"), stale.to_string()).unwrap();
    assert!(should_check_engine_update(root));
}

fn native_engine_fixture_names() -> (&'static str, &'static str) {
    if cfg!(target_os = "linux") {
        ("llama-server", "libggml.so.0")
    } else if cfg!(target_os = "macos") {
        ("llama-server", "libggml.dylib")
    } else {
        ("llama-server.exe", "ggml.dll")
    }
}

/// The binary swap backs up every overwritten live file and copies new ones
/// in, and `.gguf` models (absent from staging) are never touched.
#[test]
fn swap_backs_up_and_overwrites_keeping_models() {
    let (server, library) = native_engine_fixture_names();
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("llama.cpp");
    let staging = tmp.path().join("staging");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    // Live: old engine + a precious model.
    std::fs::write(live.join(server), b"OLD-EXE").unwrap();
    std::fs::write(live.join(library), b"OLD-DLL").unwrap();
    std::fs::write(live.join("gemma.gguf"), b"MODEL").unwrap();
    // Staging: new engine binaries only (no model).
    std::fs::write(staging.join(server), b"NEW-EXE").unwrap();
    std::fs::write(staging.join(library), b"NEW-DLL").unwrap();

    let backup = create_unique_engine_backup(tmp.path(), &live, None)
        .unwrap()
        .backup_dir;
    copy_engine_files_only(&staging, &live).unwrap();

    // New binaries are in place.
    assert_eq!(std::fs::read(live.join(server)).unwrap(), b"NEW-EXE");
    assert_eq!(std::fs::read(live.join(library)).unwrap(), b"NEW-DLL");
    // The model is untouched.
    assert_eq!(std::fs::read(live.join("gemma.gguf")).unwrap(), b"MODEL");
    // The old binaries are backed up; the model was not (never overwritten).
    assert_eq!(std::fs::read(backup.join(server)).unwrap(), b"OLD-EXE");
    assert_eq!(std::fs::read(backup.join(library)).unwrap(), b"OLD-DLL");
    assert!(!backup.join("gemma.gguf").exists());
}

#[test]
fn prune_engine_backups_keeps_count_and_spares_manual_and_live() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in [
        "llama.cpp.backup-b9000",    // updater-made (ours)
        "llama.cpp.backup-b9100",    // updater-made (ours)
        "llama.cpp.backup-prev",     // updater-made, no-stamp variant (ours)
        "llama.cpp.backup-may",      // a MANUAL snapshot — must be spared
        "llama.cpp.backup-baseline", // manual, starts with -b but NOT digits
        "llama.cpp",                 // the live engine dir — must be spared
    ] {
        std::fs::create_dir_all(root.join(name)).unwrap();
    }
    // keep >= count of ours → no-op.
    assert_eq!(prune_engine_backups(root, 10), 0);
    // keep 0 → all THREE updater backups removed; manual + live untouched.
    assert_eq!(prune_engine_backups(root, 0), 3);
    assert!(!root.join("llama.cpp.backup-b9000").exists());
    assert!(!root.join("llama.cpp.backup-b9100").exists());
    assert!(!root.join("llama.cpp.backup-prev").exists());
    assert!(
        root.join("llama.cpp.backup-may").exists(),
        "manual backup spared"
    );
    assert!(
        root.join("llama.cpp.backup-baseline").exists(),
        "manual `-b…`-but-not-digits backup spared"
    );
    assert!(root.join("llama.cpp").exists(), "live engine dir spared");
}

/// v0.10.2 — the GigaAM vocab is BUNDLED (include_bytes) so the install never
/// depends on the flaky HF download (HF served an HTML error page for it,
/// aborting installs). Guard the embedded asset is present + the right shape
/// (gigaam-v3 = 257 tokens, starts with the `<unk>` entry — NOT an HTML body).
#[test]
fn bundled_gigaam_vocab_is_sane() {
    assert!(
        GIGAAM_VOCAB.len() > 1000,
        "bundled vocab too small ({} bytes) — asset missing/truncated?",
        GIGAAM_VOCAB.len()
    );
    assert!(
        GIGAAM_VOCAB.starts_with(b"<unk>"),
        "vocab must start with the <unk> token (rules out an HTML error page)"
    );
    let lines = GIGAAM_VOCAB.iter().filter(|&&b| b == b'\n').count();
    assert!(lines >= 250, "expected ~257 vocab lines, got {lines}");
}

#[test]
fn cuda_version_parse() {
    assert_eq!(
        cuda_version_of("llama-b9410-bin-win-cuda-13.3-x64.zip"),
        Some((13, 3))
    );
    assert_eq!(
        cuda_version_of("llama-b1-bin-win-cuda-12.4-x64.zip"),
        Some((12, 4))
    );
    assert_eq!(cuda_version_of("llama-b1-bin-win-cpu-x64.zip"), None);
    // cudart name also contains the substring but we never feed it here
    assert_eq!(
        cuda_version_of("cudart-llama-bin-win-cuda-13.3-x64.zip"),
        Some((13, 3))
    );
}

#[test]
#[cfg(windows)]
fn pick_newest_cuda_and_matching_cudart() {
    let assets = vec![
        asset("llama-b9410-bin-win-cpu-x64.zip"),
        asset("llama-b9410-bin-win-cpu-arm64.zip"),
        asset("llama-b9410-bin-win-cuda-12.4-x64.zip"),
        asset("llama-b9410-bin-win-cuda-13.3-x64.zip"),
        asset("cudart-llama-bin-win-cuda-12.4-x64.zip"),
        asset("cudart-llama-bin-win-cuda-13.3-x64.zip"),
        asset("llama-b9410-bin-win-vulkan-x64.zip"),
    ];
    let pick = pick_llama(&assets, GpuKind::Nvidia).unwrap();
    assert_eq!(pick.version.as_deref(), Some("13.3"));
    assert!(pick
        .build_url
        .ends_with("llama-b9410-bin-win-cuda-13.3-x64.zip"));
    assert!(pick
        .cudart_url
        .unwrap()
        .ends_with("cudart-llama-bin-win-cuda-13.3-x64.zip"));
}

#[test]
#[cfg(windows)]
fn pick_cpu_when_forced() {
    let assets = vec![
        asset("llama-b9410-bin-win-cuda-13.3-x64.zip"),
        asset("cudart-llama-bin-win-cuda-13.3-x64.zip"),
        asset("llama-b9410-bin-win-cpu-x64.zip"),
    ];
    let pick = pick_llama(&assets, GpuKind::None).unwrap();
    assert!(pick.version.is_none());
    assert!(pick.cudart_url.is_none());
    assert!(pick.build_url.ends_with("llama-b9410-bin-win-cpu-x64.zip"));
}

#[test]
#[cfg(windows)]
fn pick_vulkan_for_non_nvidia_gpu() {
    // AMD/Intel (GpuKind::Other) → the Vulkan build, no cudart (Баг2).
    let assets = vec![
        asset("llama-b9410-bin-win-cpu-x64.zip"),
        asset("llama-b9410-bin-win-cuda-13.3-x64.zip"),
        asset("cudart-llama-bin-win-cuda-13.3-x64.zip"),
        asset("llama-b9410-bin-win-vulkan-x64.zip"),
    ];
    let pick = pick_llama(&assets, GpuKind::Other).unwrap();
    assert_eq!(pick.version.as_deref(), Some("Vulkan"));
    assert!(pick.cudart_url.is_none());
    assert!(pick
        .build_url
        .ends_with("llama-b9410-bin-win-vulkan-x64.zip"));
}

#[test]
#[cfg(windows)]
fn pick_cpu_when_non_nvidia_but_no_vulkan_asset() {
    // AMD/Intel machine but the release has no Vulkan build → CPU fallthrough.
    let assets = vec![
        asset("llama-b9410-bin-win-cpu-x64.zip"),
        asset("llama-b9410-bin-win-cuda-13.3-x64.zip"),
        asset("cudart-llama-bin-win-cuda-13.3-x64.zip"),
    ];
    let pick = pick_llama(&assets, GpuKind::Other).unwrap();
    assert!(pick.version.is_none());
    assert!(pick.cudart_url.is_none());
    assert!(pick.build_url.ends_with("llama-b9410-bin-win-cpu-x64.zip"));
}

#[test]
#[cfg(target_os = "linux")]
fn linux_installers_reject_windows_assets() {
    let assets = vec![
        asset("llama-b9410-bin-win-cpu-x64.zip"),
        asset("whisper-bin-x64.zip"),
    ];
    assert!(pick_llama(&assets, GpuKind::None).is_err());
    assert!(pick_whisper(&assets, true).is_err());
}

#[test]
#[cfg(target_os = "macos")]
fn pick_llama_macos_metal() {
    let assets = vec![
        asset("llama-b9410-bin-macos-x64.zip"),
        asset("llama-b9410-bin-macos-arm64.zip"),
    ];
    let pick = pick_llama(&assets, GpuKind::Other).unwrap();
    assert_eq!(pick.version.as_deref(), Some("Metal"));
    assert!(pick.cudart_url.is_none());
    assert!(pick.build_url.ends_with(&format!(
        "llama-b9410-bin-macos-{}.zip",
        native_archive_arch().unwrap()
    )));
}

#[test]
#[cfg(windows)]
fn pick_whisper_cpu_takes_plain_build() {
    let assets = vec![
        asset("whisper-bin-Win32.zip"),
        asset("whisper-blas-bin-x64.zip"),
        asset("whisper-cublas-12.4.0-bin-x64.zip"),
        asset("whisper-bin-x64.zip"),
    ];
    // force_cpu = true -> plain CPU build even though a cuBLAS build exists.
    assert!(pick_whisper(&assets, true)
        .unwrap()
        .0
        .ends_with("whisper-bin-x64.zip"));
}

#[test]
#[cfg(windows)]
fn pick_whisper_gpu_takes_highest_cublas() {
    let assets = vec![
        asset("whisper-bin-x64.zip"),
        asset("whisper-cublas-11.8.0-bin-x64.zip"),
        asset("whisper-cublas-12.4.0-bin-x64.zip"),
        asset("whisper-blas-bin-x64.zip"),
    ];
    // force_cpu = false -> highest-version cuBLAS (GPU) build.
    assert!(pick_whisper(&assets, false)
        .unwrap()
        .0
        .ends_with("whisper-cublas-12.4.0-bin-x64.zip"));
}

#[test]
#[cfg(windows)]
fn pick_whisper_gpu_falls_back_to_cpu_when_no_cublas() {
    let assets = vec![
        asset("whisper-bin-Win32.zip"),
        asset("whisper-blas-bin-x64.zip"),
        asset("whisper-bin-x64.zip"),
    ];
    // GPU requested but no cuBLAS asset in the release -> plain CPU build.
    assert!(pick_whisper(&assets, false)
        .unwrap()
        .0
        .ends_with("whisper-bin-x64.zip"));
}

#[test]
#[cfg(target_os = "macos")]
fn pick_whisper_macos() {
    let arch = native_archive_arch().unwrap();
    let native = format!("whisper-bin-macos-{arch}.zip");
    let assets = [asset("whisper-bin-x64.zip"), asset(&native)];
    assert!(pick_whisper(&assets, false).unwrap().0.ends_with(&native));
    assert!(pick_whisper(&assets[..1], false).is_err());
}

#[test]
fn macos_archives_ignore_wrong_platform_and_architecture_in_any_order() {
    for prefix in ["llama-b9410-bin-", "whisper-bin-"] {
        let assets = [
            asset(&format!("{prefix}macos-x64.zip")),
            asset(&format!("{prefix}macos-arm64.zip")),
            asset(&format!("{prefix}win-arm64.zip")),
        ];
        for (idx, arch) in ["x64", "arm64"].into_iter().enumerate() {
            assert_eq!(
                macos_archive(&assets, prefix, arch).unwrap().name,
                assets[idx].name
            );
        }
        assert!(macos_archive(&assets[..1], prefix, "arm64").is_err());
        assert!(macos_archive(&assets[2..], prefix, "arm64").is_err());
    }
}

#[test]
fn windows_skips_a_newer_incomplete_cuda_upload() {
    let assets = [
        asset("llama-b9410-bin-win-cuda-13.3-x64.zip"),
        asset("llama-b9410-bin-win-cuda-12.4-x64.zip"),
        asset("cudart-llama-bin-win-cuda-12.4-x64.zip"),
    ];
    let pick = pick_llama_windows_with_cuda(&assets, GpuKind::Nvidia, None).unwrap();
    assert_eq!(pick.version.as_deref(), Some("12.4"));
    assert_eq!(
        pick.cudart_url.as_deref(),
        Some(assets[2].browser_download_url.as_str())
    );
}

#[test]
fn linux_whisper_requires_the_native_architecture() {
    let assets = [
        asset("whisper-bin-ubuntu-x64.tar.gz"),
        asset("whisper-bin-ubuntu-arm64.tar.gz"),
    ];
    for (idx, arch) in ["x64", "arm64"].into_iter().enumerate() {
        assert!(pick_whisper_linux(&assets, arch)
            .unwrap()
            .0
            .ends_with(&assets[idx].name));
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "hits the live GitHub API (run with --ignored)"]
fn live_pick_llama_macos_metal() {
    let assets = github_assets(LLAMA_REPO).unwrap();
    let pick = pick_llama(&assets, GpuKind::Other).unwrap();
    assert_eq!(pick.version.as_deref(), Some("Metal"));
    assert!(pick.build_url.contains("-bin-macos-"));
    assert!(pick.cudart_url.is_none());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
#[ignore = "hits the live GitHub API (run with --ignored)"]
fn live_pick_llama_linux_cpu_and_whisper() {
    let assets = github_assets(LLAMA_REPO).unwrap();
    let pick = pick_llama(&assets, GpuKind::None).unwrap();
    assert!(pick.build_url.contains("-bin-ubuntu-"));
    assert!(pick.build_url.ends_with("-x64.tar.gz"));
    assert!(pick.cudart_url.is_none());
    let whisper = github_assets(WHISPER_REPO).unwrap();
    assert!(pick_whisper(&whisper, true)
        .unwrap()
        .0
        .ends_with("whisper-bin-ubuntu-x64.tar.gz"));
}

#[cfg(windows)]
#[test]
#[ignore = "hits the live GitHub API (run with --ignored)"]
fn live_pick_llama_is_blackwell_capable() {
    let assets = github_assets(LLAMA_REPO).unwrap();
    let pick = pick_llama(&assets, GpuKind::Nvidia).unwrap();
    let v = pick.version.expect("a CUDA build should exist");
    let mut it = v.split('.');
    let maj: u32 = it.next().unwrap().parse().unwrap();
    let min: u32 = it.next().unwrap().parse().unwrap();
    // Blackwell (RTX 50xx) needs CUDA >= 12.8; the newest pick must satisfy it.
    assert!(
        maj > 12 || (maj == 12 && min >= 8),
        "picked CUDA {v} is too old for Blackwell"
    );
    assert!(
        pick.cudart_url.is_some(),
        "a matching cudart must be picked"
    );
    // whisper picker against the live release too: GPU path must land on a
    // cuBLAS build (Blackwell-capable via PTX JIT), CPU path on the plain build.
    let wassets = github_assets(WHISPER_REPO).unwrap();
    assert!(pick_whisper(&wassets, false).unwrap().0.contains("cuda"));
    assert!(pick_whisper(&wassets, true)
        .unwrap()
        .0
        .ends_with("whisper-bin-x64.zip"));
}

#[test]
fn compute_apps_must_match_the_managed_pid() {
    assert_eq!(compute_app_active("123\n456\n", 123), Some(true));
    assert_eq!(compute_app_active("1123\n456\n", 123), Some(false));
    assert_eq!(compute_app_active("", 123), Some(false));
    assert_eq!(compute_app_active("[N/A]\n", 123), None);
}

#[cfg(windows)]
#[test]
fn listener_pids_on_port_parses_only_listening_target_port() {
    let netstat = "\
  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:8080         0.0.0.0:0              LISTENING       111
  TCP    127.0.0.1:8081         0.0.0.0:0              LISTENING       222
  TCP    127.0.0.1:8080         127.0.0.1:50000        ESTABLISHED     333
  TCP    [::1]:8080             [::]:0                 LISTENING       111
";
    assert_eq!(listener_pids_on_port(netstat, "8080"), vec!["111"]);
    assert_eq!(listener_pids_on_port(netstat, "8081"), vec!["222"]);
}

#[cfg(windows)]
#[test]
fn path_is_under_root_rejects_sibling_prefix() {
    let root = "c:\\users\\me\\suflyor-local-ai";
    assert!(path_is_under_root(
        "C:\\Users\\Me\\suflyor-local-ai\\llama.cpp\\llama-server.exe",
        root
    ));
    assert!(path_is_under_root("C:\\Users\\Me\\suflyor-local-ai", root));
    assert!(!path_is_under_root(
        "C:\\Users\\Me\\suflyor-local-ai-old\\llama-server.exe",
        root
    ));
    assert!(!path_is_under_root("", root));
}

#[test]
fn install_defaults_to_launching() {
    assert!(!InstallOptions::default().download_only);
}

#[test]
fn apply_download_result_only_records_local_assets_and_keeps_providers() {
    for provider in ["cloud", "openai", "anthropic", "codex", "local"] {
        for (stt, vision) in [
            ("cloud", "cloud"),
            ("gigaam", "openai"),
            ("whisper", "same"),
            ("cloud", "local"),
        ] {
            let mut cfg = crate::config::Config {
                ai_provider: provider.to_string(),
                stt_provider: stt.to_string(),
                vision_provider: vision.to_string(),
                ai_local_base_url: "http://localhost:9999/v1".to_string(),
                ai_local_custom_gguf: "custom.gguf".to_string(),
                ai_local_prep_model: "old-prep".to_string(),
                groq_api_key: "gsk_secret".to_string(),
                ai_bearer: "bridge_secret".to_string(),
                ..Default::default()
            };
            let before = serde_json::to_value(&cfg).unwrap();
            let vision_before = cfg.vision_endpoint();
            let mut res = local_result(true, true);
            res.on_gpu = false;
            apply_download_result(&mut cfg, &res);
            assert_eq!(cfg.ai_provider, provider);
            assert_eq!(cfg.stt_provider, stt);
            assert_eq!(cfg.vision_provider, vision);
            let vision_after = cfg.vision_endpoint();
            assert_eq!(
                vision_after
                    .as_ref()
                    .map(|e| (&e.base_url, &e.bearer, &e.model)),
                vision_before
                    .as_ref()
                    .map(|e| (&e.base_url, &e.bearer, &e.model)),
                "download-only must preserve the resolved screenshot route"
            );
            assert_eq!(cfg.stt_gigaam_dir, res.stt_gigaam_dir);
            let mut after = serde_json::to_value(&cfg).unwrap();
            after["stt_gigaam_dir"] = before["stt_gigaam_dir"].clone();
            assert_eq!(
                after, before,
                "download application must leave all other settings alone"
            );
        }
    }
}

#[test]
fn apply_download_result_keeps_a_working_gigaam_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let own = tmp.path().join("own-gigaam");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("model.int8.onnx"), b"model").unwrap();
    let mut cfg = crate::config::Config {
        stt_provider: "gigaam".to_string(),
        stt_gigaam_dir: own.to_string_lossy().into_owned(),
        stt_whisper_url: "http://whisper.lan:9000/v1".to_string(),
        ..Default::default()
    };
    let res = local_result(false, false);
    assert!(!res.stt_gigaam_dir.is_empty());
    apply_download_result(&mut cfg, &res);
    assert_eq!(cfg.stt_gigaam_dir, own.to_string_lossy());
    assert_eq!(cfg.stt_whisper_url, "http://whisper.lan:9000/v1");
}

#[test]
fn apply_download_result_preserves_existing_gigaam_when_not_downloaded() {
    let mut cfg = crate::config::Config {
        stt_gigaam_dir: "existing-gigaam".to_string(),
        ..Default::default()
    };
    let mut res = local_result(false, false);
    res.stt_gigaam_dir.clear();
    apply_download_result(&mut cfg, &res);
    assert_eq!(cfg.stt_gigaam_dir, "existing-gigaam");
}

#[test]
fn installing_answers_leaves_subscription_and_fallback_speech_unchanged() {
    let mut cfg = crate::config::Config {
        stt_provider: "subscription".into(),
        stt_whisper_url: "https://whisper.invalid/v1".into(),
        stt_whisper_model: "custom".into(),
        stt_gigaam_dir: "custom-folder".into(),
        ..Default::default()
    };
    apply_result(&mut cfg, &local_result(false, true));
    assert_eq!(cfg.stt_provider, "subscription");
    assert_eq!(cfg.stt_whisper_url, "https://whisper.invalid/v1");
    assert_eq!(cfg.stt_whisper_model, "custom");
    assert_eq!(cfg.stt_gigaam_dir, "custom-folder");
}

#[test]
fn apply_result_sets_local_and_keeps_secrets() {
    let mut cfg = crate::config::Config {
        groq_api_key: "gsk_secret".to_string(),
        ai_bearer: "bridge_secret".to_string(),
        stt_whisper_bearer: "fixture-for-external-whisper".into(),
        ai_local_prep_model: "stale-prep-model".to_string(),
        ai_local_quality: true,
        // a prior cloud setting — apply_result switches F8 to local on a
        // local install (vision rides the same local server).
        vision_provider: "cloud".to_string(),
        ..Default::default()
    };
    let res = local_result(false, true);
    apply_result(&mut cfg, &res);
    assert_eq!(cfg.ai_provider, "local");
    assert_eq!(cfg.ai_local_base_url, LLAMA_BASE_URL);
    assert_eq!(cfg.ai_local_model, GEMMA_FILE);
    assert!(!cfg.ai_local_quality);
    assert!(cfg.ai_local_prep_model.is_empty());
    assert_eq!(cfg.stt_provider, "whisper");
    assert_eq!(cfg.stt_whisper_url, WHISPER_BASE_URL);
    assert!(cfg.stt_whisper_bearer.is_empty());
    assert_eq!(cfg.stt_gigaam_dir, "C:\\root\\gigaam-v3");
    // secrets preserved
    assert_eq!(cfg.groq_api_key, "gsk_secret");
    assert_eq!(cfg.ai_bearer, "bridge_secret");
    // installer enables fully-local F8 vision (Gemma 4 + mmproj on the same
    // local server).
    assert!(cfg.ai_local_vision);
    assert_eq!(cfg.vision_provider, "same");
}

#[test]
fn apply_primary_routes_vision_only_when_the_installer_verified_it() {
    let mut cloud_cfg = crate::config::Config {
        ai_local_prep_model: "stale-prep-model".to_string(),
        vision_provider: "cloud".to_string(),
        ..Default::default()
    };
    apply_result(&mut cloud_cfg, &local_result(true, false));
    assert_eq!(cloud_cfg.ai_local_model, GEMMA26_FILE);
    assert!(cloud_cfg.ai_local_quality);
    assert!(cloud_cfg.ai_local_prep_model.is_empty());
    assert!(!cloud_cfg.ai_local_vision);
    assert_eq!(
        cloud_cfg.vision_provider, "cloud",
        "an explicit separate/cloud vision route is preserved"
    );

    let mut stale_same_cfg = crate::config::Config {
        vision_provider: "same".to_string(),
        ..Default::default()
    };
    apply_result(&mut stale_same_cfg, &local_result(true, true));
    assert!(stale_same_cfg.ai_local_vision);
    assert_eq!(stale_same_cfg.vision_provider, "same");

    let mut inherited_local_cfg = crate::config::Config {
        vision_provider: "local".to_string(),
        vision_local_base_url: String::new(),
        ..Default::default()
    };
    apply_result(&mut inherited_local_cfg, &local_result(true, false));
    assert_eq!(inherited_local_cfg.vision_provider, "off");

    let mut separate_local_cfg = crate::config::Config {
        vision_provider: "local".to_string(),
        vision_local_base_url: "http://127.0.0.1:8082/v1".to_string(),
        ..Default::default()
    };
    apply_result(&mut separate_local_cfg, &local_result(true, false));
    assert_eq!(
        separate_local_cfg.vision_provider, "local",
        "an explicit separate local vision server is preserved"
    );
}

// P1-2: the updater must install engine files from a NESTED staging
// layout (verify-before-swap finds llama-server.exe recursively; the swap used to
// read only direct children → copied 0 files yet returned Ok → phantom "updated").
#[test]
fn swap_installs_nested_engine_layout() {
    let (server, library) = native_engine_fixture_names();
    let staging = tempfile::tempdir().unwrap();
    let live = tempfile::tempdir().unwrap();
    let ready = staging.path().join(".candidate-ready");
    let nested = staging.path().join("llama-build-x64");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join(server), b"EXE").unwrap();
    std::fs::write(nested.join(library), b"DLL").unwrap();
    prepare_engine_candidate(staging.path(), &ready).unwrap();
    copy_engine_files_only(&ready, live.path()).unwrap();
    assert!(live.path().join(server).is_file(), "nested exe installed");
    assert!(live.path().join(library).is_file(), "nested dll installed");
    // The live installation must not alias staging, even if a retry reuses it.
    std::fs::write(ready.join(library), b"changed").unwrap();
    assert_eq!(std::fs::read(live.path().join(library)).unwrap(), b"DLL");
}

#[test]
fn swap_installs_flat_engine_layout() {
    let (server, library) = native_engine_fixture_names();
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("binaries");
    let ready = tmp.path().join("ready");
    std::fs::create_dir(&staging).unwrap();
    std::fs::write(staging.join(server), b"EXE").unwrap();
    std::fs::write(staging.join(library), b"DLL").unwrap();
    std::fs::write(staging.join("model.gguf"), b"not an engine file").unwrap();
    prepare_engine_candidate(&staging, &ready).unwrap();
    assert!(!ready.join("model.gguf").exists());
    assert!(prepare_engine_candidate(&staging, &ready).is_err());
    if std::fs::hard_link(staging.join(library), staging.join("probe")).is_ok() {
        // Check file identity portably on NTFS, APFS and Linux filesystems.
        std::fs::write(staging.join(library), b"shared").unwrap();
        assert_eq!(std::fs::read(ready.join(library)).unwrap(), b"shared");
    }
    let live = tmp.path().join("live");
    std::fs::rename(&ready, &live).unwrap();
    std::fs::remove_dir_all(&staging).unwrap();
    assert_eq!(std::fs::read(live.join(server)).unwrap(), b"EXE");
    assert!(live.join(library).is_file());
}

#[cfg(target_os = "linux")]
#[test]
fn engine_library_aliases_share_storage_only_within_each_image() {
    use std::os::unix::fs::{symlink, MetadataExt};
    let root = tempfile::tempdir().unwrap();
    let staging = root.path().join("staging");
    let ready = root.path().join("ready");
    let live = root.path().join("live");
    std::fs::create_dir(&staging).unwrap();
    std::fs::create_dir(&live).unwrap();
    std::fs::write(staging.join("llama-server"), b"EXE").unwrap();
    std::fs::write(staging.join("libggml.so.0.1"), b"lib").unwrap();
    symlink("libggml.so.0.1", staging.join("libggml.so.0")).unwrap();
    symlink("libggml.so.0", staging.join("libggml.so")).unwrap();
    prepare_engine_candidate(&staging, &ready).unwrap();
    std::fs::remove_dir_all(&staging).unwrap();
    copy_engine_files_only(&ready, &live).unwrap();
    let snapshot = create_unique_engine_backup(root.path(), &live, Some(1)).unwrap();
    let check_image = |directory: &Path| {
        let mut ids = std::collections::HashSet::new();
        for name in ["libggml.so", "libggml.so.0", "libggml.so.0.1"] {
            let path = directory.join(name);
            assert!(!path.is_symlink());
            assert_eq!(std::fs::read(&path).unwrap(), b"lib");
            ids.insert(std::fs::metadata(path).unwrap().ino());
        }
        assert_eq!(ids.len(), 1);
        ids.into_iter().next().unwrap()
    };
    let candidate_id = check_image(&ready);
    let live_id = check_image(&live);
    let backup_id = check_image(&snapshot.backup_dir);
    assert_ne!(candidate_id, live_id);
    assert_ne!(live_id, backup_id);
    std::fs::write(live.join("libggml.so.0"), b"changed").unwrap();
    restore_engine_backup(&snapshot, &live, &live, None).unwrap();
    assert_ne!(check_image(&live), backup_id);
    assert_eq!(check_image(&snapshot.backup_dir), backup_id);
}

#[cfg(unix)]
#[test]
fn engine_candidate_never_links_a_file_outside_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("staging");
    let external = tmp.path().join("keep");
    std::fs::create_dir(&staging).unwrap();
    std::fs::write(&external, b"untouched").unwrap();
    std::os::unix::fs::symlink(&external, staging.join("llama-server")).unwrap();
    assert!(prepare_engine_candidate(&staging, &tmp.path().join("ready")).is_err());
    assert_eq!(std::fs::read(external).unwrap(), b"untouched");
}

#[test]
fn swap_fails_without_llama_server_so_no_phantom_update() {
    let (server, library) = native_engine_fixture_names();
    // No llama-server binary staged → Err, so update_llama_engine never stamps
    // .llama-build on a copied-nothing "success" (P1-2).
    let staging = tempfile::tempdir().unwrap();
    let ready = staging.path().join("ready");
    std::fs::write(staging.path().join("readme.txt"), b"x").unwrap();
    std::fs::write(staging.path().join(library), b"DLL").unwrap();
    let r = prepare_engine_candidate(staging.path(), &ready);
    assert!(
        r.is_err(),
        "must fail when no llama-server binary is staged"
    );
    assert!(!ready.join(server).is_file());
}

#[test]
fn swap_rejects_ambiguous_duplicate_engine_file() {
    let (server, library) = native_engine_fixture_names();
    let staging = tempfile::tempdir().unwrap();
    let ready = staging.path().join("ready");
    std::fs::write(staging.path().join(server), b"EXE").unwrap();
    let sub = staging.path().join("dup");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join(library), b"A").unwrap();
    std::fs::write(staging.path().join(library), b"B").unwrap();
    let r = prepare_engine_candidate(staging.path(), &ready);
    assert!(
        r.is_err(),
        "duplicate engine filename across dirs must be rejected"
    );
}

// P1-1: zip-slip guard for the engine extractor — only entries that stay inside
// the extraction dir are allowed.
#[test]
fn archive_entry_safety_rejects_zip_slip() {
    // safe relative entries
    assert!(archive_entry_is_safe("build/llama-server.exe"));
    assert!(archive_entry_is_safe("ggml.dll"));
    assert!(archive_entry_is_safe("a/b/c.dll"));
    assert!(archive_entry_is_safe("")); // tar -tf trailing blank line
    assert!(archive_entry_is_safe(".gitignore"));
    assert!(archive_entry_is_safe("foo.bar.txt"));
    assert!(archive_entry_is_safe("a/b..c/d"));
    // escapes — all rejected
    assert!(!archive_entry_is_safe("../escape.txt"));
    assert!(!archive_entry_is_safe("a/../../escape"));
    assert!(!archive_entry_is_safe("..\\escape")); // backslash-normalised
    assert!(!archive_entry_is_safe("/etc/passwd")); // posix-absolute
    assert!(!archive_entry_is_safe("C:/escape.txt")); // drive
    assert!(!archive_entry_is_safe("C:\\escape.txt"));
    assert!(!archive_entry_is_safe("\\\\server\\share\\x")); // UNC

    // Windows trailing-space coercion & traversal aliases:
    assert!(!archive_entry_is_safe(".. /x"));
    assert!(!archive_entry_is_safe("a/..  /b"));
    assert!(!archive_entry_is_safe("a/.. ./b"));
    assert!(!archive_entry_is_safe("a/.../b"));
    assert!(!archive_entry_is_safe("a/..../b"));
    assert!(!archive_entry_is_safe("a/. ./b"));
    // A bare "." current-dir component is harmless and must stay allowed
    // (tar may emit "./"-prefixed entries).
    assert!(archive_entry_is_safe("./build/x.dll"));
}

// ---- v0.35.2: all built-in profiles remain selectable on ANY hardware -------

#[test]
fn all_managed_models_accessible_regardless_of_hardware() {
    // Every built-in profile index resolves to a distinct model with a valid
    // file name, independent of the detected hardware profile.
    let models = [
        ManagedModel::from_index(0),
        ManagedModel::from_index(1),
        ManagedModel::from_index(2),
    ];
    assert_eq!(models[0], ManagedModel::Legacy4B);
    assert_eq!(models[1], ManagedModel::Fallback12B);
    assert_eq!(models[2], ManagedModel::Primary26B);
    for m in &models {
        assert!(!m.file_name().is_empty());
    }
    // Round-trip through index.
    for m in models {
        assert_eq!(ManagedModel::from_index(m.index()), m);
    }
}

#[test]
fn low_hardware_profile_is_recommendation_only() {
    // 6 GiB NVIDIA + 16 GiB RAM → Unknown (not in the confirmed matrix).
    let profile = hardware_profile_from_discovery(Some(6), Some(16));
    assert_eq!(profile, HardwareModelProfile::Unknown);
    assert!(!primary_26b_allowed(profile));
}

/// Every bundled model button must pull EXACTLY the clicked model from an
/// immutable Hugging Face revision — never /main, never hardware-redirected —
/// and verify it against a full LFS SHA-256. Pure metadata assertions (no
/// download), so they run anywhere.
#[test]
fn model_specs_pin_immutable_revisions_with_full_sha() {
    for model in [
        ManagedModel::Legacy4B,
        ManagedModel::Fallback12B,
        ManagedModel::Primary26B,
    ] {
        let spec = model.spec();
        assert_eq!(spec.file, model.file_name(), "spec file matches the model");
        assert!(spec.size > 0, "{}: size pinned", spec.label);
        // Immutable revision, never the moving /main branch.
        assert!(
            spec.url.starts_with("https://huggingface.co/"),
            "{}: HF origin",
            spec.label
        );
        assert!(
            spec.url.contains("/resolve/"),
            "{}: pinned resolve",
            spec.label
        );
        assert!(
            !spec.url.contains("/resolve/main/"),
            "{}: must never resolve /main",
            spec.label
        );
        let resolve_ref = spec
            .url
            .split("/resolve/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or_default();
        assert!(
            resolve_ref.len() >= 7 && resolve_ref.chars().all(|c| c.is_ascii_hexdigit()),
            "{}: resolve ref {resolve_ref:?} is a commit hash, not a branch",
            spec.label
        );
        assert!(
            spec.url.ends_with(&format!("/{}", spec.file)),
            "{}: url downloads the exact model file",
            spec.label
        );
        // Full 64-char LFS object hash.
        assert_eq!(spec.sha256.len(), 64, "{}: sha256 length", spec.label);
        assert!(
            spec.sha256.chars().all(|c| c.is_ascii_hexdigit()),
            "{}: sha256 is hex",
            spec.label
        );
    }
}

/// The 4B profile is pinned to the exact LFS size + SHA read from the immutable
/// Hugging Face revision bfc15c3. Lock the values so an accidental edit (or a
/// silent /main re-upload) is caught here, not on a user's machine.
#[test]
fn legacy_4b_spec_matches_the_pinned_hf_revision() {
    let spec = ManagedModel::Legacy4B.spec();
    assert_eq!(spec.file, "gemma-4-E4B-it-Q4_K_M.gguf");
    assert_eq!(spec.size, 4_977_171_584);
    assert_eq!(
        spec.sha256,
        "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87"
    );
    assert!(spec
        .url
        .contains("/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/"));
    // The presence check must agree with the download spec's exact size + hash.
    assert_eq!(spec.size, LEGACY_GEMMA_SIZE);
    assert_eq!(spec.sha256, LEGACY_GEMMA_SHA256);
}

/// UI presence for the 4B model is an O(1) size check against the pinned size.
/// The upgrade test below covers the previous release size.
#[test]
fn legacy_presence_uses_the_pinned_4b_size() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    let path = llama_dir.join(LEGACY_GEMMA_FILE);
    assert!(
        !legacy_model_present(tmp.path()),
        "absent file → not present"
    );
    make_complete(&path, LEGACY_GEMMA_SIZE - 1);
    assert!(
        !legacy_model_present(tmp.path()),
        "short file → not present"
    );
    make_complete(&path, LEGACY_GEMMA_SIZE);
    assert!(legacy_model_present(tmp.path()), "exact size → present");
}

#[test]
fn precancelled_downloads_stop_before_creating_the_model_directory() {
    let root = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(true);
    for model in [
        ManagedModel::Legacy4B,
        ManagedModel::Fallback12B,
        ManagedModel::Primary26B,
    ] {
        let error = download_managed_model(root.path(), model, &cancel, &|_| {}).unwrap_err();
        assert_eq!(error.to_string(), CANCEL_SENTINEL, "{}", model.spec().label);
    }
    let error = download_quality_model(root.path(), &cancel, &|_| {}).unwrap_err();
    assert_eq!(error.to_string(), CANCEL_SENTINEL);
    assert!(!root.path().join("llama.cpp").exists());
}

/// Regression: a previous-release 4B file (4 977 169 568 bytes) must remain
/// Installed + launchable after upgrade, and the explicit downloader must not
/// corrupt-resume it.
#[test]
fn old_size_4b_upgrade_preserves_the_installed_file_and_selection() {
    assert_eq!(LEGACY_GEMMA_SIZE_PREV, 4_977_169_568);

    // -- old-size file: presence + selection ------------------------------------
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    let path = llama_dir.join(LEGACY_GEMMA_FILE);
    make_complete(&path, LEGACY_GEMMA_SIZE_PREV);

    assert!(
        legacy_model_present(tmp.path()),
        "old-size file must be recognised as Installed"
    );
    assert!(
        base_model_present(tmp.path()),
        "old-size file must satisfy base_model_present"
    );
    assert_eq!(
        effective_managed_model(tmp.path(), ManagedModel::Legacy4B),
        ManagedModel::Legacy4B,
        "old-size file must keep the Legacy4B selection"
    );
    assert_eq!(
        selected_llama_gguf(&llama_dir, ManagedModel::Legacy4B),
        path,
        "old-size file must be launchable"
    );
    assert_eq!(
        complete_fallback_llama_gguf(&llama_dir),
        Some(path.clone()),
        "old-size file must be the fallback when 12B is absent"
    );

    // -- explicit downloader must not corrupt-resume ----------------------------
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let result = download_managed_model(tmp.path(), ManagedModel::Legacy4B, &cancel, &|_| {});
    assert!(
        result.is_ok(),
        "downloader must accept the old-size file: {result:?}"
    );
    assert_eq!(
        file_len(&path),
        LEGACY_GEMMA_SIZE_PREV,
        "old-size file must not be modified by the downloader"
    );

    // -- repair keeps the old-size selection ------------------------------------
    let mut cfg = crate::config::Config {
        ai_local_base_url: "http://127.0.0.1:8080/v1".to_string(),
        ai_local_model: LEGACY_GEMMA_FILE.to_string(),
        ..Default::default()
    };
    assert!(
        !repair_managed_model_state(&mut cfg, tmp.path()),
        "old-size 4B selection must survive repair"
    );
    assert_eq!(cfg.ai_local_model, LEGACY_GEMMA_FILE);
}

#[test]
fn gigaam_vocab_is_restored_only_beside_a_complete_model() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(
        !repair_gigaam_vocab(dir).unwrap(),
        "no model → nothing written"
    );
    assert!(!dir.join("vocab.txt").exists());
    make_complete(&dir.join("model.int8.onnx"), GIGAAM_MODEL_SIZE);
    assert!(
        repair_gigaam_vocab(dir).unwrap(),
        "missing vocab is restored"
    );
    assert_eq!(std::fs::read(dir.join("vocab.txt")).unwrap(), GIGAAM_VOCAB);
    std::fs::write(dir.join("vocab.txt"), b"custom").unwrap();
    assert!(
        !repair_gigaam_vocab(dir).unwrap(),
        "an existing vocab is kept"
    );
    assert_eq!(std::fs::read(dir.join("vocab.txt")).unwrap(), b"custom");
}

#[test]
fn newest_release_with_builds_skips_version_tags_without_binaries() {
    let release = |tag: &str, names: &[&str]| GhRelease {
        tag_name: tag.to_string(),
        assets: names.iter().copied().map(asset).collect(),
    };
    // The API lists newest first: a binary-less "latest" version tag, then builds.
    let releases = vec![
        release("v0.7.0", &["nightly-tag.txt"]),
        release("b11729", &["llama-b11729-bin-win-cpu-x64.zip"]),
        release("b11727", &["llama-b11727-bin-win-cpu-x64.zip"]),
    ];
    let any_llama = |assets: &[GhAsset]| assets.iter().any(|a| a.name.starts_with("llama-"));
    let picked = newest_with_assets(releases, any_llama).unwrap();
    assert_eq!(picked.tag_name, "b11729");
    assert!(newest_with_assets(vec![release("v1.9.5", &[])], any_llama).is_none());

    // A build still uploading has other platforms but not the Windows one.
    let uploading = vec![
        release("b11731", &["llama-b11731-bin-ubuntu-x64.tar.gz"]),
        release("b11729", &["llama-b11729-bin-win-cpu-x64.zip"]),
    ];
    let win_cpu = |assets: &[GhAsset]| {
        assets
            .iter()
            .any(|a| a.name.starts_with("llama-") && a.name.ends_with("-bin-win-cpu-x64.zip"))
    };
    assert_eq!(
        newest_with_assets(uploading, win_cpu).unwrap().tag_name,
        "b11729"
    );
}

#[test]
#[cfg(windows)]
fn llama_release_prefers_complete_gpu_uploads_before_cpu_fallback() {
    let release = |tag: &str, names: &[&str]| GhRelease {
        tag_name: tag.to_string(),
        assets: names.iter().copied().map(asset).collect(),
    };
    let releases = || {
        vec![
            release("b11731", &["llama-b11731-bin-win-cpu-x64.zip"]),
            release(
                "b11729",
                &[
                    "llama-b11729-bin-win-cpu-x64.zip",
                    "llama-b11729-bin-win-cuda-13.3-x64.zip",
                    "cudart-llama-bin-win-cuda-13.3-x64.zip",
                    "llama-b11729-bin-win-vulkan-x64.zip",
                ],
            ),
        ]
    };
    for gpu in [GpuKind::Nvidia, GpuKind::Other] {
        assert_eq!(
            newest_llama_release(releases(), gpu).unwrap().tag_name,
            "b11729"
        );
        let cpu_only = vec![release("b11731", &["llama-b11731-bin-win-cpu-x64.zip"])];
        assert_eq!(
            newest_llama_release(cpu_only, gpu).unwrap().tag_name,
            "b11731"
        );
    }
    assert_eq!(
        newest_llama_release(releases(), GpuKind::None)
            .unwrap()
            .tag_name,
        "b11731"
    );
}

#[test]
fn whisper_cuda_build_names_old_and_new_parse() {
    assert_eq!(
        whisper_cublas_version_of("whisper-cublas-12.4.0-bin-x64.zip"),
        Some((12, 4, 0))
    );
    assert_eq!(
        whisper_cublas_version_of("whisper-bin-win-cuda-12.4.0-x64.zip"),
        Some((12, 4, 0))
    );
    assert_eq!(
        whisper_cublas_version_of("whisper-bin-win-cuda-13.4-x64.zip"),
        Some((13, 4, 0))
    );
    assert_eq!(
        whisper_cublas_version_of("whisper-bin-win-cuda-13.4-arm64.zip"),
        None
    );
    assert_eq!(whisper_cublas_version_of("whisper-bin-x64.zip"), None);
    let assets = vec![
        asset("whisper-bin-x64.zip"),
        asset("whisper-bin-win-cuda-11.8.0-x64.zip"),
        asset("whisper-bin-win-cuda-12.4.0-x64.zip"),
        asset("whisper-bin-win-cuda-13.4-arm64.zip"),
    ];
    if cfg!(windows) {
        assert!(pick_whisper(&assets, false)
            .unwrap()
            .0
            .contains("cuda-12.4.0-x64"));
        assert!(pick_whisper(&assets, true)
            .unwrap()
            .0
            .ends_with("whisper-bin-x64.zip"));
    }
    if cfg!(target_os = "linux") {
        let name = format!(
            "whisper-bin-ubuntu-{}.tar.gz",
            native_archive_arch().unwrap()
        );
        let native = vec![asset(&name)];
        for cpu_only in [false, true] {
            assert!(pick_whisper(&assets, cpu_only).is_err());
            assert!(pick_whisper(&native, cpu_only).unwrap().0.ends_with(&name));
        }
    }
}

#[test]
fn create_unique_engine_backup_fails_when_dir_missing_or_server_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let missing = root.join("missing-bin");
    assert!(
        create_unique_engine_backup(root, &missing, Some(11793)).is_err(),
        "missing live engine directory must fail backup instead of producing an empty snapshot"
    );

    let (_, library) = native_engine_fixture_names();
    let no_server = root.join("no-server");
    std::fs::create_dir_all(&no_server).unwrap();
    std::fs::write(no_server.join(library), b"LIB").unwrap();
    assert!(
        create_unique_engine_backup(root, &no_server, Some(11793)).is_err(),
        "live engine directory without llama-server must fail backup"
    );
}

#[test]
fn restore_engine_backup_refuses_empty_snapshot_without_deleting_live_files() {
    let (server, library) = native_engine_fixture_names();
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("llama.cpp");
    let backup_dir = tmp.path().join("empty-backup");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();
    std::fs::write(live.join(server), b"ORIG-SERVER").unwrap();
    std::fs::write(live.join(library), b"ORIG-LIB").unwrap();

    let empty = EngineBackupSnapshot {
        backup_dir,
        original_files: std::collections::BTreeSet::new(),
    };
    assert!(
        restore_engine_backup(&empty, &live, &live, Some("b11793")).is_err(),
        "rollback must refuse an incomplete/empty snapshot"
    );
    assert_eq!(std::fs::read(live.join(server)).unwrap(), b"ORIG-SERVER");
    assert_eq!(std::fs::read(live.join(library)).unwrap(), b"ORIG-LIB");
}

#[test]
fn restore_outcome_requires_exact_model_switch_not_fallback() {
    assert!(restore_outcome_is_exact(ModelSwitch::Switched));
    assert!(!restore_outcome_is_exact(ModelSwitch::RolledBack));
    assert!(!restore_outcome_is_exact(ModelSwitch::FallbackStarted));
    assert!(!restore_outcome_is_exact(ModelSwitch::PortBusy));
    assert!(!restore_outcome_is_exact(ModelSwitch::TargetUnavailable));
    assert!(!restore_outcome_is_exact(ModelSwitch::HardwareUnsupported));
    assert!(!restore_outcome_is_exact(ModelSwitch::FailedToStart));
}

#[test]
fn parse_lsof_pids_dedupes_and_ignores_zero_and_noise() {
    assert_eq!(parse_lsof_pids("123\n0\nabc\n456\n123\n\n"), vec![123, 456]);
    assert!(parse_lsof_pids("").is_empty());
}

#[test]
fn tcp_port_is_listening_detects_bound_loopback_and_fails_closed_on_bad_port() {
    assert!(
        tcp_port_is_listening("not-a-port"),
        "malformed port string must fail closed"
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(tcp_port_is_listening(&port.to_string()));
    drop(listener);
    assert!(!tcp_port_is_listening(&port.to_string()));
}

#[test]
fn apply_llama_and_strata_choice_clear_stale_recipe_when_url_changes_even_same_model() {
    let tmp = tempfile::tempdir().unwrap();
    let choice = ManagedLlamaChoice::for_model(ManagedModel::Fallback12B, LocalContextPreset::Auto);
    let mut cfg = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8091/v1".into(),
        ai_local_model: choice.model.file_name().to_string(),
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(catalog::ThinkingOverride::On),
        ..Default::default()
    };
    apply_llama_choice(&mut cfg, tmp.path(), &choice);
    assert_eq!(cfg.ai_local_base_url, LLAMA_BASE_URL);
    assert!(cfg.ai_local_recipe.is_none());
    assert!(cfg.ai_local_thinking_override.is_none());

    cfg.ai_local_recipe = Some("basalt-swift-qwen4-35b-a3b".into());
    cfg.ai_local_thinking_override = Some(catalog::ThinkingOverride::Auto);
    let same_model = cfg.ai_local_model.clone();
    apply_strata_choice(&mut cfg, &same_model);
    assert_eq!(cfg.ai_local_base_url, STRATA_BASE_URL);
    assert!(cfg.ai_local_recipe.is_none());
    assert!(cfg.ai_local_thinking_override.is_none());
}

#[test]
fn restore_engine_backup_rejects_backup_missing_any_original_library_before_writing_live() {
    let (server, library) = native_engine_fixture_names();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let live = root.join("llama.cpp");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join(server), b"OLD-SERVER").unwrap();
    std::fs::write(live.join(library), b"OLD-LIB").unwrap();

    let snapshot = create_unique_engine_backup(root, &live, Some(11793)).unwrap();
    // Simulate a new engine partially installed into live.
    std::fs::write(live.join(server), b"NEW-SERVER").unwrap();
    std::fs::write(live.join(library), b"NEW-LIB").unwrap();
    // Corrupt the backup by removing one original library file.
    std::fs::remove_file(snapshot.backup_dir.join(library)).unwrap();

    assert!(
        restore_engine_backup(&snapshot, &live, &live, Some("b11793")).is_err(),
        "rollback must refuse a backup missing any original file instead of mixing old/new binaries"
    );
    // Live files were NOT partially overwritten with OLD-SERVER + NEW-LIB.
    assert_eq!(std::fs::read(live.join(server)).unwrap(), b"NEW-SERVER");
    assert_eq!(std::fs::read(live.join(library)).unwrap(), b"NEW-LIB");
}

#[test]
fn repair_managed_model_state_clears_stale_recipe_and_thinking_override() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: LLAMA_BASE_URL.into(),
        ai_local_model: GEMMA26_FILE.into(),
        ai_local_quality: true,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(catalog::ThinkingOverride::On),
        ..Default::default()
    };
    // 26B GGUF is absent on disk -> startup repair downgrades to 12B and MUST
    // clear stale catalog recipe/thinking override.
    assert!(repair_managed_model_state(&mut cfg, tmp.path()));
    assert_eq!(cfg.ai_local_model, GEMMA_FILE);
    assert!(!cfg.ai_local_quality);
    assert!(cfg.ai_local_recipe.is_none());
    assert!(cfg.ai_local_thinking_override.is_none());
}

#[test]
fn listener_pids_solely_match_rejects_stranger_alongside_child() {
    assert!(listener_pids_solely_match(&[42u32], &42u32));
    assert!(!listener_pids_solely_match(&[42u32, 99u32], &42u32));
    assert!(!listener_pids_solely_match(&[99u32, 42u32], &42u32));
    assert!(!listener_pids_solely_match::<u32>(&[], &42u32));
}

#[test]
fn zombie_status_parsers_and_linux_unwaited_child_exit_detection() {
    assert!(parse_proc_status_is_zombie(
        "Name:\tllama-server\nState:\tZ (zombie)\nPid:\t1234\n"
    ));
    assert!(parse_proc_status_is_zombie("State:\tX (dead)\n"));
    assert!(!parse_proc_status_is_zombie("State:\tS (sleeping)\n"));
    assert!(parse_ps_stat_is_dead_or_zombie("Z+"));
    assert!(parse_ps_stat_is_dead_or_zombie(""));
    assert!(!parse_ps_stat_is_dead_or_zombie("S+"));

    #[cfg(target_os = "linux")]
    {
        // Spawn a real child, kill it with SIGTERM WITHOUT calling wait() yet
        // (leaving it as a zombie where `kill(pid, 0) == 0`), and verify
        // `linux_pid_is_dead_or_zombie` detects exit immediately.
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(!linux_pid_is_dead_or_zombie(pid));
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut detected = false;
        while Instant::now() < deadline {
            if linux_pid_is_dead_or_zombie(pid) {
                detected = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.wait();
        assert!(
            detected,
            "exited unwaited zombie child must be detected as dead/zombie on Linux"
        );
    }
}

#[test]
fn external_ownership_protects_all_four_managed_ports_and_auto_skips_dubious_external_models() {
    let tmp = tempfile::tempdir().unwrap();
    for (port, recipe) in [
        (8080, Some("llamacpp-gemma4-12b")),
        (8090, Some("strata-inkling-2-mini-sq10")),
        (8091, Some("polystrata-qwen35-35b-a3b")),
        (8092, Some("basalt-swift-qwen4-35b-a3b")),
    ] {
        let mut cfg = crate::config::Config {
            ai_provider: "local".into(),
            ai_local_base_url: format!("http://127.0.0.1:{port}/v1"),
            ai_local_model: "external-model".into(),
            ai_local_recipe: recipe.map(str::to_string),
            ai_local_ownership: crate::config::LocalServerOwnership::External,
            ..Default::default()
        };
        assert!(!is_managed_llama_config(&cfg));
        assert!(!is_managed_strata_config(&cfg));
        assert!(!is_managed_basalt_config(&cfg));
        assert!(!is_managed_polystrata_config(&cfg));
        assert!(!catalog::desktop::selected(&cfg));
        assert!(!repair_managed_model_state(&mut cfg, tmp.path()));
    }

    // Legacy Auto config pointing at :8080 or :8090 with a non-managed model ID
    // (like Ollama/vLLM model "qwen3:8b") must not be misclassified or repaired.
    let mut legacy_external_8080 = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
        ai_local_model: "qwen3:8b".into(),
        ai_local_ownership: crate::config::LocalServerOwnership::Auto,
        ..Default::default()
    };
    assert!(!is_managed_llama_config(&legacy_external_8080));
    assert!(!repair_managed_model_state(
        &mut legacy_external_8080,
        tmp.path()
    ));
    assert_eq!(legacy_external_8080.ai_local_model, "qwen3:8b");

    let legacy_external_8090 = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8090/v1".into(),
        ai_local_model: "custom-vllm".into(),
        ai_local_ownership: crate::config::LocalServerOwnership::Auto,
        ..Default::default()
    };
    assert!(!is_managed_strata_config(&legacy_external_8090));
}

#[test]
fn owned_process_record_never_claims_unrecorded_pid() {
    let tmp = tempfile::tempdir().unwrap();
    let self_pid = std::process::id();
    assert!(!pid_matches_owned_record(tmp.path(), LLAMA_PORT, self_pid));
    assert!(!owns_recorded_llama_process(tmp.path()));

    record_owned_process(tmp.path(), LLAMA_PORT, self_pid);
    if process_start_time_token(self_pid).is_some() {
        assert!(pid_matches_owned_record(tmp.path(), LLAMA_PORT, self_pid));
        assert!(owns_recorded_llama_process(tmp.path()));
        // A different PID must never match the recorded owner.
        assert!(!pid_matches_owned_record(
            tmp.path(),
            LLAMA_PORT,
            self_pid.wrapping_add(1)
        ));
    }
    clear_owned_process(tmp.path(), LLAMA_PORT);
    assert!(!pid_matches_owned_record(tmp.path(), LLAMA_PORT, self_pid));
    // Verify Linux /proc/<pid>/stat starttime parser even when process comm contains spaces/parens.
    let sample_stat = "4242 (llama (server)) S 1 4242 4242 0 -1 4194304 10 0 0 0 1 2 0 0 20 0 4 0 987654321 100 50";
    assert_eq!(
        parse_linux_proc_stat_starttime(sample_stat),
        Some(987_654_321)
    );
}
