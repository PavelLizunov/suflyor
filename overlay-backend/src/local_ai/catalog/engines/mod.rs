//! Concrete `EngineAdapter` implementations and the unified `EngineRegistry`
//! covering all seven catalog engines.

pub mod attach;
pub mod basalt;
pub mod llama_cpp;
pub mod mlx;
pub mod polystrata;
pub mod strata;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};

use super::adapter::EngineAdapter;
use super::types::EngineId;
use super::EngineCatalog;

pub use attach::{ExternalAttachAdapter, MAYA_DEFAULT_PORT, PLINTH_DEFAULT_PORT};
pub use basalt::{
    basalt_binary_path, basalt_venv_python, cuda_visible_device_from_gpu_id,
    detect_cuda13_libraries, run_basalt_doctor, BasaltAdapter, BasaltEnvStatus,
    BASALT_DEFAULT_PORT,
};
pub use llama_cpp::{managed_llama_model_for_recipe, LlamaCppAdapter, LLAMA_DEFAULT_PORT};
pub use mlx::MlxAdapter;
pub use polystrata::{polystrata_binary_path, PolyStrataAdapter, POLYSTRATA_DEFAULT_PORT};
pub use strata::{strata_profile_for_recipe, StrataAdapter, STRATA_DEFAULT_PORT};

/// Registry owning all seven concrete engine adapters constructed from the
/// active/validated catalog descriptors.
#[derive(Clone)]
pub struct EngineRegistry {
    adapters: HashMap<EngineId, Arc<dyn EngineAdapter>>,
}

impl EngineRegistry {
    pub fn from_catalog(catalog: &EngineCatalog) -> Result<Self> {
        let mut adapters: HashMap<EngineId, Arc<dyn EngineAdapter>> = HashMap::new();
        let required = [
            EngineId::Basalt,
            EngineId::Strata,
            EngineId::PolyStrata,
            EngineId::LlamaCpp,
            EngineId::Mlx,
            EngineId::Plinth,
            EngineId::Maya,
        ];
        for id in required {
            let desc = catalog
                .engine(id)
                .ok_or_else(|| anyhow!("catalog missing required engine descriptor {id:?}"))?
                .clone();
            let adapter: Arc<dyn EngineAdapter> = match id {
                EngineId::Basalt => Arc::new(BasaltAdapter::new(desc)),
                EngineId::Strata => Arc::new(StrataAdapter::new(desc)),
                EngineId::PolyStrata => Arc::new(PolyStrataAdapter::new(desc)),
                EngineId::LlamaCpp => Arc::new(LlamaCppAdapter::new(desc)),
                EngineId::Mlx => Arc::new(MlxAdapter::new(desc)),
                EngineId::Plinth => Arc::new(ExternalAttachAdapter::new(EngineId::Plinth, desc)?),
                EngineId::Maya => Arc::new(ExternalAttachAdapter::new(EngineId::Maya, desc)?),
            };
            adapters.insert(id, adapter);
        }
        Ok(Self { adapters })
    }

    #[must_use]
    pub fn get(&self, id: EngineId) -> Option<&dyn EngineAdapter> {
        self.adapters.get(&id).map(Arc::as_ref)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = EngineId> + '_ {
        self.adapters.keys().copied()
    }
}
