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
use models::Model;

#[derive(Clone)]
struct Run {
    before: config::Config,
    choices: Vec<Model>,
    style: AnswerStyle,
    disable_screenshots: bool,
    goal: String,
}

// Respect a gateway-wide cooldown across wizard closes and retries.
static RETRY_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

fn request_plan(
    rt: &tokio::runtime::Runtime,
    link: &str,
    goal: &str,
    candidates: &[guided_setup::SetupCandidate],
    ru: bool,
) -> Result<guided_setup::SetupPlan, guided_setup::Error> {
    let now = std::time::Instant::now();
    if let Some(remaining) = RETRY_AT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .and_then(|t| t.checked_duration_since(now))
    {
        return Err(guided_setup::Error::RetryAfter(
            remaining.as_secs().saturating_add(1) as u32,
        ));
    }
    let result = rt.block_on(guided_setup::plan(link, goal, candidates, ru));
    if let Err(guided_setup::Error::RetryAfter(seconds)) = &result {
        *RETRY_AT.lock().unwrap_or_else(|e| e.into_inner()) =
            now.checked_add(std::time::Duration::from_secs(u64::from(*seconds)));
    }
    result
}

type Pending = Arc<Mutex<Option<Run>>>;
type Window = slint::Weak<WizardWindow>;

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

fn apply_preferences(
    run: &Run,
    shared: &config::SharedConfig,
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let mut live = shared.write();
    anyhow::ensure!(
        !live.deep_lock && !cancel.load(Ordering::Acquire),
        "cancelled"
    );
    let mut next = live.clone();
    let mut changed = false;
    if run.disable_screenshots && live.vision_provider == run.before.vision_provider {
        next.vision_provider = "off".into();
        changed = true;
    }
    if !run.goal.is_empty()
        && live.meeting_context == run.before.meeting_context
        && live.active_profile == run.before.active_profile
    {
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
        if !next.meeting_context.ends_with(&note) {
            // A task-specific profile leaves the original call profile available.
            let title: String = run
                .goal
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(48)
                .collect();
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
    if changed {
        config::save(&next)?;
        *live = next;
    }
    Ok(())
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
            show(
                weak,
                5,
                text(
                    ru,
                    "No working model was found. Connect your server or choose another model.",
                    "Работающая модель не найдена. Подключите сервер или выберите другую модель.",
                )
                .into(),
            );
            return;
        };
        let title = model.title(&run.before);
        let candidate = model.candidate();
        if model.needs_download() && !confirm {
            let reason = model.reason(ru);
            let estimate = if candidate.download_mib == 0 {
                text(
                    ru,
                    "The engine is required; its download size depends on the build.",
                    "Нужен движок; размер загрузки зависит от сборки.",
                )
                .to_owned()
            } else if ru {
                format!(
                    "Веса: {} МиБ; файлы движка могут понадобиться отдельно.",
                    candidate.download_mib
                )
            } else {
                format!(
                    "Weights: {} MiB; engine files may also be required.",
                    candidate.download_mib
                )
            };
            show(weak, 2, format!("{notice}{title}\n{reason}\n{estimate}"));
            return;
        }
        show(
            weak,
            1,
            format!("{} {title}", text(ru, "Testing", "Проверяем")),
        );
        if models::activate(model, &run.before, cfg, state, cancel, &|p| {
            progress(weak, p, ru)
        })
        .is_ok()
        {
            if apply_preferences(&run, cfg, cancel).is_err() {
                show(weak,0,text(ru,"The model answered. Start setup again to apply the call preferences.","Модель ответила. Запустите настройку снова для применения пожеланий к созвону.").into());
                return;
            }
            show(
                weak,
                3,
                format!(
                    "{notice}{} {title}. {}\n{}",
                    text(ru, "Model ready:", "Модель готова:"),
                    super::speech::prompt(ru),
                    text(ru,"If speech recognition needs repair, Suflyor will install local Whisper (up to 834 MiB of weights plus the CPU engine).","Если распознавание потребует восстановления, Суфлёр установит локальный GigaAM (до 215 МиБ).")
                ),
            );
            return;
        }
        let mut slot = pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(plan) = slot.as_mut() {
            plan.choices.remove(0);
        }
        drop(slot);
        if confirm {
            prepare_or_apply(
                weak,
                pending,
                cfg,
                state,
                cancel,
                false,
                text(
                    ru,
                    "The first model did not start. ",
                    "Первая модель не запустилась. ",
                ),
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
                let Ok(list) =
                    models::discover(&rt, &before, &query, &cancel, &|p| progress(&weak, p, ru))
                else {
                    show(
                        &weak,
                        0,
                        text(
                            ru,
                            "Model discovery stopped. Retry setup.",
                            "Поиск моделей остановлен. Повторите настройку.",
                        )
                        .into(),
                    );
                    return;
                };
                let mut order: Vec<_> = (0..list.len().min(4)).collect();
                let mut style = AnswerStyle::Keep;
                let mut disable = false;
                let mut notice = String::new();
                if !list.is_empty()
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
                        Err(e) => {
                            if !goal.is_empty() {
                                show(&weak, 0, e.message(ru));
                                return;
                            }
                            notice = format!("{} ", e.message(ru));
                        }
                    }
                } else if !goal.is_empty() && !list.is_empty() {
                    show(&weak, 0, guided_setup::Error::MissingLink.message(ru));
                    return;
                }
                let choices = order
                    .into_iter()
                    .filter_map(|i| list.get(i).cloned())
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
            if w.get_setup_busy() || !matches!(phase, 2 | 3) {
                return;
            }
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
                if phase == 2 {
                    prepare_or_apply(&weak, &pending, &cfg, &state, &cancel, true, "");
                    return;
                }
                match super::speech::verify(&cfg, &state, &cancel, ru, &|p| progress(&weak, p, ru)) {
                    Ok(words) => show(
                        &weak,
                        4,
                        format!(
                            "{} {words}",
                            text(
                                ru,
                                "Ready for the call. Recognized:",
                                "Всё готово к созвону. Распознано:"
                            )
                        ),
                    ),
                    Err(msg) => show(
                        &weak,
                        if cancel.load(Ordering::Acquire) { 0 } else { 3 },
                        msg,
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
                w.set_automatic_phase(0);
                w.set_setup_detail(SharedString::default());
            }
        }
    });
}
