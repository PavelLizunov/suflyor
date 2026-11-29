//! The native Settings catalogue. Discovery supplies identities and paths.
//! A filtered row retains its original action, including the exact server ID.
use super::{listed_servers, SettingsWindow};
use crate::ui::CatalogueRow;
use overlay_backend::config::{Config, SharedConfig};
use overlay_backend::local_ai::{
    self, DiskModels, FoundStrata, ManagedModel, StrataCatalogue, StrataVariant,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;

#[derive(Clone)]
enum Action {
    Engine,
    Bootstrap,
    Profile(ManagedModel, bool),
    Vision,
    File(PathBuf),
    Config(FoundStrata),
    Server {
        address: String,
        id: String,
        cloud: bool,
    },
    Variant(PathBuf, StrataVariant),
    None,
}

#[derive(Default)]
struct Inventory {
    disk: DiskModels,
    chosen_runtimes: Vec<PathBuf>,
    upstream: StrataCatalogue,
    draft: Option<(String, Vec<String>, bool)>,
    actions: Vec<Action>,
    applied_server: Option<(String, Vec<String>, bool)>,
    installing: Option<(PathBuf, StrataVariant)>,
    activating: Option<FoundStrata>,
}

thread_local! { static INVENTORY: RefCell<Inventory> = RefCell::new(Inventory::default()); }

pub(crate) fn set_server_catalogue(
    win: &SettingsWindow,
    cfg: &Config,
    address: &str,
    ids: &[String],
    cloud: bool,
) {
    INVENTORY.with_borrow_mut(|i| {
        i.draft = (!ids.is_empty()).then(|| (address.to_owned(), ids.to_vec(), cloud))
    });
    render(win, cfg);
}

pub(super) fn remember_folders(found: &[FoundStrata]) {
    let dirs = found
        .iter()
        .map(|f| f.dir.clone())
        .collect::<std::collections::BTreeSet<_>>();
    INVENTORY.with_borrow_mut(|i| i.chosen_runtimes = dirs.into_iter().collect());
}

pub(super) fn chosen_runtimes() -> Vec<PathBuf> {
    INVENTORY.with_borrow(|i| i.chosen_runtimes.clone())
}

pub(super) fn set_applied_server(
    win: &SettingsWindow,
    cfg: &Config,
    server: Option<(String, Vec<String>, bool)>,
) {
    INVENTORY.with_borrow_mut(|i| i.applied_server = server);
    render(win, cfg);
}

pub(super) fn set_disk(win: &SettingsWindow, cfg: &Config, disk: DiskModels) {
    INVENTORY.with_borrow_mut(|i| i.disk = disk);
    render(win, cfg);
}

pub(super) fn set_upstream(win: &SettingsWindow, cfg: &Config, value: StrataCatalogue) {
    INVENTORY.with_borrow_mut(|i| i.upstream = value);
    render(win, cfg);
}

pub(super) fn set_installing(value: Option<(PathBuf, StrataVariant)>) {
    INVENTORY.with_borrow_mut(|i| i.installing = value);
}

pub(super) fn pending_install() -> Option<(PathBuf, StrataVariant)> {
    INVENTORY.with_borrow(|i| i.installing.clone())
}

pub(super) fn activating() -> Option<FoundStrata> {
    INVENTORY.with_borrow(|i| i.activating.clone())
}

pub(super) fn finish_activation() {
    INVENTORY.with_borrow_mut(|i| i.activating = None);
}

struct Row {
    title: String,
    detail: String,
    installed: bool,
    active: bool,
    job: i32,
    button: String,
    group: u8,
    action: Action,
}

impl Row {
    fn new(
        title: impl Into<String>,
        detail: impl Into<String>,
        installed: bool,
        action: Action,
    ) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            installed,
            group: if installed { 0 } else { 2 },
            active: false,
            job: 0,
            button: String::new(),
            action,
        }
    }
}

pub(super) fn render(w: &SettingsWindow, cfg: &Config) {
    let ru = cfg.ui_is_ru();
    let tr = |en, russian| if ru { russian } else { en };
    let is_local = cfg.ai_provider == "local";
    let managed = is_local && local_ai::is_managed_llama_endpoint(&cfg.ai_local_base_url);
    let mut rows = Vec::new();
    if !w.get_llama_installed() || w.get_local_ai_installing() {
        let mut row = Row::new(
            tr(
                "Built-in engine + Gemma 4 12B",
                "Встроенный движок + Gemma 4 12B",
            ),
            tr(
                "llama.cpp · about 7 GB with speech components",
                "llama.cpp · около 7 ГБ с речевыми компонентами",
            ),
            false,
            Action::Engine,
        );
        row.job = i32::from(w.get_local_ai_installing());
        row.button = tr("Install", "Установить").into();
        rows.push(row);
    }
    for (model, present, name, size) in [
        (
            ManagedModel::Legacy4B,
            w.get_legacy_model_present(),
            tr("Fast (4B)", "Быстрая (4B)"),
            "Gemma 4 E4B · 4.6 GB",
        ),
        (
            ManagedModel::Fallback12B,
            w.get_fallback_model_present(),
            tr("Balanced (12B QAT)", "Сбалансированная (12B QAT)"),
            "Gemma 4 12B · 6.3 GB",
        ),
        (
            ManagedModel::Primary26B,
            w.get_quality_model_present(),
            tr("Maximum (26B-A4B)", "Максимальная (26B-A4B)"),
            "Gemma 4 26B-A4B · 9.8 GB",
        ),
    ] {
        let busy = w.get_quality_downloading() && w.get_local_download_profile() == model.index();
        if !w.get_llama_installed() && !busy {
            continue;
        }
        let mut detail = if ru {
            size.replace("GB", "ГБ")
        } else {
            size.to_owned()
        };
        if model == ManagedModel::Primary26B && !w.get_quality_selection_allowed() {
            detail.push_str(tr(
                " · heavy for this PC",
                " · высокая нагрузка для этого ПК",
            ));
        }
        let mut row = Row::new(name, detail, present, Action::Profile(model, present));
        row.active = managed
            && !w.get_ai_local_custom_active()
            && w.get_ai_local_model_profile_index() == model.index()
            && present;
        row.job = if busy { 2 } else { 0 };
        rows.push(row);
    }
    if (w.get_llama_installed() && w.get_quality_model_present()) || w.get_vision12b_downloading() {
        let mut row = Row::new(
            tr("Vision for 26B", "Зрение для 26B"),
            tr("Projector · 1.1 GiB", "Проектор · 1,1 ГиБ"),
            w.get_quality_vision_present(),
            Action::Vision,
        );
        if row.installed {
            row.action = Action::None;
            row.button = tr("Installed", "Установлено").into();
        }
        row.job = if w.get_vision12b_downloading() { 3 } else { 0 };
        rows.push(row);
    }

    INVENTORY.with_borrow(|i| {
        let show_bootstrap = !w.get_strata_installed()
            || (w.get_strata_busy() && w.get_local_strata_job() == 0 && i.installing.is_none());
        if show_bootstrap {
            let mut row = Row::new(
                tr("Managed Strata model", "Модель Strata"),
                tr(
                    "Inkling 2 Mini · SQ-10 or SQ-15 for this computer",
                    "Inkling 2 Mini · SQ-10 или SQ-15 для этого ПК",
                ),
                false,
                Action::Bootstrap,
            );
            if !w.get_strata_hardware_fits() {
                row.action = Action::None;
                row.button = tr("Unavailable", "Недоступно").into();
            }
            if w.get_strata_busy() && w.get_local_strata_job() == 0 && i.installing.is_none() {
                row.job = 4;
            }
            rows.push(row);
        }
        let chosen = PathBuf::from(&cfg.ai_local_custom_gguf);
        for path in &i.disk.ggufs {
            let title = path.file_name().unwrap_or_default().to_string_lossy();
            let library = &i.disk.library;
            let relative = path
                .parent()
                .and_then(|dir| dir.strip_prefix(library).ok())
                .filter(|p| !p.as_os_str().is_empty());
            let detail = relative.map_or_else(
                || "GGUF · llama.cpp".to_owned(),
                |p| format!("GGUF · {}", p.display()),
            );
            let mut row = Row::new(title, detail, true, Action::File(path.clone()));
            row.active = managed && path == &chosen;
            if !w.get_llama_installed() {
                row.action = Action::None;
                row.button = tr("Needs llama.cpp", "Нужен llama.cpp").into();
            }
            rows.push(row);
        }
        for f in &i.disk.configs {
            let folder = f
                .dir
                .parent()
                .filter(|_| f.dir.ends_with("terminal"))
                .unwrap_or(&f.dir)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let mut row = Row::new(
                f.model.clone(),
                format!(
                    "Strata · {folder} · {}",
                    f.config.file_stem().unwrap_or_default().to_string_lossy()
                ),
                true,
                Action::Config(f.clone()),
            );
            row.active = is_local
                && w.get_strata_active()
                && !w.get_strata_external()
                && cfg.ai_local_model == f.model
                && (std::path::Path::new(&cfg.ai_strata_config) == f.config
                    || (cfg.ai_strata_config.is_empty()
                        && i.disk.configs.iter().filter(|c| c.model == f.model).count() == 1));
            if row.active && !w.get_strata_running() {
                row.button = tr("Start", "Запустить").into();
            }
            if w.get_strata_busy() && i.activating.as_ref() == Some(f) {
                row.job = 4;
            }
            rows.push(row);
        }
        let mut announced = std::collections::HashSet::new();
        let mut add_server = |address: &str, id: &str, detail: String, cloud: bool| {
            if !announced.insert((address.to_owned(), id.to_owned(), cloud)) {
                return;
            }
            let mut row = Row::new(
                id,
                detail,
                true,
                Action::Server {
                    address: address.to_owned(),
                    id: id.to_owned(),
                    cloud,
                },
            );
            let (saved, model, provider) = if cloud {
                (&cfg.ai_base_url, &cfg.ai_model, "cloud")
            } else {
                (&cfg.ai_local_base_url, &cfg.ai_local_model, "local")
            };
            row.active = cfg.ai_provider == provider
                && model == id
                && overlay_backend::ai::normalize_compatible_base_url(saved)
                    .ok()
                    .as_deref()
                    == Some(address);
            row.group = 1;
            if !row.active {
                row.button = tr("Connect", "Подключить").into();
            }
            rows.push(row);
        };
        for server in listed_servers() {
            let label = if server.name.is_empty() {
                tr("Server", "Сервер")
            } else {
                &server.name
            };
            for id in &server.models {
                add_server(
                    &server.base_url,
                    id,
                    format!("{} · {} {}", label, tr("port", "порт"), server.port),
                    false,
                );
            }
        }
        for (address, ids, cloud) in i.draft.iter().chain(i.applied_server.iter().filter(|saved| !i.draft.as_ref().is_some_and(|draft| draft.0 == saved.0 && draft.2 == saved.2))) {
            let label = if *cloud {
                tr("Cloud bridge", "Облачный мост")
            } else {
                tr("Server", "Сервер")
            };
            for id in ids {
                add_server(
                    address,
                    id,
                    format!("{} · {}", label, super::now_endpoint_authority(address)),
                    *cloud,
                );
            }
        }
        let mut variants: Vec<_> = i
            .upstream
            .rows
            .iter()
            .map(|v| (i.upstream.runtime.as_ref(), v))
            .collect();
        if let Some((dir, v)) = &i.installing {
            if !variants
                .iter()
                .any(|(d, item)| *d == Some(dir) && item.id == v.id)
            {
                variants.push((Some(dir), v));
            }
        }
        for (runtime, v) in variants {
            let job = w.get_strata_busy()
                && i.installing
                    .as_ref()
                    .is_some_and(|(dir, variant)| Some(dir) == runtime && variant.id == v.id);
            if !job
                && i.disk.configs.iter().any(|f| {
                    Some(&f.dir) == runtime
                        && f.config
                            .file_stem()
                            .and_then(|n| n.to_str())
                            .and_then(|n| n.strip_prefix("strata-"))
                            == Some(v.id.as_str())
                })
            {
                continue;
            }
            let action = runtime
                .filter(|_| v.compatible)
                .map_or(Action::None, |dir| Action::Variant(dir.clone(), v.clone()));
            let mut detail = format!("Strata · {:.1} {}", v.gb, tr("GB", "ГБ"));
            match v.fit.as_str() {
                "fits" => detail.push_str(tr(" · fits this PC", " · подходит для этого ПК")),
                "may run slower" => {
                    detail.push_str(tr(" · may run slower", " · может работать медленнее"))
                }
                _ => {}
            }
            let mut row = Row::new(format!("{} · {}", v.title, v.model), detail, false, action);
            if matches!(row.action, Action::None) {
                row.group = 3;
                row.button = tr("Unavailable", "Недоступно").into();
            }
            if job {
                row.job = 4;
            }
            rows.push(row);
        }
        let note = match i.upstream.feed.as_str() {
            "release" | "unavailable" => tr(
                "Showing the Strata 0.2.23 release catalogue. Install or select Strata to check available downloads.",
                "Показан каталог релиза Strata 0.2.23. Установите или выберите Strata, чтобы проверить доступные загрузки.",
            ),
            "cache" if i.upstream.runtime.is_none() => tr(
                "Strata catalogue unavailable. Showing the last saved list.",
                "Каталог Strata недоступен. Показан последний сохранённый список.",
            ),
            "cache" | "none" => tr(
                "Strata's online feed is unavailable. Showing this installation's catalogue.",
                "Сетевой каталог Strata недоступен. Показан каталог установленной версии.",
            ),
            _ => "",
        };
        w.set_catalogue_note(note.into());
    });
    let query = w.get_model_search().trim().to_lowercase();
    rows.retain(|r| {
        r.job != 0
            || ((!w.get_models_installed_only() || r.installed)
                && (query.is_empty()
                    || format!("{} {}", r.title, r.detail)
                        .to_lowercase()
                        .contains(&query)))
    });
    rows.sort_by_key(|r| r.group);
    let mut previous = None;
    let mut actions = Vec::new();
    let visible: Vec<_> = rows
        .into_iter()
        .map(|r| {
            let enabled = !matches!(r.action, Action::None) && (!r.active || !r.button.is_empty());
            let button = if !r.button.is_empty() {
                r.button
            } else if r.active {
                tr("In use", "Используется").into()
            } else if r.installed {
                tr("Use", "Использовать").into()
            } else {
                tr("Download model", "Скачать модель").into()
            };
            actions.push(if enabled { r.action } else { Action::None });
            let section = if previous.replace(r.group) == Some(r.group) {
                ""
            } else {
                match r.group {
                    0 => tr("On this PC", "На этом ПК"),
                    1 => tr("Model servers", "Серверы моделей"),
                    2 => tr("Available to download", "Доступно для загрузки"),
                    _ => tr("Strata catalogue", "Каталог Strata"),
                }
            };
            CatalogueRow {
                title: r.title.into(),
                detail: r.detail.into(),
                active: r.active,
                enabled,
                installed: r.installed,
                action: button.into(),
                job: r.job,
                section: section.into(),
            }
        })
        .collect();
    INVENTORY.with_borrow_mut(|i| i.actions = actions);
    w.set_catalogue_rows(ModelRc::new(VecModel::from(visible)));
}

pub(super) fn wire(w: &SettingsWindow, cfg: &SharedConfig) {
    let weak = w.as_weak();
    let shared = cfg.clone();
    w.on_catalogue_state_changed(move || {
        if let Some(w) = weak.upgrade() {
            render(&w, &shared.read());
        }
    });
    let weak = w.as_weak();
    let shared = cfg.clone();
    w.on_catalogue_row_use(move |index| {
        let Some(w) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let Some(action) = INVENTORY.with_borrow(|i| i.actions.get(index).cloned()) else {
            return;
        };
        if w.get_strata_busy()
            || w.get_local_ai_installing()
            || w.get_quality_downloading()
            || w.get_model_switching()
        {
            return;
        }
        match action {
            Action::None => {}
            Action::Engine => w.invoke_install_local_ai_clicked(),
            Action::Bootstrap => w.invoke_strata_install_clicked(),
            Action::Vision => w.invoke_download_vision12b_clicked(),
            Action::Profile(model, false) => w.invoke_download_model_clicked(model.index()),
            Action::Profile(model, true) => {
                if w.get_ai_provider_index() == 1 && w.get_managed_local_server() {
                    w.invoke_model_profile_changed(model.index());
                } else {
                    w.invoke_builtin_model_use(model.index());
                }
            }
            Action::Config(f) if f.usable() => {
                INVENTORY.with_borrow_mut(|i| i.activating = Some(f));
                w.invoke_local_engine_activate(1);
                if !w.get_strata_busy() {
                    finish_activation();
                }
            }
            Action::Config(_) => w.invoke_found_models_search(),
            Action::File(path) => {
                if local_ai::valid_custom_gguf_path(&path.to_string_lossy()).is_none() {
                    w.invoke_found_models_search();
                    return;
                }
                let choice = local_ai::ManagedLlamaChoice::for_custom(
                    path,
                    local_ai::LocalContextPreset::from_config(&shared.read().ai_local_context),
                );
                *super::PENDING_BUILTIN_CHOICE
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(choice);
                w.invoke_local_engine_activate(0);
            }
            Action::Server { address, id, cloud } => {
                super::super::settings_ai::open_discovered_server(
                    &w,
                    &shared.read(),
                    cloud,
                    &address,
                    &id,
                );
                w.invoke_server_request(false);
            }
            Action::Variant(dir, variant) => {
                set_installing(Some((dir, variant)));
                w.invoke_strata_install_clicked();
                if !w.get_strata_busy() {
                    set_installing(None);
                }
            }
        }
    });
}
