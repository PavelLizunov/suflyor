//! External-only attach adapters for Plinth Gateway (`:17870`) and Project Maya (`:8080`).
//!
//! Both engines ALWAYS remain `InstallMode::ExternalOnly` regardless of what a
//! refreshed manifest claims: Suflyor never installs or spawns them, connects
//! strictly over verified loopback HTTP without redirects, and `stop()` only
//! disconnects without ever terminating the external process.

use anyhow::{bail, Context, Result};

use super::super::adapter::{
    EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer, PlanContext, ProbeContext,
};
use super::super::eligibility::evaluate_recipe_with_packages;
use super::super::probe::{
    probe_openai_compatible_server, resolve_gateway_auto_model, validate_loopback_base_url,
    ProbeResult,
};
use super::super::types::{
    BlockReason, EngineDescriptor, EngineId, FitEstimate, InstallMode, RunEligibility,
};

pub const PLINTH_DEFAULT_PORT: u16 = 17870;
pub const MAYA_DEFAULT_PORT: u16 = 8080;

pub struct ExternalAttachAdapter {
    engine: EngineId,
    descriptor: EngineDescriptor,
}

impl ExternalAttachAdapter {
    pub fn new(engine: EngineId, mut descriptor: EngineDescriptor) -> Result<Self> {
        if !matches!(engine, EngineId::Plinth | EngineId::Maya) {
            bail!("ExternalAttachAdapter only supports Plinth or Maya (got {engine:?})");
        }
        // Hard-enforce ExternalOnly regardless of any manifest field.
        descriptor.install_mode = InstallMode::ExternalOnly;
        descriptor.supports_managed_install = false;
        Ok(Self { engine, descriptor })
    }

    #[must_use]
    pub fn default_port(&self) -> u16 {
        self.descriptor.default_port.unwrap_or(match self.engine {
            EngineId::Plinth => PLINTH_DEFAULT_PORT,
            _ => MAYA_DEFAULT_PORT,
        })
    }

    #[must_use]
    pub fn default_base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.default_port())
    }
}

impl EngineAdapter for ExternalAttachAdapter {
    fn id(&self) -> EngineId {
        self.engine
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
        if ctx.recipe.engine != self.engine {
            elig.blockers.push(BlockReason::UnsupportedFormat {
                format: ctx.recipe.format,
            });
        }
        if ctx.for_install && !elig.blockers.contains(&BlockReason::ExternalEngineOnly) {
            elig.blockers.push(BlockReason::ExternalEngineOnly);
        }
        elig
    }

    fn estimate_fit(&self, ctx: &PlanContext<'_>) -> FitEstimate {
        self.eligibility(ctx).fit
    }

    fn install_plan(&self, ctx: &PlanContext<'_>) -> Result<InstallPlan> {
        if ctx.for_install {
            bail!(
                "{} is external-only and cannot be installed by Suflyor",
                self.engine.display_name()
            );
        }
        Ok(InstallPlan::ExternalOnly {
            engine: self.engine,
            recipe_id: ctx.recipe.id.clone(),
            default_base_url: self.default_base_url(),
            instructions: match self.engine {
                EngineId::Plinth => {
                    "Start Plinth locally on http://127.0.0.1:17870/v1 and attach Suflyor to it."
                        .into()
                }
                _ => {
                    "Build and start Project Maya locally (default http://127.0.0.1:8080/v1) and attach Suflyor to it."
                        .into()
                }
            },
        })
    }

    fn launch_spec(&self, ctx: &LaunchContext<'_>) -> Result<LaunchSpec> {
        if ctx.recipe.engine != self.engine {
            bail!(
                "{} adapter cannot attach recipe '{}' for engine {:?}",
                self.engine.display_name(),
                ctx.recipe.id,
                ctx.recipe.engine
            );
        }
        let raw_url = ctx.attach_base_url.clone().unwrap_or_else(|| {
            let port = if ctx.port == 0 {
                self.default_port()
            } else {
                ctx.port
            };
            format!("http://127.0.0.1:{port}/v1")
        });
        let base_url = validate_loopback_base_url(&raw_url)?;
        // Never spawn any local process for Plinth or Maya.
        Ok(LaunchSpec::ExternalAttach {
            engine: self.engine,
            base_url,
            requested_model: ctx.recipe.model_id.clone(),
        })
    }

    fn readiness(&self, ctx: &ProbeContext) -> Result<ProbeResult> {
        let base_url = validate_loopback_base_url(&ctx.base_url)?;
        let expected_model =
            if self.engine == EngineId::Plinth && ctx.expected_model.eq_ignore_ascii_case("auto") {
                resolve_gateway_auto_model(&base_url, ctx.bearer.as_deref(), ctx.timeout_secs)
                    .context("resolve Plinth auto model before readiness probe")?
            } else {
                ctx.expected_model.clone()
            };
        let effective = ProbeContext {
            cancel: ctx.cancel.clone(),
            base_url,
            expected_model,
            port: ctx.port,
            timeout_secs: ctx.timeout_secs,
            bearer: ctx.bearer.clone(),
            expected_pid: None,
            is_managed: false,
            is_inkling: false,
        };
        probe_openai_compatible_server(&effective)
            .with_context(|| format!("probe {} attach readiness", self.engine.display_name()))
    }

    fn stop(&self, server: &mut ManagedServer) -> Result<()> {
        match server {
            ManagedServer::Attached { engine, .. } if *engine == self.engine => {
                // Disconnect only — NEVER terminate an external user-managed process.
                Ok(())
            }
            _ => bail!(
                "{} adapter refuses to stop a managed or foreign server ({:?})",
                self.engine.display_name(),
                server.engine()
            ),
        }
    }
}
