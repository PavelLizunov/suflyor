use anyhow::{bail, Context, Result};

use super::super::adapter::{
    EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer, PlanContext, ProbeContext,
};
use super::super::eligibility::evaluate_recipe_with_packages;
use super::super::probe::{probe_openai_compatible_server, ProbeCompletionStatus, ProbeResult};
use super::super::types::{
    BlockReason, CpuArch, EngineDescriptor, EngineId, FitEstimate, GpuVendor, Os, RecipeStatus,
    RunEligibility,
};

pub struct MlxAdapter {
    descriptor: EngineDescriptor,
}

impl MlxAdapter {
    #[must_use]
    pub fn new(descriptor: EngineDescriptor) -> Self {
        Self { descriptor }
    }
}

impl EngineAdapter for MlxAdapter {
    fn id(&self) -> EngineId {
        EngineId::Mlx
    }

    fn describe(&self) -> &EngineDescriptor {
        &self.descriptor
    }

    fn eligibility(&self, ctx: &PlanContext<'_>) -> RunEligibility {
        let mut elig = evaluate_recipe_with_packages(
            ctx.recipe,
            &self.descriptor,
            ctx.packages,
            ctx.hw,
            ctx.for_install,
        );
        if ctx.recipe.engine != EngineId::Mlx {
            elig.blockers.push(BlockReason::UnsupportedFormat {
                format: ctx.recipe.format,
            });
            return elig;
        }
        if ctx.hw.os != Os::MacOs {
            let reason = BlockReason::UnsupportedOs { os: ctx.hw.os };
            if !elig.blockers.contains(&reason) {
                elig.blockers.push(reason);
            }
        }
        if ctx.hw.arch != CpuArch::Aarch64 {
            let reason = BlockReason::UnsupportedArch { arch: ctx.hw.arch };
            if !elig.blockers.contains(&reason) {
                elig.blockers.push(reason);
            }
        }
        let has_apple_unified = ctx
            .hw
            .gpus
            .iter()
            .any(|g| g.vendor == GpuVendor::Apple && g.unified_memory);
        if !has_apple_unified && !elig.blockers.contains(&BlockReason::NoCompatibleGpu) {
            elig.blockers.push(BlockReason::NoCompatibleGpu);
        }
        if crate::mlx_install::catalog_model(&ctx.recipe.model_id).is_none() {
            elig.blockers.push(BlockReason::MissingDependency {
                name: format!("unsupported-mlx-model:{}", ctx.recipe.model_id),
            });
        }
        elig
    }

    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate {
        self.eligibility(ctx).fit
    }

    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan> {
        if ctx.recipe.engine != EngineId::Mlx {
            bail!(
                "MLX adapter cannot install recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        if ctx.recipe.status != RecipeStatus::Verified {
            bail!(
                "MLX recipe '{}' is {:?} and cannot be auto-installed",
                ctx.recipe.id,
                ctx.recipe.status
            );
        }
        let elig = self.eligibility(&PlanContext {
            for_install: true,
            ..ctx.clone()
        });
        if !elig.is_runnable() {
            bail!(
                "MLX recipe '{}' is not eligible for install: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        Ok(InstallPlan::MlxManagedSetup {
            recipe_id: ctx.recipe.id.clone(),
            model_id: ctx.recipe.model_id.clone(),
            total_download_bytes: ctx.recipe.download_bytes(),
        })
    }

    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec> {
        if ctx.recipe.engine != EngineId::Mlx {
            bail!(
                "MLX adapter cannot launch recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        let plan_ctx = PlanContext {
            hw: ctx.hw,
            recipe: ctx.recipe,
            packages: ctx.packages,
            install_root: ctx.install_root.clone(),
            for_install: false,
        };
        let elig = self.eligibility(&plan_ctx);
        if !elig.is_runnable() {
            bail!(
                "MLX cannot run '{}' on this machine: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        // MLX owns its own dynamic loopback port and ephemeral bearer inside
        // `crate::mlx_runtime`; never fabricate a static port or persist tokens.
        Ok(LaunchSpec::MlxManaged {
            model_id: ctx.recipe.model_id.clone(),
        })
    }

    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult> {
        // Resolve live ephemeral endpoint from `mlx_runtime` when no explicit
        // probe base URL was supplied.
        let mut effective = ctx.clone();
        if effective.base_url.trim().is_empty() {
            let Some(live) = crate::mlx_runtime::active_endpoint_for_model(&ctx.expected_model)
            else {
                return Ok(ProbeResult {
                    ready: false,
                    model_listed: false,
                    completion_status: ProbeCompletionStatus::NotReady,
                    resolved_model: None,
                    detail: "MLX runtime is not running for the expected model".into(),
                });
            };
            effective.base_url = live.base_url;
            effective.bearer = Some(live.bearer);
            effective.port = super::super::probe::port_from_base_url(&effective.base_url)
                .unwrap_or(effective.port);
        }
        // MLX manages its own child PID internally; never persist its bearer/URL.
        effective.is_managed = false;
        probe_openai_compatible_server(&effective).context("probe MLX readiness")
    }

    fn stop(&self, server: &mut ManagedServer) -> Result<()> {
        match server {
            ManagedServer::OwnedMlx { .. } => {
                // Respect active-request protection inside `mlx_runtime`.
                if !crate::mlx_runtime::stop_if_idle() {
                    bail!("MLX server still has active requests in flight");
                }
                Ok(())
            }
            ManagedServer::Attached { .. } => Ok(()),
            _ => bail!("MLX adapter cannot stop {:?}", server.engine()),
        }
    }
}
