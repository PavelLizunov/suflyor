//! Bridge the Settings catalogue, startup and the existing local engine lifecycle.
use super::*;
use crate::{
    config::{Config, SharedConfig},
    local_ai as ai,
};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, OnceLock},
};

pub type Preferences = Arc<dyn Fn(&mut Config) -> Result<()> + Send + Sync>;

pub enum Operation {
    Select,
    Wizard(Preferences),
    Resume,
    Unlock,
}

fn manager() -> &'static CatalogRuntimeManager {
    static INSTANCE: OnceLock<CatalogRuntimeManager> = OnceLock::new();
    INSTANCE.get_or_init(CatalogRuntimeManager::new)
}

pub fn selected(cfg: &Config) -> bool {
    cfg.ai_provider == "local"
        && cfg.ai_local_ownership != crate::config::LocalServerOwnership::External
        && cfg
            .ai_local_recipe
            .as_deref()
            .and_then(|id| active_catalog()?.recipe(id).cloned())
            .is_some_and(|r| {
                r.model_id == cfg.ai_local_model
                    && match r.engine {
                        EngineId::Basalt => ai::is_managed_basalt_config(cfg),
                        EngineId::PolyStrata => ai::is_managed_polystrata_config(cfg),
                        _ => false,
                    }
            })
}

/// True only when Suflyor itself launched and currently owns the managed server
/// listening at `base_url`. A foreign external server on the same port returns false.
#[must_use]
pub fn owns_endpoint(base_url: &str) -> bool {
    let Ok(target) = crate::ai::normalize_compatible_base_url(base_url) else {
        return false;
    };
    manager()
        .active_snapshot()
        .filter(|s| s.is_owned)
        .and_then(|s| s.base_url)
        .and_then(|owned| crate::ai::normalize_compatible_base_url(&owned).ok())
        .is_some_and(|owned| owned == target)
}

pub fn stop_locked() {
    manager().cancel_pending();
    if let Err(error) = stop_before_launch_locked() {
        log::warn!("local AI: could not stop the current engine: {error}");
    }
}

/// A legacy launcher can also be called *by* the catalog. The caller holds
/// the lifecycle lock and already removed its previous engine in that case.
/// Only an explicit stop should invalidate the operation being launched.
pub(crate) fn stop_before_launch_locked() -> Result<()> {
    let mgr = manager();
    if mgr.active.lock().is_none() {
        return Ok(());
    }
    let catalog = active_catalog().context("engine catalog unavailable")?;
    mgr.stop_active_locked(&EngineRegistry::from_catalog(&catalog)?)
}

#[cfg(test)]
pub(super) fn shared_op_generation() -> u64 {
    manager().op_generation()
}

pub fn resume(shared: &SharedConfig, unlock: bool) -> bool {
    let cfg = shared.read().clone();
    if !selected(&cfg) || (cfg.deep_lock && !unlock) {
        return false;
    }
    let Some(id) = cfg.ai_local_recipe.as_deref() else {
        return false;
    };
    let file =
        (!cfg.ai_local_basalt_file.is_empty()).then(|| PathBuf::from(&cfg.ai_local_basalt_file));
    run(
        shared,
        &cfg,
        id,
        file,
        Arc::new(AtomicBool::new(false)),
        if unlock {
            Operation::Unlock
        } else {
            Operation::Resume
        },
    )
    .is_ok()
}

/// Run from a background thread. A persistent runtime keeps the Linux spawning
/// thread alive (PR_SET_PDEATHSIG is tied to the thread, not the process).
pub fn run(
    shared: &SharedConfig,
    initial: &Config,
    id: &str,
    file: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    operation: Operation,
) -> Result<(), SwitchError> {
    static RT: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    let fail = |kind| SwitchError {
        kind,
        detail: "catalog preflight failed".into(),
        rollback: RollbackOutcome::NotNeeded,
    };
    let rt = RT
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_keep_alive(std::time::Duration::from_secs(86400 * 365))
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|_| fail(SwitchErrorKind::LaunchFailed))?;
    let catalog = active_catalog().ok_or_else(|| fail(SwitchErrorKind::InvalidLaunchSpec))?;
    let registry = EngineRegistry::from_catalog(&catalog)
        .map_err(|_| fail(SwitchErrorKind::InvalidLaunchSpec))?;
    let recipe = catalog
        .recipe(id)
        .ok_or_else(|| fail(SwitchErrorKind::UnknownRecipe(id.into())))?;
    let root = ai::default_root();
    if recipe.engine == EngineId::Basalt {
        if let Some(path) = file.as_ref() {
            let library = crate::paths::model_storage_root().unwrap_or_else(|| root.clone());
            if !basalt_setup::user_packs(&root, &library).contains(path) {
                return Err(fail(SwitchErrorKind::InvalidLaunchSpec));
            }
        } else {
            let pack = recipe
                .artifacts
                .first()
                .ok_or_else(|| fail(SwitchErrorKind::InvalidLaunchSpec))?;
            if !ai::cached_pinned_file_matches(
                &basalt_setup::managed_pack(&root, recipe),
                pack.bytes,
                &pack.sha256,
            ) {
                let _ = basalt_setup::quarantine(&root, recipe);
                return Err(fail(SwitchErrorKind::NotInstalled {
                    recipe_id: id.into(),
                }));
            }
        }
    }
    let mut req = SwitchRequest::new(id, HardwareProfile::detect(&root), root);
    req.context_tokens = 8192;
    req.basalt_file = file;
    req.readiness_timeout_secs = if matches!(recipe.engine, EngineId::Maya | EngineId::Plinth) {
        12
    } else {
        150
    };
    req.explicit_unlock = matches!(operation, Operation::Unlock);
    req.cancel = cancel;
    let mut job = manager().clone();
    job.shared = Some(shared.clone());
    job.resume = matches!(operation, Operation::Resume | Operation::Unlock);
    if let Operation::Wizard(apply) = operation {
        job.preferences = Some(apply);
    }
    rt.block_on(job.switch_recipe(&catalog, &registry, req, initial))
        .map(|_| ())
}

pub(super) fn unchanged(a: &Config, b: &Config) -> bool {
    a.ai_provider == b.ai_provider
        && a.ai_local_base_url == b.ai_local_base_url
        && a.ai_local_model == b.ai_local_model
        && a.ai_local_bearer == b.ai_local_bearer
        && a.ai_local_ownership == b.ai_local_ownership
        && a.ai_local_recipe == b.ai_local_recipe
        && a.ai_local_basalt_file == b.ai_local_basalt_file
        && a.ai_local_custom_gguf == b.ai_local_custom_gguf
        && a.ai_local_thinking_override == b.ai_local_thinking_override
        && a.ai_local_vision == b.ai_local_vision
        && a.ai_local_prep_model == b.ai_local_prep_model
        && a.deep_lock == b.deep_lock
}

pub(super) fn legacy_snapshot(c: &Config, root: &Path) -> Option<ActiveRuntime> {
    let mut model = c.ai_local_model.clone();
    let mut base = c.ai_local_base_url.clone();
    let (server, launch_spec) =
        if let Some((install_dir, run_config)) = ai::running_strata_location() {
            let port = STRATA_DEFAULT_PORT;
            base = ai::STRATA_BASE_URL.into();
            if let Some(loaded) = ai::strata_config_model(&run_config) {
                model = loaded;
            }
            let profile = if model.contains("sq-15") {
                ai::StrataSetupProfile::Sq15
            } else {
                ai::StrataSetupProfile::Sq10
            };
            (
                ManagedServer::OwnedLegacyStrata {
                    port,
                    base_url: ai::STRATA_BASE_URL.into(),
                    model_id: model.clone(),
                },
                LaunchSpec::StrataManaged {
                    profile,
                    install_dir,
                    run_config,
                    port,
                    base_url: ai::STRATA_BASE_URL.into(),
                    expected_model: model.clone(),
                },
            )
        } else if ai::is_managed_llama_config(c) && ai::llama_reachable() {
            let port = LLAMA_DEFAULT_PORT;
            let choice = ai::ManagedLlamaChoice::from_config(
                &model,
                c.ai_local_quality,
                &c.ai_local_custom_gguf,
                ai::LocalContextPreset::from_config(&c.ai_local_context),
            );
            (
                ManagedServer::OwnedLegacyLlama {
                    port,
                    base_url: base.clone(),
                    model_id: model.clone(),
                },
                LaunchSpec::LlamaCppManaged {
                    choice,
                    prep: false,
                    port,
                    base_url: base.clone(),
                    expected_model: model.clone(),
                },
            )
        } else {
            return None;
        };
    Some(ActiveRuntime {
        recipe_id: "legacy".into(),
        engine: server.engine(),
        base_url: Some(base),
        is_inkling: model.starts_with("inkling"),
        model_id: model,
        install_root: root.into(),
        attach_bearer: None,
        readiness_timeout_secs: 90,
        launch_spec,
        server,
    })
}
