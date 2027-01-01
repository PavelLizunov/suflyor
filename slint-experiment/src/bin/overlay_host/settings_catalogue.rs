//! The native Settings catalogue. Discovery supplies identities and paths.
//! A filtered row retains its original action and exact connection identity.
use super::{discovery_incomplete, listed_auth_servers, listed_servers, SettingsWindow};
use crate::settings_controller::{MODEL_ENGINE_SETUP, MODEL_OVERVIEW, MODEL_PICKER};
use crate::ui::CatalogueRow;
use local_ai::catalog::{self as catalog, EngineId, FitGrade, Goal, SwitchErrorKind};
use overlay_backend::config::{Config, SharedConfig};
use overlay_backend::local_ai::{
    self, DiskModels, FoundStrata, ManagedModel, StrataCatalogue, StrataVariant,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

#[derive(Clone)]
enum Action {
    Catalog(Pick),
    Engine,
    Setup,
    Bootstrap,
    CheckStrata,
    Profile(ManagedModel, bool),
    Vision,
    File(PathBuf),
    Config(FoundStrata),
    Server {
        address: String,
        id: String,
        cloud: bool,
    },
    AuthServer {
        address: String,
        id: String,
    },
    Variant(PathBuf, StrataVariant),
    None,
}

#[derive(Default)]
struct Inventory {
    disk: DiskModels,
    engines: Vec<EngineRow>,
    job: Option<Pick>,
    chosen_runtimes: Vec<PathBuf>,
    upstream: StrataCatalogue,
    draft: Option<ServerList>,
    list_ticket: u64,
    applied_request: Option<u64>,
    actions: Vec<Action>,
    applied_server: Option<ServerList>,
    installing: Option<(PathBuf, StrataVariant)>,
    activating: Option<FoundStrata>,
    quarantine: catalog::basalt_setup::Quarantine,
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

pub(super) fn set_disk(
    win: &SettingsWindow,
    cfg: &Config,
    disk: DiskModels,
    engines: Vec<EngineRow>,
    quarantine: catalog::basalt_setup::Quarantine,
) {
    INVENTORY.with_borrow_mut(|i| {
        i.disk = disk;
        i.engines = engines;
        if i.quarantine != quarantine {
            win.set_basalt_quarantine_pending(false);
        }
        i.quarantine = quarantine;
    });
    render(win, cfg);
}

fn format_quarantine_size(bytes: u64, ru: bool) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes >= 100_000_000 {
        format!("{:.1} {}", bytes as f64 / 1e9, if ru { "ГБ" } else { "GB" })
    } else {
        format!(
            "{:.1} {}",
            (bytes as f64 / 1e6).max(0.1),
            if ru { "МБ" } else { "MB" }
        )
    }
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
            group: if installed { 1 } else { 2 },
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
            if !local_ai::is_managed_llama_config(cfg)
                && !local_ai::is_managed_strata_config(cfg)
                && !local_ai::catalog::desktop::selected(cfg) =>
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
    auth_servers: &[local_ai::AuthRequiredServer],
    inventory: &Inventory,
) -> Vec<Row> {
    let ru = cfg.ui_is_ru();
    let tr = |en, russian| if ru { russian } else { en };
    let mut lists = std::collections::BTreeMap::new();
    for server in running {
        let label = if server.name.is_empty() {
            tr("Compatible server", "Совместимый сервер")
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
    let mut listed = std::collections::HashSet::new();
    for ((address, cloud), (listing, detail)) in lists {
        if !cloud {
            listed.insert(address.clone());
        }
        let selected_id = selected
            .as_ref()
            .filter(|(a, c, _)| a == &address && *c == cloud)
            .map(|(_, _, id)| *id);
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<_> = listing
            .unwrap_or_default()
            .iter()
            .map(String::as_str)
            .take(local_ai::MAX_MODELS_PER_SERVER)
            .filter(|id| !id.trim().is_empty() && seen.insert(*id))
            .collect();
        // One choice per connection. Only the connection editor presents all
        // its advertised IDs. A saved manual ID must survive an empty list.
        let locked =
            !cloud && listing.is_none() && auth_servers.iter().any(|a| a.base_url == address);
        let saved = selected_id.map(local_ai::safe_model_display_name);
        let (title, subtitle) = match (selected_id, ids.as_slice()) {
            (Some(id), _) if !seen.contains(id) => {
                let state = if locked {
                    tr("API key required", "Нужен ключ доступа")
                } else if listing.is_some() {
                    tr(
                        "Saved model absent from list",
                        "Сохранённой модели нет в списке",
                    )
                } else {
                    tr("Server list unconfirmed", "Список сервера не подтверждён")
                };
                (
                    local_ai::safe_model_display_name(id),
                    format!("{detail} · {state}"),
                )
            }
            (_, [only]) => (local_ai::safe_model_display_name(only), detail),
            (_, _) => {
                let count = if ru {
                    format!("Моделей в списке: {}", ids.len())
                } else {
                    format!("Models listed: {}", ids.len())
                };
                let subtitle = saved.map_or(count.clone(), |name| format!("{name} · {count}"));
                (detail, subtitle)
            }
        };
        let id = selected_id
            .or(match ids.as_slice() {
                [only] => Some(*only),
                _ => None,
            })
            .unwrap_or_default()
            .to_owned();
        let action = if locked {
            Action::AuthServer { address, id }
        } else {
            Action::Server { address, id, cloud }
        };
        let mut row = Row::new(title, subtitle, false, action);
        row.active = selected_id.is_some();
        row.group = 0;
        row.button = if locked {
            tr("Enter key", "Указать ключ")
        } else if row.active {
            tr("Connection settings", "Подключение")
        } else {
            tr("Choose", "Выбрать")
        }
        .into();
        rows.push(row);
    }
    for auth in auth_servers {
        if !super::recognized_server(auth, cfg) || !listed.insert(auth.base_url.clone()) {
            continue;
        }
        let label = if auth.name.is_empty() {
            tr("Saved server", "Сохранённый сервер")
        } else {
            &auth.name
        };
        let mut row = Row::new(
            format!("{} · {} {}", label, tr("port", "порт"), auth.port),
            tr("Server requires an API key", "Сервер требует ключ доступа"),
            false,
            Action::AuthServer {
                address: auth.base_url.clone(),
                id: String::new(),
            },
        );
        row.group = 0;
        row.button = tr("Enter key", "Указать ключ").into();
        rows.push(row);
    }
    rows
}

#[derive(Clone, PartialEq)]
struct Pick {
    id: String,
    file: Option<PathBuf>,
    download: bool,
}
pub(super) struct EngineRow {
    pick: Pick,
    engine: EngineId,
    title: String,
    compatible: bool,
    installed: bool,
    bytes: u64,
    port: Option<u16>,
    missing_bytes: u64,
}

pub(super) fn discover(root: &Path, library: &Path) -> Vec<EngineRow> {
    let Some(cat) = catalog::active_catalog() else {
        return Vec::new();
    };
    let hw = catalog::HardwareProfile::detect(root);
    let files = catalog::basalt_setup::user_packs(root, library);
    let mut result = Vec::new();
    for rec in cat.recommend(&hw, Goal::FastLive) {
        let Some(recipe) = cat.recipe(&rec.recipe_id) else {
            continue;
        };
        let port = cat.engine(rec.engine).and_then(|e| e.default_port);
        let compatible =
            rec.eligibility.is_runnable() && rec.eligibility.fit.grade != FitGrade::Unlikely;
        let make = |file: Option<PathBuf>, installed: bool, download: bool| EngineRow {
            title: file
                .as_ref()
                .and_then(|f| f.file_stem())
                .map_or_else(|| rec.title.clone(), |n| n.to_string_lossy().into_owned()),
            pick: Pick {
                id: rec.recipe_id.clone(),
                file,
                download,
            },
            engine: rec.engine,
            compatible,
            installed,
            bytes: rec.download_bytes,
            port,
            missing_bytes: if download {
                catalog::basalt_setup::space_needed(root, recipe, false)
                    .saturating_sub(hw.disk_available.unwrap_or(u64::MAX))
            } else {
                0
            },
        };
        match rec.engine {
            EngineId::Basalt => {
                for file in files
                    .iter()
                    .filter(|p| catalog::basalt_setup::pack_recipe(p) == Some(&recipe.id))
                {
                    result.push(make(Some(file.clone()), true, false));
                }
                let path = catalog::basalt_setup::managed_pack(root, recipe);
                let present = path.metadata().is_ok_and(|m| m.len() == rec.download_bytes);
                result.push(make(None, present, !present));
            }
            EngineId::Plinth | EngineId::Maya => result.push(make(None, false, false)),
            EngineId::PolyStrata => {
                let present = catalog::polystrata_binary_path(root).is_file()
                    && root.join("polystrata/models").join(&recipe.id).is_dir();
                result.push(make(None, present, false));
            }
            EngineId::Strata if recipe.status == catalog::RecipeStatus::Preview => {
                result.push(make(None, false, false))
            }
            _ => {}
        }
    }
    result
}

impl EngineRow {
    fn row(&self, cfg: &Config, job: Option<&Pick>) -> Row {
        let tr = |en, ru| if cfg.ui_is_ru() { ru } else { en };
        let mut r = Row::new(
            &self.title,
            "",
            self.installed,
            Action::Catalog(self.pick.clone()),
        );
        r.active = cfg.ai_provider == "local"
            && cfg.ai_local_recipe.as_ref() == Some(&self.pick.id)
            && (self.engine != EngineId::Basalt
                || self.pick.file.as_deref().unwrap_or_else(|| Path::new(""))
                    == Path::new(&cfg.ai_local_basalt_file));
        r.job = i32::from(job == Some(&self.pick));
        let external = matches!(self.engine, EngineId::Maya | EngineId::Plinth);
        let manual =
            matches!(self.engine, EngineId::PolyStrata | EngineId::Strata) && !self.installed;
        if external {
            // This is a connection template on every machine. It never
            // offers a download, regardless of the hardware recommendation.
            r.group = 4;
            r.title = r
                .title
                .replace(" (external)", "")
                .replace(" external)", ")");
            r.detail = format!(
                "{} {}",
                tr(
                    "Start the server first · port",
                    "Сначала запустите сервер · порт"
                ),
                self.port.unwrap_or_default()
            );
            r.button = tr("Connect", "Подключить").into();
        } else if !self.compatible || manual {
            r.group = 3;
            r.detail = if manual {
                tr(
                    "Requires a separate installation",
                    "Нужна отдельная установка",
                )
            } else if self.engine == EngineId::Basalt {
                tr(
                    "Requires Blackwell, 15 GB VRAM and 32 GB RAM",
                    "Нужна Blackwell, 15 ГБ видеопамяти и 32 ГБ ОЗУ",
                )
            } else {
                tr("Hardware requirements not met", "Оборудование не подходит")
            }
            .into();
            r.action = Action::None;
            r.button = tr("Unavailable", "Недоступно").into();
        } else if self.pick.download {
            if self.missing_bytes > 0 {
                r.detail = format!(
                    "{} {:.1} {}",
                    tr("Free another", "Освободите ещё"),
                    self.missing_bytes.div_ceil(100_000_000) as f64 / 10.,
                    tr("GB", "ГБ")
                );
                r.action = Action::None;
                r.button = tr("Low disk space", "Мало места").into();
                return r;
            }
            let note = if self.pick.id.contains("swift") {
                tr("Short reasoning", "Короткие рассуждения")
            } else {
                tr(
                    "Reasoning off for live hints",
                    "Без рассуждений для подсказок",
                )
            };
            r.detail = format!(
                "{:.1} {} · {} · CUDA 13",
                self.bytes as f64 / 1e9,
                tr("GB", "ГБ"),
                note
            );
        } else {
            r.detail = format!(
                "{} · {}",
                self.engine.display_name(),
                tr(
                    "8K context · test before switching",
                    "Контекст 8K · проверка перед выбором"
                )
            );
            r.button = tr("Start", "Запустить").into();
        }
        if r.active && !self.pick.download {
            r.detail = format!("{} · {}", r.detail, tr("Selected", "Выбрана"));
        }
        r
    }
}

fn start_job(
    w: &SettingsWindow,
    shared: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    overlay: &slint::Weak<super::OverlayBarWindow>,
    pick: Pick,
) {
    let (busy, cancel) = {
        let s = state.lock().unwrap_or_else(|p| p.into_inner());
        (s.local_ai_busy.clone(), s.local_ai_cancel.clone())
    };
    let Some(guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire(busy) else {
        return;
    };
    let initial = shared.read().clone();
    let ru = initial.ui_is_ru();
    let tr = move |en: &'static str, russian: &'static str| if ru { russian } else { en };
    if initial.deep_lock && !pick.download {
        w.set_local_choice_status(overlay_backend::deep_lock::lifecycle_guard_notice(ru).into());
        return;
    }
    cancel.store(false, std::sync::atomic::Ordering::Release);
    INVENTORY.with_borrow_mut(|i| i.job = Some(pick.clone()));
    w.set_local_choice_status("".into());
    w.set_local_ai_installing(true);
    w.set_local_ai_progress(0.);
    w.set_local_ai_status(
        if pick.download {
            tr("Preparing Basalt…", "Подготовка Basalt…")
        } else {
            tr("Waiting for an answer…", "Ждём ответ модели…")
        }
        .into(),
    );
    render(w, &initial);
    let weak = w.as_weak();
    let shared = shared.clone();
    let overlay = overlay.clone();
    std::thread::spawn(move || {
        let root = local_ai::default_root();
        let progress = |step| {
            if let local_ai::Progress::Bytes { label, done, total } = step {
                let weak = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        let phase = if label == "SHA-256" {
                            tr("Verifying", "Проверка")
                        } else {
                            tr("Downloading", "Загрузка")
                        };
                        w.set_local_ai_status(
                            format!(
                                "{phase} · {:.1} / {:.1} {}",
                                done as f64 / 1e9,
                                total as f64 / 1e9,
                                tr("GB", "ГБ")
                            )
                            .into(),
                        );
                        w.set_local_ai_progress(done as f32 / total.max(1) as f32);
                    }
                });
            }
        };
        let setup = if pick.download
            || (pick.id.starts_with("basalt-")
                && (!catalog::basalt_binary_path(&root).is_file()
                    || !catalog::basalt_venv_python(&root).is_file()))
        {
            catalog::active_catalog()
                .ok_or_else(|| anyhow::anyhow!("missing catalog"))
                .and_then(|cat| {
                    catalog::basalt_setup::install(
                        &cat,
                        &pick.id,
                        &root,
                        &cancel,
                        &progress,
                        !pick.download,
                    )
                })
        } else {
            Ok(())
        };
        let msg = match setup {
            Err(_) if cancel.load(std::sync::atomic::Ordering::Acquire) => {
                tr("Cancelled", "Отменено").to_string()
            }
            Err(e) if e.to_string().contains("uv") => tr(
                "Check your connection and CUDA 13 installation, then retry.",
                "Проверьте интернет и установку CUDA 13, затем повторите.",
            )
            .into(),
            Err(e) => super::local_ai_stop_copy(&e, ru, ("Скачать модель", "Download model")),
            Ok(()) if pick.download => tr(
                "Downloaded. Select Start under On this PC to test the model.",
                "Модель скачана. Для проверки откройте «На этом ПК» и нажмите «Запустить».",
            )
            .into(),
            Ok(()) => match catalog::desktop::run(
                &shared,
                &initial,
                &pick.id,
                pick.file,
                cancel,
                catalog::desktop::Operation::Select,
            ) {
                Ok(()) => tr(
                    "Model answered and is now selected.",
                    "Модель ответила и выбрана для подсказок.",
                )
                .into(),
                Err(e) => if matches!(e.rollback, catalog::RollbackOutcome::Failed(_)) {
                    tr(
                        "Could not restore the previous model. Start it again.",
                        "Не удалось восстановить прежнюю модель. Запустите её снова.",
                    )
                } else {
                    match e.kind {
                        SwitchErrorKind::Cancelled => tr("Cancelled", "Отменено"),
                        SwitchErrorKind::NotInstalled { .. } => tr(
                            "Model missing or damaged. Check the file.",
                            "Файл модели отсутствует или повреждён. Проверьте его.",
                        ),
                        SwitchErrorKind::InsufficientMemory => tr(
                            "Free up RAM or GPU memory and retry.",
                            "Освободите оперативную или видеопамять и повторите.",
                        ),
                        SwitchErrorKind::PortBusyByForeignProcess { .. } => tr(
                            "Port in use. Close the other server or connect to it.",
                            "Порт занят. Закройте другой сервер или подключитесь к нему.",
                        ),
                        SwitchErrorKind::ConfigSaveFailed => tr(
                            "Settings changed or could not be saved. Retry.",
                            "Настройки изменились или не сохранились. Повторите.",
                        ),
                        _ => tr(
                            "No confirmed answer. Check the server and model.",
                            "Ответ не получен. Проверьте сервер и модель.",
                        ),
                    }
                }
                .into(),
            },
        };
        let _ = slint::invoke_from_event_loop(move || {
            drop(guard);
            INVENTORY.with_borrow_mut(|i| i.job = None);
            if let Some(w) = weak.upgrade() {
                w.set_local_ai_installing(false);
                w.set_local_ai_progress(0.);
                w.set_local_ai_status("".into());
                super::super::populate_token_status(&w, &shared);
                w.set_local_choice_status(msg.into());
                render(&w, &shared.read());
                w.invoke_found_models_search();
            }
            if let Some(o) = overlay.upgrade() {
                o.set_active_stack(super::active_stack_label(&shared.read()).into());
            }
        });
    });
}

const CHECK_STRATA_JOB: i32 = 5;

fn check_strata(
    w: &SettingsWindow,
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
) {
    use std::sync::atomic::Ordering;
    let Some(guard) = super::try_local_operation(state) else {
        return;
    };
    let ru = cfg.read().ui_is_ru();
    let cancel = super::reset_local_cancel(state);
    w.set_local_strata_job(CHECK_STRATA_JOB);
    w.set_strata_busy(true);
    w.set_strata_status(super::preparing_copy(ru));
    let weak = w.as_weak();
    let shared = cfg.clone();
    std::thread::spawn(move || {
        let _guard = guard;
        let root = local_ai::default_root();
        let on = super::strata_progress(weak.clone(), ru);
        let result = local_ai::prepare_strata_catalogue(&root, &cancel, &on)
            .map(|dir| local_ai::strata_catalogue_cancellable(&root, Some(&dir), true, &cancel));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            let tr = |en, russian| if ru { russian } else { en };
            w.set_strata_busy(false);
            w.set_local_strata_job(-1);
            let message = if cancel.load(Ordering::Acquire) {
                tr("Check cancelled.", "Проверка отменена.").to_string()
            } else {
                match result {
                    Ok(list) if list.runtime.is_some() => {
                        let count = list.rows.iter().filter(|v| v.compatible).count();
                        // Invalidate outstanding discovery before publishing the verified list.
                        w.invoke_found_models_search();
                        set_upstream(&w, &shared.read(), list);
                        format!("{} {count}", tr("Compatible Strata models:", "Подходящих моделей Strata:"))
                    }
                    Err(e) if e.to_string().contains("not enough free disk space") =>
                        tr("Free up disk space and retry the check.", "Освободите место на диске и повторите проверку.").to_string(),
                    _ => tr("Could not check Strata models. Check your connection and try again.",
                            "Не удалось проверить модели Strata. Проверьте подключение и повторите попытку.").to_string(),
                }
            };
            w.set_strata_status(message.into());
        });
    });
}

pub(super) fn render(w: &SettingsWindow, cfg: &Config) {
    let ru = cfg.ui_is_ru();
    let tr = |en, russian| if ru { russian } else { en };
    let is_local = cfg.ai_provider == "local";
    let managed = is_local && local_ai::is_managed_llama_config(cfg);
    let page = w.get_model_source_page();
    let picker = page == MODEL_PICKER || (page == MODEL_OVERVIEW && w.get_now_state() == 4);
    let disk = page == 0;
    let downloads = page == 3;
    let mut rows = Vec::new();
    let (catalog_busy, quarantined_bytes) = INVENTORY.with_borrow(|i| {
        for item in &i.engines {
            if disk
                || downloads
                || page == 4
                || (picker && item.installed)
                || i.job.as_ref() == Some(&item.pick)
            {
                rows.push(item.row(cfg, i.job.as_ref()))
            }
        }
        (i.job.is_some(), i.quarantine.bytes())
    });
    w.set_basalt_quarantine_size(format_quarantine_size(quarantined_bytes, ru).into());
    if !w.get_llama_installed() || (w.get_local_ai_installing() && !catalog_busy) {
        let mut row = Row::new(
            tr("Gemma 4 12B", "Gemma 4 12B"),
            tr(
                "Includes the built-in engine · about 7 GB",
                "Вместе со встроенным движком · около 7 ГБ",
            ),
            false,
            Action::Engine,
        );
        row.job = i32::from(w.get_local_ai_installing() && !catalog_busy);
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
    if (w.get_llama_installed() && w.get_quality_model_present() && !w.get_quality_vision_present())
        || w.get_vision12b_downloading()
    {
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
        let checking = w.get_strata_busy() && w.get_local_strata_job() == CHECK_STRATA_JOB;
        if checking || (downloads && i.upstream.runtime.is_none() && !i.upstream.rows.is_empty()) {
            let mut row = Row::new(
                tr("Check Strata models", "Проверка моделей Strata"),
                tr("Install Strata tools to check compatibility. No models will be downloaded.",
                   "Установить инструменты Strata для проверки совместимости. Сами модели не скачаются."),
                false, Action::CheckStrata);
            row.button = tr("Check compatibility", "Проверить").into();
            if checking { row.job = 4; }
            rows.insert(0, row);
        }
        let show_bootstrap = !w.get_strata_installed()
            || (w.get_strata_busy() && w.get_local_strata_job() == 0 && i.installing.is_none());
        if show_bootstrap {
            let mut row = Row::new(
                "Inkling 2 Mini",
                tr("Includes the Strata engine", "Вместе с движком Strata"),
                false,
                Action::Bootstrap,
            );
            if !w.get_strata_hardware_fits() {
                row.group = 3;
                row.action = Action::None;
                row.button = tr("Unavailable", "Недоступно").into();
            }
            if w.get_strata_busy() && w.get_local_strata_job() == 0 && i.installing.is_none() {
                row.job = 4;
            }
            rows.push(row);
        }
        if disk {
            let running = listed_servers();
            let conflict_index = local_ai::RunningModelIndex::new(&running);
            let chosen = PathBuf::from(&cfg.ai_local_custom_gguf);
            for path in &i.disk.ggufs {
                let title = path.file_name().unwrap_or_default().to_string_lossy();
                let library = &i.disk.library;
                let relative = path
                    .parent()
                    .and_then(|dir| dir.strip_prefix(library).ok())
                    .filter(|p| !p.as_os_str().is_empty());
                let mut detail = relative.map_or_else(
                    || "GGUF · llama.cpp".to_owned(),
                    |p| format!("GGUF · {}", p.display()),
                );
                if let Some(conflict) = conflict_index.find_conflict(path) {
                    detail.push_str(&if ru {
                        format!(
                            " · возможно, уже загружена на сервере (порт {}) — запуск загрузит копию в память",
                            conflict.port
                        )
                    } else {
                        format!(
                            " · may already be loaded on server (port {}) — starting loads a second copy",
                            conflict.port
                        )
                    });
                }
                let mut row = Row::new(title, detail, true, Action::File(path.clone()));
                row.active = managed && path == &chosen;
                if !w.get_llama_installed() {
                    row.group = 6;
                    row.action = Action::Setup;
                    row.button = tr("What to install?", "Что установить?").into();
                }
                rows.push(row);
            }
        }
        for f in &i.disk.configs {
            if !(disk || picker || i.activating.as_ref() == Some(f)) {
                continue;
            }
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
        if page == 4 {
            rows.extend(server_rows(cfg, &listed_servers(), &listed_auth_servers(cfg), i));
        }
        let mut variants: Vec<_> = if downloads {
            i.upstream.rows.iter().map(|v| (i.upstream.runtime.as_ref(), v)).collect()
        } else {
            Vec::new()
        };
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
            match if runtime.is_some() { v.fit.as_str() } else { "" } {
                "fits" => detail.push_str(tr(" · fits this PC", " · подходит для этого ПК")),
                "may run slower" => {
                    detail.push_str(tr(" · may run slower", " · может работать медленнее"))
                }
                _ => {}
            }
            let mut row = Row::new(format!("{} · {}", v.title, v.model), detail, false, action);
            if runtime.is_none() {
                row.group = 5;
                row.button = tr("Unchecked", "Не проверено").into();
            } else if matches!(row.action, Action::None) {
                row.group = 3;
                row.button = tr("Unavailable", "Недоступно").into();
            }
            if job {
                row.job = 4;
            }
            rows.push(row);
        }
        let note = match page {
            4 if discovery_incomplete() => tr(
                "Some servers may be missing. You can enter an address manually.",
                "Найдены не все серверы. Можно указать адрес вручную.",
            ),
            3 if i.upstream.feed == "cache" => tr(
                "Showing the last saved Strata catalogue.",
                "Показан последний сохранённый каталог Strata.",
            ),
            _ => "",
        };
        w.set_catalogue_note(note.into());
    });
    let query = w.get_model_search().trim().to_lowercase();
    let unavailable = rows
        .iter()
        .filter(|row| matches!(row.group, 3 | 5) && !row.installed)
        .count();
    w.set_unavailable_model_count(unavailable as i32);
    let show_more = w.get_show_unavailable_models();
    // The native tools view replaces the list. Keep the original job rows
    // and their action indices together. Omarchy handles this in its delegate.
    let tools_open = !cfg!(feature = "remote-ui") && w.get_model_advanced_open();
    let mut suggestions = 0;
    rows.retain(|r| {
        // Keep the job and its own Cancel action reachable on every page.
        if r.job != 0 {
            return true;
        }
        if tools_open {
            return false;
        }
        if picker {
            // Offer a short list of alternatives with a runtime and weights.
            // Raw files, auxiliary downloads and connection templates stay in
            // their own views. Disk discovery validates Strata off the UI thread.
            if suggestions >= 3 || !r.installed || r.active || r.group != 1 {
                return false;
            }
            if matches!(
                r.action,
                Action::Profile(_, true)
                    | Action::Config(_)
                    | Action::Catalog(Pick {
                        download: false,
                        ..
                    })
            ) {
                suggestions += 1;
                return true;
            }
            return false;
        }
        let in_page = match page {
            0 => r.installed,
            MODEL_ENGINE_SETUP => matches!(r.action, Action::Engine),
            3 => {
                !r.installed
                    && (r.group == 2
                        || (matches!(r.group, 3 | 5) && (show_more || !query.is_empty())))
            }
            4 => r.group == 0 || (r.group == 4 && show_more),
            _ => false,
        };
        in_page
            && (matches!(r.action, Action::CheckStrata)
                || query.is_empty()
                || format!("{} {}", r.title, r.detail)
                    .to_lowercase()
                    .contains(&query))
    });
    rows.sort_by_key(|r| (r.job == 0, r.group));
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
            let section = if r.job != 0 {
                tr("In progress", "Выполняется")
            } else if previous.replace(r.group) == Some(r.group) {
                ""
            } else {
                match r.group {
                    0..=2 => "",
                    5 => tr("Compatibility not checked", "Совместимость не проверена"),
                    6 => tr("Needs the built-in engine", "Нужен встроенный движок"),
                    3 => tr("Unavailable on this PC", "Недоступно на этом ПК"),
                    _ => tr("Connection templates", "Шаблоны подключения"),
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

pub(super) fn wire(
    w: &SettingsWindow,
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    overlay: &slint::Weak<super::OverlayBarWindow>,
) {
    let row_state = state.clone();
    let overlay = overlay.clone();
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
            Action::Catalog(pick) => start_job(&w, &shared, &row_state, &overlay, pick),
            Action::Engine => w.invoke_install_local_ai_clicked(),
            Action::Setup => w.invoke_model_source_browse(MODEL_ENGINE_SETUP),
            Action::CheckStrata => check_strata(&w, &shared, &row_state),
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
            Action::AuthServer { address, id } => {
                let c = shared.read();
                let ru = c.ui_is_ru();
                super::super::settings_ai::open_discovered_server(&w, &c, false, &address, &id);
                w.set_server_status(
                    if ru {
                        "Укажите ключ доступа к этому серверу и нажмите «Загрузить модели»."
                    } else {
                        "Enter the API key for this server, then press Load models."
                    }
                    .into(),
                );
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
    let weak = w.as_weak();
    let shared = cfg.clone();
    let state = state.clone();
    let prompt = w.as_weak();
    w.on_basalt_quarantine_clear(move || {
        if let Some(w) = prompt.upgrade() {
            w.set_basalt_quarantine_pending(!w.get_basalt_quarantine_size().is_empty());
        }
    });
    w.on_basalt_quarantine_confirm(move |confirmed| {
        let Some(w) = weak.upgrade() else { return };
        let pending = w.get_basalt_quarantine_pending();
        w.set_basalt_quarantine_pending(false);
        if !confirmed || !pending {
            return;
        }
        let reviewed = INVENTORY.with_borrow(|i| i.quarantine.clone());
        if w.get_strata_busy()
            || w.get_local_ai_installing()
            || w.get_quality_downloading()
            || w.get_model_switching()
        {
            return;
        }
        let busy = state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .local_ai_busy
            .clone();
        let Some(guard) = slint_replay::app_state::LocalAiBusyGuard::try_acquire(busy) else {
            return;
        };
        let ru = shared.read().ui_is_ru();
        w.set_local_choice_status(
            if ru {
                "Удаляем повреждённые загрузки Basalt…"
            } else {
                "Removing rejected Basalt downloads…"
            }
            .into(),
        );
        let weak = weak.clone();
        let shared = shared.clone();
        std::thread::spawn(move || {
            let root = local_ai::default_root();
            let result = reviewed.clear(&root);
            let remaining = catalog::basalt_setup::quarantine_snapshot(&root);
            let _ = slint::invoke_from_event_loop(move || {
                drop(guard);
                INVENTORY.with_borrow_mut(|i| i.quarantine = remaining);
                if let Some(w) = weak.upgrade() {
                    let c = shared.read();
                    let ru = c.ui_is_ru();
                    let msg = match result {
                        Ok(0) => {
                            if ru {
                                "Повреждённых загрузок Basalt не найдено.".to_string()
                            } else {
                                "No rejected Basalt downloads found.".to_string()
                            }
                        }
                        Ok(freed) => {
                            let label = format_quarantine_size(freed, ru);
                            if ru {
                                format!("Освобождено {label} из отклонённых загрузок Basalt.")
                            } else {
                                format!("Freed {label} from rejected Basalt downloads.")
                            }
                        }
                        Err(_) => {
                            if ru {
                                "Не удалось удалить отклонённые загрузки Basalt.".to_string()
                            } else {
                                "Could not remove rejected Basalt downloads.".to_string()
                            }
                        }
                    };
                    w.set_local_choice_status(msg.into());
                    render(&w, &c);
                }
            });
        });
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
            server_rows(&cfg, &[], &[], inventory)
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
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].0, "manual-id");
        assert!(changed[0].1.contains("absent") && changed[0].2);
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

    #[test]
    fn managed_basalt_does_not_duplicate_as_external_server_while_foreign_server_stays_listed() {
        let managed = Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:8092/v1".into(),
            ai_local_model: "Swift-Qwen4-35B-A3B".into(),
            ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
            ui_language: "en".into(),
            ..Config::defaults()
        };
        assert!(selected_server(&managed).is_none());

        let foreign = Config {
            ai_local_recipe: None,
            ..managed
        };
        assert!(selected_server(&foreign).is_some());
    }

    #[test]
    fn one_row_per_server_hides_aliases_and_unconfirmed_auth_challenges() {
        let cfg = Config {
            ui_language: "en".into(),
            ..Config::defaults()
        };
        let running = vec![local_ai::RunningServer {
            name: String::new(),
            port: 9123,
            base_url: "http://127.0.0.1:9123/v1".into(),
            models: vec![
                "custom-model-7b".into(),
                r"C:\Users\alice\private\secret-model.gguf".into(),
            ],
            loaded_models: None,
            strata_ready: false,
            process_name: None,
        }];
        let auth = vec![local_ai::AuthRequiredServer {
            name: String::new(),
            port: 9444,
            base_url: "http://127.0.0.1:9444/v1".into(),
            process_name: None,
        }];
        let inventory = Inventory::default();
        let rows = server_rows(&cfg, &running, &auth, &inventory);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].group, 0);
        assert!(!rows[0].installed);
        assert_eq!(rows[0].button, "Choose");
        assert_eq!(rows[0].title, "Compatible server · port 9123");
        assert_eq!(rows[0].detail, "Models listed: 2");
        assert!(matches!(
            &rows[0].action, Action::Server { id, .. } if id.is_empty()
        ));

        let mut servers = running.clone();
        servers[0].models.remove(0);
        let mut second = servers[0].clone();
        second.port = 9124;
        second.base_url = "http://127.0.0.1:9124/v1".into();
        servers.push(second);
        let rows = server_rows(&cfg, &servers, &[], &inventory);
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].detail, rows[1].detail);
        for row in rows {
            assert_eq!(row.title, "secret-model.gguf");
            assert!(matches!(
                &row.action, Action::Server { id, .. } if id == r"C:\Users\alice\private\secret-model.gguf"
            ));
        }
    }

    #[test]
    fn saved_local_server_returning_401_still_offers_enter_key() {
        let cfg = Config {
            ui_language: "en".into(),
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:9444/v1".into(),
            ai_local_model: "locked-model".into(),
            ai_local_ownership: overlay_backend::config::LocalServerOwnership::External,
            ..Config::defaults()
        };
        let auth = vec![local_ai::AuthRequiredServer {
            name: String::new(),
            port: 9444,
            base_url: "http://127.0.0.1:9444/v1".into(),
            process_name: None,
        }];
        let inventory = Inventory::default();
        let rows = server_rows(&cfg, &[], &auth, &inventory);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].installed);
        assert!(
            rows.iter().any(
                |r| matches!(&r.action, Action::AuthServer { id, .. } if id == "locked-model")
                    && r.button == "Enter key"
            ),
            "saved local server whose list failed (401) must still offer Enter key"
        );
    }
}

#[cfg(all(test, not(feature = "remote-ui")))]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    #[allow(clippy::expect_used)]
    fn source_pages_do_not_mix_files_aliases_templates_and_downloads() {
        i_slint_backend_testing::init_no_event_loop();
        let win = SettingsWindow::new().expect("create Settings");
        let cfg = Config {
            ui_language: "en".into(),
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:9095/v1".into(),
            ai_local_model: "chosen".into(),
            ai_local_ownership: overlay_backend::config::LocalServerOwnership::External,
            ..Config::defaults()
        };
        INVENTORY.with_borrow_mut(|i| {
            i.disk.ggufs = vec![PathBuf::from("chat.gguf")];
            i.engines = vec![EngineRow {
                pick: Pick {
                    id: "maya".into(),
                    file: None,
                    download: false,
                },
                engine: EngineId::Maya,
                title: "Maya".into(),
                compatible: false,
                installed: false,
                bytes: 0,
                port: Some(9096),
                missing_bytes: 0,
            }];
            i.applied_server = Some(ServerList {
                address: cfg.ai_local_base_url.clone(),
                cloud: false,
                ids: Some(vec!["chosen".into(), "alias".into(), "alias".into()]),
                ticket: 1,
            });
        });
        let page = |index| {
            win.set_model_source_page(index);
            render(&win, &cfg);
            win.get_catalogue_rows().iter().collect::<Vec<_>>()
        };
        let disk = page(0);
        assert_eq!(disk.len(), 1);
        assert!(disk[0].installed && disk[0].title == "chat.gguf");
        assert_eq!(disk[0].section, "Needs the built-in engine");
        assert_eq!(disk[0].action, "What to install?");
        assert!(page(MODEL_OVERVIEW).is_empty());
        assert!(page(MODEL_PICKER).is_empty());
        let setup = page(MODEL_ENGINE_SETUP);
        assert_eq!(setup.len(), 1);
        assert!(setup[0].detail.contains("7 GB") && setup[0].enabled);
        assert!(INVENTORY.with_borrow(|i| matches!(i.actions.as_slice(), [Action::Engine])));
        assert!(win.get_catalogue_note().is_empty());
        let servers = page(4);
        assert_eq!(servers.len(), 1);
        assert!(servers[0].active && servers[0].enabled && !servers[0].installed);
        assert_eq!(servers[0].action, "Connection settings");
        assert!(servers[0].detail.contains("Models listed: 2"));
        assert!(INVENTORY.with_borrow(|i| matches!(i.actions.as_slice(),
            [Action::Server { id, .. }] if id == "chosen")));
        win.set_show_unavailable_models(true);
        assert!(page(4).iter().any(|row| row.title == "Maya"));
        let downloads = page(3);
        assert!(!downloads.iter().any(|row| row.title == "Maya"));
        assert!(!downloads.is_empty());
        assert!(downloads.iter().all(|row| !row.installed && !row.active));
        assert!(page(1).is_empty() && page(2).is_empty());
        win.set_llama_installed(true);
        win.set_quality_model_present(true);
        win.set_quality_vision_present(true);
        let disk = page(0);
        assert_eq!(disk.len(), 2);
        assert!(disk.iter().all(|row| !row.title.contains("Vision")));
        assert!(page(MODEL_ENGINE_SETUP).is_empty());
        win.set_now_state(5);
        assert!(page(MODEL_OVERVIEW).is_empty());
        let alternatives = page(MODEL_PICKER);
        assert_eq!(alternatives.len(), 1);
        assert!(alternatives[0].installed && alternatives[0].enabled);
        assert!(INVENTORY.with_borrow(|i| matches!(
            i.actions.as_slice(),
            [Action::Profile(ManagedModel::Primary26B, true)]
        )));
        win.set_now_state(4);
        assert_eq!(page(MODEL_OVERVIEW).len(), 1);
        win.set_model_search("zzz".into());
        assert!(page(0).is_empty());
        win.set_quality_downloading(true);
        win.set_local_download_profile(1);
        win.set_quality_model_present(false);
        for index in 0..=MODEL_ENGINE_SETUP {
            let rows = page(index);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].job, 2);
        }
    }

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
        // Neither the bootstrap nor an unchecked variant is an installed model.
        assert!(!visible());
        win.set_show_unavailable_models(true);
        render(&win, &cfg);
        assert!(!visible());
        win.set_model_source_page(3);
        render(&win, &cfg);
        assert!(visible());
        win.set_show_unavailable_models(false);
        render(&win, &cfg);
        assert_eq!(win.get_unavailable_model_count(), 2);
        assert!(!visible());
        win.set_model_search("fixture".into());
        render(&win, &cfg);
        assert!(win
            .get_catalogue_rows()
            .iter()
            .any(|r| r.action == "Unchecked" && !r.enabled));
        assert!(win
            .get_catalogue_rows()
            .iter()
            .any(|r| r.action == "Check compatibility" && r.enabled));
        win.set_strata_busy(true);
        win.set_local_strata_job(CHECK_STRATA_JOB);
        win.set_model_source_page(0);
        render(&win, &cfg);
        let jobs = win
            .get_catalogue_rows()
            .iter()
            .filter(|r| r.job == 4)
            .collect::<Vec<_>>();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].title, "Check Strata models");
        win.set_strata_busy(false);
        win.set_local_strata_job(-1);
        win.set_model_source_page(3);
        INVENTORY.with_borrow_mut(|i| i.upstream.runtime = Some(PathBuf::from("verified")));
        render(&win, &cfg);
        assert_eq!(win.get_unavailable_model_count(), 2);
        assert!(win
            .get_catalogue_rows()
            .iter()
            .any(|r| r.action == "Unavailable" && !r.enabled));
        assert!(!win
            .get_catalogue_rows()
            .iter()
            .any(|r| r.action == "Check compatibility"));
        render(&win, &cfg);
        assert!(visible());
        #[cfg(not(feature = "remote-ui"))]
        {
            win.set_model_advanced_open(true);
            win.set_local_ai_installing(true);
            render(&win, &cfg);
            assert!(!visible());
            assert!(win.get_catalogue_rows().iter().any(|row| row.job == 1));
            win.set_model_advanced_open(false);
            win.set_local_ai_installing(false);
            render(&win, &cfg);
            assert!(visible());
        }
        win.set_model_source_page(0);
        win.set_local_ai_installing(true);
        render(&win, &cfg);
        assert!(!visible());
        assert!(win.get_catalogue_rows().iter().any(|row| row.job == 1));
    }
}
