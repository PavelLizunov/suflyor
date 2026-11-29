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
        return Err(guided_setup::Error::RetryAfter(remaining.as_secs().saturating_add(1).min(u64::from(u32::MAX)) as u32));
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

// Only a fingerprint goes to disk. Reopening after a verified model can go
// straight back to the phrase even if the user just changed audio devices.
fn checkpoint_path() -> Option<std::path::PathBuf> {
    Some(overlay_backend::paths::data_root()?.join("setup-awaiting-speech"))
}
fn route_fingerprint(cfg:&config::Config)->String {
    use sha2::{Digest,Sha256};
    let target=cfg.ai_endpoint(false);
    let fields=serde_json::json!([cfg.ai_provider,target.base_url,target.model,target.bearer,cfg.ai_local_custom_gguf,cfg.ai_strata_config,cfg.active_profile,cfg.meeting_context,cfg.vision_provider]);
    format!("{:x}",Sha256::digest(fields.to_string().as_bytes()))
}
fn resume_speech(cfg:&config::Config)->bool {
    !cfg.deep_lock && checkpoint_path().and_then(|p|std::fs::read_to_string(p).ok()).is_some_and(|key|key==route_fingerprint(cfg))
}
fn forget_speech() {
    if let Some(p)=checkpoint_path() {let _=std::fs::remove_file(p);}
}
fn speech_status(cfg:&config::Config)->String {
    let ru=cfg.ui_is_ru();
    let model=cfg.ai_endpoint(false).model;
    let download=text(ru,"If recognition needs repair: up to 834 MiB for Whisper weights plus its CPU engine.","Если понадобится восстановить распознавание: до 215 МиБ для GigaAM.");
    format!("{} {model}. {}\n{download}",text(ru,"Model ready:","Модель готова:"),super::speech::prompt(ru))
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

fn check_strata_latency(cfg:&config::Config,cancel:&AtomicBool,weak:&Window)->String {
    use overlay_backend::{ai::benchmark,local_ai};
    let ru=cfg.ui_is_ru();
    if cfg.ai_provider!="local" || !local_ai::is_managed_strata_endpoint(&cfg.ai_local_base_url) {return String::new();}
    // Reuse measurements made for this exact engine, configuration and model.
    let key=route_fingerprint(cfg);
    let Some(root)=overlay_backend::paths::data_root() else{return String::new()};
    let path=root.join("setup-strata-latency.json");
    let version=local_ai::strata_engine_version(&local_ai::default_root()).unwrap_or_default();
    let cache=std::fs::read(&path).ok().and_then(|b|serde_json::from_slice::<serde_json::Value>(&b).ok());
    let result=if let Some(saved)=cache.filter(|r| r["route"]==key && r["engine"]==version && r["locale"]==ru) {saved}
    else {
        show(weak,1,text(ru,"Measuring short and long meeting answers…","Измеряем отклик модели на коротком и длинном фрагментах созвона…").into());
        let Ok(rt)=tokio::runtime::Builder::new_current_thread().enable_all().build() else{return String::new()};
        let mut timings=Vec::new();
        for long in [false,true] {
            let Ok(sample)=rt.block_on(benchmark::meeting_sample(cfg.ai_endpoint(false),long,cancel)) else{return String::new()};
            let Some(first)=sample.first_token_ms else{return String::new()};
            timings.push((first/1000.0,sample.total_ms/1000.0));
        }
        let summary=if ru {format!("Первый текст / готовая подсказка: {:.1}/{:.1} с (короткий созвон), {:.1}/{:.1} с (длинный).",timings[0].0,timings[0].1,timings[1].0,timings[1].1)}
            else {format!("First text / complete answer: {:.1}/{:.1} s (short meeting), {:.1}/{:.1} s (long).",timings[0].0,timings[0].1,timings[1].0,timings[1].1)};
        let minutes=local_ai::adopted_strata().and_then(|f|local_ai::tuning_minutes(&f,cancel));
        let result=serde_json::json!({"route":key,"engine":version,"locale":ru,"summary":summary,"tuning_minutes":minutes});
        if !cancel.load(Ordering::Acquire){let _=overlay_backend::paths::replace_private(&path,result.to_string().as_bytes());}
        result
    };
    let mut detail=result["summary"].as_str().unwrap_or("").to_owned();
    if let Some(min)=result["tuning_minutes"].as_u64(){detail.push_str(&if ru{format!(" План оптимизации Strata: {min} мин.")}else{format!(" Strata tuning estimate: {min} min.")});}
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
            let weights = candidate.download_mib;
            let engine = match model {
                Model::Hub(..) | Model::File(_) => overlay_backend::local_ai::gguf_engine_download_bytes(&overlay_backend::local_ai::default_root()).ok().map(|bytes|bytes.div_ceil(1<<20)),
                _=>None,
            };
            if cancel.load(Ordering::Acquire) {continue;}
            let estimate = match (ru,engine) {
                (true,Some(size))=>format!("Загрузка: {} МиБ (веса {weights}, движок {size}).", u64::from(weights)+size),
                (false,Some(size))=>format!("Download: {} MiB ({weights} weights, {size} engine).",u64::from(weights)+size),
                (true,None)=>format!("Веса: {weights} МиБ. Размер компонентов движка уточнит установщик."),
                (false,None)=>format!("Weights: {weights} MiB. The installer determines the engine component size."),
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
            let now=cfg.read().clone();
            if let Some(path)=checkpoint_path() {
                let _=overlay_backend::paths::replace_private(&path,route_fingerprint(&now).as_bytes());
            }
            let timing=check_strata_latency(&now,cancel,weak);
            if cancel.load(Ordering::Acquire) {continue;}
            show(weak,3,format!("{notice}{}\n{timing}",speech_status(&now)));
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
    let snapshot=cfg.read().clone();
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
            if state.lock().unwrap_or_else(|err|err.into_inner()).timer_active {
                w.set_setup_detail(text(ru,"Finish the current call before changing the setup.","Завершите текущий созвон перед настройкой.").into()); return;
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
                let list=match models::discover(&rt,&before,&query,&cancel,&|p|progress(&weak,p,ru)) {
                    Ok(list)=>list,
                    Err(_) if cancel.load(Ordering::Acquire)=>{show(&weak,0,text(ru,"Setup cancelled.","Настройка отменена.").into());return;}
                    // Discovery only returns a localized resource estimate here;
                    // transport errors and local paths stay inside the catalogue.
                    Err(error)=>{show(&weak,5,error.to_string());return;}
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
                    Ok(words) => {
                        let snapshot=cfg.read().clone();
                        let answer=tokio::runtime::Builder::new_current_thread().enable_all().build().ok()
                            .and_then(|rt|models::current_answer(&rt,&snapshot));
                        if cancel.load(Ordering::Acquire) { show(&weak,0,text(ru,"Setup cancelled.","Настройка отменена.").into());return;}
                        if answer.is_none() || !models::unchanged(&cfg.read(), &snapshot) || cfg.read().deep_lock {
                            forget_speech();
                            show(&weak,0,text(ru,"Sound and speech passed. The answering model changed or disconnected. Run setup to reconnect it.","Звук и речь проверены. Модель изменилась или отключилась. Запустите настройку для переподключения.").into());return;
                        }
                        forget_speech();
                        show(&weak,4,format!("{} {}. {} {words}",text(ru,"Ready for the call. Answering model:","К созвону всё готово. Отвечает модель:"),snapshot.ai_endpoint(false).model,text(ru,"Microphone and system audio passed. Recognized:","Микрофон и системный звук проверены. Распознано:")));
                    },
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
        forget_speech();
        cancel.store(true, Ordering::Release);
        if let Some(w) = weak.upgrade() {
            if !w.get_setup_busy() {
                w.set_automatic_phase(0);
                w.set_setup_detail(SharedString::default());
            }
        }
    });
}
