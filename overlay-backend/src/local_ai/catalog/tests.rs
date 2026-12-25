#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::sync::atomic::AtomicBool;

use serde_json::json;

use super::*;
use crate::config::Config;
use crate::local_ai::{
    candidate_verify_launch_args, copy_engine_files_only, create_unique_engine_backup,
    execute_post_stop_engine_update, llama_server_args, mmproj_for_model_with_build,
    pick_is_compatible_cuda, pick_llama_linux_with_cuda, pick_llama_windows_with_cuda,
    restore_engine_backup, should_skip_blind_cuda_update, write_build_stamp,
    write_build_stamp_checked, GhAsset, GpuKind, HardwareModelProfile, LocalContextPreset,
    ManagedLlamaChoice, ManagedModel, PostStopUpdateResult, ENGINE_VERIFY_PORT, GEMMA4UV_MIN_BUILD,
    GEMMA_FILE, GEMMA_SIZE, LLAMA_PORT, MMPROJ_FILE, MMPROJ_SHA256, MMPROJ_SIZE, MMPROJ_URL,
};

const GIB: u64 = 1_073_741_824;

#[allow(clippy::too_many_arguments)]
fn mock_gpu(
    id: &str,
    vendor: GpuVendor,
    compute_cap: Option<u16>,
    driver: Option<&str>,
    cuda_max: Option<(u16, u16)>,
    vram_gib: Option<u64>,
    free_vram_gib: Option<u64>,
    unified_memory: bool,
) -> GpuDevice {
    GpuDevice {
        id: id.into(),
        vendor,
        name: format!("Test {id}"),
        compute_cap,
        gfx_arch: None,
        driver: driver.and_then(Version::parse),
        cuda_max,
        vram_total: vram_gib.map(|g| g * GIB),
        vram_available: free_vram_gib.map(|g| g * GIB),
        unified_memory,
    }
}

fn mock_hw(
    os: Os,
    arch: CpuArch,
    gpus: Vec<GpuDevice>,
    ram_gib: Option<u64>,
    ram_avail_gib: Option<u64>,
    disk_gib: Option<u64>,
) -> HardwareProfile {
    HardwareProfile {
        os,
        arch,
        gpus,
        ram_total: ram_gib.map(|g| g * GIB),
        ram_available: ram_avail_gib.map(|g| g * GIB),
        disk_available: disk_gib.map(|g| g * GIB),
    }
}

fn mock_gh_asset(name: &str) -> GhAsset {
    GhAsset {
        name: name.to_string(),
        browser_download_url: format!(
            "https://github.com/ggml-org/llama.cpp/releases/download/b12000/{name}"
        ),
        size: 1_000_000,
    }
}

#[test]
fn embedded_catalog_has_unique_ids_and_valid_references() {
    let catalog = EngineCatalog::embedded().expect("embedded catalog must parse and validate");
    let manifest = catalog.manifest();
    validate_manifest(manifest).expect("manifest validation must pass");

    let engine_ids: HashSet<EngineId> = manifest.engines.iter().map(|e| e.id).collect();
    assert_eq!(engine_ids.len(), manifest.engines.len());
    for required in [
        EngineId::Basalt,
        EngineId::Strata,
        EngineId::PolyStrata,
        EngineId::Maya,
        EngineId::LlamaCpp,
        EngineId::Mlx,
        EngineId::Plinth,
    ] {
        assert!(
            engine_ids.contains(&required),
            "missing engine {required:?}"
        );
    }

    let pkg_ids: HashSet<&str> = manifest.packages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pkg_ids.len(), manifest.packages.len());
    for pkg in &manifest.packages {
        assert!(engine_ids.contains(&pkg.engine));
    }

    let recipe_ids: HashSet<&str> = manifest.recipes.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(recipe_ids.len(), manifest.recipes.len());
    for recipe in &manifest.recipes {
        assert!(engine_ids.contains(&recipe.engine));
    }
}

#[test]
fn preview_recipe_cannot_auto_install() {
    let mut catalog = EngineCatalog::embedded().unwrap();
    catalog
        .manifest
        .recipes
        .iter_mut()
        .find(|r| r.id == "basalt-swift-qwen4-35b-a3b")
        .unwrap()
        .status = RecipeStatus::Preview;
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt = catalog.engine(EngineId::Basalt).unwrap();
    assert_eq!(swift.status, RecipeStatus::Preview);
    assert!(!swift.is_auto_installable(basalt));

    let hw = mock_hw(
        Os::Windows,
        CpuArch::X86_64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(120),
            Some("580.88"),
            Some((13, 0)),
            Some(32),
            Some(30),
            false,
        )],
        Some(64),
        Some(50),
        Some(200),
    );
    let install_elig = evaluate_recipe(swift, basalt, &hw, true);
    assert!(
        install_elig.blockers.iter().any(|b| matches!(
            b,
            BlockReason::RecipeNotAutoInstallable {
                status: RecipeStatus::Preview
            }
        )),
        "preview recipe must be blocked from auto-install: {:?}",
        install_elig.blockers
    );
    let recs = catalog.recommend(&hw, Goal::FastLive);
    let swift_rec = recs
        .iter()
        .find(|r| r.recipe_id == "basalt-swift-qwen4-35b-a3b")
        .unwrap();
    assert!(!swift_rec.auto_installable);
}

#[test]
fn basalt_accepts_sm120_sm121_and_rejects_sm89() {
    let catalog = EngineCatalog::embedded().unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt = catalog.engine(EngineId::Basalt).unwrap();

    let hw_120 = mock_hw(
        Os::Windows,
        CpuArch::X86_64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(120),
            Some("580.65"),
            Some((13, 0)),
            Some(16),
            Some(14),
            false,
        )],
        Some(32),
        Some(24),
        Some(100),
    );
    assert!(evaluate_recipe(swift, basalt, &hw_120, false).is_runnable());

    let hw_121 = mock_hw(
        Os::Linux,
        CpuArch::Aarch64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(121),
            Some("580.65"),
            Some((13, 0)),
            Some(64),
            Some(60),
            false,
        )],
        Some(128),
        Some(100),
        Some(200),
    );
    assert!(evaluate_recipe(swift, basalt, &hw_121, false).is_runnable());

    let hw_89 = mock_hw(
        Os::Windows,
        CpuArch::X86_64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(89),
            Some("580.65"),
            Some((13, 0)),
            Some(24),
            Some(22),
            false,
        )],
        Some(64),
        Some(50),
        Some(200),
    );
    let elig_89 = evaluate_recipe(swift, basalt, &hw_89, false);
    assert!(!elig_89.is_runnable());
    assert!(elig_89
        .blockers
        .iter()
        .any(|b| matches!(b, BlockReason::GpuArchUnsupported { .. })));
}

#[test]
fn basalt_rejects_driver_below_580() {
    let catalog = EngineCatalog::embedded().unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt = catalog.engine(EngineId::Basalt).unwrap();

    let hw = mock_hw(
        Os::Windows,
        CpuArch::X86_64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(120),
            Some("575.51"),
            Some((12, 9)),
            Some(16),
            Some(15),
            false,
        )],
        Some(64),
        Some(48),
        Some(200),
    );
    let elig = evaluate_recipe(swift, basalt, &hw, false);
    assert!(!elig.is_runnable());
    assert!(elig
        .blockers
        .iter()
        .any(|b| matches!(b, BlockReason::DriverTooOld { .. })));
}

#[test]
fn multi_gpu_selects_compatible_device_not_first_device() {
    let catalog = EngineCatalog::embedded().unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt = catalog.engine(EngineId::Basalt).unwrap();

    let hw = mock_hw(
        Os::Windows,
        CpuArch::X86_64,
        vec![
            // GPU 0 is older Ada (sm_89) — incompatible with Basalt.
            mock_gpu(
                "nvidia:0:old",
                GpuVendor::Nvidia,
                Some(89),
                Some("580.88"),
                Some((13, 0)),
                Some(24),
                Some(22),
                false,
            ),
            // GPU 1 is Blackwell (sm_120) — compatible!
            mock_gpu(
                "nvidia:1:blackwell",
                GpuVendor::Nvidia,
                Some(120),
                Some("580.88"),
                Some((13, 0)),
                Some(16),
                Some(15),
                false,
            ),
        ],
        Some(64),
        Some(48),
        Some(200),
    );
    let elig = evaluate_recipe(swift, basalt, &hw, false);
    assert!(elig.is_runnable(), "blockers: {:?}", elig.blockers);
    assert_eq!(elig.selected_gpu.as_deref(), Some("nvidia:1:blackwell"));
}

#[test]
fn unknown_hardware_is_not_zero_memory() {
    let catalog = EngineCatalog::embedded().unwrap();
    let gemma = catalog.recipe("llama-gemma-4-12b-qat").unwrap();
    let llama = catalog.engine(EngineId::LlamaCpp).unwrap();

    let hw = HardwareProfile {
        os: Os::Windows,
        arch: CpuArch::X86_64,
        gpus: vec![GpuDevice {
            id: "nvidia:0".into(),
            vendor: GpuVendor::Nvidia,
            name: "NVIDIA Unknown".into(),
            compute_cap: None,
            gfx_arch: None,
            driver: None,
            cuda_max: None,
            vram_total: None,
            vram_available: None,
            unified_memory: false,
        }],
        ram_total: None,
        ram_available: None,
        disk_available: None,
    };
    let elig = evaluate_recipe(gemma, llama, &hw, false);
    assert!(elig.is_runnable());
    assert_eq!(elig.fit.grade, FitGrade::Unknown);
    assert_eq!(elig.fit.confidence, Confidence::Unknown);
    assert!(elig
        .warnings
        .iter()
        .any(|w| matches!(w, Warning::UnknownHardwareFact { field } if field == "vram_total")));
    assert!(elig
        .warnings
        .iter()
        .any(|w| matches!(w, Warning::UnknownHardwareFact { field } if field == "ram_total")));
}

#[test]
fn low_free_vram_warns_without_structural_block() {
    let catalog = EngineCatalog::embedded().unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt = catalog.engine(EngineId::Basalt).unwrap();

    // 16 GB Blackwell card, but Zoom/GigaAM currently leave only 4 GB free VRAM.
    let hw = mock_hw(
        Os::Windows,
        CpuArch::X86_64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(120),
            Some("580.88"),
            Some((13, 0)),
            Some(16),
            Some(4),
            false,
        )],
        Some(64),
        Some(48),
        Some(200),
    );
    let elig = evaluate_recipe(swift, basalt, &hw, false);
    assert!(
        elig.is_runnable(),
        "low free VRAM must warn, never structurally block: {:?}",
        elig.blockers
    );
    assert!(elig
        .warnings
        .iter()
        .any(|w| matches!(w, Warning::LowFreeVram { .. })));
    assert!(elig
        .warnings
        .iter()
        .any(|w| matches!(w, Warning::GpuBusy { .. })));
}

#[test]
fn apple_unified_memory_is_not_counted_twice() {
    let catalog = EngineCatalog::embedded().unwrap();
    let mlx_26b = catalog.recipe("mlx-gemma-4-26b").unwrap();
    let mlx = catalog.engine(EngineId::Mlx).unwrap();

    let displays = r#"{
        "SPDisplaysDataType": [{
            "sppci_model": "Apple M4 Max",
            "spdisplays_vendor": "sppci_vendor_Apple"
        }]
    }"#;
    // 16 GiB unified Mac must NOT look like 16 GiB RAM + 16 GiB VRAM = 32 GiB!
    let gpus_16 = parse_macos_displays_json(displays, Some(16 * GIB), Some(12 * GIB));
    assert_eq!(gpus_16.len(), 1);
    assert!(gpus_16[0].unified_memory);
    let hw_16 = HardwareProfile {
        os: Os::MacOs,
        arch: CpuArch::Aarch64,
        gpus: gpus_16,
        ram_total: Some(16 * GIB),
        ram_available: Some(12 * GIB),
        disk_available: Some(100 * GIB),
    };
    let elig_16 = evaluate_recipe(mlx_26b, mlx, &hw_16, false);
    assert_eq!(
        elig_16.fit.grade,
        FitGrade::Unlikely,
        "16 GiB unified Mac must not fit a 24 GiB minimum recipe by double-counting unified RAM"
    );

    // 32 GiB unified Mac comfortably fits.
    let gpus_32 = parse_macos_displays_json(displays, Some(32 * GIB), Some(26 * GIB));
    let hw_32 = HardwareProfile {
        os: Os::MacOs,
        arch: CpuArch::Aarch64,
        gpus: gpus_32,
        ram_total: Some(32 * GIB),
        ram_available: Some(26 * GIB),
        disk_available: Some(100 * GIB),
    };
    let elig_32 = evaluate_recipe(mlx_26b, mlx, &hw_32, false);
    assert_eq!(elig_32.fit.grade, FitGrade::Comfortable);
}

#[test]
fn cuda_picker_skips_unsupported_newer_release() {
    let win_assets = vec![
        mock_gh_asset("llama-b12000-bin-win-cpu-x64.zip"),
        mock_gh_asset("llama-b12000-bin-win-cuda-12.4-x64.zip"),
        mock_gh_asset("cudart-llama-bin-win-cuda-12.4-x64.zip"),
        mock_gh_asset("llama-b12000-bin-win-cuda-13.1-x64.zip"),
        mock_gh_asset("cudart-llama-bin-win-cuda-13.1-x64.zip"),
    ];
    let win_pick =
        pick_llama_windows_with_cuda(&win_assets, GpuKind::Nvidia, Some((12, 8))).unwrap();
    assert_eq!(win_pick.version.as_deref(), Some("12.4"));
    assert!(win_pick.build_url.ends_with("-cuda-12.4-x64.zip"));

    let linux_assets = vec![
        mock_gh_asset("llama-b12000-bin-ubuntu-x64.tar.gz"),
        mock_gh_asset("llama-b12000-bin-ubuntu-cuda-12.8-x64.tar.gz"),
        mock_gh_asset("cudart-llama-b12000-bin-ubuntu-cuda-12.8-x64.tar.gz"),
        mock_gh_asset("llama-b12000-bin-ubuntu-cuda-13.4-x64.tar.gz"),
        mock_gh_asset("cudart-llama-b12000-bin-ubuntu-cuda-13.4-x64.tar.gz"),
    ];
    let linux_pick =
        pick_llama_linux_with_cuda(&linux_assets, GpuKind::Nvidia, "x64", Some((12, 9))).unwrap();
    assert_eq!(linux_pick.version.as_deref(), Some("12.8"));
}

#[test]
fn cuda_picker_skips_pair_missing_matching_cudart() {
    let win_assets = vec![
        mock_gh_asset("llama-b12000-bin-win-cpu-x64.zip"),
        mock_gh_asset("llama-b12000-bin-win-cuda-12.4-x64.zip"),
        mock_gh_asset("cudart-llama-bin-win-cuda-12.4-x64.zip"),
        // 13.1 has NO matching cudart zip — must fall back to complete 12.4 pair, not fail!
        mock_gh_asset("llama-b12000-bin-win-cuda-13.1-x64.zip"),
    ];
    let pick = pick_llama_windows_with_cuda(&win_assets, GpuKind::Nvidia, Some((13, 5))).unwrap();
    assert_eq!(pick.version.as_deref(), Some("12.4"));
    assert!(pick
        .cudart_url
        .as_deref()
        .unwrap()
        .ends_with("-cuda-12.4-x64.zip"));
}

#[test]
fn unknown_driver_preserves_working_cuda_install() {
    assert!(should_skip_blind_cuda_update(GpuKind::Nvidia, true, None));
    assert!(!should_skip_blind_cuda_update(
        GpuKind::Nvidia,
        true,
        Some((13, 0))
    ));
    assert!(!should_skip_blind_cuda_update(GpuKind::Nvidia, false, None));
    assert!(!should_skip_blind_cuda_update(GpuKind::None, false, None));
}

#[test]
fn probe_disables_thinking_and_has_visible_answer_budget() {
    let body = build_probe_request_body(
        "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf",
        PROBE_INITIAL_MAX_TOKENS,
    );
    assert_eq!(body["stream"], json!(false));
    assert_eq!(
        body["chat_template_kwargs"]["enable_thinking"],
        json!(false)
    );
    assert_eq!(body["reasoning_effort"], json!("none"));
    assert!(
        body["max_tokens"].as_u64().unwrap() >= 64,
        "probe budget must be >= 64 (not 1)"
    );
}

#[test]
fn probe_rejects_reasoning_only_and_wrong_model() {
    let reasoning_only = r#"{
        "model": "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf",
        "choices": [{
            "message": { "content": "", "reasoning_content": "Let me think..." },
            "finish_reason": "length"
        }]
    }"#;
    assert_eq!(
        classify_probe_completion(
            true,
            reasoning_only,
            Some("gemma-4-12B-it-qat-UD-Q4_K_XL.gguf")
        ),
        ProbeCompletionStatus::TruncatedReasoningOnly
    );

    let wrong_model = r#"{
        "model": "some-other-model.gguf",
        "choices": [{
            "message": { "content": "OK" },
            "finish_reason": "stop"
        }]
    }"#;
    assert_eq!(
        classify_probe_completion(
            true,
            wrong_model,
            Some("gemma-4-12B-it-qat-UD-Q4_K_XL.gguf")
        ),
        ProbeCompletionStatus::NotReady
    );

    let valid = r#"{
        "model": "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf",
        "choices": [{
            "message": { "content": "OK" },
            "finish_reason": "stop"
        }]
    }"#;
    assert_eq!(
        classify_probe_completion(true, valid, Some("gemma-4-12B-it-qat-UD-Q4_K_XL.gguf")),
        ProbeCompletionStatus::Ready
    );
}

#[test]
fn probe_checks_actual_scratch_port_owner() {
    assert_eq!(
        port_from_base_url(&format!("http://127.0.0.1:{ENGINE_VERIFY_PORT}/v1")),
        Some(8077)
    );
    assert_eq!(port_from_base_url("http://127.0.0.1:8080/v1"), Some(8080));

    // Bind a real loopback server on an ephemeral port (NOT 8080) and prove
    // wait_for_expected_model_at rejects a child process that does NOT own that
    // ephemeral port even though the HTTP responses are 200 Ready!
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    assert_ne!(port, 8080);
    #[cfg(any(windows, target_os = "linux"))]
    let url = format!("http://127.0.0.1:{port}/v1");
    let handle = std::thread::spawn(move || {
        for _ in 0..4 {
            let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_millis(400)) else {
                break;
            };
            let body = if req.url().ends_with("/models") {
                r#"{"data":[{"id":"expected.gguf"}]}"#
            } else {
                r#"{"model":"expected.gguf","choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}"#
            };
            let _ = req.respond(tiny_http::Response::from_string(body));
        }
    });

    #[cfg(unix)]
    let mut non_owner = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut non_owner = {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 6 127.0.0.1 > NUL"]);
        crate::download::no_window(&mut cmd);
        cmd.spawn().unwrap()
    };

    #[cfg(any(windows, target_os = "linux"))]
    {
        let ready = crate::local_ai::wait_for_expected_model_at(
            &url,
            "expected.gguf",
            std::time::Duration::from_millis(700),
            &mut non_owner,
        );
        assert!(
            !ready,
            "child not owning scratch port {port} must never pass readiness"
        );
    }

    let _ = non_owner.kill();
    let _ = non_owner.wait();
    let _ = handle.join();
}

#[test]
fn staged_launch_matches_live_args_except_port() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    let gguf = llama_dir.join(GEMMA_FILE);
    std::fs::File::create(&gguf)
        .unwrap()
        .set_len(GEMMA_SIZE)
        .unwrap();
    let mmproj = llama_dir.join(MMPROJ_FILE);
    std::fs::File::create(&mmproj)
        .unwrap()
        .set_len(MMPROJ_SIZE)
        .unwrap();
    write_build_stamp(&llama_dir, "b10000");

    let choice = ManagedLlamaChoice::for_model(ManagedModel::Fallback12B, LocalContextPreset::Auto);
    let (alias, staged_args) = candidate_verify_launch_args(
        &llama_dir,
        &choice,
        10_050,
        true,
        HardwareModelProfile::Fallback12B,
    )
    .expect("candidate launch args");
    assert_eq!(alias, GEMMA_FILE);

    let live_args = llama_server_args(
        &gguf.to_string_lossy(),
        &alias,
        Some(&mmproj.to_string_lossy()),
        false,
        HardwareModelProfile::Fallback12B,
        LocalContextPreset::Auto,
        false,
    );
    assert_eq!(staged_args.len(), live_args.len());
    for (s, l) in staged_args.iter().zip(live_args.iter()) {
        if l == LLAMA_PORT {
            assert_eq!(s, ENGINE_VERIFY_PORT);
        } else {
            assert_eq!(s, l);
        }
    }
    assert!(staged_args.iter().any(|a| a == "--jinja"));
    assert!(staged_args.iter().any(|a| a == "--mmproj"));
}

#[test]
fn candidate_projector_uses_candidate_build() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    std::fs::create_dir_all(&llama_dir).unwrap();
    let gguf = llama_dir.join(GEMMA_FILE);
    std::fs::File::create(&gguf)
        .unwrap()
        .set_len(GEMMA_SIZE)
        .unwrap();
    let mmproj = llama_dir.join(MMPROJ_FILE);
    std::fs::File::create(&mmproj)
        .unwrap()
        .set_len(MMPROJ_SIZE)
        .unwrap();

    // Installed build on disk is OLDER than GEMMA4UV_MIN_BUILD...
    write_build_stamp(&llama_dir, &format!("b{}", GEMMA4UV_MIN_BUILD - 10));
    assert!(mmproj_for_model_with_build(&llama_dir, &gguf, None).is_none());

    // ...but verifying a NEW candidate build >= GEMMA4UV_MIN_BUILD must attach mmproj!
    assert_eq!(
        mmproj_for_model_with_build(&llama_dir, &gguf, Some(GEMMA4UV_MIN_BUILD)),
        Some(mmproj)
    );
}

#[test]
fn failed_update_restores_previous_engine_and_choice() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    let staging = tmp.path().join("staging");
    std::fs::create_dir_all(&llama_dir).unwrap();
    std::fs::create_dir_all(&staging).unwrap();

    #[cfg(windows)]
    let server_name = "llama-server.exe";
    #[cfg(not(windows))]
    let server_name = "llama-server";

    std::fs::write(llama_dir.join(server_name), b"old-engine-v1").unwrap();
    std::fs::write(staging.join(server_name), b"new-engine-v2").unwrap();
    write_build_stamp(&llama_dir, "b9900");

    let snapshot_slot = std::cell::RefCell::new(None);
    let cancel = AtomicBool::new(false);
    let (outcome, live_handles) = execute_post_stop_engine_update::<&str>(
        &cancel,
        true,
        || true,
        || {
            let snap = create_unique_engine_backup(tmp.path(), &llama_dir, Some(9900))?;
            *snapshot_slot.borrow_mut() = Some(snap);
            copy_engine_files_only(&staging, &llama_dir)?;
            write_build_stamp_checked(&llama_dir, "b10100")?;
            Ok(())
        },
        // Live confirmation fails (e.g. FallbackStarted or FailedToStart).
        || None,
        |_| {},
        || {
            let snap = snapshot_slot.borrow();
            restore_engine_backup(
                snap.as_ref().unwrap(),
                &llama_dir,
                &llama_dir,
                Some("b9900"),
            )
        },
        || Ok(vec!["restored-prev"]),
    )
    .unwrap();

    assert!(matches!(outcome, PostStopUpdateResult::Skipped(_)));
    assert_eq!(
        live_handles,
        vec!["restored-prev"],
        "previous live server must be relaunched"
    );
    assert_eq!(
        std::fs::read(llama_dir.join(server_name)).unwrap(),
        b"old-engine-v1",
        "previous engine binary must be restored"
    );
    assert_eq!(
        std::fs::read_to_string(llama_dir.join(".llama-build"))
            .unwrap()
            .trim(),
        "b9900",
        "previous .llama-build stamp must be restored"
    );
}

#[test]
fn cancel_after_stop_restores_previous_server() {
    let cancel = AtomicBool::new(true);
    let mut verify_called = false;
    let mut swap_called = false;

    let (outcome, live_handles) = execute_post_stop_engine_update::<&str>(
        &cancel,
        true,
        || {
            verify_called = true;
            true
        },
        || {
            swap_called = true;
            Ok(())
        },
        || Some(vec!["new"]),
        |_| {},
        || Ok(()),
        || Ok(vec!["restored-after-cancel"]),
    )
    .unwrap();

    assert!(matches!(outcome, PostStopUpdateResult::Skipped(_)));
    assert!(!verify_called);
    assert!(!swap_called);
    assert_eq!(
        live_handles,
        vec!["restored-after-cancel"],
        "cancellation after stopping the live server must restore it"
    );
}

#[test]
fn retry_swap_does_not_clobber_backup_and_rollback_removes_added_files() {
    let tmp = tempfile::tempdir().unwrap();
    let llama_dir = tmp.path().join("llama.cpp");
    let staging = tmp.path().join("staging").join("nested");
    std::fs::create_dir_all(&llama_dir).unwrap();
    std::fs::create_dir_all(&staging).unwrap();

    #[cfg(windows)]
    let (server_name, lib_name, new_lib_name) =
        ("llama-server.exe", "ggml-base.dll", "ggml-extra-new.dll");
    #[cfg(target_os = "linux")]
    let (server_name, lib_name, new_lib_name) =
        ("llama-server", "libggml-base.so", "libggml-extra.so.1");
    #[cfg(target_os = "macos")]
    let (server_name, lib_name, new_lib_name) =
        ("llama-server", "libggml-base.dylib", "libggml-extra.dylib");

    std::fs::write(llama_dir.join(server_name), b"old-exe").unwrap();
    std::fs::write(llama_dir.join(lib_name), b"old-lib").unwrap();
    write_build_stamp(&llama_dir, "b9900");

    // Pre-existing backup from an earlier update must never be clobbered.
    let preexisting = tmp.path().join("llama.cpp.backup-b9900");
    std::fs::create_dir_all(&preexisting).unwrap();
    std::fs::write(preexisting.join(server_name), b"older-snapshot").unwrap();

    // Nested staging directory with an updated exe, updated lib, and a brand-new lib.
    std::fs::write(staging.join(server_name), b"new-exe").unwrap();
    std::fs::write(staging.join(lib_name), b"new-lib").unwrap();
    std::fs::write(staging.join(new_lib_name), b"added-lib").unwrap();

    // Create unique snapshot ONCE before writes.
    let snapshot = create_unique_engine_backup(tmp.path(), &llama_dir, Some(9900)).unwrap();
    assert_ne!(snapshot.backup_dir, preexisting);
    assert_eq!(
        std::fs::read(preexisting.join(server_name)).unwrap(),
        b"older-snapshot"
    );

    // Simulate partial first write (exe replaced, lib failed) followed by retry write.
    std::fs::write(llama_dir.join(server_name), b"new-exe").unwrap();
    copy_engine_files_only(&tmp.path().join("staging"), &llama_dir).unwrap();
    assert!(llama_dir.join(new_lib_name).is_file());

    // Backup MUST still hold the untouched old-exe (not overwritten by retry!).
    assert_eq!(
        std::fs::read(snapshot.backup_dir.join(server_name)).unwrap(),
        b"old-exe"
    );

    // Rollback must restore BOTH old files AND remove the newly added library!
    restore_engine_backup(&snapshot, &llama_dir, &llama_dir, Some("b9900")).unwrap();
    assert_eq!(
        std::fs::read(llama_dir.join(server_name)).unwrap(),
        b"old-exe"
    );
    assert_eq!(std::fs::read(llama_dir.join(lib_name)).unwrap(), b"old-lib");
    assert!(
        !llama_dir.join(new_lib_name).exists(),
        "newly added engine file must be removed on rollback"
    );
}

#[test]
fn rollback_failure_and_restore_failure_propagate_error() {
    let cancel = AtomicBool::new(false);
    let err = execute_post_stop_engine_update::<&str>(
        &cancel,
        true,
        || true,
        || Err(anyhow::anyhow!("stamp write failed")),
        || None,
        |_| {},
        || Err(anyhow::anyhow!("disk read-only during rollback")),
        || Ok(vec!["prev"]),
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("rollback"));

    let restore_err = execute_post_stop_engine_update::<&str>(
        &cancel,
        true,
        || false,
        || Ok(()),
        || None,
        |_| {},
        || Ok(()),
        || Err(anyhow::anyhow!("previous server crashed on restart")),
    )
    .unwrap_err();
    assert!(format!("{restore_err:#}").contains("restore previous server"));
}

#[test]
fn cancel_during_live_confirmation_stops_new_server_and_rolls_back() {
    let cancel = AtomicBool::new(false);
    let mut stopped_new = false;
    let mut rolled_back = false;

    let (outcome, handles) = execute_post_stop_engine_update::<&str>(
        &cancel,
        true,
        || true,
        || Ok(()),
        || {
            // User cancels while the updated server is starting on :8080.
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            Some(vec!["new-server"])
        },
        |children| {
            assert_eq!(children, vec!["new-server"]);
            stopped_new = true;
        },
        || {
            rolled_back = true;
            Ok(())
        },
        || Ok(vec!["restored-old-server"]),
    )
    .unwrap();

    assert!(matches!(outcome, PostStopUpdateResult::Skipped(_)));
    assert!(
        stopped_new,
        "newly confirmed server must be stopped on cancel"
    );
    assert!(
        rolled_back,
        "binaries must be rolled back on confirm cancel"
    );
    assert_eq!(handles, vec!["restored-old-server"]);
}

#[test]
fn existing_cuda_install_is_not_downgraded_when_nvidia_missing_or_pair_unavailable() {
    // Working CUDA install when nvidia-smi -L fails (GpuKind::None or Other) -> MUST skip!
    assert!(should_skip_blind_cuda_update(GpuKind::None, true, None));
    assert!(should_skip_blind_cuda_update(GpuKind::Other, true, None));
    assert!(should_skip_blind_cuda_update(GpuKind::Nvidia, true, None));
    assert!(!should_skip_blind_cuda_update(
        GpuKind::Nvidia,
        true,
        Some((13, 0))
    ));

    // CPU fallback pick (version: None) must NOT count as a compatible CUDA pick.
    let cpu_assets = vec![mock_gh_asset("llama-b12000-bin-win-cpu-x64.zip")];
    let cpu_pick =
        pick_llama_windows_with_cuda(&cpu_assets, GpuKind::Nvidia, Some((12, 4))).unwrap();
    assert!(!pick_is_compatible_cuda(&cpu_pick));

    let cuda_assets = vec![
        mock_gh_asset("llama-b12000-bin-win-cuda-12.4-x64.zip"),
        mock_gh_asset("cudart-llama-bin-win-cuda-12.4-x64.zip"),
    ];
    let cuda_pick =
        pick_llama_windows_with_cuda(&cuda_assets, GpuKind::Nvidia, Some((12, 4))).unwrap();
    assert!(pick_is_compatible_cuda(&cuda_pick));
}

#[test]
fn stale_swift_recipe_does_not_leak_to_different_model() {
    let cfg = Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:11434/v1".into(),
        ai_local_model: "some-custom-model".into(),
        ai_local_thinking: false,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Auto),
        ..Config::default()
    };
    let ep = cfg.ai_endpoint(false);
    let policy = ep.local_policy.as_ref().unwrap();
    assert!(
        policy.recipe_id.is_none(),
        "stale Swift recipe must not bind to an unrelated model_id"
    );
    assert_eq!(
        resolve_thinking(policy, RequestMode::FastLive),
        ResolvedThinking::Disable
    );
}

#[test]
fn package_specific_cuda_requirement_blocks_windows_arm64_below_13_4() {
    let catalog = EngineCatalog::embedded().unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt = catalog.engine(EngineId::Basalt).unwrap();
    let hw_arm64_cuda130 = mock_hw(
        Os::Windows,
        CpuArch::Aarch64,
        vec![mock_gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(121),
            Some("580.88"),
            Some((13, 0)),
            Some(32),
            Some(30),
            false,
        )],
        Some(64),
        Some(48),
        Some(200),
    );
    let elig = evaluate_recipe_with_packages(
        swift,
        basalt,
        &catalog.manifest().packages,
        &hw_arm64_cuda130,
        false,
    );
    assert!(
        elig.blockers.iter().any(|b| matches!(
            b,
            BlockReason::CudaTooOld {
                required: (13, 4),
                ..
            }
        )),
        "Windows ARM64 Basalt package requires CUDA 13.4: {:?}",
        elig.blockers
    );
}

#[test]
fn probe_stops_after_second_reasoning_truncation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let port = server.server_addr().to_ip().unwrap().port();
    let url = format!("http://127.0.0.1:{port}/v1");
    let post_count = Arc::new(AtomicUsize::new(0));
    let post_count_srv = Arc::clone(&post_count);

    // A cold curl process on a busy runner may need more than 800 ms.
    // Keep serving until the probe itself returns, including both attempts.
    let listener = Arc::clone(&server);
    let handle = std::thread::spawn(move || {
        while let Ok(req) = listener.recv() {
            if *req.method() == tiny_http::Method::Post {
                post_count_srv.fetch_add(1, Ordering::SeqCst);
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"model":"gemma.gguf","choices":[{"message":{"content":"","reasoning_content":"still thinking"},"finish_reason":"length"}]}"#,
                ));
            } else {
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"data":[{"id":"gemma.gguf"}]}"#,
                ));
            }
        }
    });

    #[cfg(unix)]
    let mut child = std::process::Command::new("sleep")
        .arg("10")
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut child = {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 11 127.0.0.1 > NUL"]);
        crate::download::no_window(&mut cmd);
        cmd.spawn().unwrap()
    };

    let started = std::time::Instant::now();
    let ready = crate::local_ai::wait_for_expected_model_at(
        &url,
        "gemma.gguf",
        std::time::Duration::from_secs(10),
        &mut child,
    );
    let elapsed = started.elapsed();

    let _ = child.kill();
    let _ = child.wait();
    server.unblock();
    handle.join().unwrap();

    assert!(!ready);
    assert_eq!(
        post_count.load(Ordering::SeqCst),
        2,
        "probe must issue exactly 2 POSTs (64 then 192 tokens) and stop immediately on second truncation"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(4),
        "probe should fail fast instead of looping for the entire budget ({elapsed:?})"
    );
}

#[test]
fn gemma_projector_revision_and_digest_are_pinned() {
    assert!(
        !MMPROJ_URL.contains("/resolve/main/"),
        "MMPROJ_URL must never point to mutable /resolve/main/"
    );
    assert!(
        MMPROJ_URL.contains("/resolve/980b060c40a8539ac159e0501a3e0f66a6365af3/mmproj-F16.gguf"),
        "MMPROJ_URL must pin the verified immutable revision"
    );
    assert_eq!(MMPROJ_SIZE, 175_115_840);
    assert_eq!(
        MMPROJ_SHA256,
        "ecc4e93128da8363b7dbf2193eab98cf1142353f52ceaa0c95c0872997aaadd3"
    );
}

#[test]
fn legacy_config_preserves_local_thinking_semantics() {
    let mut cfg = Config {
        ai_provider: "local".into(),
        ai_local_thinking: false,
        ai_local_recipe: None,
        ai_local_thinking_override: None,
        ..Config::default()
    };
    let ep_off = cfg.ai_endpoint(false);
    let pol_off = ep_off.local_policy.as_ref().unwrap();
    assert_eq!(
        resolve_thinking(pol_off, RequestMode::FastLive),
        ResolvedThinking::Disable
    );
    assert_eq!(
        resolve_thinking(pol_off, RequestMode::Deep),
        ResolvedThinking::Disable
    );

    cfg.ai_local_thinking = true;
    let ep_on = cfg.ai_endpoint(false);
    let pol_on = ep_on.local_policy.as_ref().unwrap();
    assert_eq!(
        resolve_thinking(pol_on, RequestMode::FastLive),
        ResolvedThinking::Disable
    );
    assert_eq!(
        resolve_thinking(pol_on, RequestMode::Deep),
        ResolvedThinking::LeaveDefault
    );
}

#[test]
fn swift_fast_auto_keeps_short_reasoning() {
    let cfg = Config {
        ai_provider: "local".into(),
        ai_local_model: "Swift-Qwen4-35B-A3B".into(),
        ai_local_thinking: false,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Auto),
        ..Config::default()
    };
    let ep = cfg.ai_endpoint(false);
    let policy = ep.local_policy.as_ref().unwrap();
    let mut body = json!({ "model": ep.model, "messages": [] });
    let resolved = apply_local_thinking_policy(&mut body, policy, RequestMode::FastLive);
    assert_eq!(
        resolved,
        ResolvedThinking::AllowShort {
            effort: Effort::Low,
            budget_tokens: Some(64),
        }
    );
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(true));
    assert_eq!(body["reasoning_effort"], json!("low"));
}

#[test]
fn swift_explicit_off_wins() {
    let cfg = Config {
        ai_provider: "local".into(),
        ai_local_model: "Swift-Qwen4-35B-A3B".into(),
        ai_local_thinking: true,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Off),
        ..Config::default()
    };
    let ep = cfg.ai_endpoint(false);
    let policy = ep.local_policy.as_ref().unwrap();
    let mut body = json!({ "model": ep.model, "messages": [] });
    let resolved = apply_local_thinking_policy(&mut body, policy, RequestMode::FastLive);
    assert_eq!(resolved, ResolvedThinking::Disable);
    assert_eq!(
        body["chat_template_kwargs"]["enable_thinking"],
        json!(false)
    );
    assert_eq!(body["reasoning_effort"], json!("none"));
}

#[test]
fn standard_qwen_fast_disables_thinking() {
    let cfg = Config {
        ai_provider: "local".into(),
        ai_local_model: "Qwen4-35B-A3B".into(),
        ai_local_thinking: true,
        ai_local_recipe: Some("basalt-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Auto),
        ..Config::default()
    };
    let ep = cfg.ai_endpoint(false);
    let policy = ep.local_policy.as_ref().unwrap();
    assert_eq!(
        resolve_thinking(policy, RequestMode::FastLive),
        ResolvedThinking::Disable
    );
    assert_eq!(
        resolve_thinking(policy, RequestMode::Deep),
        ResolvedThinking::LeaveDefault
    );
}
