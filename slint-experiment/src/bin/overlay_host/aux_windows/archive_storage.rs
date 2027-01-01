//! Selection belongs to the displayed results. Only the reviewed immutable IDs
//! reach the worker, never mutable row numbers or user-provided paths.
use super::*;
use overlay_backend::recording_storage::{self as audio, Operation, Size};
use std::collections::{HashMap, HashSet};

fn audio_size(bytes: u128, ru: bool) -> String {
    // Round in decimal units. Promote at the point where the display would say 1000.0.
    let (scale, unit) = match bytes {
        0..1_000 => return format!("{bytes} {}", if ru { "Б" } else { "B" }),
        1_000..999_950 => (1_000, if ru { "КБ" } else { "KB" }),
        999_950..999_950_000 => (1_000_000, if ru { "МБ" } else { "MB" }),
        _ => (1_000_000_000, if ru { "ГБ" } else { "GB" }),
    };
    let tenths = (bytes + scale / 20) / (scale / 10);
    let separator = if ru { ',' } else { '.' };
    format!("{}{separator}{} {unit}", tenths / 10, tenths % 10)
}

fn size_change(total: Option<i128>, before: Size, after: Option<Size>) -> Option<i128> {
    let bytes = |s: Size| i128::from(s.raw) + i128::from(s.packed);
    Some(total? + bytes(after?) - bytes(before))
}

fn change_notice(change: Option<i128>, ru: bool) -> String {
    let Some(delta) = change else {
        return if ru {
            "Не удалось сравнить размеры."
        } else {
            "Could not compare audio sizes."
        }
        .into();
    };
    let size = audio_size(delta.unsigned_abs(), ru);
    match (delta, ru) {
        (0, true) => "Размер звука не изменился.".into(),
        (0, false) => "Audio size unchanged.".into(),
        (1.., true) => format!("Дополнительно занято {size}."),
        (1.., false) => format!("Added {size}."),
        (_, true) => format!("Освобождено {size}."),
        (_, false) => format!("Freed {size}."),
    }
}

/// Counts refer to sessions, not files: one session may hold both tracks.
fn confirmation_scope(action: i32, selected: usize, eligible: usize, ru: bool) -> String {
    if selected == eligible {
        return if ru {
            format!("Сессий: {selected}.")
        } else if selected == 1 {
            "1 session.".into()
        } else {
            format!("{selected} sessions.")
        };
    }
    match (action, ru) {
        (0, true) => format!("Сессий со звуком вне архива: {eligible} из {selected}."),
        (0, false) => format!("{eligible} of {selected} selected sessions have unarchived audio."),
        (1, true) => format!("Сессий со звуком в архиве: {eligible} из {selected}."),
        (1, false) => format!("{eligible} of {selected} selected sessions have archived audio."),
        (_, true) => format!("Сессий со звуком: {eligible} из {selected}."),
        (_, false) => format!("{eligible} of {selected} selected sessions have audio."),
    }
}

struct PendingBatch {
    action: i32,
    ids: Vec<String>,
    skipped: usize,
}

#[derive(Default)]
struct Selection {
    sizes: HashMap<String, Size>,
    chosen: HashSet<String>,
    pending: Option<PendingBatch>,
    ineligible_notice: Option<SharedString>,
}
impl Selection {
    fn show(&self, w: &ArchiveWindow, ru: bool) {
        let rows = w.get_results();
        let mut marks = Vec::<bool>::new();
        let mut blocked = Vec::<bool>::new();
        let mut labels = Vec::<SharedString>::new();
        let mut total = 0u128;
        for row in rows.iter() {
            let id = row.id.as_str();
            let selected = self.chosen.contains(id);
            marks.push(selected);
            let unavailable = w.get_storage_open() && !self.sizes.contains_key(id);
            blocked.push(unavailable);
            if unavailable {
                labels.push(
                    if ru {
                        "Выбор недоступен"
                    } else {
                        "Unavailable for selection"
                    }
                    .into(),
                );
                continue;
            }
            let s = self.sizes.get(id).copied().unwrap_or_default();
            let label = match (s.raw > 0, s.packed > 0, ru) {
                (true, true, true) => "Часть в архиве",
                (true, true, false) => "Partly archived",
                (false, true, true) => "В архиве",
                (false, true, false) => "Archived",
                (true, false, true) => "Звук",
                (true, false, false) => "Audio",
                _ => "",
            };
            labels.push(if label.is_empty() {
                "".into()
            } else {
                let size = audio_size(u128::from(s.raw) + u128::from(s.packed), ru);
                format!("{label} · {size}").into()
            });
        }
        for id in &self.chosen {
            if let Some(s) = self.sizes.get(id) {
                total += u128::from(s.raw) + u128::from(s.packed);
            }
        }
        w.set_storage_marks(ModelRc::new(VecModel::from(marks)));
        w.set_storage_blocked(ModelRc::new(VecModel::from(blocked)));
        w.set_storage_labels(ModelRc::new(VecModel::from(labels)));
        let n = self.chosen.len();
        let size = audio_size(total, ru);
        w.set_storage_summary(
            if ru {
                format!("Выбрано {n} · звук {size}")
            } else {
                format!("{n} selected · audio {size}")
            }
            .into(),
        );
        w.set_storage_count(n as i32);
    }
}
pub(super) fn wire(
    win: &ArchiveWindow,
    store: StoreSlot,
    slint_rt: SharedSlintRuntime,
    transcript: Rc<RefCell<Option<TranscriptWindow>>>,
    ru: bool,
) {
    let selection = Rc::new(RefCell::new(Selection::default()));
    let (weak, list, rt_sel) = (win.as_weak(), selection.clone(), slint_rt.clone());
    win.on_storage_select(move |index, shown| {
        let Some(w) = weak.upgrade() else { return };
        if w.get_storage_busy() {
            return;
        }
        if index >= 0 && displayed(&w, index, &shown).is_none() {
            return;
        }
        let mut s = list.borrow_mut();
        s.pending = None;
        // Only this message describes the previous selection. Preserve the
        // result of a completed operation or a different, more recent error.
        if s.ineligible_notice
            .take()
            .is_some_and(|n| n == w.get_notice())
        {
            w.set_notice(SharedString::default());
        }
        w.set_storage_confirmation("".into());
        w.set_storage_action(-1);
        if index < 0 {
            s.chosen.clear();
            s.sizes.clear();
            if w.get_storage_open() {
                let live = current_active_session_id(&rt_sel);
                // -1 clears selection. -2 chooses the first (newest) N distinct sessions.
                let limit = if index == -2 && w.get_query().trim().is_empty() {
                    w.get_storage_limit().trim().parse::<usize>().unwrap_or(0)
                } else {
                    0
                };
                for row in w.get_results().iter() {
                    let id = row.id.to_string();
                    if live.as_deref() == Some(id.as_str()) || s.sizes.contains_key(&id) {
                        continue;
                    }
                    let Ok(size) = audio::inspect(&id) else {
                        continue;
                    };
                    if s.chosen.len() < limit {
                        s.chosen.insert(id.clone());
                    }
                    s.sizes.insert(id, size);
                }
            }
        } else {
            let id = shown.to_string();
            if s.sizes.contains_key(&id) && !s.chosen.remove(&id) {
                s.chosen.insert(id);
            }
        }
        s.show(&w, ru);
    });
    let (weak, list) = (win.as_weak(), selection.clone());
    win.on_storage_prepare(move |action| {
        let Some(w) = weak.upgrade() else { return };
        let mut s = list.borrow_mut();
        if !w.get_storage_open()
            || w.get_unavailable()
            || w.get_storage_busy()
            || !(0..=3).contains(&action)
            || s.chosen.is_empty()
            || s.pending.is_some()
        {
            return;
        }
        let ids: Vec<_> = s.chosen.iter().filter(|id| {
            s.sizes.get(*id).is_some_and(|size| match action {
                0 => size.raw > 0,
                1 => size.packed > 0,
                2 => size.raw > 0 || size.packed > 0,
                3 => true,
                _ => false,
            })
        }).cloned().collect();
        let n = ids.len();
        let selected = s.chosen.len();
        let scope = confirmation_scope(action, selected, n, ru);
        w.set_notice_ok(false);
        if n == 0 {
            let message = SharedString::from(scope);
            s.ineligible_notice = Some(message.clone());
            w.set_notice(message);
            return;
        }
        let what = match (action, ru) {
            (0, true) => "Перенести звук в архив? WAV сожмём без потерь, Opus перенесём без изменений. Текст останется в поиске. Автоочистка пропустит архив. Для прослушивания восстановите звук.",
            (0, false) => "Archive audio? WAV files are compressed losslessly. Opus files move unchanged. Text stays searchable. Automatic cleanup skips the archive. Restore audio to play it.",
            (1, true) => "Вернуть звук для прослушивания? Снова начнут действовать правила хранения записей.",
            (1, false) => "Restore audio for playback? Recording retention rules will apply again.",
            (2, true) => "Удалить звук навсегда? Текст и ответы останутся. Если расшифровки нет, сделать её позднее будет невозможно.",
            (2, false) => "Permanently delete audio? Text and answers stay. Missing transcripts cannot be generated later.",
            (3, true) => "Удалить сессии навсегда вместе со звуком, текстом и итогами?",
            _ => "Permanently delete sessions, audio, transcripts and summaries?",
        };
        w.set_notice("".into());
        s.pending = Some(PendingBatch { action, ids, skipped: selected - n });
        w.set_storage_action(action);
        w.set_storage_confirmation(format!("{scope} {what}").into());
    });
    let weak = win.as_weak();
    win.on_storage_confirm(move |yes| {
        let Some(w) = weak.upgrade() else { return };
        w.set_storage_confirmation("".into());
        w.set_storage_action(-1);
        let Some(PendingBatch {
            action,
            ids,
            skipped,
        }) = selection.borrow_mut().pending.take()
        else {
            return;
        };
        if !yes || !w.get_storage_open() || w.get_unavailable() || w.get_storage_busy() {
            return;
        }
        let Some(guard) = try_acquire_busy(&RETRANSCRIBE_BUSY) else {
            w.set_notice(
                if ru {
                    "Дождитесь завершения предыдущей операции."
                } else {
                    "Wait for the previous operation to finish."
                }
                .into(),
            );
            return;
        };
        let Some(diar_guard) = try_acquire_busy(&super::super::transcript::DIAR_BUSY) else {
            drop(guard);
            w.set_notice(
                if ru {
                    "Дождитесь завершения определения говорящих."
                } else {
                    "Wait for speaker detection to finish."
                }
                .into(),
            );
            return;
        };
        if action != 1 {
            // Stop any open transcript player before moving or removing live WAVs.
            super::super::transcript::unload_for_storage(&transcript);
        }
        w.set_storage_busy(true);
        let (weak, store, rt_work) = (w.as_weak(), store.clone(), slint_rt.clone());
        std::thread::spawn(move || {
            let _guard = guard;
            let _diar_guard = diar_guard;
            let (mut done, mut failed, mut change) = (0usize, 0usize, Some(0i128));
            for id in ids {
                if current_active_session_id(&rt_work).as_deref() == Some(&id) {
                    failed += 1;
                    continue;
                }
                let Ok(before) = audio::inspect(&id) else {
                    failed += 1;
                    continue;
                };
                let ok = match action {
                    0 => audio::change(&id, Operation::Compress).is_ok(),
                    1 => audio::change(&id, Operation::Restore).is_ok(),
                    2 => audio::change(&id, Operation::RemoveAudio).is_ok(),
                    3 => lock_store(&store).as_mut().is_some_and(|s| {
                        overlay_backend::session_admin::delete_session_everywhere(s, &id).is_ok()
                    }),
                    _ => false,
                };
                if ok {
                    done += 1;
                } else {
                    failed += 1;
                }
                change = size_change(change, before, audio::inspect(&id).ok());
            }
            let total = lock_store(&store)
                .as_ref()
                .and_then(|s| s.session_count().ok());
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = weak.upgrade() {
                    w.set_storage_busy(false);
                    w.set_storage_changed(true);
                    if let Some(n) = total {
                        w.set_summary(format!("{n}").into());
                    }
                    w.invoke_query_changed(w.get_query());
                    let result = match (action, ru) {
                        (1, true) => format!("Восстановлено {done}, ошибок {failed}."),
                        (1, false) => format!("{done} restored, {failed} failed."),
                        (_, true) => format!("Обработано {done}, ошибок {failed}."),
                        (_, false) => format!("{done} completed, {failed} failed."),
                    };
                    let notice = change_notice(change, ru);
                    let omitted = match (skipped, ru) {
                        (0, _) => String::new(),
                        (_, true) => format!(" Не подходило: {skipped}."),
                        (_, false) => format!(" {skipped} not applicable."),
                    };
                    w.set_notice_ok(failed == 0 && skipped == 0 && change.is_some());
                    w.set_notice(format!("{result}{omitted} {notice}").into());
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmations_distinguish_eligible_sessions_from_the_full_selection() {
        for (action, ru, en) in [
            (0, "вне архива", "unarchived audio"),
            (1, "в архиве", "have archived audio"),
            (2, "со звуком", "have audio"),
        ] {
            for n in [0, 1, 3] {
                let local = confirmation_scope(action, 5, n, true);
                let english = confirmation_scope(action, 5, n, false);
                assert!(local.contains(ru) && local.contains(&format!("{n} из 5")));
                assert!(english.contains(en) && english.contains(&format!("{n} of 5")));
            }
        }
        assert_eq!(confirmation_scope(3, 5, 5, true), "Сессий: 5.");
        assert_eq!(confirmation_scope(3, 1, 1, false), "1 session.");
        assert_eq!(confirmation_scope(3, 3, 3, false), "3 sessions.");
    }

    #[test]
    fn small_recordings_stay_visible_in_both_languages() {
        for (bytes, en, ru) in [
            (0, "0 B", "0 Б"),
            (1, "1 B", "1 Б"),
            (999, "999 B", "999 Б"),
            (1_000, "1.0 KB", "1,0 КБ"),
            (8_812, "8.8 KB", "8,8 КБ"),
            (999_949, "999.9 KB", "999,9 КБ"),
            (999_950, "1.0 MB", "1,0 МБ"),
            (3_840_088, "3.8 MB", "3,8 МБ"),
            (999_950_000, "1.0 GB", "1,0 ГБ"),
        ] {
            assert_eq!(audio_size(bytes, false), en);
            assert_eq!(audio_size(bytes, true), ru);
        }
    }

    #[test]
    fn report_net_change_including_copied_opus_growth_and_unreadable_results() {
        let live = |raw| Size { raw, packed: 0 };
        let cold = |packed| Size { raw: 0, packed };
        let copied = size_change(Some(0), live(208_403), Some(cold(208_403)));
        assert_eq!(change_notice(copied, false), "Audio size unchanged.");
        assert_eq!(change_notice(copied, true), "Размер звука не изменился.");
        let grew = size_change(copied, live(48), Some(cold(54)));
        assert_eq!(change_notice(grew, true), "Дополнительно занято 6 Б.");
        let net = size_change(grew, live(900), Some(cold(100)));
        assert_eq!(change_notice(net, false), "Freed 794 B.");
        let unknown = size_change(net, live(7), None);
        assert_eq!(size_change(unknown, live(29), Some(cold(12))), None);
        assert_eq!(change_notice(unknown, true), "Не удалось сравнить размеры.");
    }
}
