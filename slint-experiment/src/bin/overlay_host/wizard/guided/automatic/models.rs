use super::super::{config, local_ai, prior_engine, restore_prior, Progress, StrataStart};
use anyhow::{anyhow, ensure, Context, Result};
use local_ai::hub;
use overlay_backend::{
    ai,
    guided_setup::{SetupCandidate, SetupSource},
    local_ai::{FoundStrata, LocalContextPreset, ManagedLlamaChoice, StrataVariant},
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub(super) enum Model {
    Current,
    Config(FoundStrata),
    File(PathBuf),
    Hub(hub::HubListing, hub::HubVariant),
    Variant(PathBuf, StrataVariant),
}

impl Model {
    pub fn title(&self, cfg: &config::Config) -> String {
        match self {
            Self::Current => cfg.ai_endpoint(false).model,
            Self::Config(f) => f.model.clone(),
            Self::Hub(l, v) => format!("{} · {} · llama.cpp", l.id, v.quant),
            Self::File(f) => f
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            Self::Variant(_, v) => format!("{} · {}", v.title, v.model),
        }
    }

    pub fn needs_download(&self) -> bool {
        matches!(self, Self::Variant(..) | Self::Hub(..))
            || (matches!(self, Self::File(_))
                && !local_ai::llama_engine_installed(&local_ai::default_root()))
    }
    pub fn reason(&self, ru: bool) -> &'static str {
        match self {
            Self::Hub(..) => super::super::text(ru,"Fits the memory and disk estimate for this PC. Suflyor will test it with llama.cpp.","По оценке памяти и диска модель помещается на этом ПК. Суфлёр проверит её с llama.cpp."),
            Self::Current => super::super::text(ru,"Your configured model answered the check.","Настроенная модель ответила на проверочный запрос."),
            Self::Variant(_,v) if v.recommended => super::super::text(ru, "Strata recommends this configuration for your hardware.", "Strata рекомендует эту конфигурацию для вашего оборудования."),
            Self::Variant(..) => super::super::text(ru, "Compatible with this PC according to Strata.", "По оценке Strata совместима с этим ПК."),
            _ => super::super::text(ru, "The file is already on this PC.", "Файл уже на этом компьютере."),
        }
    }

    pub fn candidate(&self) -> SetupCandidate {
        let (source, label, download_mib) = match self {
            Self::Current => (
                SetupSource::Current,
                "Current verified connection".into(),
                0,
            ),
            Self::Config(_) => (SetupSource::Installed, "Installed Strata model".into(), 0),
            Self::Hub(l, v) => (
                SetupSource::Gguf,
                format!("{} {}", l.id, v.quant).chars().take(120).collect(),
                v.total_size.div_ceil(1 << 20) as u32,
            ),
            Self::File(_) => (SetupSource::Installed, "Installed GGUF".into(), 0),
            Self::Variant(_, v) => (
                SetupSource::Strata,
                format!("{} {}", v.title, v.model),
                (v.gb * 954.0).ceil() as u32,
            ),
        };
        SetupCandidate {
            source,
            label,
            download_mib,
        }
    }
}

pub(super) fn current_answer(rt: &tokio::runtime::Runtime, cfg: &config::Config) -> Option<String> {
    let endpoint = cfg.ai_endpoint(false);
    if endpoint.model.trim().is_empty()
        || (cfg.ai_provider == "cloud" && cfg.has_factory_bridge_example())
        || (endpoint.requires_bearer() && endpoint.bearer.is_empty())
    {
        return None;
    }
    if endpoint.protocol == ai::AiProtocol::CodexSubscription
        && !matches!(
            overlay_backend::codex_subscription::provider_snapshot().account,
            overlay_backend::codex_subscription::AccountState::SignedIn { .. }
        )
    {
        return None;
    }
    let messages = vec![ai::ChatMessage {
        role: "user".into(),
        content: ai::MessageContent::Text(
            "A meeting starts at noon and lasts one hour. Give its end time in digits.".into(),
        ),
    }];
    let answer = rt.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_secs(45),
            ai::complete_endpoint(&endpoint, messages, 128),
        )
        .await
        .ok()?
        .ok()
    })?;
    local_ai::meaningful_reply_text(&answer)
}

fn matches_strata_file(wanted: &hub::HubTarget, resolved: Option<&str>, source: &str) -> bool {
    let Ok(hub::HubTarget::File { id, revision, path }) = hub::parse_hub_target(source) else {
        return false;
    };
    match wanted {
        hub::HubTarget::Repo { id: target } => id.eq_ignore_ascii_case(target),
        hub::HubTarget::File {
            id: target,
            revision: requested,
            path: file,
        } => {
            id.eq_ignore_ascii_case(target)
                && &path == file
                && (&revision == requested || resolved == Some(revision.as_str()))
        }
    }
}

pub(super) fn discover(
    rt: &tokio::runtime::Runtime,
    cfg: &config::Config,
    query: &str,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<Vec<Model>> {
    let root = local_ai::default_root();
    let input = query.trim();
    let query = input.to_lowercase();
    let target = hub::parse_hub_target(input).ok();
    let mut requested_listing = target
        .as_ref()
        .and_then(|_| rt.block_on(hub::fetch_listing(input)).ok());
    let mut models = Vec::new();
    if query.is_empty() && current_answer(rt, cfg).is_some() {
        models.push(Model::Current);
    }
    let library =
        overlay_backend::paths::configured_model_storage_root().unwrap_or_else(|| root.clone());
    // The library, model staging and installed models share this volume.
    let disk_budget = local_ai::free_bytes_on_volume(&library)
        .map(|room| room.saturating_sub(1 << 30) / 11 * 10)
        .unwrap_or(0);
    let disk = local_ai::scan_model_directory(&library, &root);
    // Only the managed or explicitly adopted Terminal can execute setup code.
    let mut configs = local_ai::strata_in_folder(&local_ai::strata_dir(&root));
    if let Some(selected) = local_ai::adopted_strata() {
        configs.push(selected);
    }
    configs.sort_by(|a, b| a.config.cmp(&b.config));
    configs.dedup_by(|a, b| a.config == b.config);
    models.extend(
        configs
            .into_iter()
            .filter(|f| f.usable() && f.has_configured_weights())
            .map(Model::Config),
    );
    let known = [
        local_ai::ManagedModel::Fallback12B,
        local_ai::ManagedModel::Legacy4B,
        local_ai::ManagedModel::Primary26B,
    ];
    let engine = root.join("llama.cpp");
    models.extend(
        known
            .into_iter()
            .filter(|m| local_ai::managed_model_present(&root, *m))
            .map(|m| Model::File(engine.join(m.file_name()))),
    );
    models.extend(disk.ggufs.into_iter().map(Model::File));
    models.retain(|m| m.title(cfg).to_lowercase().contains(&query));
    ensure!(!cancel.load(Ordering::Acquire), "cancelled");
    let selected = (!cfg.ai_strata_dir.is_empty()).then(|| PathBuf::from(&cfg.ai_strata_dir));
    let mut upstream = local_ai::strata_catalogue(&root, selected.as_deref(), false);
    if models.is_empty()
        && selected.is_none()
        && upstream.runtime.is_none()
        && local_ai::has_local_gpu()
    {
        on(Progress::Step("Checking Strata hardware".into()));
        if let Ok(dir) = local_ai::prepare_strata_catalogue(&root, cancel, on) {
            upstream = local_ai::strata_catalogue(&root, Some(&dir), true);
        }
    }
    if let Some(dir) = upstream.runtime {
        let mut rows: Vec<_> = upstream
            .rows
            .into_iter()
            .filter(|v| {
                v.compatible
                    && (v.fit == "fits" || v.fit == "may run slower")
                    && v.gb.is_finite()
                    && v.gb > 0.0
                    && v.gb * 1e9 <= disk_budget as f64
            })
            .collect();
        rows.sort_by(|a, b| {
            b.recommended
                .cmp(&a.recommended)
                .then_with(|| (a.fit != "fits").cmp(&(b.fit != "fits")))
                .then_with(|| a.gb.total_cmp(&b.gb))
        });
        for v in rows {
            let matches_hub = target.as_ref().is_some_and(|wanted| {
                let resolved = requested_listing
                    .as_ref()
                    .map(|listing| listing.revision.as_str());
                v.hub_files
                    .iter()
                    .any(|url| matches_strata_file(wanted, resolved, url))
            });
            let model = Model::Variant(dir.clone(), v);
            if matches_hub || (target.is_none() && model.title(cfg).to_lowercase().contains(&query))
            {
                models.push(model);
            }
        }
    }
    if models.is_empty() || !input.is_empty() {
        let hardware = local_ai::StrataHardware::detect();
        // Reserve RAM for Windows, the recognizer and the live context. The CPU
        // path must also work if this driver cannot load the GPU build.
        let ram_budget = hardware.ram_gib.unwrap_or(0).saturating_sub(4) * (1 << 30);
        let budget = ram_budget.min(disk_budget);
        let mut smallest = u64::MAX;
        let file = match &target {
            Some(hub::HubTarget::File { path, .. }) => Some(path.as_str()),
            _ => None,
        };
        let repos = if target.is_some() {
            vec![input.to_owned()]
        } else if input.contains('/') {
            Vec::new()
        } else {
            rt.block_on(hub::search_repos(if input.is_empty() {
                "instruct"
            } else {
                input
            }))
            .unwrap_or_default()
            .into_iter()
            .filter(|r| !input.is_empty() || !r.id.to_ascii_lowercase().contains("coder"))
            .take(6)
            .map(|r| r.id)
            .collect()
        };
        for repo in repos {
            ensure!(!cancel.load(Ordering::Acquire), "cancelled");
            let listing = if target.is_some() {
                requested_listing.take()
            } else {
                rt.block_on(hub::fetch_listing(&repo)).ok()
            };
            let Some(listing) = listing else {
                continue;
            };
            let exact = |v: &hub::HubVariant| {
                file.is_none_or(|wanted| v.files.iter().any(|f| f.path == wanted))
            };
            if let Some(bytes) = listing
                .variants
                .iter()
                .filter(|v| exact(v))
                .map(|v| v.total_size)
                .min()
            {
                smallest = smallest.min(bytes);
            }
            let best = listing
                .variants
                .iter()
                .filter(|v| {
                    v.total_size > 0
                        && v.total_size <= budget
                        && !v.files.is_empty()
                        && file.is_none_or(|wanted| v.files.iter().any(|f| f.path == wanted))
                })
                .min_by_key(|v| {
                    let q = v.quant.to_ascii_uppercase();
                    (
                        !q.contains("Q4_K_M"),
                        !q.contains("Q4"),
                        !q.contains("Q5"),
                        v.total_size,
                    )
                })
                .cloned();
            if let Some(v) = best {
                models.push(Model::Hub(listing, v));
            }
            if models.len() >= 4 {
                break;
            }
        }
        if models.is_empty() && smallest != u64::MAX && smallest > budget {
            let ru = cfg.ui_is_ru();
            let resource = if ram_budget <= disk_budget {
                super::super::text(ru, "available memory", "доступной памяти")
            } else {
                super::super::text(ru, "free disk space", "свободного места на диске")
            };
            let min_mib = smallest.div_ceil(1 << 20);
            let limit_mib = budget / (1 << 20);
            let message = if ru {
                format!("Для модели нужно минимум {min_mib} МиБ, по оценке {resource} доступно {limit_mib} МиБ. Выберите модель меньшего размера или подключите сервер.")
            } else {
                format!("The smallest variant needs {min_mib} MiB. The estimate allows {limit_mib} MiB of {resource}. Choose a smaller model or connect a server.")
            };
            return Err(anyhow!(message));
        }
    }
    models.truncate(32);
    Ok(models)
}

pub(super) fn unchanged(live: &config::Config, before: &config::Config) -> bool {
    live.same_local_route(before)
        && live.ai_base_url == before.ai_base_url
        && live.ai_bearer == before.ai_bearer
        && live.ai_model == before.ai_model
        && live.ai_local_custom_gguf == before.ai_local_custom_gguf
        && live.ai_local_context == before.ai_local_context
}

fn llama_choice(
    root: &std::path::Path,
    path: &std::path::Path,
    before: &config::Config,
) -> ManagedLlamaChoice {
    let context = LocalContextPreset::from_config(&before.ai_local_context);
    for model in [
        local_ai::ManagedModel::Legacy4B,
        local_ai::ManagedModel::Fallback12B,
        local_ai::ManagedModel::Primary26B,
    ] {
        if path == root.join("llama.cpp").join(model.file_name()) {
            return ManagedLlamaChoice::for_model(model, context);
        }
    }
    ManagedLlamaChoice::for_custom(path.to_path_buf(), context)
}

#[derive(Debug)]
pub(super) struct RestoreUnavailable;
impl std::fmt::Display for RestoreUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the previous model did not answer after restoration")
    }
}
impl std::error::Error for RestoreUnavailable {}

pub(super) fn activate(
    model: &Model,
    run: &super::Run,
    shared: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &AtomicBool,
    progress: &dyn Fn(Progress),
) -> Result<()> {
    let before = &run.before;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let current = || {
        let cfg = shared.read();
        !cfg.deep_lock && unchanged(&cfg, before) && !cancel.load(Ordering::Acquire)
    };
    ensure!(current(), "settings changed");
    if matches!(model, Model::Current) {
        let mut live = shared.write();
        ensure!(
            !live.deep_lock && unchanged(&live, before) && !cancel.load(Ordering::Acquire),
            "settings changed"
        );
        let mut next = live.clone();
        if super::stage_preferences(run, &mut next)? {
            config::save(&next)?;
            *live = next;
        }
        return Ok(());
    }
    let root = local_ai::default_root();
    let lifecycle = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .local_ai_lock
        .clone();
    let _busy = slint_replay::app_state::LocalAiBusyGuard::try_acquire(
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_ai_busy
            .clone(),
    )
    .context("model operation in progress")?;
    let source = {
        let _guard = local_ai::blocking_acquire_lifecycle(&lifecycle)
            .context("model operation in progress")?;
        ensure!(current(), "cancelled");
        match model {
            Model::Variant(dir, variant) => {
                let installed = || {
                    local_ai::strata_in_folder(dir).into_iter().find(|f| {
                        f.config
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .and_then(|s| s.strip_prefix("strata-"))
                            == Some(variant.id.as_str())
                            && f.usable()
                    })
                };
                if installed().is_none() {
                    local_ai::install_strata_variant(dir, variant, cancel, progress)?;
                }
                Model::Config(installed().context("missing selected Strata profile")?)
            }
            Model::Hub(listing, variant) => {
                let files =
                    hub::download_variant(listing, variant, &hub::library_dir(), cancel, progress)?;
                let path = files.into_iter().next().context("missing verified GGUF")?;
                local_ai::install_gguf_engine(&root, cancel, progress)?;
                Model::File(path)
            }
            Model::File(_) => {
                local_ai::install_gguf_engine(&root, cancel, progress)?;
                model.clone()
            }
            _ => model.clone(),
        }
    };
    let _permit = rt.block_on(ai::acquire_exclusive_ai())?;
    let _guard =
        local_ai::blocking_acquire_lifecycle(&lifecycle).context("model operation in progress")?;
    ensure!(current(), "settings changed");
    let prior = prior_engine(before);
    let mut children = Vec::new();
    let result = (|| {
        let mut candidate = before.clone();
        candidate.ai_provider = "local".into();
        candidate.ai_local_bearer.clear();
        candidate.ai_local_thinking = false;
        match &source {
            Model::Config(f) => {
                ensure!(
                    local_ai::start_strata_at(&root, &f.dir, &f.config, cancel, progress)
                        == StrataStart::Ready,
                    "Strata could not start"
                );
                ensure!(
                    local_ai::verify_strata_model(&f.model).is_some(),
                    "Strata model did not answer"
                );
                local_ai::apply_strata_choice(&mut candidate, &f.model);
                candidate.ai_strata_dir = f.dir.to_string_lossy().into_owned();
                candidate.ai_strata_config = f.config.to_string_lossy().into_owned();
            }
            Model::File(path) => {
                let choice = llama_choice(&root, path, before);
                local_ai::stop_strata();
                let (switched, started) = local_ai::restart_llama_server(&root, choice.clone());
                children = started;
                ensure!(
                    local_ai::switch_commits_choice(switched),
                    "different model or engine unavailable"
                );
                local_ai::apply_llama_choice(&mut candidate, &root, &choice);
                rt.block_on(ai::probe_selected_answer(&candidate.ai_endpoint(false)))?;
            }
            _ => return Err(anyhow!("unexpected source")),
        }
        let mut cfg = shared.write();
        ensure!(
            !cfg.deep_lock && unchanged(&cfg, before) && !cancel.load(Ordering::Acquire),
            "settings changed"
        );
        let mut next = cfg.clone();
        match &source {
            Model::Config(f) => {
                local_ai::apply_strata_choice(&mut next, &f.model);
                next.ai_strata_dir.clone_from(&candidate.ai_strata_dir);
                next.ai_strata_config
                    .clone_from(&candidate.ai_strata_config);
            }
            Model::File(path) => {
                let choice = llama_choice(&root, path, before);
                local_ai::apply_llama_choice(&mut next, &root, &choice);
            }
            _ => return Err(anyhow!("unexpected source")),
        }
        next.ai_local_bearer.clear();
        next.ai_provider = "local".into();
        next.ai_local_thinking = false;
        super::stage_preferences(run, &mut next)?;
        config::save(&next)?;
        if let Model::Config(_) = &source {
            local_ai::set_adopted_strata(&next.ai_strata_dir, &next.ai_strata_config);
        }
        *cfg = next;
        Ok(())
    })();
    if result.is_err() {
        local_ai::terminate_servers(children);
        restore_prior(&prior, &root, shared, state, progress, before);
        let live = shared.read().clone();
        if !matches!(prior, super::super::Prior::None)
            && !live.deep_lock
            && unchanged(&live, before)
            && rt
                .block_on(ai::probe_selected_answer(&live.ai_endpoint(false)))
                .is_err()
        {
            return Err(RestoreUnavailable.into());
        }
    } else {
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_ai_servers
            .extend(children);
        ai::set_local_no_think(true);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_pasted_file_only_uses_strata_for_the_same_revision_and_quant() {
        let source = "https://huggingface.co/owner/test/resolve/fedcba/Q4/test.gguf";
        let target = |path: &str| hub::HubTarget::File {
            id: "Owner/test".into(),
            revision: "main".into(),
            path: path.into(),
        };
        assert!(matches_strata_file(
            &target("Q4/test.gguf"),
            Some("fedcba"),
            source
        ));
        assert!(!matches_strata_file(
            &target("Q4/test.gguf"),
            Some("updated"),
            source
        ));
        assert!(!matches_strata_file(
            &target("Q8/test.gguf"),
            Some("fedcba"),
            source
        ));
    }
}
