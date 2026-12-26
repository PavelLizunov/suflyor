#[path = "catalog.rs"]
mod catalog;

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

/// A catalogue entry after its live Hub manifest was checked against the pin.
#[derive(Clone)]
pub(super) struct Pinned {
    listing: hub::HubListing,
    variant: hub::HubVariant,
    label: &'static str,
    note: &'static str,
}

#[derive(Clone)]
pub(super) enum Model {
    /// The configured answering route passed a real probe. `local` separates a
    /// local server/desktop route from a remote or cloud connection.
    Current {
        local: bool,
    },
    Basalt {
        id: String,
        title: String,
        file: Option<PathBuf>,
        bytes: u64,
        setup: bool,
    },
    Config(FoundStrata),
    File(PathBuf),
    Hub(hub::HubListing, hub::HubVariant),
    Pinned(Pinned),
    /// Weights that are already on disk. `verified` means this run hashed them;
    /// a generic library file may have only a header check.
    Retry {
        path: PathBuf,
        verified: bool,
    },
    Variant(PathBuf, StrataVariant),
}

impl Model {
    pub fn title(&self, cfg: &config::Config) -> String {
        match self {
            Self::Current { .. } => cfg.ai_endpoint(false).model,
            Self::Basalt { title, .. } => title.clone(),
            Self::Config(f) => f.model.clone(),
            Self::Hub(l, v) => format!("{} · {} · llama.cpp", l.id, v.quant),
            Self::Pinned(p) => format!("{} · {} · llama.cpp", p.label, p.variant.quant),
            Self::File(f) | Self::Retry { path: f, .. } => f
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            Self::Variant(_, v) => format!("{} · {}", v.title, v.model),
        }
    }

    pub fn needs_download(&self) -> bool {
        matches!(
            self,
            Self::Basalt { setup: true, .. } | Self::Variant(..) | Self::Hub(..) | Self::Pinned(..)
        ) || (matches!(self, Self::File(_) | Self::Retry { .. })
            && !local_ai::llama_engine_installed(&local_ai::default_root()))
    }
    pub fn reason(&self, ru: bool) -> &'static str {
        match self {
            Self::Basalt{..}=>super::super::text(ru,"Basalt uses GPU and system memory. Suflyor tests a real answer before switching.","Basalt использует видеопамять и оперативную память. Перед переключением Суфлёр проверит ответ модели."),
            Self::Hub(..) => super::super::text(ru,"Fits the memory and disk estimate for this PC. Suflyor will test it with llama.cpp.","По оценке памяти и диска модель помещается на этом ПК. Суфлёр проверит её с llama.cpp."),
            Self::Pinned(p) => p.note,
            Self::Current { .. } => super::super::text(ru,"Your configured model answered the check.","Настроенная модель ответила на проверочный запрос."),
            Self::Config(f) if f.model.to_ascii_lowercase().contains("qwen3.8") => {
                super::super::text(ru,
                    "Installed Qwen3.8 Strata profile. Suflyor will start it and measure short and long meeting answers on this PC.",
                    "Установленный профиль современной Qwen3.8 через Strata. Суфлёр запустит его и измерит ответы на коротком и длинном фрагментах созвона на этом ПК.")
            }
            Self::Config(_) => super::super::text(ru,
                "The Strata profile is already installed. Suflyor will start it and measure short and long meeting answers on this PC.",
                "Профиль Strata уже установлен. Суфлёр запустит его и измерит ответы на коротком и длинном фрагментах созвона на этом ПК."),
            Self::Variant(_,v) if v.recommended => super::super::text(ru, "Strata recommends this configuration for your hardware.", "Strata рекомендует эту конфигурацию для вашего оборудования."),
            Self::Variant(..) => super::super::text(ru, "Compatible with this PC according to Strata.", "По оценке Strata совместима с этим ПК."),
            Self::Retry {
                verified: true, ..
            } => super::super::text(ru,
                "The weights were verified on this PC. Only the language engine is started or retried.",
                "Веса проверены на этом ПК. Запускается или повторяется только языковой движок."),
            Self::Retry {
                verified: false, ..
            } => super::super::text(ru,
                "The model file is already on this PC. Only the language engine is started or retried.",
                "Файл модели уже находится на этом ПК. Запускается или повторяется только языковой движок."),
            Self::File(_) => super::super::text(ru, "The file is already on this PC.", "Файл уже находится на этом компьютере."),
        }
    }

    pub fn candidate(&self) -> SetupCandidate {
        let (source, label, download_mib) = match self {
            Self::Current { .. } => (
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
            Self::Pinned(p) => (
                SetupSource::Gguf,
                format!("{} {}", p.label, p.variant.quant)
                    .chars()
                    .take(120)
                    .collect(),
                p.variant.total_size.div_ceil(1 << 20) as u32,
            ),
            Self::Basalt { id, bytes, .. } => (
                if *bytes == 0 {
                    SetupSource::Installed
                } else {
                    SetupSource::Server
                },
                id.clone(),
                bytes.div_ceil(1 << 20) as u32,
            ),
            Self::File(_) => (SetupSource::Installed, "Installed GGUF".into(), 0),
            Self::Retry { verified, .. } => (
                SetupSource::Installed,
                if *verified {
                    "Verified GGUF on this PC"
                } else {
                    "Local GGUF on this PC"
                }
                .into(),
                0,
            ),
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

/// Files that are useful for a manual test but are not a measured text-call
/// default. The query path still opens the live catalogue and honours an
/// explicitly named file or link.
fn manual_only_model(model: &Model) -> bool {
    let Model::File(path) = model else {
        return false;
    };
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    [
        "0.5b",
        "135m",
        "smollm",
        "-vl-",
        "-vl.",
        "vision",
        "llava",
        "minicpm-v",
        "projector",
        "mmproj",
    ]
    .iter()
    .any(|part| name.contains(part))
}

pub(super) fn discover(
    rt: &tokio::runtime::Runtime,
    cfg: &config::Config,
    query: &str,
    goal: &str,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<Vec<Model>> {
    let root = local_ai::default_root();
    let input = query.trim();
    let query = input.to_lowercase();
    let local_only = catalog::asks_local_only(goal);
    let target = hub::parse_hub_target(input).ok();
    let mut requested_listing = if local_only {
        None
    } else {
        target
            .as_ref()
            .and_then(|_| rt.block_on(hub::fetch_listing(input)).ok())
    };
    let mut models = Vec::new();
    let current_local = cfg.ai_endpoint(false).is_local;
    if query.is_empty() && (!local_only || current_local) && current_answer(rt, cfg).is_some() {
        models.push(Model::Current {
            local: current_local,
        });
    }
    let library =
        overlay_backend::paths::configured_model_storage_root().unwrap_or_else(|| root.clone());
    // The library, model staging and installed models share this volume.
    let disk_budget = local_ai::free_bytes_on_volume(&library)
        .map(|room| room.saturating_sub(1 << 30) / 11 * 10)
        .unwrap_or(0);
    let disk = local_ai::scan_model_directory(&library, &root);
    // Only public recipe IDs and sizes reach the planner. Never send local file names.
    use local_ai::catalog as engines;
    if let Some(cat) = engines::active_catalog() {
        let hw = engines::HardwareProfile::detect(&root);
        let files = engines::basalt_setup::user_packs(&root, &library);
        let needs_engine = !engines::basalt_binary_path(&root).is_file()
            || !engines::basalt_venv_python(&root).is_file();
        let mut downloads = Vec::new();
        for rec in cat.recommend(&hw, engines::Goal::FastLive) {
            if (local_only && needs_engine)
                || rec.engine != engines::EngineId::Basalt
                || !rec.auto_recommendable
                || matches!(
                    rec.eligibility.fit.grade,
                    engines::FitGrade::Unlikely | engines::FitGrade::Unknown
                )
            {
                continue;
            }
            let Some(recipe) = cat.recipe(&rec.recipe_id) else {
                continue;
            };
            for path in files
                .iter()
                .filter(|p| engines::basalt_setup::pack_recipe(p) == Some(&recipe.id))
            {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                models.push(Model::Basalt {
                    id: recipe.id.clone(),
                    title: format!("{name} · Basalt"),
                    file: Some(path.clone()),
                    bytes: 0,
                    setup: needs_engine,
                });
            }
            let present = engines::basalt_setup::managed_pack(&root, recipe)
                .metadata()
                .is_ok_and(|m| m.len() == rec.download_bytes);
            if present
                || (rec.auto_installable
                    && engines::basalt_setup::space_needed(&root, recipe, false)
                        <= hw.disk_available.unwrap_or(0)
                    && !local_only)
            {
                let choice = Model::Basalt {
                    id: recipe.id.clone(),
                    title: recipe.title.clone(),
                    file: None,
                    bytes: if present { 0 } else { rec.download_bytes },
                    setup: needs_engine || !present,
                };
                if present {
                    models.push(choice)
                } else {
                    downloads.push(choice)
                }
            }
        }
        models.extend(downloads);
    }
    // One hardware read decides the automatic local profile and the RAM budget.
    let hardware = local_ai::StrataHardware::detect();
    let plan = catalog::select(hardware);
    // Reserve RAM for Windows, the recognizer and the live context. The CPU
    // path must also work if this driver cannot load the GPU build.
    let ram_budget = hardware.ram_gib.unwrap_or(0).saturating_sub(4) * (1 << 30);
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
    if input.is_empty() {
        // A vision model or the historic test downloads stay available through
        // the manual model search, but the automatic text-call list does not
        // assign them by name or download count.
        models.retain(|model| !manual_only_model(model));
    }
    models.retain(|m| m.title(cfg).to_lowercase().contains(&query));
    if local_only {
        // An offline request cannot search or install a missing llama.cpp engine
        // either. Only an already ready route, Strata profile or weight+engine
        // pair stays.
        models.retain(|model| !model.needs_download());
    }
    ensure!(!cancel.load(Ordering::Acquire), "cancelled");
    let selected = (!cfg.ai_strata_dir.is_empty()).then(|| PathBuf::from(&cfg.ai_strata_dir));
    // A fully local request forbids the network, so it must not fetch a signed
    // Strata feed or prepare an engine. Installed run configs above stay usable.
    let mut upstream = if local_only {
        local_ai::StrataCatalogue::default()
    } else {
        local_ai::strata_catalogue(&root, selected.as_deref(), false)
    };
    let mut strata_prepare_failed = false;
    if !local_only
        && models.is_empty()
        && selected.is_none()
        && upstream.runtime.is_none()
        && local_ai::has_local_gpu()
    {
        on(Progress::Step("Checking Strata hardware".into()));
        match local_ai::prepare_strata_catalogue(&root, cancel, on) {
            Ok(dir) => upstream = local_ai::strata_catalogue(&root, Some(&dir), true),
            Err(_) => strata_prepare_failed = !cancel.load(Ordering::Acquire),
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
    if input.is_empty() {
        // The automatic path uses the measured catalogue, not a Hub search by
        // download count. That old empty-query fallback once proposed a vision
        // model and the historic 0.5B test model for a text call. A user-named
        // model or link opens the live catalogue when the request is not
        // explicitly offline.
        if !local_only {
            if let catalog::Plan::Pinned(rec) = plan {
                let route_verified = models
                    .iter()
                    .any(|model| matches!(model, Model::Current { .. }));
                // A verified route is the first option for an ordinary call. Do not
                // fetch a local candidate that this run cannot use; it only adds a
                // network wait before the verified route is tested.
                if !route_verified {
                    if let Err(error) = add_recommended(
                        rt,
                        cfg,
                        rec,
                        hardware,
                        &mut models,
                        disk_budget,
                        ram_budget,
                    ) {
                        // A verified route or an existing local model is still a
                        // working path; fail only when the catalogue was the sole one.
                        if models.is_empty() {
                            return Err(error);
                        }
                    }
                }
            } else if models.is_empty() {
                let ru = cfg.ui_is_ru();
                return Err(match plan {
                catalog::Plan::Strata if strata_prepare_failed => anyhow!(super::super::text(
                    ru,
                    "The Strata compatibility catalogue could not be prepared. Connect a working model server, or press Choose another model and enter a name or Hugging Face link.",
                    "Не удалось подготовить каталог совместимости Strata. Подключите рабочий сервер или нажмите «Выбрать другую модель» и укажите название либо ссылку Hugging Face."
                )),
                catalog::Plan::Strata => anyhow!(super::super::text(
                    ru,
                    "No compatible Strata profile was found for this graphics card. Connect a working model server, or press Choose another model and enter a name or Hugging Face link.",
                    "Для этой видеокарты не нашлось совместимого профиля Strata. Подключите рабочий сервер или нажмите «Выбрать другую модель» и укажите название либо ссылку Hugging Face."
                )),
                _ => match hardware.ram_gib {
                    Some(ram) if ram <= 8 => anyhow!(super::super::text(
                        ru,
                        "This PC has 8 GiB of RAM or less, and the catalogue has no measured text-call model for it. Connect a working model server. For fully local work, press Choose another model and enter a model name or Hugging Face link; the wizard will check its answer.",
                        "На этом ПК 8 ГиБ ОЗУ или меньше, и в каталоге нет проверенной модели для созвона. Подключите рабочий сервер. Для полностью локальной работы нажмите «Выбрать другую модель» и укажите название или ссылку Hugging Face: мастер проверит ответ."
                    )),
                    None => anyhow!(super::super::text(
                        ru,
                        "Suflyor could not read this PC's memory size, so it will not download an unmeasured local model. Connect a working model server, or press Choose another model and enter a model name or Hugging Face link.",
                        "Не удалось определить объём памяти этого ПК, поэтому мастер не будет скачивать неизмеренную локальную модель. Подключите рабочий сервер или нажмите «Выбрать другую модель» и укажите название либо ссылку Hugging Face."
                    )),
                    _ => anyhow!(super::super::text(
                        ru,
                        "No measured local text-call model fits this PC yet. Connect a working model server, or press Choose another model and enter a model name or Hugging Face link.",
                        "Для этого ПК пока нет проверенной локальной модели для созвона. Подключите рабочий сервер или нажмите «Выбрать другую модель» и укажите название либо ссылку Hugging Face."
                    )),
                },
            });
            }
        }
    } else if !local_only {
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
            rt.block_on(hub::search_repos(input))
                .unwrap_or_default()
                .into_iter()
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
                super::super::text(ru, "available memory", "оперативной памяти")
            } else {
                super::super::text(ru, "free disk space", "свободного места на диске")
            };
            let min_mib = smallest.div_ceil(1 << 20);
            let limit_mib = budget / (1 << 20);
            let message = if ru {
                format!("Для модели нужно минимум {min_mib} МиБ. Доступно {limit_mib} МиБ {resource}. Выберите модель меньшего размера или подключите сервер.")
            } else {
                format!("The smallest variant needs {min_mib} MiB. The estimate allows {limit_mib} MiB of {resource}. Choose a smaller model or connect a server.")
            };
            return Err(anyhow!(message));
        }
    }
    if local_only && models.is_empty() {
        let ru = cfg.ui_is_ru();
        return Err(anyhow!(super::super::text(
            ru,
            "A fully local setup was requested, but no ready local model is available. Suflyor will not search or download one without network access. Connect a model server or choose a model manually when network access is available.",
            "Запрошена полностью локальная работа, но готовой локальной модели нет. Суфлёр не будет искать или скачивать её без доступа к сети. Подключите сервер модели или выберите модель вручную, когда сеть появится.",
        )));
    }
    models.truncate(32);
    Ok(models)
}

fn add_recommended(
    rt: &tokio::runtime::Runtime,
    cfg: &config::Config,
    rec: &catalog::Recommendation,
    hardware: local_ai::StrataHardware,
    models: &mut Vec<Model>,
    disk_budget: u64,
    ram_budget: u64,
) -> Result<()> {
    ensure!(rec.pin.valid(), "invalid pinned model");
    let ru = cfg.ui_is_ru();
    let budget = ram_budget.min(disk_budget);
    if rec.pin.bytes > budget {
        let need_mib = rec.pin.bytes.div_ceil(1 << 20);
        let limit_mib = budget / (1 << 20);
        let message = if ru {
            format!("Для проверенной локальной модели нужно минимум {need_mib} МиБ. С учётом памяти и диска доступно {limit_mib} МиБ. Нажмите «Выбрать другую модель» и укажите модель меньшего размера или освободите место на диске.")
        } else {
            format!("The verified local model needs at least {need_mib} MiB. The memory and disk estimate allows {limit_mib} MiB. Press Choose another model and enter a smaller model, or free some disk space.")
        };
        return Err(anyhow!(message));
    }
    let already_present = models.iter().any(|model| match model {
        Model::File(path) | Model::Retry { path, .. } => {
            path.file_name().and_then(|name| name.to_str()) == Some(rec.pin.file)
        }
        _ => false,
    });
    if already_present {
        return Ok(());
    }
    let target = catalog::target(&rec.pin);
    let listing = rt.block_on(hub::fetch_listing(&target)).map_err(|_| {
        anyhow!(super::super::text(
            ru,
            "The verified model catalogue could not be reached. Check the connection, or press Choose another model and enter a name or Hugging Face link.",
            "Не удалось получить данные проверенной модели из каталога Hugging Face. Проверьте подключение или нажмите «Выбрать другую модель» и укажите название либо ссылку Hugging Face.",
        ))
    })?;
    let variant = listing
        .variants
        .iter()
        .find(|variant| {
            variant.total_size == rec.pin.bytes
                && variant.files.len() == 1
                && variant.files[0].path == rec.pin.file
                && variant.files[0].sha256().eq_ignore_ascii_case(rec.pin.sha256)
        })
        .cloned()
        .with_context(|| {
            super::super::text(
                ru,
                "The verified model file changed in the pinned revision. Press Choose another model and enter a name or Hugging Face link.",
                "Проверенный файл модели изменился в закреплённой ревизии. Нажмите «Выбрать другую модель» и укажите название или ссылку Hugging Face.",
            )
        })?;
    let note = rec.note(hardware, ru);
    models.push(Model::Pinned(Pinned {
        listing,
        variant,
        label: rec.label,
        note,
    }));
    Ok(())
}

fn is_remote_server(model: &Model) -> bool {
    matches!(model, Model::Current { local: false })
}

fn is_local_candidate(model: &Model) -> bool {
    !is_remote_server(model)
}

/// A narrow local/offline request. Kept here so the wizard does not reach the
/// catalog module directly.
pub(super) fn asks_local_only(goal: &str) -> bool {
    catalog::asks_local_only(goal)
}

/// A plan is advisory: append every offered candidate it omitted so a verified
/// route cannot disappear just because the planner returned one local index.
pub(super) fn merge_plan_order(order: Vec<usize>, len: usize) -> Vec<usize> {
    let mut used = vec![false; len];
    let mut merged = Vec::with_capacity(len);
    for index in order.into_iter().chain(0..len) {
        if index < len && !used[index] {
            used[index] = true;
            merged.push(index);
        }
    }
    merged
}

/// Unless the request explicitly asks for fully local work, a route that just
/// passed a real probe stays ahead of an uninstalled download. This is a
/// preference, not a measurement: the planner no longer causes a pointless
/// multi-gigabyte download when a suitable allowed route is already working.
pub(super) fn prefer_verified_route(order: &mut Vec<usize>, models: &[Model], goal: &str) {
    if catalog::asks_local_only(goal) {
        return;
    }
    let Some(route) = models
        .iter()
        .position(|model| matches!(model, Model::Current { .. }))
    else {
        return;
    };
    if let Some(position) = order.iter().position(|&index| index == route) {
        if position > 0 {
            let route = order.remove(position);
            order.insert(0, route);
        }
    }
}

/// A request for fully local work must not silently keep using a remote server
/// just because the planner left it first. Move the planner's first local
/// candidate ahead of that server; a verified local route is already local.
pub(super) fn prefer_local_only(order: &mut Vec<usize>, models: &[Model], goal: &str) {
    if !catalog::asks_local_only(goal) {
        return;
    }
    let Some(server) = order
        .iter()
        .position(|&index| models.get(index).is_some_and(is_remote_server))
    else {
        return;
    };
    let Some(local) = order
        .iter()
        .position(|&index| models.get(index).is_some_and(is_local_candidate))
    else {
        return;
    };
    if local > server {
        let index = order.remove(local);
        order.insert(server, index);
    }
}

/// With a saved identity, no new link and an empty request, a verified route is
/// already the answer. Skip the planner request instead of letting an old
/// default reorder the list toward a download.
pub(super) fn skip_plan_for_verified_route(models: &[Model], goal: &str) -> bool {
    goal.trim().is_empty()
        && models
            .iter()
            .any(|model| matches!(model, Model::Current { .. }))
}

/// The offline path never contacts the planner. The description is applied to
/// the profile only after the selected local route is activated.
pub(super) fn local_only_notice(ru: bool) -> &'static str {
    super::super::text(
        ru,
        "Local setup does not contact the online planner. The call description will be added to your profile after setup. Answer length and screenshots are not derived from it.",
        "При локальной настройке онлайн-помощник не вызывается. После настройки добавим описание созвона в профиль. Длину ответа и скриншоты из него не настраиваем.",
    )
}

/// Keep the user's description and name the next real button after a planner
/// failure. The local list stays intact in `Run`; only answer-style and
/// screenshot preferences could not be derived from the description.
pub(super) fn plan_failure_notice(
    error: &str,
    ru: bool,
    goal: &str,
    first: Option<&Model>,
) -> String {
    let kept = if goal.trim().is_empty() {
        ""
    } else if first.is_some() {
        if ru {
            " После настройки добавим описание созвона в профиль. Длину ответа и скриншоты помощник сейчас не настроил."
        } else {
            " The call description will be added to your profile after setup. Answer length and screenshots were not applied from it."
        }
    } else if ru {
        " Описание созвона остаётся только в поле до закрытия мастера. Настройка не применялась."
    } else {
        " The call description remains only in the field until the wizard is closed. No setup was applied."
    };
    let action = match first {
        Some(Model::Current { .. }) => super::super::text(
            ru,
            "The existing route passed a real check: press Record the verification phrase to use it.",
            "Существующий маршрут прошёл реальную проверку: нажмите «Записать проверочную фразу», чтобы использовать его.",
        ),
        Some(model) if model.needs_download() => super::super::text(
            ru,
            "A local model for this PC is ready: press Install and test.",
            "Для этого ПК готов локальный вариант: нажмите «Установить и проверить».",
        ),
        Some(_) => super::super::text(
            ru,
            "A local model is ready to test: press Record the verification phrase.",
            "Локальная модель готова к проверке: нажмите «Записать проверочную фразу».",
        ),
        None => super::super::text(
            ru,
            "Connect a working model server, or press Choose another model and enter a model name or Hugging Face link.",
            "Подключите рабочий сервер или нажмите «Выбрать другую модель» и укажите название модели либо ссылку Hugging Face.",
        ),
    };
    format!("{action} {error}{kept}")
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

/// Which setup stage failed and whether the weights were really hashed.
/// A download failure resumes the staged file; engine and launch failures keep
/// the on-disk file and retry only the engine.
#[derive(Debug)]
pub(super) enum SetupFailure {
    Weights(anyhow::Error),
    Engine {
        path: PathBuf,
        verified: bool,
        error: anyhow::Error,
    },
    Launch {
        path: PathBuf,
        verified: bool,
        error: anyhow::Error,
    },
}

impl SetupFailure {
    pub(super) fn notice(&self, ru: bool) -> &'static str {
        match self {
            Self::Weights(_) => super::super::text(
                ru,
                "The weights download or integrity check did not finish. No model was started.",
                "Загрузка или проверка весов не завершилась. Модель не запускалась.",
            ),
            Self::Engine {
                verified: true, ..
            } => super::super::text(
                ru,
                "The weights are verified on this PC, but the llama.cpp engine did not install.",
                "Веса проверены на этом ПК, но движок llama.cpp не установился.",
            ),
            Self::Engine {
                verified: false, ..
            } => super::super::text(
                ru,
                "The model file is on this PC, but the llama.cpp engine did not install.",
                "Файл модели находится на этом ПК, но движок llama.cpp не установился.",
            ),
            Self::Launch {
                verified: true, ..
            } => super::super::text(
                ru,
                "The weights and the llama.cpp engine are in place, but the model did not start or answer.",
                "Веса и движок llama.cpp на месте, но модель не запустилась или не ответила.",
            ),
            Self::Launch {
                verified: false, ..
            } => super::super::text(
                ru,
                "The model file and the llama.cpp engine are in place, but the model did not start or answer.",
                "Файл модели и движок llama.cpp на месте, но модель не запустилась или не ответила.",
            ),
        }
    }

    pub(super) fn next_action(&self, ru: bool) -> &'static str {
        match self {
            Self::Weights(_) => super::super::text(
                ru,
                "Press Install and test to resume the same download; the staged bytes stay on this PC.",
                "Нажмите «Установить и проверить», чтобы продолжить ту же загрузку: сохранённые байты останутся на этом ПК.",
            ),
            Self::Engine { .. } | Self::Launch { .. } => super::super::text(
                ru,
                "Press Install and test to retry the same engine without downloading the weights again.",
                "Нажмите «Установить и проверить», чтобы повторить тот же движок без повторной загрузки весов.",
            ),
        }
    }

    /// The on-disk file and whether this run hashed it. The retry installs or
    /// starts the engine only; a download failure deliberately has no path.
    pub(super) fn retry(&self) -> Option<(&std::path::Path, bool)> {
        match self {
            Self::Weights(_) => None,
            Self::Engine { path, verified, .. } | Self::Launch { path, verified, .. } => {
                Some((path.as_path(), *verified))
            }
        }
    }
}

impl std::fmt::Display for SetupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Weights(_) => "the model weights could not be downloaded or verified",
            Self::Engine { .. } => "the llama.cpp engine could not be installed",
            Self::Launch { .. } => "the model did not start",
        })
    }
}

impl std::error::Error for SetupFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Weights(error) | Self::Engine { error, .. } | Self::Launch { error, .. } => {
                Some(error.root_cause())
            }
        }
    }
}

pub(super) fn activate(
    model: &Model,
    run: &super::Run,
    shared: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &std::sync::Arc<AtomicBool>,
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
    if matches!(model, Model::Current { .. }) {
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
    if let Model::Basalt {
        id, file, setup, ..
    } = model
    {
        use local_ai::catalog::{active_catalog, basalt_setup, desktop};
        if *setup {
            let cat = active_catalog().context("catalog unavailable")?;
            basalt_setup::install(&cat, id, &root, cancel, progress, file.is_some())?;
        }
        ensure!(current(), "settings changed");
        let prefs = run.clone();
        let stage = std::sync::Arc::new(move |next: &mut config::Config| {
            super::stage_preferences(&prefs, next).map(|_| ())
        });
        return desktop::run(
            shared,
            before,
            id,
            file.clone(),
            cancel.clone(),
            desktop::Operation::Wizard(stage),
        )
        .map_err(Into::into);
    }
    let source = {
        let _guard = local_ai::blocking_acquire_lifecycle(&lifecycle)
            .context("model operation in progress")?;
        ensure!(current(), "cancelled");
        let hub_source = match model {
            Model::Hub(listing, variant) => Some((listing, variant)),
            Model::Pinned(pinned) => Some((&pinned.listing, &pinned.variant)),
            _ => None,
        };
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
            Model::Hub(..) | Model::Pinned(..) => {
                let (listing, variant) = hub_source.context("missing GGUF source")?;
                let files =
                    hub::download_variant(listing, variant, &hub::library_dir(), cancel, progress)
                        .map_err(SetupFailure::Weights)?;
                let path = files.into_iter().next().context("missing verified GGUF")?;
                local_ai::install_gguf_engine(&root, cancel, progress).map_err(|error| {
                    SetupFailure::Engine {
                        path: path.clone(),
                        verified: true,
                        error,
                    }
                })?;
                Model::Retry {
                    path,
                    verified: true,
                }
            }
            Model::File(path) => {
                local_ai::install_gguf_engine(&root, cancel, progress).map_err(|error| {
                    SetupFailure::Engine {
                        path: path.clone(),
                        verified: false,
                        error,
                    }
                })?;
                Model::Retry {
                    path: path.clone(),
                    verified: false,
                }
            }
            Model::Retry { path, verified } => {
                local_ai::install_gguf_engine(&root, cancel, progress).map_err(|error| {
                    SetupFailure::Engine {
                        path: path.clone(),
                        verified: *verified,
                        error,
                    }
                })?;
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
            Model::Retry { path, verified } => {
                let choice = llama_choice(&root, path, before);
                local_ai::stop_strata();
                let (switched, started) = local_ai::restart_llama_server(&root, choice.clone());
                children = started;
                if !local_ai::switch_commits_choice(switched) {
                    return Err(anyhow::Error::from(SetupFailure::Launch {
                        path: path.clone(),
                        verified: *verified,
                        error: anyhow!("different model or engine unavailable"),
                    }));
                }
                local_ai::apply_llama_choice(&mut candidate, &root, &choice);
                rt.block_on(ai::probe_selected_answer(&candidate.ai_endpoint(false)))
                    .map_err(|error| SetupFailure::Launch {
                        path: path.clone(),
                        verified: *verified,
                        error,
                    })?;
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
            Model::Retry { path, .. } => {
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

    #[test]
    fn a_plan_cannot_drop_or_demote_a_verified_route() {
        assert_eq!(merge_plan_order(vec![1], 3), vec![1, 0, 2]);
        assert_eq!(merge_plan_order(vec![9, 1, 1], 3), vec![1, 0, 2]);
        let models = [
            Model::Current { local: false },
            Model::File(PathBuf::from("a.gguf")),
            Model::File(PathBuf::from("b.gguf")),
        ];
        let mut order = merge_plan_order(vec![1], models.len());
        prefer_verified_route(&mut order, &models, "Проведи собеседование");
        assert_eq!(order, vec![0, 1, 2]);
        let mut order = merge_plan_order(vec![1], models.len());
        prefer_verified_route(&mut order, &models, "Работай полностью локально");
        prefer_local_only(&mut order, &models, "Работай полностью локально");
        assert_eq!(order, vec![1, 0, 2]);
        let mut order = vec![0, 1, 2];
        prefer_local_only(&mut order, &models, "Работай полностью локально");
        assert_eq!(order, vec![1, 0, 2]);
        let mut order = merge_plan_order(vec![0, 1], models.len());
        prefer_verified_route(&mut order, &models, "Проведи собеседование");
        assert_eq!(order, vec![0, 1, 2]);
        let mut order = vec![0, 1, 2];
        prefer_local_only(&mut order, &models, "Проведи собеседование");
        assert_eq!(order, vec![0, 1, 2]);
        assert!(skip_plan_for_verified_route(&models, ""));
        assert!(!skip_plan_for_verified_route(
            &models,
            "Проведи собеседование"
        ));
        let local_route = [
            Model::Current { local: true },
            Model::File(PathBuf::from("a.gguf")),
            Model::File(PathBuf::from("b.gguf")),
        ];
        let mut order = vec![0, 1, 2];
        prefer_verified_route(&mut order, &local_route, "Проведи собеседование");
        assert_eq!(order, vec![0, 1, 2]);
        let mut order = vec![1, 0, 2];
        prefer_verified_route(&mut order, &local_route, "Проведи собеседование");
        assert_eq!(order, vec![0, 1, 2]);
        let mut order = vec![1, 0, 2];
        prefer_local_only(&mut order, &local_route, "Работай полностью локально");
        assert_eq!(order, vec![1, 0, 2]);
    }

    #[test]
    fn a_planner_failure_keeps_the_goal_and_names_the_next_button() {
        let no_model = plan_failure_notice(
            "The setup assistant could not use this request.",
            false,
            "Run a short interview",
            None,
        );
        assert!(no_model.contains("The setup assistant could not use this request."));
        assert!(no_model.contains("remains only in the field until the wizard is closed"));
        assert!(no_model.contains("No setup was applied"));
        assert!(!no_model.contains("will be added to your profile after setup"));
        assert!(no_model.contains("Connect a working model server"));
        let no_model_ru = plan_failure_notice("Нет связи.", true, "Собеседование", None);
        assert!(no_model_ru.contains("остаётся только в поле до закрытия мастера"));
        let server = plan_failure_notice(
            "Offline.",
            true,
            "Собеседование",
            Some(&Model::Current { local: false }),
        );
        assert!(server.contains("После настройки добавим описание созвона в профиль"));
        assert!(server.contains("Записать проверочную фразу"));
        let server_en = plan_failure_notice(
            "Offline.",
            false,
            "Interview",
            Some(&Model::Current { local: false }),
        );
        assert!(server_en.contains("will be added to your profile after setup"));
        let local = plan_failure_notice("Offline.", false, "", None);
        assert!(!local.contains("will be added to your profile"));
        assert!(!local.contains("remains only in the field"));
    }

    #[test]
    fn the_offline_notice_promises_only_the_later_profile_write() {
        assert!(local_only_notice(false).contains("will be added to your profile after setup"));
        assert!(
            local_only_notice(true).contains("После настройки добавим описание созвона в профиль")
        );
        assert!(!local_only_notice(false).contains("is kept"));
    }

    #[test]
    fn vision_and_historic_test_files_stay_out_of_the_automatic_list() {
        assert!(manual_only_model(&Model::File(PathBuf::from(
            "Qwen2.5-0.5B-Instruct-Q4_K_M.gguf"
        ))));
        assert!(manual_only_model(&Model::File(PathBuf::from(
            "Qwen3-VL-8B-Instruct-Q4_K_M.gguf"
        ))));
        assert!(manual_only_model(&Model::File(PathBuf::from(
            "SmolLM2-135M-Instruct-Q4_K_M.gguf"
        ))));
        assert!(!manual_only_model(&Model::File(PathBuf::from(
            "Qwen3-4B-Instruct-2507-Q4_K_M.gguf"
        ))));
        assert!(!manual_only_model(&Model::Current { local: false }));
    }

    #[test]
    fn verified_weights_are_kept_for_an_engine_or_launch_retry() {
        let engine = SetupFailure::Engine {
            path: PathBuf::from("Qwen3-4B-Instruct-2507-Q4_K_M.gguf"),
            verified: true,
            error: anyhow!("install failed"),
        };
        assert_eq!(
            engine.retry(),
            Some((
                std::path::Path::new("Qwen3-4B-Instruct-2507-Q4_K_M.gguf"),
                true
            ))
        );
        assert!(engine.notice(true).contains("Веса проверены"));
        assert!(engine.next_action(true).contains("без повторной загрузки"));
        let launch = SetupFailure::Launch {
            path: PathBuf::from("weights.gguf"),
            verified: true,
            error: anyhow!("no answer"),
        };
        assert!(launch.retry().is_some());
        let weights = SetupFailure::Weights(anyhow!("download failed"));
        assert!(weights.retry().is_none());
        assert!(weights
            .next_action(false)
            .contains("resume the same download"));
        let verified = Model::Retry {
            path: PathBuf::from("weights.gguf"),
            verified: true,
        };
        assert!(verified.reason(false).contains("verified on this PC"));
        let plain = Model::Retry {
            path: PathBuf::from("weights.gguf"),
            verified: false,
        };
        assert!(plain.reason(false).contains("file is already on this PC"));
    }
}
