use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Child;

use anyhow::Result;

use super::probe::ProbeResult;
use super::types::{
    Artifact, EngineDescriptor, EngineId, EnginePackage, FitEstimate, HardwareProfile, ModelRecipe,
    RunEligibility,
};
use crate::local_ai::{ManagedLlamaChoice, ManagedModel, StrataBackend, StrataSetupProfile};

/// Read-only context supplied when checking eligibility or building an install plan.
#[derive(Debug, Clone)]
pub struct PlanContext<'a> {
    pub hw: &'a HardwareProfile,
    pub recipe: &'a ModelRecipe,
    pub packages: &'a [EnginePackage],
    pub install_root: PathBuf,
    pub for_install: bool,
}

/// Parameters for launching an installed model or attaching to an external local server.
#[derive(Debug, Clone)]
pub struct LaunchContext<'a> {
    pub hw: &'a HardwareProfile,
    pub recipe: &'a ModelRecipe,
    pub packages: &'a [EnginePackage],
    pub install_root: PathBuf,
    pub port: u16,
    pub context_tokens: u32,
    pub prep: bool,
    pub gpu_id: Option<String>,
    /// Explicitly request VRAM+RAM spillover (`--ple-io ram` on Basalt recipes
    /// whose `capabilities.supports_ple_io_ram` is `true`).
    pub spillover_ram: bool,
    /// Optional loopback URL override for `ExternalOnly` engines (Plinth / Maya).
    pub attach_base_url: Option<String>,
}

/// Parameters for probing a launched or attached server's readiness.
#[derive(Debug, Clone)]
pub struct ProbeContext {
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub base_url: String,
    pub expected_model: String,
    pub port: u16,
    pub timeout_secs: u64,
    pub bearer: Option<String>,
    /// Expected PID owning `port` when probing an app-managed server.
    pub expected_pid: Option<u32>,
    /// True for app-managed servers (enforces sole loopback port ownership).
    pub is_managed: bool,
    /// True for Strata Inkling 2 Mini servers (enforces `/health` + Inkling
    /// `reasoning_budget_tokens=1`, 256-token budget, and non-empty visible text).
    pub is_inkling: bool,
}

/// Typed installation plan produced by an engine adapter.
/// Adapters never fabricate empty archive plans or fake commands for managed or
/// external-only engines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPlan {
    PrebuiltArchives {
        engine: EngineId,
        recipe_id: String,
        package_id: String,
        engine_artifacts: Vec<Artifact>,
        model_artifacts: Vec<Artifact>,
        total_download_bytes: u64,
        target_dir: PathBuf,
    },
    BasaltManagedVenv {
        recipe_id: String,
        package_id: String,
        engine_artifacts: Vec<Artifact>,
        model_artifacts: Vec<Artifact>,
        total_download_bytes: u64,
        target_dir: PathBuf,
    },
    StrataManagedSetup {
        recipe_id: String,
        profile: StrataSetupProfile,
        backend: StrataBackend,
        install_dir: PathBuf,
        estimated_disk_bytes: u64,
    },
    LlamaCppManagedSetup {
        recipe_id: String,
        model: ManagedModel,
        model_artifacts: Vec<Artifact>,
        target_dir: PathBuf,
        total_download_bytes: u64,
    },
    MlxManagedSetup {
        recipe_id: String,
        model_id: String,
        total_download_bytes: u64,
    },
    ExternalOnly {
        engine: EngineId,
        recipe_id: String,
        default_base_url: String,
        instructions: String,
    },
}

impl InstallPlan {
    #[must_use]
    pub const fn engine(&self) -> EngineId {
        match self {
            Self::PrebuiltArchives { engine, .. } | Self::ExternalOnly { engine, .. } => *engine,
            Self::BasaltManagedVenv { .. } => EngineId::Basalt,
            Self::StrataManagedSetup { .. } => EngineId::Strata,
            Self::LlamaCppManagedSetup { .. } => EngineId::LlamaCpp,
            Self::MlxManagedSetup { .. } => EngineId::Mlx,
        }
    }

    #[must_use]
    pub const fn total_download_bytes(&self) -> u64 {
        match self {
            Self::PrebuiltArchives {
                total_download_bytes,
                ..
            }
            | Self::BasaltManagedVenv {
                total_download_bytes,
                ..
            }
            | Self::LlamaCppManagedSetup {
                total_download_bytes,
                ..
            }
            | Self::MlxManagedSetup {
                total_download_bytes,
                ..
            } => *total_download_bytes,
            Self::StrataManagedSetup {
                estimated_disk_bytes,
                ..
            } => *estimated_disk_bytes,
            Self::ExternalOnly { .. } => 0,
        }
    }
}

/// Exact command-line specification for a directly spawned managed server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLaunchSpec {
    pub engine: EngineId,
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub port: u16,
    pub base_url: String,
    pub expected_model: String,
    pub device_id: Option<String>,
}

/// Typed launch/attach specification produced by an adapter; process spawning,
/// JobObject confirmation, and lifecycle locks remain owned by `local_ai`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchSpec {
    Command(CommandLaunchSpec),
    StrataManaged {
        profile: StrataSetupProfile,
        install_dir: PathBuf,
        run_config: PathBuf,
        port: u16,
        base_url: String,
        expected_model: String,
    },
    LlamaCppManaged {
        choice: ManagedLlamaChoice,
        prep: bool,
        port: u16,
        base_url: String,
        expected_model: String,
    },
    MlxManaged {
        model_id: String,
    },
    ExternalAttach {
        engine: EngineId,
        base_url: String,
        requested_model: String,
    },
}

impl LaunchSpec {
    #[must_use]
    pub const fn engine(&self) -> EngineId {
        match self {
            Self::Command(spec) => spec.engine,
            Self::StrataManaged { .. } => EngineId::Strata,
            Self::LlamaCppManaged { .. } => EngineId::LlamaCpp,
            Self::MlxManaged { .. } => EngineId::Mlx,
            Self::ExternalAttach { engine, .. } => *engine,
        }
    }

    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        match self {
            Self::Command(spec) => Some(spec.port),
            Self::StrataManaged { port, .. } | Self::LlamaCppManaged { port, .. } => Some(*port),
            Self::MlxManaged { .. } => None,
            Self::ExternalAttach { base_url, .. } => {
                let _ = base_url;
                None
            }
        }
    }

    #[must_use]
    pub fn target_port(&self) -> Option<u16> {
        match self {
            Self::Command(spec) => Some(spec.port),
            Self::StrataManaged { port, .. } | Self::LlamaCppManaged { port, .. } => Some(*port),
            Self::MlxManaged { .. } => None,
            Self::ExternalAttach { base_url, .. } => super::probe::port_from_base_url(base_url),
        }
    }

    #[must_use]
    pub const fn is_external_attach(&self) -> bool {
        matches!(self, Self::ExternalAttach { .. })
    }
}

/// Ownership distinction for a live local server: stopping an `Owned*` server
/// terminates only Suflyor's own process tree; stopping an `Attached` server
/// only disconnects without touching the external process.
#[derive(Debug)]
pub enum ManagedServer {
    Owned {
        engine: EngineId,
        port: u16,
        base_url: String,
        model_id: String,
        child: Option<Child>,
    },
    OwnedLegacyLlama {
        port: u16,
        base_url: String,
        model_id: String,
    },
    OwnedLegacyStrata {
        port: u16,
        base_url: String,
        model_id: String,
    },
    OwnedMlx {
        model_id: String,
    },
    Attached {
        engine: EngineId,
        base_url: String,
        model_id: String,
    },
}

impl ManagedServer {
    #[must_use]
    pub const fn engine(&self) -> EngineId {
        match self {
            Self::Owned { engine, .. } | Self::Attached { engine, .. } => *engine,
            Self::OwnedLegacyLlama { .. } => EngineId::LlamaCpp,
            Self::OwnedLegacyStrata { .. } => EngineId::Strata,
            Self::OwnedMlx { .. } => EngineId::Mlx,
        }
    }

    #[must_use]
    pub const fn is_owned(&self) -> bool {
        !matches!(self, Self::Attached { .. })
    }

    #[must_use]
    pub fn base_url(&self) -> Option<&str> {
        match self {
            Self::Owned { base_url, .. }
            | Self::OwnedLegacyLlama { base_url, .. }
            | Self::OwnedLegacyStrata { base_url, .. }
            | Self::Attached { base_url, .. } => Some(base_url.as_str()),
            Self::OwnedMlx { .. } => None,
        }
    }

    #[must_use]
    pub fn model_id(&self) -> &str {
        match self {
            Self::Owned { model_id, .. }
            | Self::OwnedLegacyLlama { model_id, .. }
            | Self::OwnedLegacyStrata { model_id, .. }
            | Self::OwnedMlx { model_id }
            | Self::Attached { model_id, .. } => model_id.as_str(),
        }
    }

    #[must_use]
    pub fn port(&self) -> Option<u16> {
        match self {
            Self::Owned { port, .. }
            | Self::OwnedLegacyLlama { port, .. }
            | Self::OwnedLegacyStrata { port, .. } => Some(*port),
            Self::Attached { base_url, .. } => super::probe::port_from_base_url(base_url),
            Self::OwnedMlx { .. } => None,
        }
    }

    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        match self {
            Self::Owned {
                child: Some(child), ..
            } => Some(child.id()),
            _ => None,
        }
    }
}

/// Unified object-safe contract implemented by each local engine adapter.
pub trait EngineAdapter: Send + Sync {
    fn id(&self) -> EngineId;
    fn describe(&self) -> &EngineDescriptor;
    fn eligibility(&self, ctx: &PlanContext<'_>) -> RunEligibility;
    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate;
    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan>;
    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec>;
    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult>;
    fn stop(&self, server: &mut ManagedServer) -> Result<()>;
}
