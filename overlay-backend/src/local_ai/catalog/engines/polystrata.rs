use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use super::super::adapter::{
    CommandLaunchSpec, EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer,
    PlanContext, ProbeContext,
};
use super::super::eligibility::evaluate_recipe_with_packages;
use super::super::probe::{probe_openai_compatible_server, ProbeResult};
use super::super::types::{
    Backend, BlockReason, CpuArch, EngineDescriptor, EngineId, EnginePackage, FitEstimate,
    GpuVendor, HardwareProfile, RecipeStatus, RunEligibility,
};

pub const POLYSTRATA_DEFAULT_PORT: u16 = 8091;

#[must_use]
pub fn polystrata_binary_path(install_root: &Path) -> PathBuf {
    let dir = install_root.join("polystrata");
    if cfg!(windows) {
        dir.join("polystrata.exe")
    } else {
        dir.join("polystrata")
    }
}

pub struct PolyStrataAdapter {
    descriptor: EngineDescriptor,
}

impl PolyStrataAdapter {
    #[must_use]
    pub fn new(descriptor: EngineDescriptor) -> Self {
        Self { descriptor }
    }

    #[must_use]
    pub fn matching_package<'a>(
        packages: &'a [EnginePackage],
        hw: &HardwareProfile,
        backend: Backend,
    ) -> Option<&'a EnginePackage> {
        packages.iter().find(|p| {
            p.engine == EngineId::PolyStrata
                && p.os == hw.os
                && p.arch == hw.arch
                && p.backend == backend
        })
    }
}

impl EngineAdapter for PolyStrataAdapter {
    fn id(&self) -> EngineId {
        EngineId::PolyStrata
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
        if ctx.recipe.engine != EngineId::PolyStrata {
            elig.blockers.push(BlockReason::UnsupportedFormat {
                format: ctx.recipe.format,
            });
            return elig;
        }
        match elig.selected_backend {
            Some(Backend::Metal) => {
                // Apple Silicon Metal only.
                if ctx.hw.arch != CpuArch::Aarch64 {
                    elig.blockers
                        .push(BlockReason::UnsupportedArch { arch: ctx.hw.arch });
                }
                let has_apple_gpu = ctx.hw.gpus.iter().any(|g| g.vendor == GpuVendor::Apple);
                if !has_apple_gpu {
                    elig.blockers.push(BlockReason::NoCompatibleGpu);
                }
                if ctx.for_install
                    && Self::matching_package(ctx.packages, ctx.hw, Backend::Metal).is_none()
                {
                    elig.blockers.push(BlockReason::MissingDependency {
                        name: "polystrata-apple-silicon-metal-package".into(),
                    });
                }
            }
            Some(Backend::Hip) => {
                let pkg = Self::matching_package(ctx.packages, ctx.hw, Backend::Hip);
                if ctx.for_install && pkg.is_none() {
                    elig.blockers.push(BlockReason::MissingDependency {
                        name: "polystrata-hip-package".into(),
                    });
                } else if let Some(pkg) = pkg {
                    if pkg.archs.is_empty() {
                        elig.blockers.push(BlockReason::MissingDependency {
                            name: "polystrata-hip-gfx-arch-list".into(),
                        });
                    }
                }
            }
            Some(Backend::Cuda)
                if ctx.for_install
                    && Self::matching_package(ctx.packages, ctx.hw, Backend::Cuda).is_none() =>
            {
                elig.blockers.push(BlockReason::MissingDependency {
                    name: "polystrata-cuda-package".into(),
                });
            }
            _ => {}
        }
        elig
    }

    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate {
        self.eligibility(ctx).fit
    }

    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan> {
        if ctx.recipe.engine != EngineId::PolyStrata {
            bail!(
                "PolyStrata adapter cannot install recipe '{}' for engine {:?}",
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        if ctx.recipe.status != RecipeStatus::Verified {
            bail!(
                "PolyStrata recipe '{}' remains Preview and cannot be auto-installed until verified packages and weights exist",
                ctx.recipe.id
            );
        }
        let elig = self.eligibility(&PlanContext {
            for_install: true,
            ..ctx.clone()
        });
        if !elig.is_runnable() {
            bail!(
                "PolyStrata recipe '{}' is not eligible for install: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        let backend = elig
            .selected_backend
            .ok_or_else(|| anyhow::anyhow!("PolyStrata has no compatible backend on this host"))?;
        let pkg = Self::matching_package(ctx.packages, ctx.hw, backend).ok_or_else(|| {
            anyhow::anyhow!(
                "no verified PolyStrata package for {:?}/{:?}/{:?}",
                ctx.hw.os,
                ctx.hw.arch,
                backend
            )
        })?;
        if pkg.artifacts.is_empty() || ctx.recipe.artifacts.is_empty() {
            bail!(
                "PolyStrata recipe '{}' lacks verified package or weight artifacts",
                ctx.recipe.id
            );
        }
        let total = pkg
            .artifacts
            .iter()
            .chain(ctx.recipe.artifacts.iter())
            .fold(0u64, |acc, a| acc.saturating_add(a.bytes));
        Ok(InstallPlan::PrebuiltArchives {
            engine: EngineId::PolyStrata,
            recipe_id: ctx.recipe.id.clone(),
            package_id: pkg.id.clone(),
            engine_artifacts: pkg.artifacts.clone(),
            model_artifacts: ctx.recipe.artifacts.clone(),
            total_download_bytes: total,
            target_dir: ctx.install_root.join("polystrata"),
        })
    }

    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec> {
        if ctx.recipe.engine != EngineId::PolyStrata {
            bail!(
                "PolyStrata adapter cannot launch recipe '{}' for engine {:?}",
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
                "PolyStrata cannot run '{}' on this machine: {:?}",
                ctx.recipe.id,
                elig.blockers
            );
        }
        let port = if ctx.port == 0 {
            self.descriptor
                .default_port
                .unwrap_or(POLYSTRATA_DEFAULT_PORT)
        } else {
            ctx.port
        };
        let dir = ctx.install_root.join("polystrata");
        let executable = polystrata_binary_path(&ctx.install_root);
        let model_dir = dir.join("models").join(&ctx.recipe.id);
        let mut args: Vec<OsString> = vec![
            OsString::from("serve"),
            OsString::from("--host"),
            OsString::from("127.0.0.1"),
            OsString::from("--port"),
            OsString::from(port.to_string()),
            OsString::from("--model"),
            model_dir.into_os_string(),
            OsString::from("--model-name"),
            OsString::from(&ctx.recipe.model_id),
        ];
        if ctx.context_tokens > 0 {
            args.push(OsString::from("--ctx-size"));
            args.push(OsString::from(ctx.context_tokens.to_string()));
        }
        Ok(LaunchSpec::Command(CommandLaunchSpec {
            engine: EngineId::PolyStrata,
            executable,
            args,
            cwd: Some(dir),
            env: Vec::new(),
            port,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            expected_model: ctx.recipe.model_id.clone(),
            device_id: ctx.gpu_id.clone().or(elig.selected_gpu),
        }))
    }

    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult> {
        probe_openai_compatible_server(ctx).context("probe PolyStrata readiness")
    }

    fn stop(&self, server: &mut ManagedServer) -> Result<()> {
        match server {
            ManagedServer::Owned {
                engine: EngineId::PolyStrata,
                child,
                ..
            } => {
                if let Some(child) = child.take() {
                    crate::local_ai::terminate_child_tree(child);
                }
                Ok(())
            }
            ManagedServer::Attached { .. } => Ok(()),
            _ => bail!("PolyStrata adapter cannot stop {:?}", server.engine()),
        }
    }
}
