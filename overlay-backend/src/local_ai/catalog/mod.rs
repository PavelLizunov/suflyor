//! Local inference engine catalog, hardware discovery v2, compatibility evaluation,
//! recipe recommendations, reasoning policies, and shared readiness probes.

pub mod adapter;
pub mod basalt_setup;
pub mod desktop;
pub mod eligibility;
pub mod engines;
pub mod hardware;
pub mod manifest;
pub mod probe;
pub mod recommend;
pub mod refresh;
pub mod runtime;
pub mod thinking;
pub mod types;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_slice2;

use std::sync::OnceLock;

use anyhow::{Context, Result};
use parking_lot::RwLock;

pub use adapter::{
    CommandLaunchSpec, EngineAdapter, InstallPlan, LaunchContext, LaunchSpec, ManagedServer,
    PlanContext, ProbeContext,
};
pub use eligibility::{cuda_arch_covers, evaluate_recipe, evaluate_recipe_with_packages};
pub use engines::{
    basalt_binary_path, basalt_venv_python, cuda_visible_device_from_gpu_id,
    detect_cuda13_libraries, managed_llama_model_for_recipe, polystrata_binary_path,
    run_basalt_doctor, strata_profile_for_recipe, BasaltAdapter, BasaltEnvStatus, EngineRegistry,
    ExternalAttachAdapter, LlamaCppAdapter, MlxAdapter, PolyStrataAdapter, StrataAdapter,
    BASALT_DEFAULT_PORT, LLAMA_DEFAULT_PORT, MAYA_DEFAULT_PORT, PLINTH_DEFAULT_PORT,
    POLYSTRATA_DEFAULT_PORT, STRATA_DEFAULT_PORT,
};
pub use hardware::{
    classify_gpu_vendor, detect_nvidia_driver_cuda_max, parse_compute_cap, parse_linux_meminfo,
    parse_macos_displays_json, parse_nvidia_smi_cuda_version, parse_nvidia_smi_gpus,
    parse_windows_cim_non_nvidia, parse_windows_memory_csv,
};
pub use manifest::{parse_and_validate, validate_manifest, validate_monotonic_upgrade};
pub use probe::{
    build_inkling_probe_request_body, build_probe_request_body, classify_probe_completion,
    models_list_contains, port_from_base_url, probe_openai_compatible_server,
    resolve_gateway_auto_model, validate_loopback_base_url, ProbeCompletionStatus, ProbeResult,
    INKLING_PROBE_MAX_TOKENS, PROBE_INITIAL_MAX_TOKENS, PROBE_RETRY_MAX_TOKENS,
};
pub use recommend::recommend_recipes;
pub use refresh::{
    apply_and_persist_verified_envelope, default_catalog_cache_path, load_verified_catalog,
    parse_and_verify_envelope, refresh_catalog_https, validate_refresh_url,
    verified_extract_archive, verify_archive_before_extract, CatalogTrustPolicy,
    SignedCatalogEnvelope, CATALOG_CONNECT_TIMEOUT_SECS, CATALOG_REQUEST_TIMEOUT_SECS,
    MAX_CATALOG_ENVELOPE_BYTES,
};
pub use runtime::{
    apply_switch_to_config, evaluate_free_memory, ActiveRuntime, ActiveRuntimeSnapshot,
    CatalogRuntimeManager, LiveRuntimeOps, MemoryCheck, RollbackOutcome, RuntimeOps, SwitchError,
    SwitchErrorKind, SwitchRequest, SwitchSuccess, WHISPER_RESERVED_PORT,
};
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
    /// Construct an [`EngineCatalog`] from an already-verified manifest.
    /// Restricted to `local_ai::catalog` so callers cannot bypass signature/pin verification.
    #[must_use]
    pub(self) fn from_verified(manifest: CatalogManifest, source: CatalogSource) -> Self {
        Self { manifest, source }
    }

    /// Load the compiled-in baseline catalog (works completely offline).
    pub fn embedded() -> Result<Self> {
        let manifest = parse_and_validate(EMBEDDED_BASELINE_JSON)
            .context("embedded engine catalog baseline is invalid")?;
        Ok(Self {
            manifest,
            source: CatalogSource::Embedded,
        })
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
                || (recipe.engine == EngineId::Plinth && recipe.model_id == "auto")
                || recipe.engine == EngineId::Maya;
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

/// Process-cached embedded catalog for cheap offline fallback lookups.
#[must_use]
pub fn embedded_catalog() -> Option<&'static EngineCatalog> {
    static EMBEDDED: OnceLock<Option<EngineCatalog>> = OnceLock::new();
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

fn active_catalog_slot() -> &'static RwLock<Option<EngineCatalog>> {
    static ACTIVE: OnceLock<RwLock<Option<EngineCatalog>>> = OnceLock::new();
    ACTIVE.get_or_init(|| {
        RwLock::new(refresh::channel().and_then(|(_, trust)| {
            load_verified_catalog(&default_catalog_cache_path(), &trust).ok()
        }))
    })
}

/// Return the currently active process-wide catalog (verified refreshed/cached
/// catalog if loaded, otherwise the embedded baseline).
#[must_use]
pub fn active_catalog() -> Option<EngineCatalog> {
    if let Some(active) = active_catalog_slot().read().clone() {
        return Some(active);
    }
    embedded_catalog().cloned()
}

/// Swap the active process-wide catalog in memory. Restricted to verified
/// refresh paths inside `local_ai::catalog`.
pub(self) fn set_active_catalog(catalog: EngineCatalog) {
    *active_catalog_slot().write() = Some(catalog);
}

/// Clear any active catalog override so lookups fall back to the embedded baseline.
#[cfg(test)]
pub(crate) fn reset_active_catalog() {
    *active_catalog_slot().write() = None;
}

/// Look up the [`EngineId`] for a catalog `recipe_id` from the active catalog.
#[must_use]
pub fn active_catalog_engine_for_recipe(recipe_id: &str) -> Option<EngineId> {
    let trimmed = recipe_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(active) = active_catalog_slot().read().as_ref() {
        return active.recipe(trimmed).map(|r| r.engine);
    }
    embedded_catalog()
        .and_then(|cat| cat.recipe(trimmed))
        .map(|r| r.engine)
}
