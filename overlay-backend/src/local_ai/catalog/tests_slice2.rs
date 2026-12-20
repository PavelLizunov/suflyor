#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use anyhow::{bail, Result};
use ed25519_dalek::{Signer, SigningKey};
use parking_lot::Mutex;

use super::probe::{
    build_inkling_probe_request_body, resolve_gateway_auto_model, validate_loopback_base_url,
};
use super::refresh::{encode_hex, sha256_hex_bytes};
use super::*;
use crate::config::Config;

const GIB: u64 = 1_073_741_824;

/// Serialize tests touching the process-wide `active_catalog()` slot and always
/// restore embedded baseline on drop.
struct ActiveCatalogGuard {
    _lock: parking_lot::MutexGuard<'static, ()>,
}

impl ActiveCatalogGuard {
    fn lock() -> Self {
        static GUARD: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
        let lock = GUARD.get_or_init(|| Mutex::new(())).lock();
        reset_active_catalog();
        Self { _lock: lock }
    }
}

impl Drop for ActiveCatalogGuard {
    fn drop(&mut self) {
        reset_active_catalog();
    }
}

#[allow(clippy::too_many_arguments)]
fn gpu(
    id: &str,
    vendor: GpuVendor,
    compute_cap: Option<u16>,
    gfx_arch: Option<&str>,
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
        gfx_arch: gfx_arch.map(str::to_string),
        driver: driver.and_then(Version::parse),
        cuda_max,
        vram_total: vram_gib.map(|g| g * GIB),
        vram_available: free_vram_gib.map(|g| g * GIB),
        unified_memory,
    }
}

fn hw_blackwell_16g() -> HardwareProfile {
    HardwareProfile {
        os: Os::Linux,
        arch: CpuArch::X86_64,
        gpus: vec![gpu(
            "nvidia:0",
            GpuVendor::Nvidia,
            Some(120),
            None,
            Some("580.88"),
            Some((13, 0)),
            Some(16),
            Some(15),
            false,
        )],
        ram_total: Some(64 * GIB),
        ram_available: Some(48 * GIB),
        disk_available: Some(200 * GIB),
    }
}

fn seed_owned_llama(root: &Path) -> ActiveRuntime {
    let model = "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf".to_string();
    let base_url = "http://127.0.0.1:8080/v1".to_string();
    ActiveRuntime {
        recipe_id: "llama-gemma-4-12b-qat".into(),
        engine: EngineId::LlamaCpp,
        base_url: Some(base_url.clone()),
        model_id: model.clone(),
        install_root: root.to_path_buf(),
        attach_bearer: None,
        readiness_timeout_secs: 5,
        is_inkling: false,
        launch_spec: LaunchSpec::LlamaCppManaged {
            choice: crate::local_ai::ManagedLlamaChoice::for_model(
                crate::local_ai::ManagedModel::Fallback12B,
                crate::local_ai::LocalContextPreset::Auto,
            ),
            prep: false,
            port: 8080,
            base_url: base_url.clone(),
            expected_model: model.clone(),
        },
        server: ManagedServer::OwnedLegacyLlama {
            port: 8080,
            base_url,
            model_id: model,
        },
    }
}

#[derive(Default)]
struct MockOpsState {
    installed: bool,
    busy_ports: HashSet<u16>,
    deep_locked: bool,
    memory_check: Option<MemoryCheck>,
    fail_launch_engines: HashSet<EngineId>,
    fail_launch_count: HashMap<EngineId, usize>,
    readiness_override: HashMap<EngineId, ProbeResult>,
    fail_save_config: bool,
    fail_stop_engines: HashSet<EngineId>,
    launch_delay_ms: u64,
    cancel_on_launch: Option<Arc<AtomicBool>>,
    call_stop_locked_on_launch: bool,
    /// Audit log of actions in exact order.
    events: Vec<String>,
    saved_configs: Vec<Config>,
}

struct MockRuntimeOps {
    state: Arc<Mutex<MockOpsState>>,
}

impl MockRuntimeOps {
    fn new() -> (Arc<Self>, Arc<Mutex<MockOpsState>>) {
        let state = Arc::new(Mutex::new(MockOpsState {
            installed: true,
            ..MockOpsState::default()
        }));
        (
            Arc::new(Self {
                state: Arc::clone(&state),
            }),
            state,
        )
    }
}

impl RuntimeOps for MockRuntimeOps {
    fn is_installed(&self, _spec: &LaunchSpec, _install_root: &Path) -> Result<bool> {
        Ok(self.state.lock().installed)
    }

    fn port_has_listener(&self, port: u16) -> bool {
        self.state.lock().busy_ports.contains(&port)
    }

    fn recheck_free_memory(
        &self,
        hw: &HardwareProfile,
        _install_root: &Path,
        recipe: &ModelRecipe,
        spillover_ram: bool,
        selected_gpu_id: Option<&str>,
    ) -> Result<MemoryCheck> {
        let guard = self.state.lock();
        if let Some(ref check) = guard.memory_check {
            return Ok(check.clone());
        }
        Ok(evaluate_free_memory(
            hw,
            recipe,
            spillover_ram,
            selected_gpu_id,
        ))
    }

    fn launch_managed(
        &self,
        spec: &LaunchSpec,
        _install_root: &Path,
        _explicit_unlock: bool,
        _cancel: &AtomicBool,
    ) -> Result<ManagedServer> {
        let engine = spec.engine();
        let (delay_ms, cancel_trigger, should_fail, stop_locked_now) = {
            let mut st = self.state.lock();
            st.events.push(format!("launch:{engine:?}"));
            let fail_left = st.fail_launch_count.get_mut(&engine);
            let fail_now = if let Some(n) = fail_left {
                if *n > 0 {
                    *n -= 1;
                    true
                } else {
                    false
                }
            } else {
                st.fail_launch_engines.contains(&engine)
            };
            (
                st.launch_delay_ms,
                st.cancel_on_launch.clone(),
                fail_now,
                st.call_stop_locked_on_launch,
            )
        };
        if stop_locked_now {
            super::desktop::stop_before_launch_locked()?;
        }
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        if let Some(flag) = cancel_trigger {
            flag.store(true, Ordering::Release);
        }
        if should_fail {
            bail!("mock launch failed for {engine:?}");
        }
        Ok(match spec {
            LaunchSpec::Command(cmd) => {
                self.state.lock().busy_ports.insert(cmd.port);
                ManagedServer::Owned {
                    engine: cmd.engine,
                    port: cmd.port,
                    base_url: cmd.base_url.clone(),
                    model_id: cmd.expected_model.clone(),
                    child: None,
                }
            }
            LaunchSpec::StrataManaged {
                port,
                base_url,
                expected_model,
                ..
            } => {
                self.state.lock().busy_ports.insert(*port);
                ManagedServer::OwnedLegacyStrata {
                    port: *port,
                    base_url: base_url.clone(),
                    model_id: expected_model.clone(),
                }
            }
            LaunchSpec::LlamaCppManaged {
                port,
                base_url,
                expected_model,
                ..
            } => {
                self.state.lock().busy_ports.insert(*port);
                ManagedServer::OwnedLegacyLlama {
                    port: *port,
                    base_url: base_url.clone(),
                    model_id: expected_model.clone(),
                }
            }
            LaunchSpec::MlxManaged { model_id } => ManagedServer::OwnedMlx {
                model_id: model_id.clone(),
            },
            LaunchSpec::ExternalAttach {
                engine,
                base_url,
                requested_model,
            } => ManagedServer::Attached {
                engine: *engine,
                base_url: base_url.clone(),
                model_id: requested_model.clone(),
            },
        })
    }

    fn probe_readiness(
        &self,
        adapter: &dyn EngineAdapter,
        ctx: &ProbeContext,
    ) -> Result<ProbeResult> {
        let engine = adapter.id();
        let mut st = self.state.lock();
        st.events
            .push(format!("probe:{engine:?}:{}", ctx.expected_model));
        if let Some(custom) = st.readiness_override.get(&engine).cloned() {
            return Ok(custom);
        }
        Ok(ProbeResult {
            ready: true,
            model_listed: true,
            completion_status: ProbeCompletionStatus::Ready,
            resolved_model: Some(ctx.expected_model.clone()),
            detail: "ready".into(),
        })
    }

    fn stop_server(&self, adapter: &dyn EngineAdapter, server: &mut ManagedServer) -> Result<()> {
        let engine = adapter.id();
        let mut st = self.state.lock();
        if !server.is_owned() {
            st.events.push(format!("disconnect:{engine:?}"));
            return Ok(());
        }
        st.events.push(format!("stop:{engine:?}"));
        if st.fail_stop_engines.contains(&engine) {
            bail!("mock stop refused for {engine:?}");
        }
        if let Some(port) = server.port() {
            st.busy_ports.remove(&port);
        }
        Ok(())
    }

    fn save_config(&self, cfg: &Config) -> Result<()> {
        let mut st = self.state.lock();
        st.events.push("save_config".into());
        if st.fail_save_config {
            bail!("mock atomic config write failed");
        }
        st.saved_configs.push(cfg.clone());
        Ok(())
    }

    fn deep_lock_active(&self) -> bool {
        self.state.lock().deep_locked
    }

    fn clear_deep_lock(&self) {
        let mut st = self.state.lock();
        st.deep_locked = false;
        st.events.push("clear_deep_lock".into());
    }
}

fn sign_manifest_envelope(manifest: &CatalogManifest, signing_key: &SigningKey) -> String {
    let manifest_json = serde_json::to_string_pretty(manifest).unwrap();
    let sig = signing_key.sign(manifest_json.as_bytes());
    let envelope = SignedCatalogEnvelope {
        manifest_json,
        key_id: Some("test-key-1".into()),
        signature_hex: Some(encode_hex(&sig.to_bytes())),
    };
    serde_json::to_string_pretty(&envelope).unwrap()
}

// ---------------------------------------------------------------------------
// 1. EngineRegistry & default ports + ExternalOnly enforcement
// ---------------------------------------------------------------------------

#[test]
fn registry_loads_all_seven_adapters_and_preserves_baseline_ports() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    assert_eq!(registry.len(), 7);

    assert_eq!(
        registry
            .get(EngineId::LlamaCpp)
            .unwrap()
            .describe()
            .default_port,
        Some(8080)
    );
    assert_eq!(
        registry
            .get(EngineId::Strata)
            .unwrap()
            .describe()
            .default_port,
        Some(8090)
    );
    assert_eq!(
        registry
            .get(EngineId::PolyStrata)
            .unwrap()
            .describe()
            .default_port,
        Some(8091)
    );
    assert_eq!(
        registry
            .get(EngineId::Basalt)
            .unwrap()
            .describe()
            .default_port,
        Some(8092)
    );
    assert_eq!(
        registry
            .get(EngineId::Plinth)
            .unwrap()
            .describe()
            .default_port,
        Some(17870)
    );
    assert_eq!(
        registry
            .get(EngineId::Maya)
            .unwrap()
            .describe()
            .default_port,
        Some(8080)
    );
    assert_eq!(
        registry.get(EngineId::Mlx).unwrap().describe().default_port,
        None
    );

    // Plinth & Maya stay ExternalOnly even if someone passes a tampered descriptor.
    let mut tampered = catalog.engine(EngineId::Plinth).unwrap().clone();
    tampered.install_mode = InstallMode::ManagedSetup;
    tampered.supports_managed_install = true;
    let plinth = ExternalAttachAdapter::new(EngineId::Plinth, tampered).unwrap();
    assert_eq!(plinth.describe().install_mode, InstallMode::ExternalOnly);
    assert!(!plinth.describe().supports_managed_install);

    // Manifest validator also rejects any manifest attempting to promote Plinth/Maya or claim :8081.
    let mut bad_manifest = catalog.manifest().clone();
    bad_manifest
        .engines
        .iter_mut()
        .find(|e| e.id == EngineId::Maya)
        .unwrap()
        .install_mode = InstallMode::ManagedSetup;
    assert!(validate_manifest(&bad_manifest).is_err());

    let mut whisper_clash = catalog.manifest().clone();
    whisper_clash
        .engines
        .iter_mut()
        .find(|e| e.id == EngineId::Basalt)
        .unwrap()
        .default_port = Some(WHISPER_RESERVED_PORT);
    assert!(validate_manifest(&whisper_clash).is_err());
}

// ---------------------------------------------------------------------------
// 2. Basalt adapter: eligibility, env doctor, pinned venv deps, --ple-io ram
// ---------------------------------------------------------------------------

#[test]
fn basalt_adapter_checks_env_doctor_and_ple_io_ram_flag_gating() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let basalt_desc = catalog.engine(EngineId::Basalt).unwrap().clone();
    let basalt = BasaltAdapter::new(basalt_desc);
    let hw = hw_blackwell_16g();
    let tmp = tempfile::tempdir().unwrap();

    // Missing CUDA 13 libs, venv, and doctor failure all block cleanly.
    let plan_ctx = PlanContext {
        hw: &hw,
        recipe: swift,
        packages: &catalog.manifest().packages,
        install_root: tmp.path().to_path_buf(),
        for_install: false,
    };
    let bad_env = BasaltEnvStatus {
        cuda13_libs_available: false,
        isolated_venv_ready: false,
        doctor_ok: false,
        detail: "cublas missing".into(),
    };
    let elig_bad = basalt.evaluate_with_env(&plan_ctx, Some(&bad_env));
    assert!(!elig_bad.is_runnable());
    assert!(elig_bad.blockers.iter().any(
        |b| matches!(b, BlockReason::MissingDependency { name } if name == "cuda-13-cublas-libs")
    ));
    assert!(elig_bad.blockers.iter().any(
        |b| matches!(b, BlockReason::MissingDependency { name } if name == "basalt-isolated-venv")
    ));
    assert!(elig_bad
        .blockers
        .iter()
        .any(|b| matches!(b, BlockReason::MissingDependency { name } if name.starts_with("basalt-doctor"))));

    let good_env = BasaltEnvStatus {
        cuda13_libs_available: true,
        isolated_venv_ready: true,
        doctor_ok: true,
        detail: "ok".into(),
    };
    assert!(basalt
        .evaluate_with_env(&plan_ctx, Some(&good_env))
        .is_runnable());

    // Preview recipe blocked from auto-install; verified Basalt recipe emits pinned venv deps.
    assert!(basalt.install_plan(&plan_ctx).is_ok());
    let mut preview = swift.clone();
    preview.status = RecipeStatus::Preview;
    assert!(basalt
        .install_plan(&PlanContext {
            recipe: &preview,
            ..plan_ctx
        })
        .is_err());
    let mut verified_basalt = swift.clone();
    verified_basalt.status = RecipeStatus::Verified;
    verified_basalt.artifacts = vec![Artifact {
        name: "swift-qwen4.bin".into(),
        url: "https://example.com/swift-qwen4.bin".into(),
        bytes: 1_024,
        sha256: "a".repeat(64),
        revision: Some("rev1".into()),
    }];
    let mut verified_pkgs = catalog.manifest().packages.clone();
    for p in verified_pkgs
        .iter_mut()
        .filter(|p| p.engine == EngineId::Basalt)
    {
        p.artifacts = vec![Artifact {
            name: "basalt-bin.tar.gz".into(),
            url: "https://example.com/basalt-bin.tar.gz".into(),
            bytes: 2_048,
            sha256: "b".repeat(64),
            revision: Some("0.8.0".into()),
        }];
    }
    let verified_plan = basalt
        .install_plan(&PlanContext {
            hw: &hw,
            recipe: &verified_basalt,
            packages: &verified_pkgs,
            install_root: tmp.path().to_path_buf(),
            for_install: true,
        })
        .unwrap();
    match verified_plan {
        InstallPlan::BasaltManagedVenv {
            engine_artifacts,
            total_download_bytes,
            ..
        } => {
            assert!(!engine_artifacts.is_empty());
            assert_eq!(total_download_bytes, 3_072);
            for dep in &engine_artifacts {
                assert!(manifest::is_valid_sha256(&dep.sha256));
                assert!(dep.bytes > 0);
            }
        }
        other => panic!("expected BasaltManagedVenv, got {other:?}"),
    }

    // `--ple-io ram` emitted ONLY when recipe supports it AND spillover_ram == true.
    let adapter = registry.get(EngineId::Basalt).unwrap();
    let launch_no_spill = adapter
        .launch_spec(&LaunchContext {
            hw: &hw,
            recipe: swift,
            packages: &catalog.manifest().packages,
            install_root: tmp.path().to_path_buf(),
            port: 0,
            context_tokens: 16384,
            prep: false,
            gpu_id: None,
            spillover_ram: false,
            attach_base_url: None,
        })
        .unwrap();
    let LaunchSpec::Command(cmd_no_spill) = launch_no_spill else {
        panic!("expected Command launch spec");
    };
    assert_eq!(cmd_no_spill.port, 8092);
    assert!(cmd_no_spill.args.windows(2).any(|a| a[0] == "--model"
        && Path::new(&a[1])
            .extension()
            .is_some_and(|ext| ext == "basalt")));
    assert!(cmd_no_spill.args.iter().any(|a| a == "--alias"));
    assert!(cmd_no_spill.args.iter().any(|a| a == "--ram-reserve-mib"));
    assert!(cmd_no_spill.args.iter().any(|a| a == "--max-context"));
    assert!(!cmd_no_spill.args.iter().any(|a| a == "--ple-io"));

    let launch_spill = adapter
        .launch_spec(&LaunchContext {
            hw: &hw,
            recipe: swift,
            packages: &catalog.manifest().packages,
            install_root: tmp.path().to_path_buf(),
            port: 0,
            context_tokens: 16384,
            prep: false,
            gpu_id: None,
            spillover_ram: true,
            attach_base_url: None,
        })
        .unwrap();
    let LaunchSpec::Command(cmd_spill) = launch_spill else {
        panic!("expected Command launch spec");
    };
    assert!(cmd_spill.args.iter().any(|a| a == "--ple-io"));
    assert!(cmd_spill.args.iter().any(|a| a == "ram"));

    // Recipe without `supports_ple_io_ram` must NEVER emit `--ple-io ram` even if spillover_ram=true.
    let mut no_ple_recipe = swift.clone();
    no_ple_recipe.capabilities.supports_ple_io_ram = false;
    let launch_blocked_ple = adapter
        .launch_spec(&LaunchContext {
            hw: &hw,
            recipe: &no_ple_recipe,
            packages: &catalog.manifest().packages,
            install_root: tmp.path().to_path_buf(),
            port: 0,
            context_tokens: 0,
            prep: false,
            gpu_id: None,
            spillover_ram: true,
            attach_base_url: None,
        })
        .unwrap();
    let LaunchSpec::Command(cmd_blocked_ple) = launch_blocked_ple else {
        panic!("expected Command launch spec");
    };
    assert!(!cmd_blocked_ple.args.iter().any(|a| a == "--ple-io"));
}

// ---------------------------------------------------------------------------
// 3. Strata SQ-10/SQ-15 RAM/HIP alignment & Inkling readiness probe preserved
// ---------------------------------------------------------------------------

#[test]
fn strata_sq10_sq15_requirements_hip_17g_and_inkling_probe_preserved() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let sq10 = catalog.recipe("strata-inkling-2-mini-sq10").unwrap();
    let sq15 = catalog.recipe("strata-inkling-2-mini-sq15").unwrap();
    assert_eq!(sq10.requirements.min_vram_bytes, Some(8 * GIB));
    assert_eq!(sq10.requirements.min_ram_bytes, Some(32 * GIB));
    assert_eq!(sq10.requirements.disk_bytes, 20 * GIB);
    assert_eq!(sq15.requirements.min_vram_bytes, Some(16 * GIB));
    assert_eq!(sq15.requirements.min_ram_bytes, Some(64 * GIB));
    assert_eq!(sq15.requirements.disk_bytes, 26 * GIB);
    assert_eq!(sq15.requirements.hip_recommended_vram_bytes, Some(17 * GIB));

    // AMD 16 GiB HIP card hits Tight (because HIP recommends 17 GiB), 20 GiB HIP hits Comfortable.
    let strata_desc = catalog.engine(EngineId::Strata).unwrap();
    let amd_16g = HardwareProfile {
        os: Os::Linux,
        arch: CpuArch::X86_64,
        gpus: vec![gpu(
            "amd:0",
            GpuVendor::Amd,
            None,
            Some("gfx1201"),
            None,
            None,
            Some(16),
            Some(15),
            false,
        )],
        ram_total: Some(64 * GIB),
        ram_available: Some(50 * GIB),
        disk_available: Some(100 * GIB),
    };
    let elig_16 = evaluate_recipe(sq15, strata_desc, &amd_16g, false);
    assert!(elig_16.is_runnable());
    assert_eq!(elig_16.fit.grade, FitGrade::Tight);

    let amd_20g = HardwareProfile {
        gpus: vec![gpu(
            "amd:0",
            GpuVendor::Amd,
            None,
            Some("gfx1201"),
            None,
            None,
            Some(20),
            Some(19),
            false,
        )],
        ..amd_16g.clone()
    };
    let elig_20 = evaluate_recipe(sq15, strata_desc, &amd_20g, false);
    assert_eq!(elig_20.fit.grade, FitGrade::Comfortable);

    // Inkling readiness body preserves reasoning_budget_tokens=1 & 256-token budget.
    let body = build_inkling_probe_request_body("inkling-2-mini-sq-10");
    assert_eq!(body["reasoning_budget_tokens"], serde_json::json!(1));
    assert_eq!(body["max_tokens"], serde_json::json!(256));
    assert_eq!(body["reasoning_effort"], serde_json::json!("none"));

    // Live mock loopback test for StrataAdapter::readiness:
    // rejects when /health says loaded=false, succeeds when /health says loaded=true + Inkling body verified.
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    let saw_inkling_budget = Arc::new(AtomicBool::new(false));
    let saw_flag = Arc::clone(&saw_inkling_budget);
    let health_loaded = Arc::new(AtomicBool::new(false));
    let health_flag = Arc::clone(&health_loaded);

    let srv_thread = std::thread::spawn(move || {
        while let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_secs(2)) {
            let url = req.url().to_string();
            if url == "/health" {
                let loaded = health_flag.load(Ordering::SeqCst);
                let _ = req.respond(tiny_http::Response::from_string(format!(
                    r#"{{"loaded":{loaded}}}"#
                )));
            } else if url.ends_with("/models") {
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"data":[{"id":"inkling-2-mini-sq-10"}]}"#,
                ));
            } else if url.ends_with("/chat/completions") {
                let mut body_str = String::new();
                let _ = req.as_reader().read_to_string(&mut body_str);
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if v["reasoning_budget_tokens"] == 1 && v["max_tokens"] == 256 {
                        saw_flag.store(true, Ordering::SeqCst);
                    }
                }
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"model":"inkling-2-mini-sq-10","choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}"#,
                ));
            }
        }
    });

    let strata_adapter = registry.get(EngineId::Strata).unwrap();
    let probe_ctx = ProbeContext {
        cancel: None,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        expected_model: "inkling-2-mini-sq-10".into(),
        port,
        timeout_secs: 5,
        bearer: None,
        expected_pid: None,
        is_managed: false,
        is_inkling: false, // StrataAdapter must auto-enable Inkling mode from model ID!
    };
    let res_unloaded = strata_adapter.readiness(&probe_ctx).unwrap();
    assert!(!res_unloaded.ready);

    health_loaded.store(true, Ordering::SeqCst);
    let res_loaded = strata_adapter.readiness(&probe_ctx).unwrap();
    assert!(res_loaded.ready, "detail: {}", res_loaded.detail);
    assert!(res_loaded.model_listed);
    assert!(
        saw_inkling_budget.load(Ordering::SeqCst),
        "Strata Inkling readiness probe must send reasoning_budget_tokens=1 and max_tokens=256"
    );
    let _ = srv_thread.join();
}

// ---------------------------------------------------------------------------
// 4. PolyStrata adapter: Preview blocked, HIP gfx arch, Apple Silicon Metal
// ---------------------------------------------------------------------------

#[test]
fn polystrata_blocks_preview_and_checks_hip_gfx_and_apple_metal() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let poly = registry.get(EngineId::PolyStrata).unwrap();
    let recipe = catalog.recipe("polystrata-qwen36-35b-a3b").unwrap();
    let tmp = tempfile::tempdir().unwrap();

    // Preview blocked from auto-install.
    let amd_good = HardwareProfile {
        os: Os::Linux,
        arch: CpuArch::X86_64,
        gpus: vec![gpu(
            "amd:0",
            GpuVendor::Amd,
            None,
            Some("gfx1201"),
            None,
            None,
            Some(16),
            Some(15),
            false,
        )],
        ram_total: Some(64 * GIB),
        ram_available: Some(48 * GIB),
        disk_available: Some(100 * GIB),
    };
    let ctx_install = PlanContext {
        hw: &amd_good,
        recipe,
        packages: &catalog.manifest().packages,
        install_root: tmp.path().to_path_buf(),
        for_install: true,
    };
    assert!(poly.install_plan(&ctx_install).is_err());

    // With a HIP package listing only gfx1201, gfx1030 is blocked while gfx1201 passes!
    let hip_pkg = EnginePackage {
        id: "polystrata-linux-hip".into(),
        engine: EngineId::PolyStrata,
        version: "0.1.0".into(),
        os: Os::Linux,
        arch: CpuArch::X86_64,
        backend: Backend::Hip,
        archs: vec!["gfx1201".into()],
        min_driver: None,
        min_cuda: None,
        artifacts: vec![],
    };
    let elig_ok = poly.eligibility(&PlanContext {
        hw: &amd_good,
        recipe,
        packages: std::slice::from_ref(&hip_pkg),
        install_root: tmp.path().to_path_buf(),
        for_install: false,
    });
    assert!(elig_ok.is_runnable(), "blockers: {:?}", elig_ok.blockers);

    let amd_old = HardwareProfile {
        gpus: vec![gpu(
            "amd:0",
            GpuVendor::Amd,
            None,
            Some("gfx1030"),
            None,
            None,
            Some(16),
            Some(15),
            false,
        )],
        ..amd_good
    };
    let elig_old = poly.eligibility(&PlanContext {
        hw: &amd_old,
        recipe,
        packages: std::slice::from_ref(&hip_pkg),
        install_root: tmp.path().to_path_buf(),
        for_install: false,
    });
    assert!(!elig_old.is_runnable());
    assert!(elig_old
        .blockers
        .iter()
        .any(|b| matches!(b, BlockReason::GpuArchUnsupported { .. })));

    // Apple Silicon Metal requires Aarch64 + Apple GPU (x86_64 macOS rejected).
    let mac_intel = HardwareProfile {
        os: Os::MacOs,
        arch: CpuArch::X86_64,
        gpus: vec![gpu(
            "apple:0",
            GpuVendor::Apple,
            None,
            None,
            None,
            None,
            Some(32),
            Some(28),
            true,
        )],
        ram_total: Some(32 * GIB),
        ram_available: Some(28 * GIB),
        disk_available: Some(100 * GIB),
    };
    let elig_mac_intel = poly.eligibility(&PlanContext {
        hw: &mac_intel,
        recipe,
        packages: &catalog.manifest().packages,
        install_root: tmp.path().to_path_buf(),
        for_install: false,
    });
    assert!(!elig_mac_intel.is_runnable());
}

// ---------------------------------------------------------------------------
// 5. Plinth auto resolution, loopback-only, zero redirects, disconnect-only
// ---------------------------------------------------------------------------

#[test]
fn plinth_auto_resolves_concrete_model_rejects_non_loopback_and_redirects() {
    assert!(validate_loopback_base_url("http://127.0.0.1:17870/v1").is_ok());
    assert!(validate_loopback_base_url("http://localhost:8080/v1").is_ok());
    assert!(validate_loopback_base_url("https://127.0.0.1:17870/v1").is_err());
    assert!(validate_loopback_base_url("http://192.168.1.25:17870/v1").is_err());
    assert!(validate_loopback_base_url("http://user:pass@127.0.0.1:17870/v1").is_err());
    assert!(validate_loopback_base_url("http://127.0.0.1:17870/v1?x=1").is_err());

    // Live mock Plinth server advertising a concrete model ID.
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    let base_url = format!("http://127.0.0.1:{port}/v1");

    let srv = std::thread::spawn(move || {
        let mut lists = 0;
        while let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_secs(2)) {
            if req.url().ends_with("/models") {
                lists += 1;
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"data":[{"id":"auto"},{"id":"qwen4-35b-a3b-plinth"}]}"#,
                ));
            } else if req.url().ends_with("/chat/completions") {
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"model":"qwen4-35b-a3b-plinth","choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}"#,
                ));
                return lists;
            }
        }
        panic!("missing completion request");
    });

    let resolved = resolve_gateway_auto_model(&base_url, None, 5).unwrap();
    assert_eq!(resolved, "qwen4-35b-a3b-plinth");

    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let plinth = registry.get(EngineId::Plinth).unwrap();
    let probe = plinth
        .readiness(&ProbeContext {
            cancel: None,
            base_url: base_url.clone(),
            expected_model: "auto".into(),
            port,
            timeout_secs: 5,
            bearer: None,
            expected_pid: None,
            is_managed: false,
            is_inkling: false,
        })
        .unwrap();
    assert!(probe.ready);
    assert_eq!(
        probe.resolved_model.as_deref(),
        Some("qwen4-35b-a3b-plinth")
    );
    // One explicit resolution above and one list for the entire readiness check.
    assert_eq!(srv.join().unwrap(), 2);

    // HTTP 302 redirect on /models must be rejected (Policy::none()).
    let redir_srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let redir_port = redir_srv.server_addr().to_ip().unwrap().port();
    let redir_url = format!("http://127.0.0.1:{redir_port}/v1");
    let redir_thread = std::thread::spawn(move || {
        if let Ok(Some(req)) = redir_srv.recv_timeout(std::time::Duration::from_secs(2)) {
            let resp = tiny_http::Response::from_string("")
                .with_status_code(302)
                .with_header(
                    tiny_http::Header::from_bytes("Location", "http://example.com/v1/models")
                        .unwrap(),
                );
            let _ = req.respond(resp);
        }
    });
    assert!(resolve_gateway_auto_model(&redir_url, None, 5).is_err());
    let _ = redir_thread.join();

    // ExternalAttachAdapter::stop disconnects Attached only and refuses Owned.
    let mut attached = ManagedServer::Attached {
        engine: EngineId::Plinth,
        base_url: base_url.clone(),
        model_id: "qwen4-35b-a3b-plinth".into(),
    };
    assert!(plinth.stop(&mut attached).is_ok());
    let mut owned = ManagedServer::OwnedLegacyLlama {
        port: 8080,
        base_url: "http://127.0.0.1:8080/v1".into(),
        model_id: "gemma".into(),
    };
    assert!(plinth.stop(&mut owned).is_err());
}

// ---------------------------------------------------------------------------
// 6. Maya on :8080 disambiguation across ownership, deep_lock, model_state
// ---------------------------------------------------------------------------

#[test]
fn maya_on_port_8080_is_never_treated_as_managed_llama() {
    let _guard = ActiveCatalogGuard::lock();
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
        ai_local_model: "maya-custom-model".into(),
        ai_local_recipe: Some("maya-qwen4-35b-a3b".into()),
        ai_local_vision: true,
        ..Config::default()
    };

    assert!(crate::local_ai::is_external_catalog_config(&cfg));
    assert!(!crate::local_ai::is_managed_llama_config(&cfg));
    assert!(!crate::deep_lock::cfg_is_managed_local(&cfg));

    let ep = cfg.ai_endpoint(false);
    assert!(!crate::deep_lock::endpoint_blocked_for_policy(
        true,
        &ep.base_url,
        ep.local_policy.as_ref(),
    ));

    // Contrast: managed llama.cpp on :8080 IS managed and IS deep-lock blocked.
    let managed_cfg = Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
        ai_local_model: "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf".into(),
        ai_local_recipe: Some("llama-gemma-4-12b-qat".into()),
        ..Config::default()
    };
    assert!(crate::local_ai::is_managed_llama_config(&managed_cfg));
    assert!(crate::deep_lock::cfg_is_managed_local(&managed_cfg));
    let managed_ep = managed_cfg.ai_endpoint(false);
    assert!(crate::deep_lock::endpoint_blocked_for_policy(
        true,
        &managed_ep.base_url,
        managed_ep.local_policy.as_ref(),
    ));

    // `repair_managed_model_state` must NOT overwrite Maya's model on :8080!
    let changed = crate::local_ai::repair_managed_model_state(&mut cfg, tmp.path());
    assert!(!changed);
    assert_eq!(cfg.ai_local_model, "maya-custom-model");
    assert_eq!(cfg.ai_local_recipe.as_deref(), Some("maya-qwen4-35b-a3b"));
    assert!(crate::local_ai::local_vision_available(&cfg, tmp.path()));
}

// ---------------------------------------------------------------------------
// 7. CatalogRuntimeManager: switch, rollback, rollback failure, Maya protection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runtime_manager_switch_success_and_rollbacks_including_rollback_failure() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let hw = hw_blackwell_16g();
    let tmp = tempfile::tempdir().unwrap();
    let base_cfg = Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
        ai_local_model: "gemma-4-12B-it-qat-UD-Q4_K_XL.gguf".into(),
        ai_local_recipe: Some("llama-gemma-4-12b-qat".into()),
        ..Config::default()
    };

    // (a) Successful switch LlamaCpp -> Basalt.
    let (ops, state) = MockRuntimeOps::new();
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let ok = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .expect("switch should succeed");
    assert_eq!(ok.engine, EngineId::Basalt);
    assert_eq!(ok.config.ai_local_base_url, "http://127.0.0.1:8092/v1");
    assert_eq!(
        ok.config.ai_local_recipe.as_deref(),
        Some("basalt-swift-qwen4-35b-a3b")
    );
    assert_eq!(ok.resolved_model_id, "Swift-Qwen4-35B-A3B");
    let events = state.lock().events.clone();
    assert_eq!(
        events,
        vec![
            "stop:LlamaCpp",
            "launch:Basalt",
            "probe:Basalt:Swift-Qwen4-35B-A3B",
            "save_config"
        ]
    );

    // (b) Launch failure rolls back previous LlamaCpp and reports RollbackOutcome::Restored.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().fail_launch_engines.insert(EngineId::Basalt);
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::LaunchFailed);
    assert_eq!(err.rollback, RollbackOutcome::Restored);
    assert_eq!(mgr.active_snapshot().unwrap().engine, EngineId::LlamaCpp);

    // (c) Wrong model on readiness probe stops candidate and restores previous LlamaCpp.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().readiness_override.insert(
        EngineId::Basalt,
        ProbeResult {
            ready: true,
            model_listed: true,
            completion_status: ProbeCompletionStatus::Ready,
            resolved_model: Some("wrong-model-id".into()),
            detail: "wrong model".into(),
        },
    );
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::ReadinessFailed);
    assert_eq!(err.rollback, RollbackOutcome::Restored);
    assert!(state.lock().events.contains(&"stop:Basalt".to_string()));
    assert_eq!(mgr.active_snapshot().unwrap().engine, EngineId::LlamaCpp);

    // (d) Config save failure stops candidate and restores previous LlamaCpp.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().fail_save_config = true;
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::ConfigSaveFailed);
    assert_eq!(err.rollback, RollbackOutcome::Restored);

    // (e) Rollback failure itself is reported HONESTLY as RollbackOutcome::Failed.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().fail_launch_engines.insert(EngineId::Basalt);
    state.lock().fail_launch_engines.insert(EngineId::LlamaCpp);
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new("basalt-swift-qwen4-35b-a3b", hw, tmp.path().to_path_buf()),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::LaunchFailed);
    assert!(matches!(err.rollback, RollbackOutcome::Failed(_)));
    assert!(mgr.active_snapshot().is_none());
}

// ---------------------------------------------------------------------------
// 8. Foreign port listener, Maya on :8080, Whisper :8081, Deep Lock
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runtime_manager_protects_foreign_ports_maya_whisper_and_deep_lock() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let hw = hw_blackwell_16g();
    let tmp = tempfile::tempdir().unwrap();
    let base_cfg = Config::default();

    // Foreign listener on :8092 refused without stopping active LlamaCpp or killing foreign port.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().busy_ports.insert(8092);
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.kind,
        SwitchErrorKind::PortBusyByForeignProcess { port: 8092 }
    );
    assert_eq!(err.rollback, RollbackOutcome::NotNeeded);
    assert!(state.lock().events.is_empty());
    assert!(state.lock().busy_ports.contains(&8092));
    assert_eq!(mgr.active_snapshot().unwrap().engine, EngineId::LlamaCpp);

    // Maya attached on :8080 -> switching to managed LlamaCpp on :8080 must refuse without killing Maya!
    let (ops, state) = MockRuntimeOps::new();
    state.lock().busy_ports.insert(8080);
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(ActiveRuntime {
        recipe_id: "maya-qwen4-35b-a3b".into(),
        engine: EngineId::Maya,
        base_url: Some("http://127.0.0.1:8080/v1".into()),
        model_id: "maya-model".into(),
        install_root: tmp.path().to_path_buf(),
        attach_bearer: None,
        readiness_timeout_secs: 5,
        is_inkling: false,
        launch_spec: LaunchSpec::ExternalAttach {
            engine: EngineId::Maya,
            base_url: "http://127.0.0.1:8080/v1".into(),
            requested_model: "maya-model".into(),
        },
        server: ManagedServer::Attached {
            engine: EngineId::Maya,
            base_url: "http://127.0.0.1:8080/v1".into(),
            model_id: "maya-model".into(),
        },
    });
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "llama-gemma-4-12b-qat",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.kind,
        SwitchErrorKind::PortBusyByForeignProcess { port: 8080 }
    );
    assert!(state.lock().busy_ports.contains(&8080));
    assert_eq!(mgr.active_snapshot().unwrap().engine, EngineId::Maya);

    // Whisper port :8081 is strictly reserved and rejected before locks.
    let mut whisper_req = SwitchRequest::new(
        "basalt-swift-qwen4-35b-a3b",
        hw.clone(),
        tmp.path().to_path_buf(),
    );
    whisper_req.port_override = Some(WHISPER_RESERVED_PORT);
    let err = mgr
        .switch_recipe(&catalog, &registry, whisper_req, &base_cfg)
        .await
        .unwrap_err();
    assert_eq!(
        err.kind,
        SwitchErrorKind::ReservedPort {
            port: WHISPER_RESERVED_PORT
        }
    );

    // Deep lock blocks managed launch unless explicit_unlock=true.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().deep_locked = true;
    let mgr = CatalogRuntimeManager::with_ops(ops);
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::DeepLocked);

    let mut unlock_req =
        SwitchRequest::new("basalt-swift-qwen4-35b-a3b", hw, tmp.path().to_path_buf());
    unlock_req.explicit_unlock = true;
    let unlocked = mgr
        .switch_recipe(&catalog, &registry, unlock_req, &base_cfg)
        .await
        .expect("explicit unlock should succeed");
    assert!(!unlocked.config.deep_lock);
    assert!(!state.lock().deep_locked);
}

// ---------------------------------------------------------------------------
// 9. Cancellation, OOM / insufficient free memory, Plinth auto config save, MLX no-secret persistence
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runtime_manager_cancellation_oom_plinth_auto_and_mlx_ephemeral_safety() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let hw = hw_blackwell_16g();
    let tmp = tempfile::tempdir().unwrap();
    let base_cfg = Config::default();

    // (a) Pre-cancelled request fails before stopping active server.
    let (ops, state) = MockRuntimeOps::new();
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let req = SwitchRequest::new(
        "basalt-swift-qwen4-35b-a3b",
        hw.clone(),
        tmp.path().to_path_buf(),
    );
    req.cancel.store(true, Ordering::Release);
    let err = mgr
        .switch_recipe(&catalog, &registry, req, &base_cfg)
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::Cancelled);
    assert_eq!(err.rollback, RollbackOutcome::NotNeeded);
    assert!(state.lock().events.is_empty());

    // (b) Cancelled DURING launch stops candidate AND restores previous LlamaCpp.
    let (ops, state) = MockRuntimeOps::new();
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let req = SwitchRequest::new(
        "basalt-swift-qwen4-35b-a3b",
        hw.clone(),
        tmp.path().to_path_buf(),
    );
    state.lock().cancel_on_launch = Some(Arc::clone(&req.cancel));
    let err = mgr
        .switch_recipe(&catalog, &registry, req, &base_cfg)
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::Cancelled);
    assert_eq!(err.rollback, RollbackOutcome::Restored);
    assert!(state.lock().events.contains(&"stop:Basalt".to_string()));
    assert_eq!(mgr.active_snapshot().unwrap().engine, EngineId::LlamaCpp);

    // (c) Insufficient free memory after stopping previous refuses launch and rolls back.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().memory_check = Some(MemoryCheck::Insufficient {
        reason: "only 2 GiB free RAM".into(),
    });
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "basalt-swift-qwen4-35b-a3b",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, SwitchErrorKind::InsufficientMemory);
    assert_eq!(err.rollback, RollbackOutcome::Restored);
    assert!(!state.lock().events.contains(&"launch:Basalt".to_string()));

    // (d) Plinth "auto" persists the concrete resolved model ID (never "auto") and never kills on stop.
    let (ops, state) = MockRuntimeOps::new();
    state.lock().readiness_override.insert(
        EngineId::Plinth,
        ProbeResult {
            ready: true,
            model_listed: true,
            completion_status: ProbeCompletionStatus::Ready,
            resolved_model: Some("qwen4-35b-a3b-served".into()),
            detail: "ready".into(),
        },
    );
    let mgr = CatalogRuntimeManager::with_ops(ops);
    let plinth_ok = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new("plinth-gateway", hw.clone(), tmp.path().to_path_buf()),
            &base_cfg,
        )
        .await
        .expect("Plinth attach should succeed");
    assert_eq!(plinth_ok.resolved_model_id, "qwen4-35b-a3b-served");
    assert_eq!(plinth_ok.config.ai_local_model, "qwen4-35b-a3b-served");
    assert_eq!(
        plinth_ok.config.ai_local_base_url,
        "http://127.0.0.1:17870/v1"
    );
    mgr.stop_active(&registry).await.unwrap();
    assert!(state
        .lock()
        .events
        .contains(&"disconnect:Plinth".to_string()));
    assert!(!state.lock().events.contains(&"stop:Plinth".to_string()));

    // (e) MLX switch NEVER persists ephemeral base_url or bearer into Config.
    let (ops, _state) = MockRuntimeOps::new();
    let mgr = CatalogRuntimeManager::with_ops(ops);
    let mac_hw = HardwareProfile {
        os: Os::MacOs,
        arch: CpuArch::Aarch64,
        gpus: vec![gpu(
            "apple:0",
            GpuVendor::Apple,
            None,
            None,
            None,
            None,
            Some(32),
            Some(26),
            true,
        )],
        ram_total: Some(32 * GIB),
        ram_available: Some(26 * GIB),
        disk_available: Some(100 * GIB),
    };
    let prev_cfg = Config {
        ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
        ai_local_bearer: "existing-local-token".into(),
        ..Config::default()
    };
    let mlx_ok = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new("mlx-gemma-4-26b", mac_hw, tmp.path().to_path_buf()),
            &prev_cfg,
        )
        .await
        .expect("MLX switch should succeed");
    assert_eq!(mlx_ok.config.ai_provider, "mlx");
    assert_eq!(
        mlx_ok.config.ai_mlx_model,
        "mlx-community/gemma-4-26B-A4B-it-heretic-msq-2.6bit"
    );
    assert_eq!(mlx_ok.config.ai_local_base_url, "http://127.0.0.1:8080/v1");
    assert_eq!(mlx_ok.config.ai_local_bearer, "existing-local-token");
    assert!(mlx_ok.base_url.is_none());
}

// ---------------------------------------------------------------------------
// 10. Concurrent switches: latest op wins, invalid request doesn't cancel valid op
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_switches_serialize_and_supersede_cleanly() {
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let hw = hw_blackwell_16g();
    let tmp = tempfile::tempdir().unwrap();
    let base_cfg = Config::default();

    let (ops, state) = MockRuntimeOps::new();
    state.lock().launch_delay_ms = 120;
    let mgr = CatalogRuntimeManager::with_ops(ops);

    let cat1 = catalog.clone();
    let reg1 = registry.clone();
    let mgr1 = mgr.clone();
    let hw1 = hw.clone();
    let root1 = tmp.path().to_path_buf();
    let cfg1 = base_cfg.clone();

    let t1 = tokio::spawn(async move {
        mgr1.switch_recipe(
            &cat1,
            &reg1,
            SwitchRequest::new("basalt-swift-qwen4-35b-a3b", hw1, root1),
            &cfg1,
        )
        .await
    });

    // Give t1 a moment to enter Step 5 launch, then issue a second valid switch.
    tokio::time::sleep(std::time::Duration::from_millis(35)).await;
    // First send an INVALID request — must NOT cancel t1!
    let bad_err = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new("does-not-exist", hw.clone(), tmp.path().to_path_buf()),
            &base_cfg,
        )
        .await
        .unwrap_err();
    assert!(matches!(bad_err.kind, SwitchErrorKind::UnknownRecipe(_)));

    // Now send a valid newer switch to LlamaCpp — supersedes t1 and wins cleanly!
    let t2 = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new("llama-gemma-4-12b-qat", hw, tmp.path().to_path_buf()),
            &base_cfg,
        )
        .await;
    let r1 = t1.await.unwrap();

    assert!(t2.is_ok(), "newer switch must succeed: {t2:?}");
    assert_eq!(
        r1.unwrap_err().kind,
        SwitchErrorKind::Cancelled,
        "superseded first switch must cancel cleanly"
    );
    assert_eq!(mgr.active_snapshot().unwrap().engine, EngineId::LlamaCpp);
}

// ---------------------------------------------------------------------------
// 11. Signed/pinned catalog refresh, tamper/corrupt/downgrade/offline fallback
// ---------------------------------------------------------------------------

#[test]
fn signed_catalog_refresh_verifies_persists_swaps_and_rejects_tamper_or_downgrade() {
    let _guard = ActiveCatalogGuard::lock();
    let tmp = tempfile::tempdir().unwrap();
    let cache_path = tmp
        .path()
        .join("catalog")
        .join("engine-catalog.signed.json");

    let signing_key = SigningKey::from_bytes(&[42u8; 32]);
    let verifying_bytes = signing_key.verifying_key().to_bytes();
    let wrong_key = SigningKey::from_bytes(&[99u8; 32]);
    let trust = CatalogTrustPolicy::Ed25519PublicKeys(vec![verifying_bytes]);

    // Offline / missing cache -> falls back cleanly to embedded baseline.
    let offline = load_verified_catalog(&cache_path, &trust).unwrap();
    assert_eq!(offline.source(), &CatalogSource::Embedded);
    let baseline_rev = offline.manifest().revision;

    // Validate URL rules (HTTPS only, no credentials).
    assert!(validate_refresh_url("https://updates.example.com/catalog.json").is_ok());
    assert!(validate_refresh_url("http://updates.example.com/catalog.json").is_err());
    assert!(validate_refresh_url("https://user:pass@updates.example.com/catalog.json").is_err());

    // Build revision N+1 with a brand-new recipe so we can verify active_catalog() & policy swap.
    let mut next_manifest = offline.manifest().clone();
    next_manifest.revision = baseline_rev + 1;
    let mut new_recipe = next_manifest
        .recipes
        .iter()
        .find(|r| r.id == "basalt-swift-qwen4-35b-a3b")
        .unwrap()
        .clone();
    new_recipe.id = "basalt-swift-refreshed-test".into();
    new_recipe.model_id = "Swift-Refreshed-Test".into();
    next_manifest.recipes.push(new_recipe);

    // Unsigned envelope rejected.
    let unsigned_env = serde_json::to_string(&SignedCatalogEnvelope {
        manifest_json: serde_json::to_string(&next_manifest).unwrap(),
        key_id: None,
        signature_hex: None,
    })
    .unwrap();
    assert!(
        apply_and_persist_verified_envelope(&offline, &unsigned_env, &trust, &cache_path).is_err()
    );

    // Wrong Ed25519 key rejected.
    let wrong_sig_env = sign_manifest_envelope(&next_manifest, &wrong_key);
    assert!(
        apply_and_persist_verified_envelope(&offline, &wrong_sig_env, &trust, &cache_path).is_err()
    );

    // Valid Ed25519-signed envelope accepted, persisted atomically, and swapped into active_catalog()!
    let valid_env = sign_manifest_envelope(&next_manifest, &signing_key);
    let (updated, outcome) =
        apply_and_persist_verified_envelope(&offline, &valid_env, &trust, &cache_path).unwrap();
    assert_eq!(
        outcome,
        RefreshOutcome::Updated {
            from: baseline_rev,
            to: baseline_rev + 1
        }
    );
    assert!(cache_path.is_file());
    assert_eq!(
        active_catalog().unwrap().manifest().revision,
        baseline_rev + 1
    );
    // Config::ai_endpoint(false) immediately sees the refreshed recipe!
    let cfg = Config {
        ai_provider: "local".into(),
        ai_local_base_url: "http://127.0.0.1:8092/v1".into(),
        ai_local_model: "Swift-Refreshed-Test".into(),
        ai_local_recipe: Some("basalt-swift-refreshed-test".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Auto),
        ..Config::default()
    };
    let ep = cfg.ai_endpoint(false);
    assert_eq!(
        ep.local_policy.as_ref().unwrap().recipe_id.as_deref(),
        Some("basalt-swift-refreshed-test")
    );

    // Reloading from verified disk cache returns the cached revision N+1.
    let reloaded = load_verified_catalog(&cache_path, &trust).unwrap();
    assert_eq!(reloaded.manifest().revision, baseline_rev + 1);
    assert!(matches!(reloaded.source(), CatalogSource::Cached { .. }));

    // Downgrade (revision N) rejected against revision N+1.
    let downgrade_env = sign_manifest_envelope(offline.manifest(), &signing_key);
    assert!(
        apply_and_persist_verified_envelope(&updated, &downgrade_env, &trust, &cache_path).is_err()
    );

    // Same revision (N+1) with mutated content rejected!
    let mut mutated_same_rev = next_manifest.clone();
    mutated_same_rev.generated_at = "2099-01-01T00:00:00Z".into();
    let mutated_env = sign_manifest_envelope(&mutated_same_rev, &signing_key);
    assert!(
        apply_and_persist_verified_envelope(&updated, &mutated_env, &trust, &cache_path).is_err()
    );

    // Pinned SHA-256 trust policy accepts exact match and rejects mismatch.
    let manifest_text = serde_json::to_string_pretty(&next_manifest).unwrap();
    let good_pin = CatalogTrustPolicy::PinnedSha256(sha256_hex_bytes(manifest_text.as_bytes()));
    let bad_pin = CatalogTrustPolicy::PinnedSha256("0".repeat(64));
    let pin_env = serde_json::to_string(&SignedCatalogEnvelope {
        manifest_json: manifest_text,
        key_id: None,
        signature_hex: None,
    })
    .unwrap();
    assert!(parse_and_verify_envelope(&pin_env, &good_pin).is_ok());
    assert!(parse_and_verify_envelope(&pin_env, &bad_pin).is_err());

    // Tampered disk cache falls back safely to embedded baseline.
    let tampered = std::fs::read_to_string(&cache_path)
        .unwrap()
        .replace("Swift-Refreshed-Test", "Evil-Tampered-Model");
    std::fs::write(&cache_path, tampered).unwrap();
    let after_tamper = load_verified_catalog(&cache_path, &trust).unwrap();
    assert_eq!(after_tamper.source(), &CatalogSource::Embedded);
    assert_eq!(after_tamper.manifest().revision, baseline_rev);

    // Corrupt JSON on disk also falls back safely to embedded baseline.
    std::fs::write(&cache_path, "{not valid json!!!").unwrap();
    let after_corrupt = load_verified_catalog(&cache_path, &trust).unwrap();
    assert_eq!(after_corrupt.source(), &CatalogSource::Embedded);
}

// ---------------------------------------------------------------------------
// 12. Pre-extraction SHA-256 verification before unpacking
// ---------------------------------------------------------------------------

#[test]
fn pre_extraction_sha256_check_blocks_tampered_and_preview_archives_before_unpack() {
    let catalog = EngineCatalog::embedded().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("payload.bin");
    let extract_dir = tmp.path().join("out");
    let payload = b"verified-engine-archive-payload";
    std::fs::write(&archive, payload).unwrap();
    let good_sha = sha256_hex_bytes(payload);

    let artifact = Artifact {
        name: "payload.bin".into(),
        url: "https://example.com/payload.bin".into(),
        bytes: payload.len() as u64,
        sha256: good_sha,
        revision: Some("v1".into()),
    };

    // Preview recipe MUST be rejected before extract_fn is ever invoked.
    let mut preview_recipe = catalog
        .recipe("basalt-swift-qwen4-35b-a3b")
        .unwrap()
        .clone();
    preview_recipe.status = RecipeStatus::Preview;
    preview_recipe.artifacts = vec![artifact.clone()];
    let basalt_desc = catalog.engine(EngineId::Basalt).unwrap();
    let extract_calls = AtomicUsize::new(0);
    let preview_res = verified_extract_archive(
        &preview_recipe,
        basalt_desc,
        &[],
        &artifact,
        &archive,
        &extract_dir,
        |_, _| {
            extract_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    assert!(preview_res.is_err());
    assert_eq!(extract_calls.load(Ordering::SeqCst), 0);

    // ExternalOnly recipe MUST be rejected before extract_fn is ever invoked.
    let plinth_recipe = catalog.recipe("plinth-gateway").unwrap();
    let plinth_desc = catalog.engine(EngineId::Plinth).unwrap();
    assert!(verified_extract_archive(
        plinth_recipe,
        plinth_desc,
        &[],
        &artifact,
        &archive,
        &extract_dir,
        |_, _| {
            extract_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    )
    .is_err());
    assert_eq!(extract_calls.load(Ordering::SeqCst), 0);

    // Tampered archive bytes MUST fail SHA-256 BEFORE extract_fn runs!
    let verified_recipe = catalog.recipe("llama-gemma-4-12b-qat").unwrap();
    let llama_desc = catalog.engine(EngineId::LlamaCpp).unwrap();
    assert!(
        verify_archive_before_extract(verified_recipe, llama_desc, &[], &artifact, &archive)
            .is_err()
    );
    assert!(archive.exists());
    let mut fixture = verified_recipe.clone();
    let mut bad_artifact = artifact.clone();
    bad_artifact.sha256 = "f".repeat(64);
    fixture.artifacts = vec![bad_artifact.clone()];
    assert!(verified_extract_archive(
        &fixture,
        llama_desc,
        &[],
        &bad_artifact,
        &archive,
        &extract_dir,
        |_, _| {
            extract_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    )
    .is_err());
    assert_eq!(extract_calls.load(Ordering::SeqCst), 0);
    assert!(
        !archive.exists(),
        "tampered archive must be removed by SHA-256 verification before unpack"
    );

    // Matching verified recipe + exact size + SHA-256 invokes extract_fn cleanly.
    std::fs::write(&archive, payload).unwrap();
    fixture.artifacts = vec![artifact.clone()];
    verified_extract_archive(
        &fixture,
        llama_desc,
        &[],
        &artifact,
        &archive,
        &extract_dir,
        |src, dst| {
            assert_eq!(src, archive);
            assert!(dst.is_dir());
            extract_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(extract_calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 13. Process-tree termination sanity test (Unix process group)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn spawn_owned_and_terminate_child_tree_cleans_up_process_group() {
    let mut cmd = std::process::Command::new("sleep");
    cmd.arg("30");
    let child = crate::local_ai::spawn_owned(&mut cmd).unwrap();
    let pid = child.id() as libc::pid_t;
    let pgid = unsafe { libc::getpgid(pid) };
    assert_eq!(
        pgid, pid,
        "spawn_owned must place child in its own process group"
    );
    crate::local_ai::terminate_child_tree(child);
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    assert!(!alive, "terminated child must not remain alive");
}

// ---------------------------------------------------------------------------
// 14. Pure free-memory evaluator boundary checks
// ---------------------------------------------------------------------------

#[test]
fn free_memory_evaluator_catches_low_ram_and_low_vram() {
    let catalog = EngineCatalog::embedded().unwrap();
    let swift = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();

    // Plenty of RAM & VRAM -> Ok.
    assert_eq!(
        evaluate_free_memory(&hw_blackwell_16g(), swift, false, None),
        MemoryCheck::Ok
    );

    // Low available VRAM (2 GiB free on a 16 GiB card) -> Insufficient.
    let mut low_vram = hw_blackwell_16g();
    low_vram.gpus[0].vram_available = Some(2 * GIB);
    assert!(matches!(
        evaluate_free_memory(&low_vram, swift, false, None),
        MemoryCheck::Insufficient { .. }
    ));

    // Low available RAM (1 GiB free for a 35B MoE offload) -> Insufficient.
    let mut low_ram = hw_blackwell_16g();
    low_ram.ram_available = Some(GIB);
    assert!(matches!(
        evaluate_free_memory(&low_ram, swift, true, None),
        MemoryCheck::Insufficient { .. }
    ));
}

#[test]
fn basalt_resume_budget_quarantine_and_import_isolation() {
    let catalog = EngineCatalog::embedded().unwrap();
    let recipe = catalog.recipe("basalt-swift-qwen4-35b-a3b").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pack = basalt_setup::managed_pack(root, recipe);
    std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
    let imported = root.join("Swift-Qwen4-35B-A3B-NVFP4.basalt");
    std::fs::write(&imported, b"personal").unwrap();
    let original = basalt_setup::space_needed(root, recipe, false);
    std::fs::write(pack.with_extension("basalt.part"), [0; 1000]).unwrap();
    assert_eq!(
        basalt_setup::space_needed(root, recipe, false) + 1100,
        original
    );
    std::fs::write(&pack, b"bad").unwrap();
    basalt_setup::quarantine(root, recipe).unwrap();
    assert!(!pack.exists());
    assert_eq!(std::fs::read(&imported).unwrap(), b"personal");
    assert_eq!(
        basalt_setup::pack_recipe(&imported),
        Some(recipe.id.as_str())
    );
}

#[test]
fn catalog_verification_cache_binds_digest_and_live_gpu() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("test.model");
    std::fs::write(&file, b"test").unwrap();
    assert!(crate::local_ai::cached_pinned_file_matches(
        &file,
        4,
        &sha256_hex_bytes(b"test")
    ));
    assert!(!crate::local_ai::cached_pinned_file_matches(
        &file,
        4,
        &sha256_hex_bytes(b"xxxx")
    ));
    let catalog = EngineCatalog::embedded().unwrap();
    let recipe = catalog.recipe("basalt-qwen4-35b-a3b").unwrap();
    assert!(matches!(
        evaluate_free_memory(&hw_blackwell_16g(), recipe, true, Some("unknown")),
        MemoryCheck::Insufficient { .. }
    ));
}

#[test]
fn cancelled_probe_stops_before_contacting_an_endpoint() {
    let ctx = ProbeContext {
        cancel: Some(Arc::new(AtomicBool::new(true))),
        base_url: "http://127.0.0.1:8092/v1".into(),
        expected_model: "test".into(),
        port: 8092,
        timeout_secs: 150,
        bearer: None,
        expected_pid: None,
        is_managed: true,
        is_inkling: false,
    };
    assert!(probe_openai_compatible_server(&ctx)
        .unwrap_err()
        .to_string()
        .contains("cancelled"));
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn basalt_windows_uses_cublas_wheel_arch_directory_in_child_path() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("cuda/nvidia/cu13/bin/x86_64");
    std::fs::create_dir_all(&folder).unwrap();
    for dll in ["cublas64_13.dll", "cublasLt64_13.dll"] {
        std::fs::write(folder.join(dll), []).unwrap();
    }
    let (key, value) = basalt_setup::library_env(tmp.path()).unwrap();
    assert_eq!(key, "PATH");
    assert!(std::env::split_paths(&value).any(|p| p == folder));
    assert!(detect_cuda13_libraries(
        Os::Windows,
        &basalt_setup::library_dirs(tmp.path())
    ));
}

// ---------------------------------------------------------------------------
// 15. Catalog refresh/state regression fixes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn nested_launcher_stop_locked_does_not_self_cancel_and_external_stop_still_does() {
    let _guard = ActiveCatalogGuard::lock();
    let catalog = EngineCatalog::embedded().unwrap();
    let registry = EngineRegistry::from_catalog(&catalog).unwrap();
    let hw = hw_blackwell_16g();
    let tmp = tempfile::tempdir().unwrap();
    let base_cfg = Config::default();

    let (ops, state) = MockRuntimeOps::new();
    state.lock().call_stop_locked_on_launch = true;
    let mgr = CatalogRuntimeManager::with_ops(ops);
    mgr.seed_active(seed_owned_llama(tmp.path()));
    let before = super::desktop::shared_op_generation();
    let ok = mgr
        .switch_recipe(
            &catalog,
            &registry,
            SwitchRequest::new(
                "llama-gemma-4-12b-qat",
                hw.clone(),
                tmp.path().to_path_buf(),
            ),
            &base_cfg,
        )
        .await
        .expect("releasing the previous engine during launch must not cancel the switch");
    assert_eq!(ok.engine, EngineId::LlamaCpp);
    assert_eq!(
        super::desktop::shared_op_generation(),
        before,
        "internal launcher cleanup must keep the operation generation"
    );

    super::desktop::stop_locked();
    assert_ne!(
        super::desktop::shared_op_generation(),
        before,
        "external stop_locked must still cancel pending switches"
    );
}

#[test]
fn stale_maya_recipe_does_not_leak_policy_to_unrelated_model() {
    let _guard = ActiveCatalogGuard::lock();
    let stale = Config {
        ai_provider: "local".into(),
        ai_local_model: "some-custom-model".into(),
        ai_local_recipe: Some("maya-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Auto),
        ..Config::default()
    };
    let ep = stale.ai_endpoint(false);
    let policy = ep.local_policy.as_ref().unwrap();
    assert!(policy.recipe_id.is_none());
    assert_eq!(policy.engine, Some(EngineId::Maya));
    assert_eq!(
        resolve_thinking(policy, RequestMode::FastLive),
        ResolvedThinking::Disable
    );

    let matching = Config {
        ai_provider: "local".into(),
        ai_local_model: "qwen4-fitq-4.0bpw".into(),
        ai_local_recipe: Some("maya-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(ThinkingOverride::Auto),
        ..Config::default()
    };
    let ep_match = matching.ai_endpoint(false);
    assert_eq!(
        ep_match.local_policy.as_ref().unwrap().recipe_id.as_deref(),
        Some("maya-qwen4-35b-a3b")
    );
}

#[test]
fn cpu_fallback_fit_uses_ram_without_unknown_vram_grade() {
    let catalog = EngineCatalog::embedded().unwrap();
    let recipe = catalog.recipe("llama-gemma-4-12b-qat").unwrap();
    let llama = catalog.engine(EngineId::LlamaCpp).unwrap();
    let hw = HardwareProfile {
        os: Os::Linux,
        arch: CpuArch::X86_64,
        gpus: Vec::new(),
        ram_total: Some(32 * GIB),
        ram_available: Some(28 * GIB),
        disk_available: Some(100 * GIB),
    };
    let elig =
        evaluate_recipe_with_packages(recipe, llama, &catalog.manifest().packages, &hw, false);
    assert!(elig.is_runnable());
    assert_eq!(elig.selected_backend, Some(Backend::Cpu));
    assert_eq!(elig.fit.grade, FitGrade::Comfortable);
    assert_eq!(elig.fit.vram_required, None);
    assert!(!elig
        .warnings
        .iter()
        .any(|w| matches!(w, Warning::UnknownHardwareFact { field } if field == "vram_total")));
}

#[test]
fn failed_extract_removes_new_target_but_preserves_existing_target() {
    let catalog = EngineCatalog::embedded().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("payload.bin");
    let payload = b"verified-archive";
    std::fs::write(&archive, payload).unwrap();
    let artifact = Artifact {
        name: "payload.bin".into(),
        url: "https://example.com/payload.bin".into(),
        bytes: payload.len() as u64,
        sha256: sha256_hex_bytes(payload),
        revision: Some("v1".into()),
    };
    let mut recipe = catalog.recipe("llama-gemma-4-12b-qat").unwrap().clone();
    recipe.artifacts = vec![artifact.clone()];
    let engine = catalog.engine(EngineId::LlamaCpp).unwrap();

    let new_target = tmp.path().join("new-target");
    let err = verified_extract_archive(
        &recipe,
        engine,
        &[],
        &artifact,
        &archive,
        &new_target,
        |_, dst| {
            std::fs::write(dst.join("partial.bin"), b"partial")?;
            bail!("extract failed")
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("extract failed"));
    assert!(
        !new_target.exists(),
        "new half-extracted target must be removed"
    );

    let existing = tmp.path().join("existing-target");
    std::fs::create_dir_all(&existing).unwrap();
    std::fs::write(existing.join("user.txt"), b"keep").unwrap();
    assert!(verified_extract_archive(
        &recipe,
        engine,
        &[],
        &artifact,
        &archive,
        &existing,
        |_, dst| {
            std::fs::write(dst.join("partial.bin"), b"partial")?;
            bail!("extract failed")
        },
    )
    .is_err());
    assert!(existing.join("user.txt").is_file());
    assert!(existing.join("partial.bin").is_file());
}

#[test]
fn cancelling_during_gateway_auto_resolution_returns_promptly() {
    use std::net::TcpListener;
    use std::sync::mpsc;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}/v1");
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let Ok((_stream, _)) = listener.accept() else {
            return;
        };
        let _ = ready_tx.send(());
        let _ = done_rx.recv();
    });

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_client = Arc::clone(&cancel);
    let client = std::thread::spawn(move || {
        super::probe::probe_openai_compatible_server(&ProbeContext {
            cancel: Some(cancel_client),
            base_url: base,
            expected_model: "AUTO".into(),
            port,
            timeout_secs: 10,
            bearer: None,
            expected_pid: None,
            is_managed: false,
            is_inkling: false,
        })
    });
    ready_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("server should receive the /models request");
    let start = std::time::Instant::now();
    cancel.store(true, Ordering::Release);
    let result = client.join().unwrap();
    assert!(result.unwrap_err().to_string().contains("cancelled"));
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    let _ = done_tx.send(());
    server.join().unwrap();
}

#[test]
fn engine_descriptor_os_and_backend_constrain_eligibility() {
    let catalog = EngineCatalog::embedded().unwrap();
    let recipe = catalog.recipe("llama-gemma-4-12b-qat").unwrap();
    let engine = catalog.engine(EngineId::LlamaCpp).unwrap();
    let hw = hw_blackwell_16g();

    let mut mac_only_engine = engine.clone();
    mac_only_engine.supported_os = vec![Os::MacOs];
    let os_elig = evaluate_recipe_with_packages(
        recipe,
        &mac_only_engine,
        &catalog.manifest().packages,
        &hw,
        false,
    );
    assert!(os_elig
        .blockers
        .contains(&BlockReason::UnsupportedOs { os: Os::Linux }));

    let mut cpu_only_engine = engine.clone();
    cpu_only_engine.supported_backends = vec![Backend::Cpu];
    let cpu_elig = evaluate_recipe_with_packages(
        recipe,
        &cpu_only_engine,
        &catalog.manifest().packages,
        &hw,
        false,
    );
    assert!(cpu_elig.is_runnable());
    assert_eq!(cpu_elig.selected_backend, Some(Backend::Cpu));
    let mut gpu_only = recipe.clone();
    gpu_only.requirements.supported_backends = vec![Backend::Cuda];
    let disjoint = evaluate_recipe_with_packages(&gpu_only, &cpu_only_engine, &[], &hw, false);
    assert!(!disjoint.is_runnable());
    assert!(disjoint.selected_backend.is_none());
}
