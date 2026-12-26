use anyhow::{bail, Context, Result};

use super::super::adapter::{
    EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer, PlanContext, ProbeContext,
};
use super::super::eligibility::evaluate_recipe_with_packages;
use super::super::probe::{probe_openai_compatible_server, ProbeResult};
use super::super::types::{
    Backend, BlockReason, EngineDescriptor, EngineId, FitEstimate, Os, RecipeStatus, RunEligibility,
};
use crate::local_ai::{
    stop_strata, strata_dir, StrataBackend, StrataSetupProfile, STRATA_BASE_URL,
};

pub const STRATA_DEFAULT_PORT: u16 = 8090;

#[must_use]
pub fn strata_profile_for_recipe(recipe_id: &str) -> Option<StrataSetupProfile> {
    match recipe_id {
        "strata-inkling-2-mini-sq10" => Some(StrataSetupProfile::Sq10),
        "strata-inkling-2-mini-sq15" => Some(StrataSetupProfile::Sq15),
        _ => None,
    }
}

pub struct StrataAdapter {
    descriptor: EngineDescriptor,
}

impl StrataAdapter {
    #[must_use]
    pub fn new(descriptor: EngineDescriptor) -> Self {
        Self { descriptor }
    }
}

impl EngineAdapter for StrataAdapter {
    fn id(&self) -> EngineId {
        EngineId::Strata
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
        if ctx.recipe.engine != EngineId::Strata {
            elig.blockers.push(BlockReason::UnsupportedFormat {
                format: ctx.recipe.format,
            });
            return elig;
        }
        // Managed Strata setup is currently supported only on Windows/Linux with CUDA or HIP.
        if ctx.for_install {
            if !matches!(ctx.hw.os, Os::Windows | Os::Linux) {
                let reason = BlockReason::UnsupportedOs { os: ctx.hw.os };
                if !elig.blockers.contains(&reason) {
                    elig.blockers.push(reason);
                }
            }
            if !matches!(elig.selected_backend, Some(Backend::Cuda | Backend::Hip))
                && !elig.blockers.contains(&BlockReason::NoCompatibleGpu)
            {
                elig.blockers.push(BlockReason::NoCompatibleGpu);
            }
        }
        elig
    }

    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate {
        self.eligibility(ctx).fit
    }

    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan> {
        if ctx.recipe.engine != EngineId::Strata {
            bail!(
                "Strata adapter cannot install recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        if ctx.recipe.status != RecipeStatus::Verified {
            bail!(
                "Strata recipe '{}' is {:?} and cannot be auto-installed until verified",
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
                "Strata recipe '{}' is not eligible for install: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        let Some(profile) = strata_profile_for_recipe(&ctx.recipe.id) else {
            bail!(
                "Strata managed installer does not yet have a setup profile for '{}'",
                ctx.recipe.id
            );
        };
        let backend = match elig.selected_backend {
            Some(Backend::Cuda) => StrataBackend::Cuda,
            Some(Backend::Hip) => StrataBackend::Hip,
            _ => bail!("Strata managed install requires NVIDIA CUDA or AMD HIP GPU"),
        };
        Ok(InstallPlan::StrataManagedSetup {
            recipe_id: ctx.recipe.id.clone(),
            profile,
            backend,
            install_dir: strata_dir(&ctx.install_root),
            estimated_disk_bytes: profile.install_disk_bytes(),
        })
    }

    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec> {
        if ctx.recipe.engine != EngineId::Strata {
            bail!(
                "Strata adapter cannot launch recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        let Some(profile) = strata_profile_for_recipe(&ctx.recipe.id) else {
            bail!(
                "Strata managed launch is only supported for verified setup profiles (got '{}')",
                ctx.recipe.id
            );
        };
        let (install_dir, run_config) =
            crate::local_ai::strata_profile_location(&ctx.install_root, profile).unwrap_or_else(
                || crate::local_ai::strata_profile_paths(&ctx.install_root, profile),
            );
        Ok(LaunchSpec::StrataManaged {
            profile,
            install_dir,
            run_config,
            port: STRATA_DEFAULT_PORT,
            base_url: STRATA_BASE_URL.to_string(),
            expected_model: profile.model_name().to_string(),
        })
    }

    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult> {
        let mut inkling_ctx = ctx.clone();
        if matches!(
            inkling_ctx.expected_model.as_str(),
            "inkling-2-mini-sq-10" | "inkling-2-mini-sq-15"
        ) {
            inkling_ctx.is_inkling = true;
        }
        probe_openai_compatible_server(&inkling_ctx).context("probe Strata readiness")
    }

    fn stop(&self, server: &mut ManagedServer) -> Result<()> {
        match server {
            ManagedServer::OwnedLegacyStrata { .. } => {
                stop_strata();
                Ok(())
            }
            ManagedServer::Owned {
                engine: EngineId::Strata,
                child,
                ..
            } => {
                if let Some(child) = child.take() {
                    crate::local_ai::terminate_child_tree(child);
                }
                Ok(())
            }
            ManagedServer::Attached { .. } => Ok(()),
            _ => bail!("Strata adapter cannot stop {:?}", server.engine()),
        }
    }
}
