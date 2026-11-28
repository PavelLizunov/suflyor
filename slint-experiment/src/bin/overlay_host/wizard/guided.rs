use super::{config, ComponentHandle, SharedString, WizardWindow};
use overlay_backend::{
    ai,
    guided_setup::{self, Choice},
    local_ai::{self, StrataHardware, StrataSetupProfile},
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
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

fn same_route(current: &config::Config, before: &config::Config) -> bool {
    current.ai_provider == before.ai_provider
        && current.ai_local_base_url == before.ai_local_base_url
        && current.ai_local_model == before.ai_local_model
        && current.ai_local_bearer == before.ai_local_bearer
        && current.ai_strata_dir == before.ai_strata_dir
        && current.ai_strata_config == before.ai_strata_config
}

fn probe(rt: &tokio::runtime::Runtime, cfg: &config::Config) -> bool {
    let endpoint = cfg.ai_endpoint(false);
    if !endpoint.is_local || endpoint.model.trim().is_empty() {
        return false;
    }
    let msg = ai::ChatMessage {
        role: "user".into(),
        content: ai::MessageContent::Text("Reply OK.".into()),
    };
    rt.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(20),
            ai::complete_endpoint(&endpoint, vec![msg], 12),
        )
        .await
    })
    .is_ok_and(|answer| answer.is_ok_and(|s| !s.trim().is_empty()))
}

pub(super) fn wire(
    win: &WizardWindow,
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
) -> Arc<AtomicBool> {
    let plans = Rc::new(RefCell::new(None::<Plan>));
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let (weak, cfg, plans, cancelled) =
            (win.as_weak(), cfg.clone(), plans.clone(), cancelled.clone());
        win.on_suggest_setup(move |link| {
            let Some(w) = weak.upgrade() else { return };
            if w.get_setup_busy() {
                return;
            }
            plans.borrow_mut().take();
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
            // The result travels back through the window, which owns the plan callback.
            let link = link.to_string();
            let before_for_save = before.clone();
            *plans.borrow_mut() = Some(Plan {
                choice: Choice::ConnectServer,
                before: before_for_save,
            });
            std::thread::spawn(move || {
                let hw = StrataHardware::detect();
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let installed = local_ai::strata_installed(&local_ai::default_root())
                    || local_ai::strata_reachable()
                    || (before.ai_provider == "local"
                        && rt.as_ref().is_ok_and(|r| probe(r, &before)));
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
                            Err(e) => notice = format!("{} ", e.label(ru)),
                            _ => {}
                        }
                    }
                }
                if cancel.load(Ordering::Acquire) {
                    return;
                }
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
            let Some(mut plan) = plans.borrow().clone() else {
                return;
            };
            plan.choice = match w.get_setup_action() {
                1 => Choice::UseInstalled,
                2 => Choice::StrataSq10,
                3 => Choice::StrataSq15,
                _ => return,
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
            let (weak, cfg, cancel) = (weak.clone(), cfg.clone(), cancel.clone());
            std::thread::spawn(move || {
                let _busy = busy;
                let result = apply(&plan, &cfg, &cancel, ru);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.set_setup_busy(false);
                        match result {
                            Ok(model) => {
                                w.set_setup_action(0);
                                w.set_ai_level(0);
                                let msg = if ru {
                                    format!("Готово. Модель ответила: {model}")
                                } else {
                                    format!("Ready. Model answered: {model}")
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
    cancelled
}

fn apply(
    plan: &Plan,
    shared: &config::SharedConfig,
    cancel: &AtomicBool,
    ru: bool,
) -> Result<String, &'static str> {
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
    let check = || {
        let c = shared.read();
        !c.deep_lock && same_route(&c, &plan.before) && !cancel.load(Ordering::Acquire)
    };
    if !check() {
        return Err(changed);
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| failed)?;
    let root = local_ai::default_root();
    let mut chosen = plan.before.clone();
    let reuse = matches!(plan.choice, Choice::UseInstalled)
        && chosen.ai_provider == "local"
        && probe(&rt, &chosen);
    if !reuse {
        let _permit = rt
            .block_on(ai::acquire_exclusive_ai())
            .map_err(|_| failed)?;
        let _guard =
            local_ai::blocking_acquire_lifecycle(&local_ai::lifecycle_lock()).ok_or(failed)?;
        if !check() {
            return Err(changed);
        }
        let profile = match plan.choice {
            Choice::StrataSq10 => Some(StrataSetupProfile::Sq10),
            Choice::StrataSq15 => Some(StrataSetupProfile::Sq15),
            Choice::UseInstalled => None,
            Choice::ConnectServer => return Err(changed),
        };
        if let Some(profile) = profile {
            if !matches!(
                (StrataHardware::detect().setup_profile(), profile),
                (Some(StrataSetupProfile::Sq10), StrataSetupProfile::Sq10)
                    | (Some(StrataSetupProfile::Sq15), StrataSetupProfile::Sq15)
            ) {
                return Err(changed);
            }
            local_ai::install_strata_profile(&root, profile, cancel, &|_| {}).map_err(|e| {
                if e.to_string().contains("disk space") {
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
        }
        if !check() {
            return Err(changed);
        }
        let ready = if local_ai::strata_reachable() && !local_ai::strata_running() {
            local_ai::use_running_strata(&root)
        } else {
            local_ai::start_strata(&root, cancel, &|_| {})
        };
        if ready != local_ai::StrataStart::Ready {
            return Err(failed);
        }
        let id = local_ai::served_strata_model().ok_or(failed)?;
        local_ai::apply_strata_choice(&mut chosen, &id);
        chosen.ai_provider = "local".into();
    }
    // Merge only the confirmed route into the latest config so edits to profiles and devices survive.
    let mut c = shared.write();
    if c.deep_lock || !same_route(&c, &plan.before) || cancel.load(Ordering::Acquire) {
        return Err(changed);
    }
    let mut next = c.clone();
    if !reuse {
        local_ai::apply_strata_choice(&mut next, &chosen.ai_local_model);
        next.ai_local_bearer.clear();
        next.ai_provider = "local".into();
    }
    next.ai_local_thinking = false;
    config::save(&next).map_err(|_| {
        text(
            ru,
            "Could not save the verified connection.",
            "Не удалось сохранить проверенное подключение.",
        )
    })?;
    *c = next;
    ai::set_local_no_think(true);
    Ok(chosen.ai_local_model)
}
