//! Local inference engine catalog, hardware discovery v2, compatibility evaluation,
//! recipe recommendations, reasoning policies, and shared readiness probes.

pub mod adapter;
pub mod eligibility;
pub mod hardware;
pub mod manifest;
pub mod probe;
pub mod recommend;
pub mod thinking;
pub mod types;

#[cfg(test)]
mod tests;

use std::path::Path;

use anyhow::{Context, Result};

pub use adapter::{
    EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer, PlanContext, ProbeContext,
};
pub use eligibility::{cuda_arch_covers, evaluate_recipe, evaluate_recipe_with_packages};
pub use hardware::{
    classify_gpu_vendor, detect_nvidia_driver_cuda_max, parse_compute_cap, parse_linux_meminfo,
    parse_macos_displays_json, parse_nvidia_smi_cuda_version, parse_nvidia_smi_gpus,
    parse_windows_cim_non_nvidia, parse_windows_memory_csv,
};
pub use manifest::{parse_and_validate, validate_manifest, validate_monotonic_upgrade};
pub use probe::{
    build_probe_request_body, classify_probe_completion, models_list_contains, port_from_base_url,
    ProbeCompletionStatus, ProbeResult, PROBE_INITIAL_MAX_TOKENS, PROBE_RETRY_MAX_TOKENS,
};
pub use recommend::recommend_recipes;
pub use thinking::{
    apply_local_thinking_policy, apply_resolved_thinking, resolve_thinking, ResolvedThinking,
};
pub use types::{
    Artifact, Backend, BlockReason, Capabilities, CatalogManifest, CatalogSource, Confidence,
    CpuArch, Effort, EngineDescriptor, EngineId, EnginePackage, FitEstimate, FitGrade, Goal,
    GpuDevice, GpuVendor, HardwareProfile, InstallMode, LocalRequestPolicy, ModelFormat,
    ModelRecipe, Os, RecipeStatus, Recommendation, RequestMode, ResourceHints, RunEligibility,
    ThinkingOverride, ThinkingPolicy, ThinkingWireSupport, Version, Warning,
};

const EMBEDDED_BASELINE_JSON: &str = include_str!("baseline.json");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    Updated { from: u64, to: u64 },
    Unchanged { revision: u64 },
}

/// Curated + updatable catalog of local inference engines and model recipes.
#[derive(Debug, Clone)]
pub struct EngineCatalog {
    manifest: CatalogManifest,
    source: CatalogSource,
}

impl EngineCatalog {
    /// Load the compiled-in baseline catalog (works completely offline).
    pub fn embedded() -> Result<Self> {
        let manifest = parse_and_validate(EMBEDDED_BASELINE_JSON)
            .context("embedded engine catalog baseline is invalid")?;
        Ok(Self {
            manifest,
            source: CatalogSource::Embedded,
        })
    }

    /// Load a cached catalog from disk if valid and not older than the embedded
    /// baseline; otherwise fall back safely to [`Self::embedded`].
    pub fn load(cache_path: &Path) -> Result<Self> {
        let embedded = Self::embedded()?;
        let Ok(raw) = std::fs::read_to_string(cache_path) else {
            return Ok(embedded);
        };
        match parse_and_validate(&raw) {
            Ok(cached) if cached.revision >= embedded.manifest.revision => Ok(Self {
                manifest: cached,
                source: CatalogSource::Cached {
                    path: cache_path.to_path_buf(),
                },
            }),
            Ok(_) => Ok(embedded),
            Err(err) => {
                log::warn!("local-ai catalog cache ignored (using embedded baseline): {err:#}");
                Ok(embedded)
            }
        }
    }

    /// Validate and apply a refreshed manifest JSON string in memory, enforcing
    /// schema checks and monotonic revision progression.
    pub fn apply_refresh_json(&mut self, json_text: &str) -> Result<RefreshOutcome> {
        let candidate = parse_and_validate(json_text)?;
        validate_monotonic_upgrade(&self.manifest, &candidate)?;
        let from = self.manifest.revision;
        let to = candidate.revision;
        if to == from {
            return Ok(RefreshOutcome::Unchanged { revision: from });
        }
        self.manifest = candidate;
        self.source = CatalogSource::Refreshed { revision: to };
        Ok(RefreshOutcome::Updated { from, to })
    }

    /// Persist the current validated manifest atomically to `cache_path`.
    pub fn save_atomic(&self, cache_path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.manifest)
            .context("serialize engine catalog manifest")?;
        crate::paths::replace_private(cache_path, &bytes)
            .with_context(|| format!("write catalog cache {}", cache_path.display()))
    }

    #[must_use]
    pub fn manifest(&self) -> &CatalogManifest {
        &self.manifest
    }

    #[must_use]
    pub fn source(&self) -> &CatalogSource {
        &self.source
    }

    #[must_use]
    pub fn engine(&self, id: EngineId) -> Option<&EngineDescriptor> {
        self.manifest.engines.iter().find(|e| e.id == id)
    }

    #[must_use]
    pub fn recipe(&self, id: &str) -> Option<&ModelRecipe> {
        self.manifest.recipes.iter().find(|r| r.id == id)
    }

    #[must_use]
    pub fn packages_for(&self, engine: EngineId) -> Vec<&EnginePackage> {
        self.manifest
            .packages
            .iter()
            .filter(|p| p.engine == engine)
            .collect()
    }

    /// Rank recipes for `hw` and `goal`.
    #[must_use]
    pub fn recommend(&self, hw: &HardwareProfile, goal: Goal) -> Vec<Recommendation> {
        recommend_recipes(self, hw, goal, &[])
    }

    /// Rank recipes for `hw` and `goal`, preferring already-installed recipes on ties.
    #[must_use]
    pub fn recommend_with_installed(
        &self,
        hw: &HardwareProfile,
        goal: Goal,
        installed_recipe_ids: &[String],
    ) -> Vec<Recommendation> {
        recommend_recipes(self, hw, goal, installed_recipe_ids)
    }

    /// Build a [`LocalRequestPolicy`] bound strictly to the configured recipe ID
    /// AND verified against the active `model_id` (so a stale `ai_local_recipe`
    /// left behind after switching to a custom server/model can never leak a
    /// recipe's reasoning rules onto an unrelated model).
    #[must_use]
    pub fn local_request_policy(
        &self,
        recipe_id: Option<&str>,
        override_mode: Option<ThinkingOverride>,
        legacy_local_thinking: bool,
        model_id: &str,
    ) -> LocalRequestPolicy {
        if let Some(recipe) = recipe_id.and_then(|id| self.recipe(id)) {
            let model_trimmed = model_id.trim();
            let recipe_matches_model = recipe.model_id.eq_ignore_ascii_case(model_trimmed)
                || (recipe.engine == EngineId::Plinth && recipe.model_id == "auto");
            if recipe_matches_model {
                return LocalRequestPolicy {
                    recipe_id: Some(recipe.id.clone()),
                    engine: Some(recipe.engine),
                    fast: recipe.fast,
                    deep: recipe.deep,
                    override_mode,
                    legacy_local_thinking,
                    wire: recipe.capabilities.thinking_wire,
                    short_reasoning_budget_tokens: recipe.short_reasoning_budget_tokens,
                    is_guided_inkling: matches!(
                        recipe.model_id.as_str(),
                        "inkling-2-mini-sq-10" | "inkling-2-mini-sq-15"
                    ),
                };
            }
        }

        // Without a matching catalog recipe, stay on conservative legacy
        // wire settings; confirmed Strata Inkling servers still receive their
        // server-specific hints via `local_server::apply_kind_hints`.
        LocalRequestPolicy {
            recipe_id: None,
            engine: None,
            fast: ThinkingPolicy::ForceOff,
            deep: ThinkingPolicy::FollowUser,
            override_mode: None,
            legacy_local_thinking,
            wire: ThinkingWireSupport::llama_cpp(),
            short_reasoning_budget_tokens: None,
            is_guided_inkling: false,
        }
    }
}

/// Process-cached embedded catalog for cheap policy lookups on every request.
#[must_use]
pub fn embedded_catalog() -> Option<&'static EngineCatalog> {
    static EMBEDDED: std::sync::OnceLock<Option<EngineCatalog>> = std::sync::OnceLock::new();
    EMBEDDED
        .get_or_init(|| match EngineCatalog::embedded() {
            Ok(catalog) => Some(catalog),
            Err(err) => {
                log::error!("embedded engine catalog failed validation: {err:#}");
                None
            }
        })
        .as_ref()
}
