use super::{
    config, progress_caption, text, ComponentHandle, Progress, SharedString, WizardWindow,
};
use overlay_backend::guided_setup::{self, AnswerStyle};
use slint_replay::app_state::SharedState;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[path = "automatic/models.rs"]
mod models;
#[path = "automatic/tuning.rs"]
mod tuning;
use super::speech;
use models::Model;

#[derive(Clone)]
struct Run {
    before: config::Config,
    choices: Vec<Model>,
    style: AnswerStyle,
    disable_screenshots: bool,
    goal: String,
}

// Closing and reopening the window can overlap a retiring worker.
static SETUP_WORK: Mutex<()> = Mutex::new(());

// Respect a gateway-wide cooldown across wizard closes and retries.
static RETRY_AT: Mutex<u64> = Mutex::new(0);

fn request_plan(
    rt: &tokio::runtime::Runtime,
    link: &str,
    goal: &str,
    candidates: &[guided_setup::SetupCandidate],
    ru: bool,
) -> Result<guided_setup::SetupPlan, guided_setup::Error> {
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    };
    let path =
        overlay_backend::paths::data_root().map(|root| root.join("setup-planner-retry-until"));
    let saved = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or_default();
    let until = (*RETRY_AT.lock().unwrap_or_else(|e| e.into_inner())).max(saved);
    let remaining = until.saturating_sub(now());
    if remaining > 0 {
        return Err(guided_setup::Error::RetryAfter(
            remaining.min(u64::from(u32::MAX)) as u32,
        ));
    }
    let result = rt.block_on(guided_setup::plan(link, goal, candidates, ru));
    if let Err(guided_setup::Error::RetryAfter(seconds)) = &result {
        let until = now().saturating_add(u64::from(*seconds));
        *RETRY_AT.lock().unwrap_or_else(|e| e.into_inner()) = until;
        if let Some(path) = path {
            let _ = overlay_backend::paths::replace_private(&path, until.to_string().as_bytes());
        }
    }
    result
}

type Pending = Arc<Mutex<Option<Run>>>;
type Window = slint::Weak<WizardWindow>;

// Only a fingerprint goes to disk. Reopening after a verified model can go
// straight back to the phrase even if the user just changed audio devices.
fn checkpoint_path() -> Option<std::path::PathBuf> {
    Some(overlay_backend::paths::data_root()?.join("setup-awaiting-speech"))
}
fn route_fingerprint(cfg: &config::Config) -> String {
    let target = cfg.ai_endpoint(false);
    let fields = serde_json::json!([
        cfg.ai_provider,
        target.base_url,
        target.model,
        target.bearer,
        cfg.ai_local_custom_gguf,
        cfg.ai_strata_config,
        cfg.active_profile,
        cfg.meeting_context,
        cfg.vision_provider
    ]);
    guided_setup::setup_fingerprint(fields.to_string().as_bytes())
}
fn resume_speech(cfg: &config::Config) -> bool {
    !cfg.deep_lock
        && checkpoint_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|key| key == route_fingerprint(cfg))
}
fn forget_speech() {
    if let Some(p) = checkpoint_path() {
        let _ = std::fs::remove_file(p);
    }
}
fn call_settings(cfg: &config::Config) -> String {
    let ru = cfg.ui_is_ru();
    let profile = cfg
        .active_profile
        .as_deref()
        .unwrap_or_else(|| text(ru, "Default", "По умолчанию"));
    let screen = if cfg.vision_provider == "off" {
        text(ru, "off", "выключены")
    } else {
        text(ru, "enabled", "включены")
    };
    if ru {
        format!(
            "Профиль: {profile}. Скриншоты: {screen}. Распознавание: {}.",
            cfg.stt_provider
        )
    } else {
        format!(
            "Profile: {profile}. Screenshots: {screen}. Speech recognition: {}.",
            cfg.stt_provider
        )
    }
}
fn speech_status(cfg: &config::Config) -> String {
    let ru = cfg.ui_is_ru();
    let model = cfg.ai_endpoint(false).model;
    let download = text(
        ru,
        "If recognition needs repair: up to 834 MiB for Whisper weights plus its CPU engine.",
        "Если понадобится восстановить распознавание: до 215 МиБ для GigaAM.",
    );
    format!(
        "{} {model}. {}\n{download}",
        text(ru, "Model ready:", "Модель готова:"),
        super::speech::prompt(ru)
    )
}

fn show(weak: &Window, phase: i32, detail: String) {
    let weak = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = weak.upgrade() {
            w.set_automatic_phase(phase);
            w.set_setup_busy(phase == 1);
            w.set_setup_detail(detail.into());
        }
    });
}

fn progress(weak: &Window, event: Progress, ru: bool) {
    if let Some(msg) = progress_caption(&event, ru) {
        show(weak, 1, msg);
    }
}

fn stage_preferences(run: &Run, next: &mut config::Config) -> anyhow::Result<bool> {
    anyhow::ensure!(
        !run.disable_screenshots || next.vision_provider == run.before.vision_provider,
        "screen settings changed"
    );
    anyhow::ensure!(
        run.goal.is_empty()
            || (next.meeting_context == run.before.meeting_context
                && next.active_profile == run.before.active_profile),
        "call profile changed"
    );
    let mut changed = false;
    if run.disable_screenshots && next.vision_provider != "off" {
        next.vision_provider = "off".into();
        changed = true;
    }
    if !run.goal.is_empty() {
        let style = match run.style {
            AnswerStyle::Keep => "",
            AnswerStyle::Short => text(next.ui_is_ru(), "Give short answers.", "Отвечай кратко."),
            AnswerStyle::Detailed => text(
                next.ui_is_ru(),
                "Give detailed answers.",
                "Отвечай подробно.",
            ),
        };
        let note = [run.goal.as_str(), style]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if next.meeting_context != note {
            // A task-specific profile leaves the original call profile available.
            let title: String = run
                .goal
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(48)
                .collect();
            let prior = next.meeting_context.clone();
            if !prior.is_empty() && !next.context_profiles.iter().any(|p| p.context == prior) {
                if next.active_profile_index().is_none() {
                    let base = text(next.ui_is_ru(), "Previous call", "Предыдущий созвон");
                    let mut name = base.to_owned();
                    let mut index = 2;
                    while next.context_profiles.iter().any(|p| p.name == name) {
                        name = format!("{base} ({index})");
                        index += 1;
                    }
                    next.add_profile(&name);
                }
                next.save_active_context(&prior);
            }
            let existing = next.context_profiles.iter().position(|p| p.context == note);
            if let Some(index) = existing {
                next.select_profile(index);
            } else {
                let mut name = title.clone();
                let mut suffix = 2;
                while next.context_profiles.iter().any(|p| p.name == name) {
                    name = format!("{title} ({suffix})");
                    suffix += 1;
                }
                next.add_profile(&name);
                next.save_active_context(&note);
            }
            changed = true;
        }
    }
    Ok(changed)
}

fn check_strata_latency(cfg: &config::Config, cancel: &AtomicBool, weak: &Window) -> String {
    use overlay_backend::local_ai;
    let ru = cfg.ui_is_ru();
    if cfg.ai_provider != "local" || !local_ai::is_managed_strata_endpoint(&cfg.ai_local_base_url) {
        return String::new();
    }
    // Reuse measurements made for this exact engine, configuration and model.
    let signature = std::fs::read(&cfg.ai_strata_config)
        .ok()
        .map(|bytes| guided_setup::setup_fingerprint(&bytes));
    let key = route_fingerprint(cfg);
    let Some(root) = overlay_backend::paths::data_root() else {
        return String::new();
    };
    let path = root.join("setup-strata-latency.json");
    let version = local_ai::strata_engine_version(&local_ai::default_root()).unwrap_or_default();
    let cache = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let result = if let Some(saved) = cache.filter(|r| {
        r["route"] == key
            && r["engine"] == version
            && r["locale"] == ru
            && r["configuration"] == serde_json::json!(signature)
    }) {
        saved
    } else {
        show(
            weak,
            1,
            text(
                ru,
                "Measuring short and long meeting answers…",
                "Измеряем отклик модели на коротком и длинном фрагментах созвона…",
            )
            .into(),
        );
        let Ok(measurements) = tuning::measure(cfg, cancel) else {
            return String::new();
        };
        let timings = measurements.map(|(first, end)| (first / 1000.0, end / 1000.0));
        let summary = if ru {
            format!("Первый текст / готовая подсказка: {:.1}/{:.1} с (короткий созвон), {:.1}/{:.1} с (длинный).",timings[0].0,timings[0].1,timings[1].0,timings[1].1)
        } else {
            format!("First text / complete answer: {:.1}/{:.1} s (short meeting), {:.1}/{:.1} s (long).",timings[0].0,timings[0].1,timings[1].0,timings[1].1)
        };
        let minutes = local_ai::adopted_strata().and_then(|f| local_ai::tuning_minutes(&f, cancel));
        let result = serde_json::json!({"route":key,"engine":version,"locale":ru,"configuration":signature,"summary":summary,"tuning_minutes":minutes});
        if !cancel.load(Ordering::Acquire) {
            let _ = overlay_backend::paths::replace_private(&path, result.to_string().as_bytes());
        }
        result
    };
    let minutes = result["tuning_minutes"]
        .as_i64()
        .unwrap_or_default()
        .clamp(0, 120) as i32;
    let window = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = window.upgrade() {
            w.set_strata_tune_minutes(minutes);
        }
    });
    let mut detail = result["summary"].as_str().unwrap_or("").to_owned();
    if let Some(min) = result["tuning_minutes"].as_u64() {
        detail.push_str(&if ru {
            format!(" План оптимизации Strata: {min} мин.")
        } else {
            format!(" Strata tuning estimate: {min} min.")
        });
    }
    detail
}

fn prepare_or_apply(
    weak: &Window,
    pending: &Pending,
    cfg: &config::SharedConfig,
    state: &SharedState,
    cancel: &AtomicBool,
    confirm: bool,
    notice: &str,
) {
    let ru = cfg.read().ui_is_ru();
    loop {
        if cancel.load(Ordering::Acquire) {
            show(
                weak,
                0,
                text(ru, "Setup cancelled.", "Настройка отменена.").into(),
            );
            return;
        }
        let Some(run) = pending.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return;
        };
        let Some(model) = run.choices.first() else {
            let detail = if notice.is_empty() {
                text(
                    ru,
                    "No working model was found. Connect a model server, or press Choose another model and enter a model name or Hugging Face link.",
                    "Работающая модель не найдена. Подключите сервер или нажмите «Выбрать другую модель» и укажите название либо ссылку Hugging Face.",
                )
            } else {
                notice
            };
            show(weak, 5, detail.to_owned());
            return;
        };
        let title = model.title(&run.before);
        let candidate = model.candidate();
        if model.needs_download() && !confirm {
            let reason = model.reason(ru);
            let weights = candidate.download_mib;
            let engine = match model {
                Model::Hub(..) | Model::Pinned(..) | Model::File(_) | Model::Retry { .. } => {
                    overlay_backend::local_ai::gguf_engine_download_bytes(
                        &overlay_backend::local_ai::default_root(),
                    )
                    .ok()
                    .map(|bytes| bytes.div_ceil(1 << 20))
                }
                _ => None,
            };
            if cancel.load(Ordering::Acquire) {
                continue;
            }
            let estimate = match model {
                Model::Retry {
                    verified: true, ..
                } => text(
                    ru,
                    "The verified weights stay on this PC. Only the language engine is installed or retried.",
                    "Проверенные веса остаются на этом ПК. Устанавливается или повторяется только языковой движок.",
                )
                .to_string(),
                Model::Retry {
                    verified: false, ..
                }
                | Model::File(_) => text(
                    ru,
                    "The model file is already on this PC. Only the language engine is installed.",
                    "Файл модели уже находится на этом ПК. Устанавливается только языковой движок.",
                )
                .to_string(),
                _ => match (ru, engine) {
                    (true, Some(size)) => format!(
                        "Загрузка: {} МиБ (веса {weights}, движок {size}).",
                        u64::from(weights) + size
                    ),
                    (false, Some(size)) => format!(
                        "Download: {} MiB ({weights} weights, {size} engine).",
                        u64::from(weights) + size
                    ),
                    (true, None) => {
                        format!("Веса: {weights} МиБ. Размер компонентов движка уточнит установщик.")
                    }
                    (false, None) => format!(
                        "Weights: {weights} MiB. The installer determines the engine component size."
                    ),
                },
            };
            show(weak, 2, format!("{notice}{title}\n{reason}\n{estimate}"));
            return;
        }
        show(
            weak,
            1,
            format!("{} {title}", text(ru, "Testing", "Проверяем")),
        );
        let activation =
            models::activate(model, &run, cfg, state, cancel, &|p| progress(weak, p, ru));
        if cancel.load(Ordering::Acquire) {
            show(
                weak,
                0,
                text(ru, "Setup cancelled.", "Настройка отменена.").into(),
            );
            return;
        }
        match activation {
            Err(error) if error.is::<models::RestoreUnavailable>() => {
                show(weak,5,text(ru,"The previous local model is still selected, but its server did not answer after restart. Reconnect it or choose another model.","Предыдущая локальная модель по-прежнему выбрана. Её сервер не ответил после перезапуска. Переподключите его или выберите другую модель.").into());
                return;
            }
            Err(error) => {
                let kept = text(
                    ru,
                    "No model switch was saved; the previous answering route is unchanged.",
                    "Смена модели не сохранена, прежний маршрут ответа не изменён.",
                );
                let retry = error.downcast_ref::<models::SetupFailure>();
                let detail = match retry {
                    Some(failure) => format!(
                        "{notice}{}\n{}\n{kept}",
                        failure.notice(ru),
                        failure.next_action(ru)
                    ),
                    None => format!(
                        "{notice}{}\n{kept}",
                        text(
                            ru,
                            "Setup could not finish the model change. Press Install and test to retry, or press Choose another model.",
                            "Не удалось завершить смену модели. Нажмите «Установить и проверить», чтобы повторить, или «Выбрать другую модель».",
                        )
                    ),
                };
                // Retrying from phase 2 reuses the stored Run: no new planner
                // request and no second model choice. Engine and launch
                // failures replace the download source with the on-disk file;
                // the verified flag only changes the wording, never the check.
                if let Some(failure) = retry {
                    if let Some((path, verified)) = failure.retry() {
                        let mut slot = pending.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(plan) = slot.as_mut() {
                            if let Some(first) = plan.choices.first_mut() {
                                *first = Model::Retry {
                                    path: path.to_path_buf(),
                                    verified,
                                };
                            }
                        }
                    }
                }
                show(
                    weak,
                    2,
                    format!(
                        "{detail}\n{}",
                        text(
                            ru,
                            "Or press Choose another model.",
                            "Либо нажмите «Выбрать другую модель»."
                        )
                    ),
                );
                return;
            }
            Ok(()) => {}
        }
        {
            let now = cfg.read().clone();
            if let Some(path) = checkpoint_path() {
                let _ = overlay_backend::paths::replace_private(
                    &path,
                    route_fingerprint(&now).as_bytes(),
                );
            }
            let timing = check_strata_latency(&now, cancel, weak);
            show(
                weak,
                3,
                format!("{notice}{}\n{timing}", speech_status(&now)),
            );
            return;
        }
    }
}

pub(super) fn wire(
    win: &WizardWindow,
    cfg: &config::SharedConfig,
    state: &SharedState,
    cancel: &Arc<AtomicBool>,
) {
    win.set_automatic_available(true);
    let snapshot = cfg.read().clone();
    if resume_speech(&snapshot) {
        win.set_automatic_phase(3);
        win.set_setup_detail(speech_status(&snapshot).into());
    }
    let pending: Pending = Default::default();
    {
        let (weak, cfg, state, cancel, pending) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            cancel.clone(),
            pending.clone(),
        );
        win.on_automatic_start(move |goal, link, query| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_setup_busy() {
                return;
            }
            let before = cfg.read().clone();
            let ru = before.ui_is_ru();
            if state
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .timer_active
            {
                w.set_setup_detail(
                    text(
                        ru,
                        "Finish the current call before changing the setup.",
                        "Завершите текущий созвон перед настройкой.",
                    )
                    .into(),
                );
                return;
            }
            if before.deep_lock {
                w.set_setup_detail(overlay_backend::deep_lock::lifecycle_guard_notice(ru).into());
                return;
            }
            let goal = goal.trim().to_string();
            let query = query.trim().to_string();
            if goal.len() > 768 || query.len() > 1024 {
                w.set_setup_detail(
                    text(
                        ru,
                        "Shorten the goal or model name.",
                        "Сократите описание или название модели.",
                    )
                    .into(),
                );
                return;
            }
            w.set_strata_tune_minutes(0);
            w.set_setup_busy(true);
            w.set_automatic_phase(1);
            w.set_setup_detail(
                text(
                    ru,
                    "Checking connections, models and hardware…",
                    "Проверяем подключения, модели и оборудование…",
                )
                .into(),
            );
            cancel.store(false, Ordering::Release);
            let (weak, cfg, state, cancel, pending) = (
                weak.clone(),
                cfg.clone(),
                state.clone(),
                cancel.clone(),
                pending.clone(),
            );
            std::thread::spawn(move || {
                let Ok(_worker) = SETUP_WORK.try_lock() else {
                    show(
                        &weak,
                        0,
                        text(
                            ru,
                            "The previous check is finishing. Try again in a moment.",
                            "Завершается предыдущая проверка. Повторите через несколько секунд.",
                        )
                        .into(),
                    );
                    return;
                };
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    show(
                        &weak,
                        0,
                        text(
                            ru,
                            "Setup could not start.",
                            "Не удалось запустить настройку.",
                        )
                        .into(),
                    );
                    return;
                };
                let list = match models::discover(&rt, &before, &query, &goal, &cancel, &|p| {
                    progress(&weak, p, ru)
                }) {
                    Ok(list) => list,
                    Err(_) if cancel.load(Ordering::Acquire) => {
                        show(
                            &weak,
                            0,
                            text(ru, "Setup cancelled.", "Настройка отменена.").into(),
                        );
                        return;
                    }
                    // Discovery only returns a localized resource estimate here;
                    // transport errors and local paths stay inside the catalogue.
                    Err(error) => {
                        show(&weak, 5, error.to_string());
                        return;
                    }
                };
                let mut order: Vec<_> = (0..list.len().min(4)).collect();
                let mut style = AnswerStyle::Keep;
                let mut disable = false;
                let mut plan_error = None;
                let new_link = !link.trim().is_empty();
                let local_only = models::asks_local_only(&goal);
                // An explicit offline request means no planner request at all.
                let skip_plan = local_only
                    || (!new_link && models::skip_plan_for_verified_route(&list, &goal));
                if !list.is_empty()
                    && !skip_plan
                    && (!link.trim().is_empty() || guided_setup::has_identity())
                    && !cancel.load(Ordering::Acquire)
                {
                    let offered = list.iter().map(Model::candidate).collect::<Vec<_>>();
                    match request_plan(&rt, &link, &goal, &offered, ru) {
                        Ok(plan) => {
                            order = plan.order;
                            style = plan.answer_style;
                            disable = plan.disable_screenshots;
                        }
                        Err(error) => plan_error = Some(error),
                    }
                } else if !goal.is_empty() && !list.is_empty() && !skip_plan {
                    plan_error = Some(guided_setup::Error::MissingLink);
                }
                let mut order = models::merge_plan_order(order, list.len());
                models::prefer_verified_route(&mut order, &list, &goal);
                models::prefer_local_only(&mut order, &list, &goal);
                let first = order.first().and_then(|&index| list.get(index));
                let mut notice = String::new();
                if let Some(error) = plan_error {
                    // A failed planner no longer drops the goal or the working
                    // local path; the notice names the button that comes next.
                    let reason = match error {
                        guided_setup::Error::MissingLink => text(
                            ru,
                            "The setup assistant needs a VPNRouter subscription link to derive answer length and screenshots.",
                            "Помощнику по настройке нужна ссылка подписки VPNRouter, чтобы определить длину ответа и скриншоты.",
                        )
                        .to_owned(),
                        other => other.message(ru),
                    };
                    notice = format!(
                        "{} ",
                        models::plan_failure_notice(&reason, ru, &goal, first)
                    );
                }
                if local_only && !goal.is_empty() && notice.is_empty() {
                    notice = format!(
                        "{} ",
                        text(
                            ru,
                            "Fully local setup: the online planner is not contacted. Your call description is kept; answer length and screenshots are not derived from it.",
                            "Полностью локальная настройка: онлайн-помощник не вызывается. Описание созвона сохранено; длина ответа и скриншоты из него не настраиваются.",
                        )
                    );
                }
                let choices = order
                    .into_iter()
                    .filter_map(|index| list.get(index).cloned())
                    .collect();
                *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(Run {
                    before,
                    choices,
                    style,
                    disable_screenshots: disable,
                    goal,
                });
                prepare_or_apply(&weak, &pending, &cfg, &state, &cancel, false, &notice);
            });
        });
    }
    {
        let (weak, cfg, state, cancel, pending) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            cancel.clone(),
            pending.clone(),
        );
        win.on_automatic_continue(move || {
            let Some(w) = weak.upgrade() else { return };
            let phase = w.get_automatic_phase();
            let optimize = phase == 3 && w.get_strata_tune_minutes() > 0 && w.get_automatic_tune();
            if w.get_setup_busy() || !matches!(phase, 2 | 3) {
                return;
            }
            cancel.store(false, Ordering::Release);
            w.set_setup_busy(true);
            w.set_automatic_phase(1);
            let (weak, cfg, state, cancel, pending) = (
                weak.clone(),
                cfg.clone(),
                state.clone(),
                cancel.clone(),
                pending.clone(),
            );
            let ru = cfg.read().ui_is_ru();
            std::thread::spawn(move || {
                let Ok(_worker) = SETUP_WORK.try_lock() else {
                    show(&weak,phase,text(ru,"The previous check is finishing. Try again in a moment.","Завершается предыдущая проверка. Повторите через несколько секунд.").into());
                    return;
                };
                if phase == 2 {
                    prepare_or_apply(&weak, &pending, &cfg, &state, &cancel, true, "");
                    return;
                }
                match super::speech::verify(&cfg, &state, &cancel, ru, &|p| progress(&weak, p, ru)) {
                    Ok(phrase) => {
                        let tuning_status = if optimize {
                            match tuning::run(&cfg, &state, &cancel, &weak, &phrase) {
                                Ok(status)=>status,
                                Err(_)=>text(ru,"Strata tuning did not finish.", "Оптимизация Strata не завершилась."),
                            }
                        } else {""};
                        let words = phrase.words;
                        let snapshot=cfg.read().clone();
                        let answer=tokio::runtime::Builder::new_current_thread().enable_all().build().ok()
                            .and_then(|rt|models::current_answer(&rt,&snapshot));
                        if cancel.load(Ordering::Acquire) { show(&weak,3,speech_status(&snapshot));return;}
                        let valid = {let live=cfg.read(); !live.deep_lock && models::unchanged(&live, &snapshot)};
                        if answer.is_none() || !valid {
                            forget_speech();
                            show(&weak,0,text(ru,"Sound and speech passed. The answering model changed or disconnected. Run setup to reconnect it.","Звук и речь проверены. Модель изменилась или отключилась. Запустите настройку для переподключения.").into());return;
                        }
                        forget_speech();
                        show(&weak,4,format!("{} {}. {} {words}\n{} {tuning_status}",text(ru,"Ready for the call. Answering model:","К созвону всё готово. Отвечает модель:"),snapshot.ai_endpoint(false).model,text(ru,"Microphone and system audio passed. Recognized:","Микрофон и системный звук проверены. Распознано:"),call_settings(&snapshot)));
                    },
                    Err(msg) => show(
                        &weak,
                        3,
                        format!("{msg}\n{}", speech::prompt(ru)),
                    ),
                }
            });
        });
    }
    let weak = win.as_weak();
    let cancel = cancel.clone();
    win.on_automatic_stop(move || {
        cancel.store(true, Ordering::Release);
        if let Some(w) = weak.upgrade() {
            if !w.get_setup_busy() {
                forget_speech();
                w.set_automatic_phase(0);
                w.set_setup_detail(SharedString::default());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_preserves_an_unnamed_call_and_rejects_concurrent_edits() {
        let mut before = config::Config::defaults();
        before.ui_language = "en".into();
        before.vision_provider = "local".into();
        before.meeting_context = "Earlier notes".into();
        before.context_profiles.clear();
        before.active_profile = None;
        let run = Run {
            before: before.clone(),
            choices: vec![],
            style: AnswerStyle::Short,
            disable_screenshots: true,
            goal: "Interview".into(),
        };
        let mut next = before.clone();
        assert_eq!(stage_preferences(&run, &mut next).ok(), Some(true));
        assert_eq!(next.vision_provider, "off");
        assert_eq!(next.meeting_context, "Interview\nGive short answers.");
        assert!(next
            .context_profiles
            .iter()
            .any(|p| p.context == "Earlier notes"));
        before.meeting_context = "Edited while checking".into();
        assert!(stage_preferences(&run, &mut before).is_err());
        assert_eq!(before.vision_provider, "local");
    }
}
