//! Exclusive managed runtime manager for switching between local catalog engines
//! (llama.cpp, Basalt, Strata, PolyStrata, MLX) and attaching external local
//! servers (Plinth Gateway, Project Maya).
//!
//! Enforces:
//! - One active managed LLM engine at a time (never two GPU-heavy engines in RAM/VRAM).
//! - Exact lock ordering: `ai::acquire_exclusive_ai()` -> `local_ai::lifecycle_lock()`.
//! - Precheck of eligibility, install state, and port ownership BEFORE stopping anything.
//! - Never kills foreign port listeners, attached external servers (Plinth/Maya),
//!   or Whisper on `:8081`.
//! - Post-stop free memory recheck before launching the candidate engine.
//! - Atomic config persistence only after verified readiness, never persisting
//!   ephemeral MLX URLs/bearers.
//! - Explicit rollback with honest reporting (`RollbackOutcome::Failed`) if
//!   restoring the previous engine fails.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;

use super::adapter::{
    EngineAdapter, LaunchContext, LaunchSpec, ManagedServer, PlanContext, ProbeContext,
};
use super::engines::EngineRegistry;
use super::probe::ProbeResult;
use super::types::{BlockReason, EngineId, HardwareProfile, ModelRecipe, ThinkingOverride};
use super::EngineCatalog;
use crate::config::Config;

/// Whisper STT sidecar port — LLM switches must NEVER target or disturb `:8081`.
pub const WHISPER_RESERVED_PORT: u16 = 8081;

/// Result of re-checking free host RAM/VRAM after stopping the previous engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCheck {
    Ok,
    Insufficient { reason: String },
}

/// Pure free-memory evaluation after stopping the previous managed engine.
/// Evaluates against the selected GPU when known (`selected_gpu_id`), and uses
/// realistic headroom margins so desktop compositor VRAM overhead does not
/// false-reject valid GPUs while catching another process hogging RAM/VRAM.
#[must_use]
pub fn evaluate_free_memory(
    live_hw: &HardwareProfile,
    recipe: &ModelRecipe,
    spillover_ram: bool,
    selected_gpu_id: Option<&str>,
) -> MemoryCheck {
    const MIN_FREE_HOST_RAM_BYTES: u64 = 512 * 1024 * 1024;
    const KV_HEADROOM_BYTES: u64 = 1024 * 1024 * 1024;

    let req = &recipe.requirements;
    let min_ram = req.min_ram_bytes.unwrap_or(0);
    let min_vram = req.min_vram_bytes.unwrap_or(0);
    let weight_bytes = recipe.download_bytes();

    if let Some(total_ram) = live_hw.ram_total {
        if min_ram > 0 && total_ram < min_ram {
            return MemoryCheck::Insufficient {
                reason: format!("total RAM ({total_ram} B) is below recipe minimum ({min_ram} B)"),
            };
        }
    }

    let selected_gpu = selected_gpu_id.and_then(|id| live_hw.gpus.iter().find(|g| g.id == id));
    if selected_gpu_id.is_some() && selected_gpu.is_none() {
        return MemoryCheck::Insufficient {
            reason: "Selected GPU is no longer available".into(),
        };
    }
    let selected_vram_avail = selected_gpu
        .and_then(|g| g.vram_available.or(g.vram_total))
        .unwrap_or_else(|| {
            live_hw
                .gpus
                .iter()
                .filter_map(|g| g.vram_available.or(g.vram_total))
                .max()
                .unwrap_or(0)
        });

    if let Some(free_ram) = live_hw.ram_available {
        let needed_ram = if spillover_ram || recipe.capabilities.moe_offload || req.pins_most_ram {
            // For recipes without explicit artifacts or where RAM pinning dominates,
            // never underestimate needed free RAM below a realistic share of min_ram.
            let footprint = if recipe.artifacts.is_empty() && min_ram > 0 {
                weight_bytes.max((min_ram.saturating_mul(60)) / 100)
            } else {
                weight_bytes
            };
            let offload = footprint.saturating_sub(selected_vram_avail);
            let pin_floor = if req.pins_most_ram {
                (min_ram.saturating_mul(50)) / 100
            } else {
                0
            };
            let raw = offload.saturating_add(KV_HEADROOM_BYTES).max(pin_floor);
            let cap = if min_ram > 0 { min_ram } else { raw };
            if recipe.engine == EngineId::Basalt {
                // Preserve desktop headroom in addition to the offloaded weights.
                raw.saturating_add(6 * KV_HEADROOM_BYTES)
            } else {
                raw.min(cap).max(MIN_FREE_HOST_RAM_BYTES)
            }
        } else {
            KV_HEADROOM_BYTES.min(min_ram.max(MIN_FREE_HOST_RAM_BYTES))
        };
        if free_ram < needed_ram {
            return MemoryCheck::Insufficient {
                reason: format!(
                    "available RAM ({free_ram} B) is below required free headroom ({needed_ram} B)"
                ),
            };
        }
    }

    let is_unified = selected_gpu.map_or_else(
        || live_hw.gpus.iter().any(|g| g.unified_memory),
        |g| g.unified_memory,
    );
    if !is_unified && min_vram > 0 {
        let target_discrete_free = selected_gpu
            .filter(|g| !g.unified_memory)
            .and_then(|g| g.vram_available)
            .or_else(|| {
                if selected_gpu.is_some() {
                    None
                } else {
                    live_hw
                        .gpus
                        .iter()
                        .filter(|g| !g.unified_memory)
                        .filter_map(|g| g.vram_available)
                        .max()
                }
            });
        if let Some(free_vram) = target_discrete_free {
            let needed_vram = if spillover_ram || recipe.capabilities.moe_offload {
                (min_vram.saturating_mul(75)) / 100
            } else {
                let dense_floor = if weight_bytes > 0 {
                    weight_bytes.min(min_vram)
                } else {
                    min_vram
                };
                (dense_floor.saturating_mul(80)) / 100
            };
            if free_vram < needed_vram {
                return MemoryCheck::Insufficient {
                    reason: format!(
                        "available VRAM ({free_vram} B) is below required free VRAM ({needed_vram} B)"
                    ),
                };
            }
        }
    }

    MemoryCheck::Ok
}

/// Honest rollback report attached to every [`SwitchError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackOutcome {
    /// No previous server had been stopped (or rollback was unnecessary).
    NotNeeded,
    /// Previous server and config were verified and restored cleanly.
    Restored,
    /// Restoring the previous server failed — caller MUST surface this honestly.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchErrorKind {
    UnknownRecipe(String),
    MissingAdapter(EngineId),
    NotEligible(Vec<BlockReason>),
    NotInstalled { recipe_id: String },
    ReservedPort { port: u16 },
    PortBusyByForeignProcess { port: u16 },
    DeepLocked,
    Cancelled,
    StopPreviousFailed,
    InsufficientMemory,
    LaunchFailed,
    ReadinessFailed,
    ConfigSaveFailed,
    InvalidLaunchSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchError {
    pub kind: SwitchErrorKind,
    pub detail: String,
    pub rollback: RollbackOutcome,
}

impl fmt::Display for SwitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "engine switch failed ({:?}): {} [rollback: {:?}]",
            self.kind, self.detail, self.rollback
        )
    }
}

impl std::error::Error for SwitchError {}

/// Input parameters for a managed switch or external attach operation.
#[derive(Debug, Clone)]
pub struct SwitchRequest {
    pub recipe_id: String,
    pub hw: HardwareProfile,
    pub install_root: PathBuf,
    pub port_override: Option<u16>,
    pub basalt_file: Option<PathBuf>,
    pub context_tokens: u32,
    pub prep: bool,
    pub gpu_id: Option<String>,
    pub spillover_ram: bool,
    pub attach_base_url: Option<String>,
    pub attach_bearer: Option<String>,
    pub thinking_override: Option<ThinkingOverride>,
    pub explicit_unlock: bool,
    pub readiness_timeout_secs: u64,
    pub cancel: Arc<AtomicBool>,
}

impl SwitchRequest {
    #[must_use]
    pub fn new(recipe_id: impl Into<String>, hw: HardwareProfile, install_root: PathBuf) -> Self {
        Self {
            recipe_id: recipe_id.into(),
            hw,
            install_root,
            port_override: None,
            basalt_file: None,
            context_tokens: 0,
            prep: false,
            gpu_id: None,
            spillover_ram: false,
            attach_base_url: None,
            attach_bearer: None,
            thinking_override: None,
            explicit_unlock: false,
            readiness_timeout_secs: 30,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Successful switch/attach result returned to the caller.
#[derive(Debug, Clone)]
pub struct SwitchSuccess {
    pub config: Config,
    pub engine: EngineId,
    pub recipe_id: String,
    pub base_url: Option<String>,
    pub resolved_model_id: String,
    pub probe: ProbeResult,
}

/// Snapshot of the currently active engine managed or attached by [`CatalogRuntimeManager`].
#[derive(Debug)]
pub struct ActiveRuntime {
    pub recipe_id: String,
    pub engine: EngineId,
    pub base_url: Option<String>,
    pub model_id: String,
    pub install_root: PathBuf,
    pub attach_bearer: Option<String>,
    pub readiness_timeout_secs: u64,
    pub is_inkling: bool,
    pub launch_spec: LaunchSpec,
    pub server: ManagedServer,
}

/// Lightweight read-only summary of the active runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRuntimeSnapshot {
    pub recipe_id: String,
    pub engine: EngineId,
    pub base_url: Option<String>,
    pub model_id: String,
    pub is_owned: bool,
    pub port: Option<u16>,
}

/// Host-side execution primitives used by [`CatalogRuntimeManager`].
/// Injectable so every failure mode (rollback failure, foreign listener, OOM,
/// cancellation, concurrency, Maya on `:8080`, Plinth `auto`) is unit-testable
/// without requiring live GPUs or binaries.
pub trait RuntimeOps: Send + Sync {
    fn is_installed(&self, spec: &LaunchSpec, install_root: &Path) -> Result<bool>;
    fn port_has_listener(&self, port: u16) -> bool;
    fn recheck_free_memory(
        &self,
        hw: &HardwareProfile,
        install_root: &Path,
        recipe: &ModelRecipe,
        spillover_ram: bool,
        selected_gpu_id: Option<&str>,
    ) -> Result<MemoryCheck>;
    fn launch_managed(
        &self,
        spec: &LaunchSpec,
        install_root: &Path,
        explicit_unlock: bool,
        cancel: &AtomicBool,
    ) -> Result<ManagedServer>;
    fn probe_readiness(
        &self,
        adapter: &dyn EngineAdapter,
        ctx: &ProbeContext,
    ) -> Result<ProbeResult>;
    fn stop_server(&self, adapter: &dyn EngineAdapter, server: &mut ManagedServer) -> Result<()>;
    fn save_config(&self, cfg: &Config) -> Result<()>;
    fn deep_lock_active(&self) -> bool;
    fn clear_deep_lock(&self);
}

/// Production [`RuntimeOps`] delegating to `local_ai`, `mlx_runtime`,
/// `deep_lock`, and `Config::save`.
pub struct LiveRuntimeOps;

impl RuntimeOps for LiveRuntimeOps {
    fn is_installed(&self, spec: &LaunchSpec, install_root: &Path) -> Result<bool> {
        Ok(match spec {
            LaunchSpec::Command(cmd) => {
                cmd.executable.is_file()
                    && (cmd.engine != EngineId::Basalt
                        || cmd
                            .args
                            .windows(2)
                            .any(|a| a[0] == "--model" && Path::new(&a[1]).is_file()))
            }
            LaunchSpec::StrataManaged { profile, .. } => {
                crate::local_ai::strata_profile_location(install_root, *profile).is_some()
            }
            LaunchSpec::LlamaCppManaged { choice, .. } => {
                crate::local_ai::llama_engine_installed(install_root)
                    && crate::local_ai::managed_model_present(install_root, choice.model)
            }
            LaunchSpec::MlxManaged { model_id } => {
                cfg!(all(target_os = "macos", target_arch = "aarch64"))
                    && crate::mlx_install::catalog_model(model_id).is_some()
                    && crate::mlx_install::installed_snapshot(model_id).is_some()
            }
            LaunchSpec::ExternalAttach { .. } => true,
        })
    }

    fn port_has_listener(&self, port: u16) -> bool {
        crate::local_ai::port_has_any_listener(port)
    }

    fn recheck_free_memory(
        &self,
        _hw: &HardwareProfile,
        install_root: &Path,
        recipe: &ModelRecipe,
        spillover_ram: bool,
        selected_gpu_id: Option<&str>,
    ) -> Result<MemoryCheck> {
        let live_hw = HardwareProfile::detect(install_root);
        Ok(evaluate_free_memory(
            &live_hw,
            recipe,
            spillover_ram,
            selected_gpu_id,
        ))
    }

    fn launch_managed(
        &self,
        spec: &LaunchSpec,
        install_root: &Path,
        explicit_unlock: bool,
        cancel: &AtomicBool,
    ) -> Result<ManagedServer> {
        match spec {
            LaunchSpec::Command(cmd_spec) => {
                if !cmd_spec.executable.is_file() {
                    bail!(
                        "engine executable not found: {}",
                        cmd_spec.executable.display()
                    );
                }
                if cmd_spec.engine == EngineId::Basalt {
                    let doctor = super::engines::run_basalt_doctor(install_root);
                    if !doctor.cuda13_libs_available
                        || !doctor.isolated_venv_ready
                        || !doctor.doctor_ok
                    {
                        bail!("Basalt pre-launch doctor check failed: {}", doctor.detail);
                    }
                }
                let mut cmd = Command::new(&cmd_spec.executable);
                crate::download::no_window(&mut cmd);
                cmd.args(&cmd_spec.args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if let Some(cwd) = &cmd_spec.cwd {
                    cmd.current_dir(cwd);
                }
                for (k, v) in &cmd_spec.env {
                    cmd.env(k, v);
                }
                let child = crate::local_ai::port_auth::spawn_server(&mut cmd, cmd_spec.port)
                    .with_context(|| format!("spawn {:?} managed server", cmd_spec.engine))?;
                Ok(ManagedServer::Owned {
                    engine: cmd_spec.engine,
                    port: cmd_spec.port,
                    base_url: cmd_spec.base_url.clone(),
                    model_id: cmd_spec.expected_model.clone(),
                    child: Some(child),
                })
            }
            LaunchSpec::StrataManaged {
                install_dir,
                run_config,
                port,
                base_url,
                expected_model,
                ..
            } => {
                let noop = |_p: crate::local_ai::Progress| {};
                match crate::local_ai::start_strata_at(
                    install_root,
                    install_dir,
                    run_config,
                    cancel,
                    &noop,
                ) {
                    crate::local_ai::StrataStart::Ready => Ok(ManagedServer::OwnedLegacyStrata {
                        port: *port,
                        base_url: base_url.clone(),
                        model_id: expected_model.clone(),
                    }),
                    crate::local_ai::StrataStart::NotInstalled => {
                        bail!("Strata runtime or profile config is not installed")
                    }
                    crate::local_ai::StrataStart::PortBusy => {
                        bail!("Strata port :{port} is occupied by another process")
                    }
                    crate::local_ai::StrataStart::Cancelled => {
                        bail!("{}", crate::local_ai::CANCEL_SENTINEL)
                    }
                    crate::local_ai::StrataStart::FailedToStart => {
                        bail!("Strata server failed to start")
                    }
                }
            }
            LaunchSpec::LlamaCppManaged {
                choice,
                prep,
                port,
                base_url,
                expected_model,
            } => {
                let (status, mut children) = crate::local_ai::restart_llama_server_for_route_inner(
                    install_root,
                    choice.clone(),
                    *prep,
                    explicit_unlock,
                );
                match status {
                    crate::local_ai::ModelSwitch::Switched
                    | crate::local_ai::ModelSwitch::FallbackStarted => {
                        if let Some(child) = children.drain(..).next() {
                            Ok(ManagedServer::Owned {
                                engine: EngineId::LlamaCpp,
                                port: *port,
                                base_url: base_url.clone(),
                                model_id: expected_model.clone(),
                                child: Some(child),
                            })
                        } else {
                            Ok(ManagedServer::OwnedLegacyLlama {
                                port: *port,
                                base_url: base_url.clone(),
                                model_id: expected_model.clone(),
                            })
                        }
                    }
                    other => {
                        crate::local_ai::terminate_servers(children);
                        bail!("managed llama.cpp failed to start ({other:?})")
                    }
                }
            }
            LaunchSpec::MlxManaged { model_id } => {
                // Ephemeral URL & bearer stay inside `mlx_runtime` and are never persisted.
                let _ep = crate::mlx_runtime::start(model_id)
                    .with_context(|| format!("start MLX runtime for {model_id}"))?;
                Ok(ManagedServer::OwnedMlx {
                    model_id: model_id.clone(),
                })
            }
            LaunchSpec::ExternalAttach {
                engine,
                base_url,
                requested_model,
            } => {
                // External-only engines are NEVER spawned by Suflyor.
                Ok(ManagedServer::Attached {
                    engine: *engine,
                    base_url: base_url.clone(),
                    model_id: requested_model.clone(),
                })
            }
        }
    }

    fn probe_readiness(
        &self,
        adapter: &dyn EngineAdapter,
        ctx: &ProbeContext,
    ) -> Result<ProbeResult> {
        adapter.readiness(ctx)
    }

    fn stop_server(&self, adapter: &dyn EngineAdapter, server: &mut ManagedServer) -> Result<()> {
        adapter.stop(server)
    }

    fn save_config(&self, cfg: &Config) -> Result<()> {
        crate::config::save(cfg)
    }

    fn deep_lock_active(&self) -> bool {
        crate::deep_lock::deep_lock_active()
    }

    fn clear_deep_lock(&self) {
        crate::deep_lock::set_deep_lock_active(false);
    }
}

/// Apply a verified catalog switch to a cloned [`Config`].
/// Never persists ephemeral MLX loopback URLs or bearer tokens.
#[must_use]
pub fn apply_switch_to_config(
    previous: &Config,
    recipe: &ModelRecipe,
    server: &ManagedServer,
    resolved_model_id: &str,
    thinking_override: Option<ThinkingOverride>,
    attach_bearer: Option<&str>,
    explicit_unlock: bool,
) -> Config {
    let mut next = previous.clone();
    next.ai_local_recipe = Some(recipe.id.clone());
    next.ai_local_thinking_override = thinking_override;
    if explicit_unlock {
        next.deep_lock = false;
    }

    if recipe.engine == EngineId::Mlx {
        next.ai_provider = "mlx".to_string();
        next.ai_mlx_model = resolved_model_id.to_string();
        // Deliberately do NOT touch `ai_local_base_url` or `ai_local_bearer` with
        // MLX's process-local ephemeral endpoint/token.
        return next;
    }

    next.ai_provider = "local".to_string();
    let prev_url_norm = previous.ai_local_base_url.trim().trim_end_matches('/');
    let mut endpoint_changed = false;
    if let Some(url) = server.base_url() {
        endpoint_changed = !prev_url_norm.eq_ignore_ascii_case(url.trim().trim_end_matches('/'));
        crate::local_ai::model_state::retain_local_vision_token_origin(
            &mut next,
            url,
            server.is_owned(),
        );
        next.ai_local_base_url = url.to_string();
    }
    next.ai_local_model = resolved_model_id.to_string();
    next.ai_local_custom_gguf.clear();
    next.ai_local_prep_model.clear();
    next.ai_local_vision = recipe.capabilities.vision;
    if server.is_owned() {
        // Managed local engines do not inherit an external server's bearer token.
        next.ai_local_ownership = crate::config::LocalServerOwnership::Managed;
        next.ai_local_bearer.clear();
    } else {
        next.ai_local_ownership = crate::config::LocalServerOwnership::External;
        if let Some(bearer) = attach_bearer {
            next.ai_local_bearer = bearer.to_string();
        } else if endpoint_changed || previous.ai_provider != "local" {
            // Switching to a different external endpoint without a new bearer clears
            // any previous server's token instead of leaking it across endpoints.
            next.ai_local_bearer.clear();
        }
    }
    next
}

/// Single exclusive runtime manager coordinating all local catalog engines.
#[derive(Clone)]
pub struct CatalogRuntimeManager {
    ops: Arc<dyn RuntimeOps>,
    pub(super) active: Arc<Mutex<Option<ActiveRuntime>>>,
    pub(super) shared: Option<crate::config::SharedConfig>,
    pub(super) resume: bool,
    pub(super) preferences: Option<super::desktop::Preferences>,
    current_op: Arc<AtomicU64>,
}

impl Default for CatalogRuntimeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogRuntimeManager {
    #[must_use]
    pub fn new() -> Self {
        Self::with_ops(Arc::new(LiveRuntimeOps))
    }

    #[must_use]
    pub fn with_ops(ops: Arc<dyn RuntimeOps>) -> Self {
        Self {
            ops,
            shared: None,
            resume: false,
            preferences: None,
            active: Arc::new(Mutex::new(None)),
            current_op: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Snapshot of the currently active engine (if any).
    #[must_use]
    pub fn active_snapshot(&self) -> Option<ActiveRuntimeSnapshot> {
        self.active.lock().as_ref().map(|a| ActiveRuntimeSnapshot {
            recipe_id: a.recipe_id.clone(),
            engine: a.engine,
            base_url: a.base_url.clone(),
            model_id: a.model_id.clone(),
            is_owned: a.server.is_owned(),
            port: a.server.port(),
        })
    }

    /// Seed the currently running server (e.g. during startup adoption or tests).
    pub fn seed_active(&self, active: ActiveRuntime) {
        *self.active.lock() = Some(active);
    }

    /// Invalidate any in-flight switch operation so it cancels at the next check.
    pub fn cancel_pending(&self) -> u64 {
        self.current_op
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    #[cfg(test)]
    pub(super) fn op_generation(&self) -> u64 {
        self.current_op.load(Ordering::Acquire)
    }

    fn is_stale_or_cancelled(current_op: &AtomicU64, op_id: u64, cancel: &AtomicBool) -> bool {
        cancel.load(Ordering::Acquire) || current_op.load(Ordering::Acquire) != op_id
    }

    fn readiness_failure_kind(&self, op_id: u64, cancel: &AtomicBool) -> SwitchErrorKind {
        if Self::is_stale_or_cancelled(&self.current_op, op_id, cancel) {
            SwitchErrorKind::Cancelled
        } else {
            SwitchErrorKind::ReadinessFailed
        }
    }

    /// Stop the active server if owned, or disconnect if attached.
    /// Acquires locks in canonical order: `acquire_exclusive_ai` -> `lifecycle_lock`,
    /// and moves BOTH permits into the blocking worker so cancelling the outer
    /// future can never release the locks before the stop completes.
    pub async fn stop_active(&self, registry: &EngineRegistry) -> Result<()> {
        let ai_permit = crate::ai::acquire_exclusive_ai().await?;
        let lifecycle = crate::local_ai::lifecycle_lock()
            .acquire_owned()
            .await
            .map_err(|_| anyhow!("local AI lifecycle lock closed"))?;

        let this = self.clone();
        let registry = registry.clone();
        tokio::task::spawn_blocking(move || {
            let _ai_permit = ai_permit;
            let _lifecycle = lifecycle;
            this.stop_active_locked(&registry)
        })
        .await
        .map_err(|err| anyhow!("stop_active worker failed: {err}"))?
    }

    fn stop_runtime(&self, registry: &EngineRegistry, active: &mut ActiveRuntime) -> Result<()> {
        let adapter = registry
            .get(active.engine)
            .ok_or_else(|| anyhow!("missing adapter for active engine {:?}", active.engine))?;
        self.ops.stop_server(adapter, &mut active.server)
    }

    pub(super) fn stop_active_locked(&self, registry: &EngineRegistry) -> Result<()> {
        let Some(mut active) = self.active.lock().take() else {
            return Ok(());
        };
        if let Err(err) = self.stop_runtime(registry, &mut active) {
            // A busy MLX process or missing adapter still owns the hardware.
            *self.active.lock() = Some(active);
            return Err(err);
        }
        Ok(())
    }

    /// Execute the 6-step exclusive switch/attach pipeline.
    pub async fn switch_recipe(
        &self,
        catalog: &EngineCatalog,
        registry: &EngineRegistry,
        req: SwitchRequest,
        current_cfg: &Config,
    ) -> std::result::Result<SwitchSuccess, SwitchError> {
        // ---- Step 1: Precheck eligibility, install state, and port safety ----
        // Never stop or cancel the currently running engine/switch if prechecks fail.
        let recipe = catalog
            .recipe(&req.recipe_id)
            .cloned()
            .ok_or_else(|| SwitchError {
                kind: SwitchErrorKind::UnknownRecipe(req.recipe_id.clone()),
                detail: format!("unknown catalog recipe '{}'", req.recipe_id),
                rollback: RollbackOutcome::NotNeeded,
            })?;
        let adapter = registry.get(recipe.engine).ok_or_else(|| SwitchError {
            kind: SwitchErrorKind::MissingAdapter(recipe.engine),
            detail: format!("no engine adapter registered for {:?}", recipe.engine),
            rollback: RollbackOutcome::NotNeeded,
        })?;

        let plan_ctx = PlanContext {
            hw: &req.hw,
            recipe: &recipe,
            packages: &catalog.manifest().packages,
            install_root: req.install_root.clone(),
            for_install: false,
        };
        let elig = adapter.eligibility(&plan_ctx);
        if !elig.is_runnable() {
            return Err(SwitchError {
                kind: SwitchErrorKind::NotEligible(elig.blockers.clone()),
                detail: format!("recipe '{}' is not eligible on this host", recipe.id),
                rollback: RollbackOutcome::NotNeeded,
            });
        }

        let launch_ctx = LaunchContext {
            hw: &req.hw,
            recipe: &recipe,
            packages: &catalog.manifest().packages,
            install_root: req.install_root.clone(),
            port: req.port_override.unwrap_or(0),
            context_tokens: req.context_tokens,
            prep: req.prep,
            gpu_id: req.gpu_id.clone(),
            spillover_ram: req.spillover_ram,
            attach_base_url: req.attach_base_url.clone(),
        };
        let mut spec = adapter
            .launch_spec(&launch_ctx)
            .map_err(|err| SwitchError {
                kind: SwitchErrorKind::InvalidLaunchSpec,
                detail: format!("{err:#}"),
                rollback: RollbackOutcome::NotNeeded,
            })?;

        if let Some(file) = req.basalt_file.as_ref() {
            let valid = recipe.engine == EngineId::Basalt
                && super::basalt_setup::pack_recipe(file) == Some(&recipe.id)
                && file.is_absolute()
                && file.is_file();
            let invalid_pack = || SwitchError {
                kind: SwitchErrorKind::InvalidLaunchSpec,
                detail: "Invalid Basalt pack".into(),
                rollback: RollbackOutcome::NotNeeded,
            };
            let LaunchSpec::Command(command) = &mut spec else {
                return Err(invalid_pack());
            };
            if !valid {
                return Err(invalid_pack());
            }
            let slot = command
                .args
                .iter_mut()
                .skip_while(|arg| arg.as_os_str() != "--model")
                .nth(1)
                .ok_or_else(invalid_pack)?;
            *slot = file.as_os_str().to_owned();
        }
        if let Some(port) = spec.target_port() {
            if port == WHISPER_RESERVED_PORT {
                return Err(SwitchError {
                    kind: SwitchErrorKind::ReservedPort { port },
                    detail: format!(
                        "port :{port} is reserved for Whisper STT and cannot be used by an LLM engine"
                    ),
                    rollback: RollbackOutcome::NotNeeded,
                });
            }
        }

        if !spec.is_external_attach() {
            let installed = self
                .ops
                .is_installed(&spec, &req.install_root)
                .map_err(|err| SwitchError {
                    kind: SwitchErrorKind::NotInstalled {
                        recipe_id: recipe.id.clone(),
                    },
                    detail: format!("{err:#}"),
                    rollback: RollbackOutcome::NotNeeded,
                })?;
            if !installed {
                return Err(SwitchError {
                    kind: SwitchErrorKind::NotInstalled {
                        recipe_id: recipe.id.clone(),
                    },
                    detail: format!("recipe '{}' is not installed on disk", recipe.id),
                    rollback: RollbackOutcome::NotNeeded,
                });
            }
        }

        // Only claim the operation generation once Step 1 prechecks succeed so
        // an invalid/ineligible request cannot cancel a valid in-flight switch.
        let op_id = self
            .current_op
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);

        // ---- Step 2: Acquire locks in exact canonical order ----
        let ai_permit = crate::ai::acquire_exclusive_ai()
            .await
            .map_err(|err| SwitchError {
                kind: SwitchErrorKind::LaunchFailed,
                detail: format!("failed to acquire exclusive AI permit: {err:#}"),
                rollback: RollbackOutcome::NotNeeded,
            })?;
        let lifecycle = crate::local_ai::lifecycle_lock()
            .acquire_owned()
            .await
            .map_err(|_| SwitchError {
                kind: SwitchErrorKind::LaunchFailed,
                detail: "local AI lifecycle lock closed".into(),
                rollback: RollbackOutcome::NotNeeded,
            })?;

        // Move BOTH `ai_permit` and `lifecycle` INTO `spawn_blocking` so dropping
        // or cancelling the async future can NEVER release the locks while the
        // blocking engine transition/rollback is still in progress.
        let this = self.clone();
        let registry_owned = registry.clone();
        let previous_cfg = current_cfg.clone();
        let selected_gpu_id = req.gpu_id.clone().or(elig.selected_gpu);
        tokio::task::spawn_blocking(move || {
            let _ai_permit = ai_permit;
            let _lifecycle = lifecycle;
            this.execute_switch_locked(
                op_id,
                &registry_owned,
                recipe,
                spec,
                req,
                previous_cfg,
                selected_gpu_id,
            )
        })
        .await
        .map_err(|err| SwitchError {
            kind: SwitchErrorKind::LaunchFailed,
            detail: format!("switch worker task aborted: {err}"),
            rollback: RollbackOutcome::Failed("switch worker panicked or was cancelled".into()),
        })?
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_switch_locked(
        &self,
        op_id: u64,
        registry: &EngineRegistry,
        recipe: ModelRecipe,
        spec: LaunchSpec,
        req: SwitchRequest,
        previous_cfg: Config,
        selected_gpu_id: Option<String>,
    ) -> std::result::Result<SwitchSuccess, SwitchError> {
        let adapter = registry.get(recipe.engine).ok_or_else(|| SwitchError {
            kind: SwitchErrorKind::MissingAdapter(recipe.engine),
            detail: format!("no engine adapter registered for {:?}", recipe.engine),
            rollback: RollbackOutcome::NotNeeded,
        })?;

        // ---- Step 3: Deep-lock check, operation freshness, and snapshot ----
        if !spec.is_external_attach() && self.ops.deep_lock_active() && !req.explicit_unlock {
            return Err(SwitchError {
                kind: SwitchErrorKind::DeepLocked,
                detail: "local AI is deep-locked; explicit unlock is required".into(),
                rollback: RollbackOutcome::NotNeeded,
            });
        }
        if Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel) {
            return Err(SwitchError {
                kind: SwitchErrorKind::Cancelled,
                detail: "switch cancelled or superseded before stopping active engine".into(),
                rollback: RollbackOutcome::NotNeeded,
            });
        }

        // Re-verify port safety while holding exclusive locks.
        if !spec.is_external_attach() {
            if let Some(port) = spec.port() {
                let owned_by_us = self
                    .active
                    .lock()
                    .as_ref()
                    .is_some_and(|a| a.server.is_owned() && a.server.port() == Some(port));
                if !owned_by_us && self.ops.port_has_listener(port) {
                    return Err(SwitchError {
                        kind: SwitchErrorKind::PortBusyByForeignProcess { port },
                        detail: format!("loopback port :{port} is occupied by a foreign process"),
                        rollback: RollbackOutcome::NotNeeded,
                    });
                }
            }
        }

        if self
            .shared
            .as_ref()
            .is_some_and(|c| !super::desktop::unchanged(&previous_cfg, &c.read()))
        {
            return Err(SwitchError {
                kind: SwitchErrorKind::Cancelled,
                detail: "local settings changed".into(),
                rollback: RollbackOutcome::NotNeeded,
            });
        }
        let mut previous_runtime = self.active.lock().take();
        if self.shared.is_some() && previous_runtime.is_none() && !spec.is_external_attach() {
            previous_runtime = super::desktop::legacy_snapshot(&previous_cfg, &req.install_root);
        }

        // ---- Step 4: Stop ONLY the currently owned managed engine + recheck memory ----
        let stop_failure = previous_runtime.as_mut().and_then(|prev| {
            self.stop_runtime(registry, prev)
                .err()
                .map(|err| (prev.engine, format!("{err:#}")))
        });
        if let Some((prev_engine, err_msg)) = stop_failure {
            // Previous engine was NOT stopped (e.g. MLX has in-flight requests);
            // keep it active and never launch a second GPU engine.
            *self.active.lock() = previous_runtime;
            return Err(SwitchError {
                kind: SwitchErrorKind::StopPreviousFailed,
                detail: format!("failed to stop active {prev_engine:?}: {err_msg}"),
                rollback: RollbackOutcome::NotNeeded,
            });
        }

        if Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel) {
            let rollback = self.rollback_previous(registry, previous_runtime, &previous_cfg);
            return Err(SwitchError {
                kind: SwitchErrorKind::Cancelled,
                detail: "switch cancelled after stopping previous engine".into(),
                rollback,
            });
        }

        if !spec.is_external_attach() {
            if let Some(port) = spec.port() {
                if self.ops.port_has_listener(port) {
                    let rollback =
                        self.rollback_previous(registry, previous_runtime, &previous_cfg);
                    return Err(SwitchError {
                        kind: SwitchErrorKind::PortBusyByForeignProcess { port },
                        detail: format!(
                            "loopback port :{port} still has a foreign listener after stopping active server"
                        ),
                        rollback,
                    });
                }
            }

            match self.ops.recheck_free_memory(
                &req.hw,
                &req.install_root,
                &recipe,
                req.spillover_ram,
                selected_gpu_id.as_deref(),
            ) {
                Ok(MemoryCheck::Ok) => {}
                Ok(MemoryCheck::Insufficient { reason }) => {
                    let rollback =
                        self.rollback_previous(registry, previous_runtime, &previous_cfg);
                    return Err(SwitchError {
                        kind: SwitchErrorKind::InsufficientMemory,
                        detail: reason,
                        rollback,
                    });
                }
                Err(err) => {
                    let rollback =
                        self.rollback_previous(registry, previous_runtime, &previous_cfg);
                    return Err(SwitchError {
                        kind: SwitchErrorKind::InsufficientMemory,
                        detail: format!("memory precheck failed: {err:#}"),
                        rollback,
                    });
                }
            }
        }

        // ---- Step 5: Launch/attach candidate, probe readiness, save config ----
        if Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel) {
            let rollback = self.rollback_previous(registry, previous_runtime, &previous_cfg);
            return Err(SwitchError {
                kind: SwitchErrorKind::Cancelled,
                detail: "switch cancelled before launching candidate".into(),
                rollback,
            });
        }

        let mut candidate = match self.ops.launch_managed(
            &spec,
            &req.install_root,
            req.explicit_unlock,
            &req.cancel,
        ) {
            Ok(server) => server,
            Err(err) => {
                let kind = if err.to_string().contains(crate::local_ai::CANCEL_SENTINEL)
                    || Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel)
                {
                    SwitchErrorKind::Cancelled
                } else {
                    SwitchErrorKind::LaunchFailed
                };
                let rollback = self.rollback_previous(registry, previous_runtime, &previous_cfg);
                return Err(SwitchError {
                    kind,
                    detail: format!("{err:#}"),
                    rollback,
                });
            }
        };

        if Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel) {
            let rollback = self.stop_candidate_and_rollback(
                adapter,
                &mut candidate,
                registry,
                previous_runtime,
                &previous_cfg,
            );
            return Err(SwitchError {
                kind: SwitchErrorKind::Cancelled,
                detail: "switch cancelled after launching candidate".into(),
                rollback,
            });
        }

        let is_inkling = matches!(
            recipe.model_id.as_str(),
            "inkling-2-mini-sq-10" | "inkling-2-mini-sq-15"
        );
        let mut probe_ctx = Self::build_probe_context(
            &candidate,
            candidate.model_id(),
            req.readiness_timeout_secs,
            req.attach_bearer.clone(),
            is_inkling,
        );

        probe_ctx.cancel = Some(req.cancel.clone());
        let probe = match self.ops.probe_readiness(adapter, &probe_ctx) {
            Ok(result) if result.ready && result.model_listed => result,
            Ok(result) => {
                let kind = self.readiness_failure_kind(op_id, &req.cancel);
                let rollback = self.stop_candidate_and_rollback(
                    adapter,
                    &mut candidate,
                    registry,
                    previous_runtime,
                    &previous_cfg,
                );
                return Err(SwitchError {
                    kind,
                    detail: format!(
                        "candidate {:?} failed readiness: {}",
                        recipe.engine, result.detail
                    ),
                    rollback,
                });
            }
            Err(err) => {
                let rollback = self.stop_candidate_and_rollback(
                    adapter,
                    &mut candidate,
                    registry,
                    previous_runtime,
                    &previous_cfg,
                );
                return Err(SwitchError {
                    kind: self.readiness_failure_kind(op_id, &req.cancel),
                    detail: format!("candidate readiness probe error: {err:#}"),
                    rollback,
                });
            }
        };

        let is_plinth_auto =
            recipe.engine == EngineId::Plinth && recipe.model_id.eq_ignore_ascii_case("auto");
        let resolved_model_id = if is_plinth_auto {
            match probe
                .resolved_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            {
                Some(concrete) => concrete.to_string(),
                None => {
                    let kind = self.readiness_failure_kind(op_id, &req.cancel);
                    let rollback = self.stop_candidate_and_rollback(
                        adapter,
                        &mut candidate,
                        registry,
                        previous_runtime,
                        &previous_cfg,
                    );
                    return Err(SwitchError {
                        kind,
                        detail: "Plinth 'auto' model did not resolve to a concrete served model ID"
                            .into(),
                        rollback,
                    });
                }
            }
        } else {
            let expected = candidate.model_id().to_string();
            if let Some(reported) = probe.resolved_model.as_deref().map(str::trim) {
                if !reported.is_empty() && !reported.eq_ignore_ascii_case(&expected) {
                    let kind = self.readiness_failure_kind(op_id, &req.cancel);
                    let rollback = self.stop_candidate_and_rollback(
                        adapter,
                        &mut candidate,
                        registry,
                        previous_runtime,
                        &previous_cfg,
                    );
                    return Err(SwitchError {
                        kind,
                        detail: format!(
                            "server reported model '{reported}' instead of expected '{expected}'"
                        ),
                        rollback,
                    });
                }
            }
            expected
        };

        if Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel) {
            let rollback = self.stop_candidate_and_rollback(
                adapter,
                &mut candidate,
                registry,
                previous_runtime,
                &previous_cfg,
            );
            return Err(SwitchError {
                kind: SwitchErrorKind::Cancelled,
                detail: "switch cancelled before saving config".into(),
                rollback,
            });
        }

        let mut next_cfg = apply_switch_to_config(
            &previous_cfg,
            &recipe,
            &candidate,
            &resolved_model_id,
            req.thinking_override,
            req.attach_bearer.as_deref(),
            req.explicit_unlock,
        );

        next_cfg.ai_local_basalt_file = req
            .basalt_file
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let commit = || -> Result<Config> {
            if let Some(shared) = &self.shared {
                let mut current = shared.write();
                if !super::desktop::unchanged(&previous_cfg, &current)
                    || Self::is_stale_or_cancelled(&self.current_op, op_id, &req.cancel)
                {
                    bail!("local settings changed during startup")
                }
                if self.resume {
                    return Ok(current.clone());
                }
                let mut merged = apply_switch_to_config(
                    &current,
                    &recipe,
                    &candidate,
                    &resolved_model_id,
                    req.thinking_override,
                    req.attach_bearer.as_deref(),
                    req.explicit_unlock,
                );
                merged.ai_local_basalt_file = next_cfg.ai_local_basalt_file.clone();
                if let Some(apply) = &self.preferences {
                    apply(&mut merged)?;
                }
                self.ops.save_config(&merged)?;
                *current = merged.clone();
                Ok(merged)
            } else {
                self.ops.save_config(&next_cfg)?;
                Ok(next_cfg.clone())
            }
        };
        next_cfg = match commit() {
            Ok(saved) => saved,
            Err(err) => {
                let rollback = self.stop_candidate_and_rollback(
                    adapter,
                    &mut candidate,
                    registry,
                    previous_runtime,
                    &previous_cfg,
                );
                return Err(SwitchError {
                    kind: SwitchErrorKind::ConfigSaveFailed,
                    detail: format!("atomic config save failed: {err:#}"),
                    rollback,
                });
            }
        };
        if req.explicit_unlock && !self.resume {
            self.ops.clear_deep_lock();
        }

        let base_url = candidate.base_url().map(str::to_string);
        *self.active.lock() = Some(ActiveRuntime {
            recipe_id: recipe.id.clone(),
            engine: recipe.engine,
            base_url: base_url.clone(),
            model_id: resolved_model_id.clone(),
            install_root: req.install_root,
            attach_bearer: req.attach_bearer,
            readiness_timeout_secs: req.readiness_timeout_secs,
            is_inkling,
            launch_spec: spec,
            server: candidate,
        });

        Ok(SwitchSuccess {
            config: next_cfg,
            engine: recipe.engine,
            recipe_id: recipe.id,
            base_url,
            resolved_model_id,
            probe,
        })
    }

    fn build_probe_context(
        server: &ManagedServer,
        expected_model: &str,
        timeout_secs: u64,
        bearer: Option<String>,
        is_inkling: bool,
    ) -> ProbeContext {
        let expected_pid = match server {
            ManagedServer::Owned { .. } => server.pid(),
            ManagedServer::OwnedLegacyStrata { .. } => crate::local_ai::running_strata_pid(),
            _ => None,
        };
        let is_managed = matches!(
            server,
            ManagedServer::Owned { .. }
                | ManagedServer::OwnedLegacyStrata { .. }
                | ManagedServer::OwnedLegacyLlama { .. }
        );
        ProbeContext {
            cancel: None,
            base_url: server.base_url().unwrap_or_default().to_string(),
            expected_model: expected_model.to_string(),
            port: server.port().unwrap_or(0),
            timeout_secs,
            bearer,
            expected_pid,
            is_managed,
            is_inkling,
        }
    }

    /// Stop an owned candidate before attempting rollback. If stopping the
    /// candidate fails, REFUSE to launch the previous engine on top of a still-
    /// running candidate and honestly report [`RollbackOutcome::Failed`].
    fn stop_candidate_and_rollback(
        &self,
        adapter: &dyn EngineAdapter,
        candidate: &mut ManagedServer,
        registry: &EngineRegistry,
        previous_runtime: Option<ActiveRuntime>,
        previous_cfg: &Config,
    ) -> RollbackOutcome {
        if candidate.is_owned() {
            if let Err(err) = self.ops.stop_server(adapter, candidate) {
                return RollbackOutcome::Failed(format!(
                    "failed to stop candidate {} before rollback (refusing to start previous engine concurrently): {err:#}",
                    candidate.engine().display_name()
                ));
            }
        }
        self.rollback_previous(registry, previous_runtime, previous_cfg)
    }

    // ---- Step 6: Explicit rollback with honest failure reporting ----
    fn rollback_previous(
        &self,
        registry: &EngineRegistry,
        previous_runtime: Option<ActiveRuntime>,
        _previous_cfg: &Config,
    ) -> RollbackOutcome {
        let Some(prev) = previous_runtime else {
            return RollbackOutcome::NotNeeded;
        };
        if !prev.server.is_owned() {
            // Attached external servers were never killed; re-attaching state suffices.
            *self.active.lock() = Some(prev);
            return RollbackOutcome::Restored;
        }
        let Some(prev_adapter) = registry.get(prev.engine) else {
            return RollbackOutcome::Failed(format!(
                "missing adapter for previous engine {:?}",
                prev.engine
            ));
        };
        let never_cancel = AtomicBool::new(false);
        let mut restored_server = match self.ops.launch_managed(
            &prev.launch_spec,
            &prev.install_root,
            false,
            &never_cancel,
        ) {
            Ok(server) => server,
            Err(err) => {
                return RollbackOutcome::Failed(format!(
                    "failed to relaunch previous {}: {err:#}",
                    prev.engine.display_name()
                ));
            }
        };

        let probe_ctx = Self::build_probe_context(
            &restored_server,
            &prev.model_id,
            prev.readiness_timeout_secs,
            prev.attach_bearer.clone(),
            prev.is_inkling,
        );
        match self.ops.probe_readiness(prev_adapter, &probe_ctx) {
            Ok(res) if res.ready && res.model_listed => {
                let base_url = restored_server.base_url().map(str::to_string);
                *self.active.lock() = Some(ActiveRuntime {
                    recipe_id: prev.recipe_id,
                    engine: prev.engine,
                    base_url,
                    model_id: prev.model_id,
                    install_root: prev.install_root,
                    attach_bearer: prev.attach_bearer,
                    readiness_timeout_secs: prev.readiness_timeout_secs,
                    is_inkling: prev.is_inkling,
                    launch_spec: prev.launch_spec,
                    server: restored_server,
                });
                RollbackOutcome::Restored
            }
            Ok(res) => {
                let stop_note = if restored_server.is_owned() {
                    self.ops
                        .stop_server(prev_adapter, &mut restored_server)
                        .err()
                        .map(|e| format!("; stop failed: {e:#}"))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                RollbackOutcome::Failed(format!(
                    "restarted previous {} failed readiness: {}{stop_note}",
                    prev.engine.display_name(),
                    res.detail
                ))
            }
            Err(err) => {
                let stop_note = if restored_server.is_owned() {
                    self.ops
                        .stop_server(prev_adapter, &mut restored_server)
                        .err()
                        .map(|e| format!("; stop failed: {e:#}"))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                RollbackOutcome::Failed(format!(
                    "restarted previous {} readiness probe failed: {err:#}{stop_note}",
                    prev.engine.display_name()
                ))
            }
        }
    }
}
