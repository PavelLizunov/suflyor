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
    draft: Option<ServerList>,
    list_ticket: u64,
    applied_request: Option<u64>,
    actions: Vec<Action>,
    applied_server: Option<ServerList>,
    installing: Option<(PathBuf, StrataVariant)>,
    activating: Option<FoundStrata>,
}

struct ServerList {
    address: String,
    cloud: bool,
    // Some(empty) is an authoritative empty response. None is unconfirmed.
    ids: Option<Vec<String>>,
    ticket: u64,
}

impl Inventory {
    fn publish_server_list(&mut self, list: ServerList, applied: bool) {
        let (slot, other) = if applied {
            (&mut self.applied_server, &mut self.draft)
        } else {
            (&mut self.draft, &mut self.applied_server)
        };
        if let Some(previous) = other
            .as_ref()
            .filter(|v| v.address == list.address && v.cloud == list.cloud)
        {
            if previous.ticket > list.ticket {
                return;
            }
            *other = None;
        }
        *slot = Some(list);
    }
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
        i.list_ticket += 1;
        if address.is_empty() {
            i.draft = None;
        } else {
            if selected_server(cfg)
                .is_some_and(|(applied, is_cloud, _)| applied == address && is_cloud == cloud)
            {
                // A newer explicit list of this source also supersedes the
                // background GET if the draft is closed before it returns.
                i.applied_request = None;
            }
            i.publish_server_list(
                ServerList {
                    address: address.to_owned(),
                    cloud,
                    ids: Some(ids.to_vec()),
                    ticket: i.list_ticket,
                },
                false,
            );
        }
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

pub(super) fn begin_applied_list(win: &SettingsWindow, cfg: &Config) -> u64 {
    let ticket = INVENTORY.with_borrow_mut(|i| {
        i.applied_server = None;
        i.list_ticket += 1;
        i.applied_request = Some(i.list_ticket);
        i.list_ticket
    });
    render(win, cfg);
    ticket
}

pub(super) fn set_applied_server(
    win: &SettingsWindow,
    cfg: &Config,
    address: String,
    cloud: bool,
    ids: Option<Vec<String>>,
    ticket: u64,
) {
    INVENTORY.with_borrow_mut(|i| {
        if i.applied_request != Some(ticket) {
            return;
        }
        i.applied_request = None;
        i.publish_server_list(
            ServerList {
                address,
                cloud,
                ids,
                ticket,
            },
            true,
        )
    });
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

fn selected_server(cfg: &Config) -> Option<(String, bool, &str)> {
    let (base, cloud, model) = match cfg.ai_provider.as_str() {
        "local"
            if !local_ai::is_managed_llama_endpoint(&cfg.ai_local_base_url)
                && !local_ai::is_managed_strata_endpoint(&cfg.ai_local_base_url) =>
        {
            (&cfg.ai_local_base_url, false, &cfg.ai_local_model)
        }
        "cloud" if !cfg.has_factory_bridge_example() => (&cfg.ai_base_url, true, &cfg.ai_model),
        _ => return None,
    };
    let address = overlay_backend::ai::normalize_compatible_base_url(base).ok()?;
    (!model.trim().is_empty()).then_some((address, cloud, model.as_str()))
}

fn server_rows(
    cfg: &Config,
    running: &[local_ai::RunningServer],
    inventory: &Inventory,
) -> Vec<Row> {
    let ru = cfg.ui_is_ru();
    let tr = |en, russian| if ru { russian } else { en };
    let mut lists = std::collections::BTreeMap::new();
    for server in running {
        let label = if server.name.is_empty() {
            tr("Server", "Сервер")
        } else {
            &server.name
        };
        let label = format!("{} · {} {}", label, tr("port", "порт"), server.port);
        lists.insert(
            (server.base_url.clone(), false),
            (Some(server.models.as_slice()), label),
        );
    }
    let source_label = |address: &str, cloud: bool| {
        let label = if cloud {
            tr("Cloud bridge", "Облачный мост")
        } else {
            tr("Server", "Сервер")
        };
        format!("{} · {}", label, super::now_endpoint_authority(address))
    };
    let selected = selected_server(cfg);
    let applied = inventory.applied_server.iter().filter(|list| {
        selected
            .as_ref()
            .is_some_and(|(address, cloud, _)| list.address == *address && list.cloud == *cloud)
    });
    for list in applied.chain(&inventory.draft) {
        let source = (list.address.clone(), list.cloud);
        let label = lists.get(&source).map_or_else(
            || source_label(&list.address, list.cloud),
            |(_, label)| label.clone(),
        );
        lists.insert(source, (list.ids.as_deref(), label));
    }

    if let Some((address, cloud, _)) = &selected {
        lists
            .entry((address.clone(), *cloud))
            .or_insert_with(|| (None, source_label(address, *cloud)));
    }
    let mut rows = Vec::new();
    for ((address, cloud), (listing, detail)) in lists {
        let selected_id = selected
            .as_ref()
            .filter(|(a, c, _)| a == &address && *c == cloud)
            .map(|(_, _, id)| *id);
        let mut seen = std::collections::HashSet::new();
        for id in listing.unwrap_or_default().iter().map(String::as_str) {
            if id.trim().is_empty() || !seen.insert(id) {
                continue;
            }
            let mut row = Row::new(
                id,
                detail.clone(),
                true,
                Action::Server {
                    address: address.clone(),
                    id: id.to_owned(),
                    cloud,
                },
            );
            row.active = Some(id) == selected_id;
            row.group = 1;
            if !row.active {
                row.button = tr("Connect", "Подключить").into();
            }
            rows.push(row);
        }
        if let Some(id) = selected_id.filter(|id| !seen.contains(id)) {
            let state = if listing.is_some() {
                tr(
                    "Saved model · absent from server list",
                    "Сохранённая модель · отсутствует в списке сервера",
                )
            } else {
                tr(
                    "Saved model · server list unconfirmed",
                    "Сохранённая модель · список сервера не подтверждён",
                )
            };
            let mut row = Row::new(id, format!("{detail} · {state}"), true, Action::None);
            row.active = true;
            row.group = 1;
            row.button = tr("Selected", "Выбрана").into();
            rows.push(row);
        }
    }
    rows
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
        rows.extend(server_rows(cfg, &listed_servers(), i));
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
    let unavailable = rows.iter().filter(|row| row.group == 3).count();
    w.set_unavailable_model_count(unavailable as i32);
    rows.retain(|r| {
        r.job != 0
            || ((r.group != 3 || !query.is_empty() || w.get_show_unavailable_models())
                && (!w.get_models_installed_only() || r.installed)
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
    // Multiple Slint property notifications can arrive during one config update.
    // Read the final snapshot on the next event-loop turn after callers release their locks.
    let scheduled = std::rc::Rc::new(std::cell::Cell::new(false));
    w.on_catalogue_state_changed(move || {
        if scheduled.replace(true) {
            return;
        }
        let scheduled = scheduled.clone();
        let weak = weak.clone();
        let shared = shared.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            scheduled.set(false);
            if let Some(w) = weak.upgrade() {
                render(&w, &shared.read());
            }
        });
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

#[cfg(test)]
mod server_catalogue_tests {
    use super::*;

    #[test]
    fn applied_manual_id_survives_unavailable_changed_and_empty_lists() {
        let address = "http://127.0.0.1:10081/v1";
        let cfg = Config {
            ai_provider: "local".into(),
            ai_local_base_url: address.into(),
            ai_local_model: "manual-id".into(),
            ui_language: "en".into(),
            ..Config::defaults()
        };
        let mut inventory = Inventory::default();
        let list = |ids: Option<Vec<&str>>, ticket| ServerList {
            address: address.into(),
            cloud: false,
            ids: ids.map(|v| v.into_iter().map(str::to_owned).collect()),
            ticket,
        };
        let displayed = |inventory: &Inventory| {
            server_rows(&cfg, &[], inventory)
                .into_iter()
                .map(|row| (row.title, row.detail, row.active))
                .collect::<Vec<_>>()
        };
        let initial = displayed(&inventory);
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].0, "manual-id");
        assert!(initial[0].1.contains("unconfirmed") && initial[0].2);
        inventory.publish_server_list(list(None, 1), true);
        assert_eq!(displayed(&inventory), initial);
        inventory.publish_server_list(list(Some(vec!["stale"]), 2), true);
        inventory.publish_server_list(list(Some(vec!["fresh"]), 3), false);
        let changed = displayed(&inventory);
        assert_eq!(changed.len(), 2);
        assert_eq!(changed[0].0, "fresh");
        assert!(changed[1].1.contains("absent") && changed[1].2);
        inventory.publish_server_list(list(Some(Vec::new()), 4), false);
        inventory.publish_server_list(list(Some(vec!["older-request"]), 2), true);
        assert_eq!(displayed(&inventory).len(), 1);
        inventory.draft = None;
        assert_eq!(displayed(&inventory), initial);
        inventory.publish_server_list(list(Some(vec!["manual-id"]), 5), true);
        let verified = displayed(&inventory);
        assert_eq!(verified.len(), 1);
        assert!(verified[0].2 && !verified[0].1.contains("Saved model"));
    }
}

#[cfg(all(test, not(feature = "remote-ui")))]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    #[allow(clippy::expect_used)]
    fn offline_variants_are_searchable_and_filters_keep_active_jobs() {
        i_slint_backend_testing::init_no_event_loop();
        let win = SettingsWindow::new().expect("create Settings");
        let cfg = Config {
            ui_language: "en".into(),
            ..Config::defaults()
        };
        set_upstream(
            &win,
            &cfg,
            StrataCatalogue {
                feed: "release".into(),
                rows: vec![StrataVariant {
                    id: "fixture-small".into(),
                    title: "Catalogue fixture".into(),
                    family: "fixture".into(),
                    model: "small".into(),
                    gb: 1.0,
                    fit: String::new(),
                    compatible: false,
                    recommended: false,
                    hub_files: Vec::new(),
                }],
                runtime: None,
            },
        );
        let visible = || {
            win.get_catalogue_rows()
                .iter()
                .any(|row| row.title.contains("Catalogue fixture") && !row.enabled)
        };
        assert_eq!(win.get_unavailable_model_count(), 1);
        assert!(!visible());
        win.set_show_unavailable_models(true);
        render(&win, &cfg);
        assert!(visible());
        win.set_show_unavailable_models(false);
        win.set_model_search("fixture".into());
        render(&win, &cfg);
        assert!(visible());
        win.set_models_installed_only(true);
        win.set_local_ai_installing(true);
        render(&win, &cfg);
        assert!(!visible());
        assert!(win.get_catalogue_rows().iter().any(|row| row.job == 1));
    }
}
