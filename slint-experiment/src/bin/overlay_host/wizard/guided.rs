#[cfg(any(windows, all(target_os = "linux", feature = "remote-ui")))]
#[path = "guided/automatic.rs"]
mod automatic;
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "remote-ui")
))]
#[path = "guided/p100.rs"]
mod p100;
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "remote-ui")
))]
#[path = "guided/speech.rs"]
mod speech;
use super::{config, ComponentHandle, SharedString, WizardWindow};
use overlay_backend::{
    ai,
    guided_setup::{self, Choice},
    local_ai::{
        self, ManagedLlamaChoice, Progress, StrataHardware, StrataSetupProfile, StrataStart,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

fn text(ru: bool, en: &'static str, russian: &'static str) -> &'static str {
    if ru {
        russian
    } else {
        en
    }
}

#[derive(Clone)]
struct Plan {
    choice: Choice,
    before: config::Config,
}

struct Activated {
    model: String,
    answer: String,
}

/// The engine that answered before this guided run, kept so a failed switch
/// or a cancel can bring it back through the existing restore paths.
#[derive(Clone)]
enum Prior {
    None,
    Llama(ManagedLlamaChoice),
    Strata(PathBuf, PathBuf),
}

fn choices(profile: Option<StrataSetupProfile>, installed: bool) -> Vec<Choice> {
    let mut choices = Vec::new();
    if installed {
        choices.push(Choice::UseInstalled);
    }
    if let Some(profile) = profile {
        choices.push(match profile {
            StrataSetupProfile::Sq10 => Choice::StrataSq10,
            StrataSetupProfile::Sq15 => Choice::StrataSq15,
        });
    }
    if choices.is_empty() {
        choices.push(Choice::ConnectServer);
    }
    choices
}

fn caption(choice: Choice, ru: bool) -> &'static str {
    match choice {
        Choice::UseInstalled => text(ru,"Use the local model already on this computer.","Использовать локальную модель, которая уже есть на этом компьютере."),
        Choice::StrataSq10 => text(ru,"Strata · Inkling 2 Mini SQ-10. Model download 10.5 GB plus engine files. Text only, 8K context.","Strata · Inkling 2 Mini SQ-10. Модель 10,5 ГБ плюс файлы движка. Только текст, контекст 8K."),
        Choice::StrataSq15 => text(ru,"Strata · Inkling 2 Mini SQ-15. Model download 14.4 GB plus engine files. Text only, 8K context.","Strata · Inkling 2 Mini SQ-15. Модель 14,4 ГБ плюс файлы движка. Только текст, контекст 8K."),
        Choice::ConnectServer => text(ru,"Connect a Strata server on another computer in AI providers. No supported local profile was found.","Откройте «Провайдеры AI» и подключите Strata на другом компьютере. Подходящий локальный профиль не найден."),
    }
}

fn short_answer(text: &str) -> String {
    let text = local_ai::visible_reply_text(text);
    let mut chars = text.chars();
    let mut short: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

fn probe(rt: &tokio::runtime::Runtime, cfg: &config::Config) -> Option<String> {
    let answer = rt.block_on(ai::probe_local_answer(&cfg.ai_endpoint(false)))?;
    Some(short_answer(&answer))
}

/// One safe status line for a download or setup step. Upstream's setup prints
/// its meters as `\r`-redrawn Step lines; only a recognized, path-free shape is
/// shown, so a local path or command line never reaches the wizard.
fn progress_caption(progress: &Progress, ru: bool) -> Option<String> {
    match progress {
        Progress::Bytes { label, done, total } if *total > 0 => {
            let percent = done.saturating_mul(100).checked_div(*total)?.min(100);
            if label == "Checking GGUF" {
                return Some(format!(
                    "{}: {percent}%",
                    text(ru, "Verifying the model file", "Проверяем файл модели")
                ));
            }
            let label = printable_label(label).unwrap_or_else(|| {
                if ru {
                    "Загрузка Strata".to_string()
                } else {
                    "Downloading Strata".to_string()
                }
            });
            Some(format!("{label}: {percent}%"))
        }
        Progress::Step(step) => step_caption(step.trim(), ru),
        _ => None,
    }
}

fn printable_label(label: &str) -> Option<String> {
    let label = label.trim();
    (!label.is_empty()
        && label.chars().count() <= 48
        && !label
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')))
    .then(|| label.to_string())
}

fn setup_step(step: &str) -> Option<(u8, &str)> {
    let body = step.strip_prefix("=== Step ")?.strip_suffix(" ===")?;
    let (number, title) = body.split_once(':')?;
    let number = number
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|number| (1..=9).contains(number))?;
    Some((number, title.trim()))
}

/// `label: 4.20 / 10.50 GB (40%)` as printed by Strata's downloader.
fn download_meter(step: &str) -> Option<(&str, &str, &str, &str)> {
    let (label, rest) = step.split_once(':')?;
    let label = label.trim();
    if label.is_empty()
        || label.chars().count() > 96
        || label
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return None;
    }
    let (sizes, percent) = rest.trim().rsplit_once('(')?;
    let percent = percent.strip_suffix(')')?.trim().strip_suffix('%')?.trim();
    percent.parse::<u8>().ok().filter(|value| *value <= 100)?;
    let sizes = sizes.trim().strip_suffix("GB")?.trim();
    let (done, total) = sizes.split_once('/')?;
    done.trim().parse::<f32>().ok()?;
    total.trim().parse::<f32>().ok()?;
    Some((label, done.trim(), total.trim(), percent))
}

fn step_caption(step: &str, ru: bool) -> Option<String> {
    if step.is_empty() {
        return None;
    }
    if let Some(version) = step.strip_prefix("Downloading Strata ") {
        return Some(if ru {
            format!("Загрузка Strata {version}")
        } else {
            step.to_string()
        });
    }
    if matches!(
        step,
        "Starting whisper-server :8081" | "Waiting for whisper-server"
    ) {
        return Some(
            text(
                ru,
                "Loading the Whisper speech model…",
                "Загружаем речевую модель Whisper в память…",
            )
            .into(),
        );
    }
    let speech = match step {
        "Verifying the Whisper download" => Some("Проверяем загруженные файлы Whisper"),
        "Preparing local English speech recognition" => {
            Some("Готовим распознавание английской речи")
        }
        "Speak the verification phrase now" => Some("Произнесите проверочную фразу сейчас"),
        "Checking the selected output device" => Some("Проверяем системный звук"),
        "Recognizing the verification phrase" => Some("Распознаём проверочную фразу"),
        "Downloading the Russian speech model" => {
            Some("Загружаем модель распознавания русской речи")
        }
        "Loading the Russian speech model" => Some("Запускаем распознавание русской речи"),
        "Trying the CPU engine" => Some("Проверяем сборку движка для процессора"),
        "Checking Strata hardware" => Some("Проверяем совместимость оборудования со Strata"),
        _ => None,
    };
    if let Some(translated) = speech {
        return Some(if ru { translated } else { step }.to_owned());
    }
    if step == "Starting Strata" {
        return Some(if ru {
            "Запуск Strata".to_string()
        } else {
            "Starting Strata".to_string()
        });
    }
    if step == "Restoring the previous Strata server" {
        return Some(if ru {
            "Возвращаю предыдущий движок".to_string()
        } else {
            "Restoring the previous engine".to_string()
        });
    }
    if let Some(seconds) = step
        .strip_prefix("Loading the model (")
        .and_then(|rest| rest.strip_suffix(" s)"))
    {
        return Some(if ru {
            format!("Модель загружается ({seconds} с)")
        } else {
            format!("Loading the model ({seconds} s)")
        });
    }
    if let Some((number, title)) = setup_step(step) {
        let downloading = title.to_ascii_lowercase().starts_with("downloading");
        return Some(match (ru, downloading) {
            (true, true) => format!("Загрузка модели (шаг {number} из 7)"),
            (true, false) => format!("Настройка Strata (шаг {number} из 7)"),
            (false, true) => format!("Downloading the model (step {number} of 7)"),
            (false, false) => format!("Setting up Strata (step {number} of 7)"),
        });
    }
    let (label, done, total, percent) = download_meter(step)?;
    if label.starts_with("checking ") {
        return Some(if ru {
            format!("Проверка файла модели: {percent}%")
        } else {
            format!("Checking the model file: {percent}%")
        });
    }
    let lower = label.to_ascii_lowercase();
    let model_file = label == "Strata"
        || lower.contains("inkling")
        || [".strata", ".gguf", ".safetensors"]
            .iter()
            .any(|extension| lower.ends_with(extension));
    if !model_file {
        return None;
    }
    Some(if ru {
        format!("Загрузка модели: {percent}% ({done} / {total} ГБ)")
    } else {
        format!("Downloading the model: {percent}% ({done} / {total} GB)")
    })
}

pub(super) fn wire(
    win: &WizardWindow,
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancelled: &Arc<AtomicBool>,
) {
    let plans = Arc::new(Mutex::new(None::<Plan>));
    #[cfg(any(windows, all(target_os = "linux", feature = "remote-ui")))]
    automatic::wire(win, cfg, state, cancelled);
    #[cfg(any(
        windows,
        target_os = "macos",
        all(target_os = "linux", feature = "remote-ui")
    ))]
    p100::wire(win, cfg, state, cancelled);
    {
        let (weak, cfg, plans, cancelled) =
            (win.as_weak(), cfg.clone(), plans.clone(), cancelled.clone());
        win.on_suggest_setup(move |link| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_setup_busy() {
                return;
            }
            plans.lock().unwrap_or_else(|p| p.into_inner()).take();
            w.set_setup_action(0);
            w.set_setup_busy(true);
            let before = cfg.read().clone();
            let ru = before.ui_is_ru();
            w.set_setup_detail(
                text(
                    ru,
                    "Checking hardware and local models…",
                    "Проверяем железо и локальные модели…",
                )
                .into(),
            );
            let (weak, cancel) = (weak.clone(), cancelled.clone());
            let link = link.to_string();
            let plans = plans.clone();
            std::thread::spawn(move || {
                let hw = StrataHardware::detect();
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let installed = local_ai::strata_installed(&local_ai::default_root())
                    || local_ai::strata_reachable()
                    || (before.ai_provider == "local"
                        && rt.as_ref().is_ok_and(|r| probe(r, &before).is_some()));
                let candidates = choices(hw.setup_profile(), installed);
                let mut choice = candidates[0];
                let mut notice = String::new();
                if !link.trim().is_empty() || guided_setup::has_identity() {
                    if let Ok(rt) = rt {
                        match rt.block_on(guided_setup::choose(
                            &link,
                            hw.ram_gib.unwrap_or(0),
                            hw.vram_gib.unwrap_or(0),
                            &candidates,
                            ru,
                        )) {
                            Ok(selected) if candidates.contains(&selected) => choice = selected,
                            Err(e) => notice = format!("{} ", e.message(ru)),
                            _ => {}
                        }
                    }
                }
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                *plans.lock().unwrap_or_else(|p| p.into_inner()) = Some(Plan { choice, before });
                let action = match choice {
                    Choice::UseInstalled => 1,
                    Choice::StrataSq10 => 2,
                    Choice::StrataSq15 => 3,
                    Choice::ConnectServer => 4,
                };
                let detail = format!("{notice}{}", caption(choice, ru));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.set_setup_action(action);
                        w.set_setup_detail(detail.into());
                        w.set_setup_busy(false);
                    }
                });
            });
        });
    }
    {
        let (weak, cfg, state, cancel) =
            (win.as_weak(), cfg.clone(), state.clone(), cancelled.clone());
        win.on_apply_setup(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_setup_busy() {
                return;
            }
            let Some(plan) = plans.lock().unwrap_or_else(|p| p.into_inner()).clone() else {
                return;
            };
            let ru = cfg.read().ui_is_ru();
            let Some(busy) = slint_replay::app_state::LocalAiBusyGuard::try_acquire(
                state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .local_ai_busy
                    .clone(),
            ) else {
                w.set_setup_detail(
                    text(
                        ru,
                        "Another local model operation is running.",
                        "Другая операция с локальной моделью ещё выполняется.",
                    )
                    .into(),
                );
                return;
            };
            w.set_setup_busy(true);
            w.set_setup_detail(
                text(
                    ru,
                    "Preparing the model and checking its first answer…",
                    "Готовим модель и проверяем первый ответ…",
                )
                .into(),
            );
            let (weak, cfg, state, cancel) =
                (weak.clone(), cfg.clone(), state.clone(), cancel.clone());
            std::thread::spawn(move || {
                let _busy = busy;
                let weak_progress = weak.clone();
                let progress = move |p: Progress| {
                    let Some(message) = progress_caption(&p, ru) else {
                        return;
                    };
                    let weak = weak_progress.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak.upgrade() {
                            w.set_setup_detail(message.into());
                        }
                    });
                };
                let result = apply(&plan, &cfg, &state, &cancel, ru, &progress);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.set_setup_busy(false);
                        match result {
                            Ok(done) => {
                                w.set_setup_action(0);
                                w.set_ai_level(0);
                                let model = short_answer(&done.model);
                                let msg = if ru {
                                    format!("Готово. {model} ответила: {}", done.answer)
                                } else {
                                    format!("Ready. {model} answered: {}", done.answer)
                                };
                                w.set_ai_detail(SharedString::from(&msg));
                                w.set_setup_detail(msg.into());
                            }
                            Err(msg) => w.set_setup_detail(msg.into()),
                        }
                    }
                });
            });
        });
    }
}

fn prior_engine(before: &config::Config) -> Prior {
    if before.ai_provider != "local" {
        return Prior::None;
    }
    if local_ai::is_managed_strata_endpoint(&before.ai_local_base_url)
        && local_ai::served_strata_model().is_some()
    {
        if let Some((dir, config)) = local_ai::running_strata_location() {
            return Prior::Strata(dir, config);
        }
    }
    if local_ai::is_managed_llama_config(before) && local_ai::llama_reachable() {
        return Prior::Llama(ManagedLlamaChoice::from_config(
            &before.ai_local_model,
            before.ai_local_quality,
            &before.ai_local_custom_gguf,
            local_ai::LocalContextPreset::from_config(&before.ai_local_context),
        ));
    }
    Prior::None
}

/// Bring the engine that answered before this run back through the same
/// restore paths Settings uses. The new Strata (when this process started it)
/// is stopped first; a foreign server this process does not own is untouched.
fn restore_prior(
    prior: &Prior,
    root: &Path,
    shared: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    on: &dyn Fn(Progress),
    before: &config::Config,
) {
    {
        let c = shared.read();
        if c.deep_lock || !c.same_local_route(before) {
            eprintln!(
                "[overlay-host] guided setup: previous engine not restored (deep lock or settings changed)"
            );
            return;
        }
    }
    if let Prior::Strata(dir, config) = prior {
        if local_ai::running_strata_location().is_some_and(|(running_dir, running_config)| {
            running_dir == *dir && running_config == *config
        }) {
            return;
        }
    }
    // Stop a server this run started. A foreign server stays; stop_strata only
    // touches the child this process owns.
    local_ai::stop_strata();
    match prior {
        Prior::None => {}
        Prior::Strata(dir, config) => {
            on(Progress::Step(
                "Restoring the previous Strata server".to_string(),
            ));
            let outcome = local_ai::start_strata_at(root, dir, config, &AtomicBool::new(false), on);
            if outcome != StrataStart::Ready {
                eprintln!(
                    "[overlay-host] guided setup: previous Strata did not restart: {outcome:?}"
                );
            }
        }
        Prior::Llama(choice) => {
            let (outcome, children) = local_ai::restart_llama_server(root, choice.clone());
            if local_ai::switch_has_ready_server(outcome) {
                state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .local_ai_servers
                    .extend(children);
                let mut c = shared.write();
                if c.deep_lock || !c.same_local_route(before) {
                    eprintln!(
                        "[overlay-host] guided setup: fallback state not saved (deep lock or settings changed)"
                    );
                    return;
                }
                if outcome == local_ai::ModelSwitch::FallbackStarted {
                    c.ai_local_quality = false;
                }
                local_ai::repair_managed_model_state_after_verification(&mut c, root);
                if let Err(error) = config::save(&c) {
                    eprintln!(
                        "[overlay-host] guided setup: restored local-AI state save failed: {error:#}"
                    );
                }
            } else {
                local_ai::terminate_servers(children);
            }
        }
    }
}

fn apply(
    plan: &Plan,
    shared: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &AtomicBool,
    ru: bool,
    progress: &dyn Fn(Progress),
) -> Result<Activated, &'static str> {
    let busy = text(
        ru,
        "Another local model operation is running.",
        "Другая операция с локальной моделью ещё выполняется.",
    );
    let failed = text(
        ru,
        "The model did not answer. Check the engine and retry.",
        "Модель не ответила. Проверьте движок и повторите.",
    );
    let changed = text(
        ru,
        "Settings changed. Check this computer again.",
        "Настройки изменились. Проверьте компьютер ещё раз.",
    );
    let cancelled = text(ru, "Setup was cancelled.", "Настройка отменена.");
    let unsupported = text(
        ru,
        "The Inkling engine for this graphics card and driver is not available. Update the graphics driver or connect a Strata server.",
        "Движок Inkling для этой видеокарты и драйвера недоступен. Обновите драйвер видеокарты или подключите сервер Strata.",
    );
    let save_failed = text(
        ru,
        "Could not save the verified connection.",
        "Не удалось сохранить проверенное подключение.",
    );
    let check = || {
        let c = shared.read();
        !c.deep_lock && c.same_local_route(&plan.before) && !cancel.load(Ordering::Acquire)
    };
    if !check() {
        return Err(changed);
    }
    let root = local_ai::default_root();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| failed)?;

    // Already configured and answering: nothing about the route changes, but
    // the verified fast route is persisted with thinking off under the same
    // config lock and rechecks as a switch.
    if matches!(plan.choice, Choice::UseInstalled) && plan.before.ai_provider == "local" {
        if let Some(answer) = probe(&rt, &plan.before) {
            {
                let mut c = shared.write();
                if c.deep_lock
                    || !c.same_local_route(&plan.before)
                    || cancel.load(Ordering::Acquire)
                {
                    return Err(changed);
                }
                let mut next = c.clone();
                next.ai_local_thinking = false;
                if let Err(error) = config::save(&next) {
                    eprintln!("[overlay-host] guided setup: config save failed: {error:#}");
                    return Err(save_failed);
                }
                *c = next;
            }
            ai::set_local_no_think(true);
            return Ok(Activated {
                model: plan.before.ai_local_model.clone(),
                answer,
            });
        }
    }

    let profile = match plan.choice {
        Choice::StrataSq10 => Some(StrataSetupProfile::Sq10),
        Choice::StrataSq15 => Some(StrataSetupProfile::Sq15),
        Choice::UseInstalled => None,
        Choice::ConnectServer => return Err(failed),
    };

    // Downloads take the lifecycle lock alone; it is released before the AI
    // queue is taken, so the switch never inverts the AI->lifecycle order.
    if let Some(profile) = profile {
        // The hardware check that offered this profile still holds.
        if StrataHardware::detect().setup_profile() != Some(profile) {
            return Err(changed);
        }
        let lifecycle = {
            state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .local_ai_lock
                .clone()
        };
        let download = local_ai::blocking_acquire_lifecycle(&lifecycle);
        let Some(download) = download else {
            return Err(busy);
        };
        if !check() {
            return Err(changed);
        }
        local_ai::install_strata_profile(&root, profile, cancel, progress).map_err(|error| {
            let message = error.to_string();
            if message.contains(local_ai::CANCEL_SENTINEL) {
                cancelled
            } else if message.contains(local_ai::STRATA_ENGINE_UNSUPPORTED) {
                unsupported
            } else if message.contains("disk space") {
                text(
                    ru,
                    "Free more disk space and retry.",
                    "Освободите место на диске и повторите.",
                )
            } else {
                text(
                    ru,
                    "Strata installation did not finish. Retry to resume.",
                    "Установка Strata не завершилась. Повторите для продолжения.",
                )
            }
        })?;
        drop(download);
        if cancel.load(Ordering::Acquire) {
            return Err(cancelled);
        }
    }

    // Queue the switch first, then take the lifecycle lock. Recheck the plan
    // and the current engine after both are held: the download released the
    // lifecycle lock, so another local operation may have run meanwhile.
    let _permit = rt.block_on(ai::acquire_exclusive_ai()).map_err(|_| busy)?;
    let lifecycle = {
        state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .local_ai_lock
            .clone()
    };
    let Some(_lifecycle) = local_ai::blocking_acquire_lifecycle(&lifecycle) else {
        return Err(busy);
    };
    if !check() {
        return Err(changed);
    }
    if let Some(profile) = profile {
        if StrataHardware::detect().setup_profile() != Some(profile) {
            return Err(changed);
        }
    }
    let prior = prior_engine(&plan.before);

    let activated = if let Some(profile) = profile {
        let answer = match local_ai::activate_strata_profile(&root, profile, cancel, progress) {
            Ok(answer) => answer,
            Err(error) => {
                let message = error.to_string();
                restore_prior(&prior, &root, shared, state, progress, &plan.before);
                return Err(if message.contains(local_ai::CANCEL_SENTINEL) {
                    cancelled
                } else if message.contains(local_ai::STRATA_ENGINE_UNSUPPORTED) {
                    unsupported
                } else {
                    failed
                });
            }
        };
        Activated {
            model: profile.model_name().to_string(),
            answer: short_answer(&answer),
        }
    } else {
        // Use the installed Strata, whichever folder/config starts it, but
        // only after the served id matches the run config and a completion
        // addressed to that exact model succeeds.
        if !local_ai::strata_installed(&root) && !local_ai::strata_reachable() {
            return Err(failed);
        }
        let running_server = local_ai::strata_reachable() && !local_ai::strata_running();
        let outcome = if running_server {
            local_ai::use_running_strata(&root)
        } else {
            local_ai::start_strata(&root, cancel, progress)
        };
        if outcome != StrataStart::Ready {
            restore_prior(&prior, &root, shared, state, progress, &plan.before);
            return Err(if outcome == StrataStart::Cancelled {
                cancelled
            } else {
                failed
            });
        }
        let model = match local_ai::served_strata_model() {
            Some(model) => model,
            None => {
                restore_prior(&prior, &root, shared, state, progress, &plan.before);
                return Err(failed);
            }
        };
        let (_, config_path) = local_ai::strata_active_location(&root);
        if !running_server
            && local_ai::strata_config_model(&config_path).is_some_and(|expected| expected != model)
        {
            restore_prior(&prior, &root, shared, state, progress, &plan.before);
            return Err(failed);
        }
        let answer = match local_ai::verify_strata_model(&model) {
            Some(answer) => short_answer(&answer),
            None => {
                restore_prior(&prior, &root, shared, state, progress, &plan.before);
                return Err(failed);
            }
        };
        Activated { model, answer }
    };

    // Merge only the confirmed route into the latest config, so edits to
    // profiles and devices made during the download survive.
    {
        let mut c = shared.write();
        if c.deep_lock || !c.same_local_route(&plan.before) || cancel.load(Ordering::Acquire) {
            drop(c);
            restore_prior(&prior, &root, shared, state, progress, &plan.before);
            return Err(changed);
        }
        let mut next = c.clone();
        local_ai::apply_strata_choice(&mut next, &activated.model);
        next.ai_local_bearer.clear();
        next.ai_provider = "local".into();
        next.ai_local_thinking = false;
        if profile.is_some() {
            // Our own managed install owns the route. A previously adopted
            // folder must not win at the next start.
            next.ai_strata_dir.clear();
            next.ai_strata_config.clear();
        }
        if let Err(error) = config::save(&next) {
            eprintln!("[overlay-host] guided setup: config save failed: {error:#}");
            drop(c);
            restore_prior(&prior, &root, shared, state, progress, &plan.before);
            return Err(save_failed);
        }
        *c = next;
    }
    if profile.is_some() {
        local_ai::set_adopted_strata("", "");
    }
    ai::set_local_no_think(true);
    Ok(activated)
}
