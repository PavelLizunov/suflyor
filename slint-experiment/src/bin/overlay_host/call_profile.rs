use super::{config, refresh_profiles, ComponentHandle, SettingsWindow, SharedString};

pub(super) fn wire(win: &SettingsWindow, cfg: &config::SharedConfig) {
    let (weak, shared) = (win.as_weak(), cfg.clone());
    win.on_draft_call_profile(move |link, seed| {
        let Some(w) = weak.upgrade() else { return };
        if w.get_call_draft_busy() {
            return;
        }
        let ru = shared.read().ui_is_ru();
        let original_name = w.get_call_draft_name().to_string();
        let original_context = w.get_call_draft_context().to_string();
        w.set_call_draft_busy(true);
        w.set_call_draft_status("".into());
        let weak = weak.clone();
        let seed = seed.to_string();
        let link = link.to_string();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| {
                    if ru {
                        "Не удалось начать подготовку профиля.".to_owned()
                    } else {
                        "Could not start profile preparation.".to_owned()
                    }
                })
                .and_then(|rt| {
                    rt.block_on(overlay_backend::guided_setup::draft_profile(
                        &link, &seed, ru,
                    ))
                    .map_err(|e| e.message(ru))
                });
            let _ = slint::invoke_from_event_loop(move || {
                let Some(w) = weak.upgrade() else { return };
                w.set_call_draft_busy(false);
                if w.get_call_seed().as_str() != seed
                    || w.get_call_draft_name().as_str() != original_name
                    || w.get_call_draft_context().as_str() != original_context
                {
                    return;
                }
                match result {
                    Ok(draft) => {
                        w.set_call_draft_name(draft.name.into());
                        w.set_call_draft_context(draft.context.into());
                    }
                    Err(msg) => w.set_call_draft_status(msg.into()),
                }
            });
        });
    });
    let (weak, shared) = (win.as_weak(), cfg.clone());
    win.on_use_call_draft(move |name, context| {
        let Some(w) = weak.upgrade() else { return };
        let mut c = shared.write();
        let ru = c.ui_is_ru();
        if !super::profile_editor::can_switch(&w, &c) {
            w.set_call_draft_status(w.get_meeting_context_result());
            return;
        }
        let mut next = c.clone();
        if context.trim().is_empty() || next.add_profile(name.trim()).is_none() {
            w.set_call_draft_status(
                if ru {
                    "Введите уникальное имя профиля и контекст встречи."
                } else {
                    "Enter a unique profile name and meeting context."
                }
                .into(),
            );
            return;
        }
        next.save_active_context(context.trim());
        if config::save(&next).is_err() {
            w.set_call_draft_status(
                if ru {
                    "Не удалось сохранить профиль."
                } else {
                    "Could not save this profile."
                }
                .into(),
            );
            return;
        }
        *c = next;
        refresh_profiles(&w, &c);
        w.set_call_draft_name("".into());
        w.set_call_draft_context("".into());
        w.set_call_seed("".into());
        w.set_call_draft_status(SharedString::from(if ru {
            format!("Активный профиль — {}", name.trim())
        } else {
            format!("Active profile — {}", name.trim())
        }));
    });
}
