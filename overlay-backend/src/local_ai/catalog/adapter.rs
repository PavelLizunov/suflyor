use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Child;

use anyhow::Result;

use super::probe::ProbeResult;
use super::types::{
    Artifact, EngineDescriptor, EngineId, FitEstimate, HardwareProfile, ModelRecipe, RunEligibility,
};

/// Read-only context supplied when checking eligibility or building an install plan.
#[derive(Debug, Clone)]
pub struct PlanContext<'a> {
    pub hw: &'a HardwareProfile,
    pub recipe: &'a ModelRecipe,
    pub install_root: PathBuf,
}

/// Parameters for launching an installed model on a caller-supplied loopback port.
#[derive(Debug, Clone)]
pub struct LaunchContext<'a> {
    pub hw: &'a HardwareProfile,
    pub recipe: &'a ModelRecipe,
    pub install_root: PathBuf,
    pub port: u16,
    pub context_tokens: u32,
    pub prep: bool,
    pub gpu_id: Option<String>,
}

/// Parameters for probing a launched or attached server's readiness.
#[derive(Debug, Clone)]
pub struct ProbeContext {
    pub base_url: String,
    pub expected_model: String,
    pub port: u16,
    pub timeout_secs: u64,
}

/// Verified artifact set an installer needs to download/prepare for an engine + recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub engine: EngineId,
    pub recipe_id: String,
    pub artifacts: Vec<Artifact>,
    pub total_download_bytes: u64,
    pub target_dir: PathBuf,
}

/// Exact command-line specification produced by an adapter; process spawning,
/// JobObject registration, and lifecycle locks remain owned by `local_ai`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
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

/// Ownership distinction for a live local server: stopping an `Owned` server
/// terminates its process tree; stopping an `Attached` server only disconnects.
#[derive(Debug)]
pub enum ManagedServer {
    Owned {
        engine: EngineId,
        port: u16,
        child: Child,
    },
    Attached {
        engine: EngineId,
        base_url: String,
    },
}

impl ManagedServer {
    #[must_use]
    pub const fn engine(&self) -> EngineId {
        match self {
            Self::Owned { engine, .. } | Self::Attached { engine, .. } => *engine,
        }
    }

    #[must_use]
    pub const fn is_owned(&self) -> bool {
        matches!(self, Self::Owned { .. })
    }
}

/// Unified object-safe contract implemented by each local engine adapter.
pub trait EngineAdapter: Send + Sync {
    fn describe(&self) -> &EngineDescriptor;
    fn eligibility(&self, ctx: &PlanContext<'_>) -> RunEligibility;
    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate;
    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan>;
    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec>;
    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult>;
    fn stop(&self, server: &mut ManagedServer) -> Result<()>;
}
