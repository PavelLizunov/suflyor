use anyhow::{bail, Context, Result};

use super::super::adapter::{
    EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer, PlanContext, ProbeContext,
};
use super::super::eligibility::evaluate_recipe_with_packages;
use super::super::probe::{probe_openai_compatible_server, ProbeResult};
use super::super::types::{
    BlockReason, EngineDescriptor, EngineId, FitEstimate, RecipeStatus, RunEligibility,
};
use crate::local_ai::{LocalContextPreset, ManagedLlamaChoice, ManagedModel, LLAMA_BASE_URL};

pub const LLAMA_DEFAULT_PORT: u16 = 8080;

#[must_use]
pub fn managed_llama_model_for_recipe(recipe_id: &str) -> Option<ManagedModel> {
    match recipe_id {
        "llama-gemma-4-26b-a4b" => Some(ManagedModel::Primary26B),
        "llama-gemma-4-12b-qat" => Some(ManagedModel::Fallback12B),
        "llama-gemma-4-e4b" => Some(ManagedModel::Legacy4B),
        _ => None,
    }
}

pub struct LlamaCppAdapter {
    descriptor: EngineDescriptor,
}

impl LlamaCppAdapter {
    #[must_use]
    pub fn new(descriptor: EngineDescriptor) -> Self {
        Self { descriptor }
    }
}

impl EngineAdapter for LlamaCppAdapter {
    fn id(&self) -> EngineId {
        EngineId::LlamaCpp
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
        if ctx.recipe.engine != EngineId::LlamaCpp {
            elig.blockers.push(BlockReason::UnsupportedFormat {
                format: ctx.recipe.format,
            });
        }
        elig
    }

    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate {
        self.eligibility(ctx).fit
    }

    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan> {
        if ctx.recipe.engine != EngineId::LlamaCpp {
            bail!(
                "llama.cpp adapter cannot install recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        if ctx.recipe.status != RecipeStatus::Verified {
            bail!(
                "llama.cpp recipe '{}' is {:?} and cannot be auto-installed",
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
                "llama.cpp recipe '{}' is not eligible for install: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        let Some(model) = managed_llama_model_for_recipe(&ctx.recipe.id) else {
            bail!(
                "llama.cpp recipe '{}' is not mapped to a managed GGUF profile",
                ctx.recipe.id
            );
        };
        if ctx.recipe.artifacts.is_empty() {
            bail!(
                "llama.cpp recipe '{}' has no pinned GGUF artifacts",
                ctx.recipe.id
            );
        }
        Ok(InstallPlan::LlamaCppManagedSetup {
            recipe_id: ctx.recipe.id.clone(),
            model,
            model_artifacts: ctx.recipe.artifacts.clone(),
            target_dir: ctx.install_root.join("llama.cpp"),
            total_download_bytes: ctx.recipe.download_bytes(),
        })
    }

    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec> {
        if ctx.recipe.engine != EngineId::LlamaCpp {
            bail!(
                "llama.cpp adapter cannot launch recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        let Some(model) = managed_llama_model_for_recipe(&ctx.recipe.id) else {
            bail!(
                "llama.cpp recipe '{}' is not mapped to a managed GGUF profile",
                ctx.recipe.id
            );
        };
        let preset = match ctx.context_tokens {
            0 => LocalContextPreset::Auto,
            1..=8_192 => LocalContextPreset::K8,
            8_193..=16_384 => LocalContextPreset::K16,
            16_385..=32_768 => LocalContextPreset::K32,
            32_769..=65_536 => LocalContextPreset::K64,
            _ => LocalContextPreset::K96,
        };
        let choice = ManagedLlamaChoice::for_model(model, preset);
        Ok(LaunchSpec::LlamaCppManaged {
            choice,
            prep: ctx.prep,
            port: LLAMA_DEFAULT_PORT,
            base_url: LLAMA_BASE_URL.to_string(),
            expected_model: model.file_name().to_string(),
        })
    }

    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult> {
        probe_openai_compatible_server(ctx).context("probe llama.cpp readiness")
    }

    fn stop(&self, server: &mut ManagedServer) -> Result<()> {
        match server {
            ManagedServer::OwnedLegacyLlama { .. } => {
                if !crate::local_ai::free_llama_port(&crate::local_ai::default_root()) {
                    bail!("managed llama.cpp server on :8080 could not be stopped");
                }
                Ok(())
            }
            ManagedServer::Owned {
                engine: EngineId::LlamaCpp,
                child,
                ..
            } => {
                if let Some(child) = child.take() {
                    crate::local_ai::terminate_child_tree(child);
                }
                Ok(())
            }
            ManagedServer::Attached { .. } => Ok(()),
            _ => bail!("llama.cpp adapter cannot stop {:?}", server.engine()),
        }
    }
}
