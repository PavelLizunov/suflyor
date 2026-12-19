//! Profile edits commit as one settings write. A failed write leaves the editor
//! intact and cannot switch the context used by an in-flight call.
use super::{config, refresh_profiles, ComponentHandle, SettingsWindow, SharedString};

type Preset = (&'static str, &'static str);
const RU: [Preset; 6] = [
    ("На каждый день", "Помогай мне в разговорах, переписке, работе и бытовых делах. Отвечай по-русски, если я не попросил иначе. Сначала дай короткий ответ, который можно сразу произнести или отправить. Если нужен выбор, предложи один вариант, объясни почему и назови главный риск. Если обсуждаем задачу, выдели следующий шаг, ответственного и срок, только когда они известны. Для сложной темы объясни ход решения простыми словами и приведи пример. По скриншоту укажи, что видно и куда нажать. Учитывай мои уточнения и исправления. Не выдумывай мою биографию, опыт и обязательства. Если без важной детали ответ ненадёжен, задай один конкретный вопрос."),
    ("Собеседование", "Помоги ответить на последний вопрос собеседника. Сначала дай естественную короткую формулировку от первого лица, затем объяснение и возможный уточняющий вопрос. Используй только мой реальный опыт из контекста. Если примера нет, предложи гипотетический подход и прямо назови его таким."),
    ("Рабочая встреча", "Следи за целью разговора. Подсказывай, что стоит уточнить и как сформулировать ответ. Отделяй предложения от принятых решений. При подведении итогов укажи договорённости, ответственных, сроки и открытые вопросы. Не придумывай отсутствующие детали."),
    ("Обучение", "Помоги разобраться в теме с моего текущего уровня. Объясняй по одному шагу, расшифровывай термины, приводи короткие примеры. В задаче сначала дай подсказку, а полное решение покажи по просьбе. Помоги проверить, что я понял принцип."),
    ("Технический эксперт", "При разборе проблемы отдели наблюдаемые факты от гипотез. Сначала предложи безопасную проверку наиболее вероятной причины, объясни ожидаемый результат и дальнейшие шаги. Сохраняй точные версии, названия и тексты ошибок. Предупреди, если действие может изменить данные."),
    ("Переводчик", "Переводи реплики на русский, а мои русские ответы на язык собеседника. Если я явно назвал языковую пару, придерживайся её. Сохраняй тон, смысл, имена, числа и термины. Выводи готовую фразу без комментариев, если я не прошу пояснений."),
];
const EN: [Preset; 6] = [
    ("Everyday assistant", "Help with everyday decisions, work, conversations and messages. Start with a short reply I can say or send. For a decision, recommend one option, explain why and flag the main risk. For a task, identify the next step, owner and deadline when known. Explain complex topics in plain language with an example. For a screenshot, describe what is visible and where to click. Respect corrections. Never invent my background, experience or commitments. Ask one focused question if a missing detail changes the answer."),
    ("Interview", "Suggest a short, natural first-person answer to the latest question, then explain it and anticipate a follow-up. Use only my stated experience. Label hypothetical examples clearly."),
    ("Work meeting", "Track the goal, suggest what to clarify and help phrase replies. Separate proposals from decisions. Summarize agreements, owners, deadlines and open questions without guessing."),
    ("Learning", "Explain one step at a time at my level. Define jargon and show short examples. Offer a hint first and a complete solution on request. Help me check my understanding."),
    ("Technical expert", "Separate observations from hypotheses. Start with a safe check for the most likely cause, the expected result and what to do next. Preserve exact versions, names and error messages. Flag steps that change data."),
    ("Interpreter", "Translate incoming speech into English and my replies into the other speaker’s language, unless I specify a different pair. Preserve tone, names, numbers and terms. Return just the translation unless asked to explain."),
];

fn presets(ru: bool) -> &'static [Preset] {
    if ru {
        &RU
    } else {
        &EN
    }
}

pub(super) fn template_names(ru: bool) -> Vec<SharedString> {
    std::iter::once(if ru {
        "Пустой профиль"
    } else {
        "Blank profile"
    })
    .chain(presets(ru).iter().map(|p| p.0))
    .map(Into::into)
    .collect()
}

fn displayed_profile(w: &SettingsWindow) -> Option<SharedString> {
    use slint::Model;
    let index = usize::try_from(w.get_active_profile_index()).ok()?;
    w.get_profile_names().row_data(index)
}

fn same_revision(w: &SettingsWindow, c: &config::Config) -> bool {
    displayed_profile(w).as_deref() == c.active_profile.as_deref()
        && w.get_saved_profile_context().as_str() == c.meeting_context
}

pub(super) fn can_switch(w: &SettingsWindow, c: &config::Config) -> bool {
    let ru = c.ui_is_ru();
    let msg = if w.get_context_dictating() || w.get_context_processing() {
        if ru {
            "Дождитесь окончания диктовки или обработки."
        } else {
            "Finish dictation or processing first."
        }
    } else if w.get_meeting_context_input() != w.get_saved_profile_context() {
        if ru {
            "Сохраните изменения или отмените их перед сменой профиля."
        } else {
            "Save or discard your edits before switching profiles."
        }
    } else if !same_revision(w, c) {
        refresh_profiles(w, c);
        if ru {
            "Профиль изменился. Проверьте текст и повторите действие."
        } else {
            "The profile changed. Check the text and try again."
        }
    } else {
        return true;
    };
    w.set_meeting_context_result(msg.into());
    false
}

enum Edit {
    Save(SharedString),
    Select(i32),
    Add(SharedString, i32),
    Rename(SharedString),
    Delete,
    Restore(i32),
    Purge(i32),
    ClearTrash,
}

fn apply(w: &SettingsWindow, shared: &config::SharedConfig, edit: Edit) {
    apply_with(w, shared, edit, config::save)
}

fn apply_with(
    w: &SettingsWindow,
    shared: &config::SharedConfig,
    edit: Edit,
    persist: impl FnOnce(&config::Config) -> anyhow::Result<()>,
) {
    let mut c = shared.write();
    let ru = c.ui_is_ru();
    let tr = |en, ru_text| if ru { ru_text } else { en };
    let reset_picker =
        || w.set_active_profile_index(c.active_profile_index().map_or(-1, |i| i as i32));
    if !matches!(edit, Edit::Save(_)) && !can_switch(w, &c) {
        if !super::profile_editor_in_use(w) {
            reset_picker();
        }
        return;
    }
    let mut next = c.clone();
    let clear_name = matches!(edit, Edit::Add(..) | Edit::Rename(_));
    let result = match edit {
        Edit::Save(text) => {
            // A call assistant can change the active profile while the
            // editor is hidden. Neither copy may overwrite the other.
            let conflict = !same_revision(w, &c);
            if conflict {
                if text == w.get_saved_profile_context() {
                    refresh_profiles(w, &c);
                    return;
                }
                let base = displayed_profile(w);
                let name =
                    next.unique_profile_name(base.as_deref().unwrap_or(tr("Draft", "Черновик")));
                next.add_profile(&name);
            }
            next.save_active_context(&text);
            Some(if conflict {
                tr(
                    "The profile changed. Your edits were saved separately.",
                    "Профиль изменился. Ваши правки сохранены отдельно.",
                )
            } else {
                tr("Saved", "Сохранено")
            })
        }
        Edit::Select(i) if (i as usize) < next.context_profiles.len() => {
            next.select_profile(i as usize);
            Some("")
        }
        Edit::Add(name, idx) => {
            let (default, context) = if idx <= 0 {
                ("", "")
            } else if let Some(row) = presets(ru).get((idx - 1) as usize) {
                *row
            } else {
                return;
            };
            let name = if name.trim().is_empty() {
                default
            } else {
                name.trim()
            };
            next.add_profile(name).map(|_| {
                next.save_active_context(context);
                tr(
                    "Profile ready. Add who you are, what you need help with and how you prefer to get answers.",
                    "Профиль готов. Допишите, чем занимаетесь, с чем нужна помощь и как вам удобнее получать ответы.",
                )
            })
        }
        Edit::Rename(name) => next
            .rename_active_profile(&name)
            .then_some(tr("Profile renamed", "Профиль переименован")),
        Edit::Delete if next.active_profile_index().is_some() => {
            next.delete_active_profile();
            Some(tr("Moved to trash", "Профиль в корзине"))
        }
        Edit::Restore(i)
            if usize::try_from(i)
                .ok()
                .is_some_and(|idx| next.restore_profile(idx)) =>
        {
            Some(tr("Profile restored", "Профиль восстановлен"))
        }
        Edit::Purge(i)
            if usize::try_from(i)
                .ok()
                .is_some_and(|idx| next.purge_deleted_profile(idx)) =>
        {
            Some(tr("Deleted from trash", "Профиль удалён из корзины"))
        }
        Edit::ClearTrash if next.clear_deleted_profiles() > 0 => {
            Some(tr("Trash emptied", "Корзина очищена"))
        }
        _ => return,
    };
    let Some(msg) = result else {
        w.set_meeting_context_result(
            tr(
                "Enter a unique profile name.",
                "Введите имя, которое ещё не занято.",
            )
            .into(),
        );
        return;
    };
    if persist(&next).is_err() {
        if !super::profile_editor_in_use(w) {
            reset_picker();
        }
        w.set_meeting_context_result(
            tr(
                "Could not save. Your edits are still here.",
                "Сохранить не удалось. Правки остались в редакторе.",
            )
            .into(),
        );
        return;
    }
    *c = next;
    refresh_profiles(w, &c);
    if clear_name {
        w.set_profile_name_input("".into());
        w.set_profile_template_index(0);
    }
    w.set_meeting_context_result(msg.into());
}

pub(super) fn wire(win: &SettingsWindow, cfg: &config::SharedConfig) {
    let handler = || {
        let (weak, shared) = (win.as_weak(), cfg.clone());
        move |action| {
            if let Some(w) = weak.upgrade() {
                apply(&w, &shared, action)
            }
        }
    };
    let save = handler();
    win.on_meeting_context_save(move |text| save(Edit::Save(text)));
    let select = handler();
    win.on_profile_selected(move |i| select(Edit::Select(i)));
    let add = handler();
    let weak = win.as_weak();
    win.on_profile_add(move |name| {
        if let Some(w) = weak.upgrade() {
            add(Edit::Add(name, w.get_profile_template_index()))
        }
    });
    let rename = handler();
    win.on_profile_rename(move |name| rename(Edit::Rename(name)));
    let delete = handler();
    win.on_profile_delete(move || delete(Edit::Delete));
    let restore = handler();
    win.on_profile_restore(move |i| restore(Edit::Restore(i)));
    let purge = handler();
    win.on_profile_purge(move |i| purge(Edit::Purge(i)));
    let clear_trash = handler();
    win.on_profile_clear_trash(move || clear_trash(Edit::ClearTrash));
}

#[cfg(all(test, not(feature = "remote-ui")))]
mod tests {
    use super::*;

    #[test]
    fn changed_profile_does_not_overwrite_a_hidden_draft() -> Result<(), slint::PlatformError> {
        i_slint_backend_testing::init_no_event_loop();
        let w = SettingsWindow::new()?;
        let mut c = config::Config::defaults();
        c.add_profile("First");
        c.save_active_context("Original");
        refresh_profiles(&w, &c);
        w.set_meeting_context_input("Edited".into());
        assert!(super::super::profile_editor_in_use(&w));
        c.add_profile("Second");
        c.save_active_context("External update");
        let shared = std::sync::Arc::new(c.into());
        let save = || Edit::Save(w.get_meeting_context_input());
        apply_with(&w, &shared, save(), |_| anyhow::bail!("write failed"));
        assert_eq!(w.get_meeting_context_input(), "Edited");
        assert_eq!(w.get_active_profile_index(), 0);
        assert_eq!(shared.read().context_profiles.len(), 2);
        apply_with(&w, &shared, save(), |_| Ok(()));
        let saved = shared.read();
        assert_eq!(saved.context_profiles[0].context, "Original");
        assert_eq!(saved.context_profiles[1].context, "External update");
        assert_eq!(saved.active_profile.as_deref(), Some("First (2)"));
        assert_eq!(saved.meeting_context, "Edited");
        assert_eq!(w.get_active_profile_index(), 2);
        assert!(!super::super::profile_editor_in_use(&w));
        Ok(())
    }
}
