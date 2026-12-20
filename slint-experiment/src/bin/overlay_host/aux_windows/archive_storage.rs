//! Selection belongs to the displayed results. Only the reviewed immutable IDs
//! reach the worker, never mutable row numbers or user-provided paths.
use super::*;
use overlay_backend::recording_storage::{self as audio, Operation, Size};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Selection {
    sizes: HashMap<String, Size>,
    chosen: HashSet<String>,
    pending: Option<(i32, Vec<String>)>,
}
impl Selection {
    fn show(&self, w: &ArchiveWindow, ru: bool) {
        let rows = w.get_results();
        let mut marks = Vec::<bool>::new();
        let mut labels = Vec::<SharedString>::new();
        let mut total = 0u64;
        for row in rows.iter() {
            let id = row.id.as_str();
            let selected = self.chosen.contains(id);
            marks.push(selected);
            let s = self.sizes.get(id).copied().unwrap_or_default();
            let label = if s.packed > 0 {
                if ru {
                    "В архиве"
                } else {
                    "Compressed"
                }
            } else if s.raw > 0 {
                if ru {
                    "Звук"
                } else {
                    "Audio"
                }
            } else {
                ""
            };
            labels.push(if label.is_empty() {
                "".into()
            } else {
                format!(
                    "{label} · {:.1} {}",
                    (s.raw + s.packed) as f64 / 1e6,
                    if ru { "МБ" } else { "MB" }
                )
                .into()
            });
        }
        for id in &self.chosen {
            if let Some(s) = self.sizes.get(id) {
                total += s.raw + s.packed;
            }
        }
        w.set_storage_marks(ModelRc::new(VecModel::from(marks)));
        w.set_storage_labels(ModelRc::new(VecModel::from(labels)));
        let n = self.chosen.len();
        let mb = total as f64 / 1e6;
        w.set_storage_summary(
            if ru {
                format!("Выбрано {n} · звук {mb:.1} МБ")
            } else {
                format!("{n} selected · audio {mb:.1} MB")
            }
            .into(),
        );
        w.set_storage_count(n as i32);
    }
}
pub(super) fn wire(win: &ArchiveWindow, store: StoreSlot, slint_rt: SharedSlintRuntime, ru: bool) {
    let selection = Rc::new(RefCell::new(Selection::default()));
    let (weak, list, rt_sel) = (win.as_weak(), selection.clone(), slint_rt.clone());
    win.on_storage_select(move |index| {
        let Some(w) = weak.upgrade() else { return };
        if w.get_storage_busy() {
            return;
        }
        let mut s = list.borrow_mut();
        s.pending = None;
        w.set_storage_confirmation("".into());
        let rows = w.get_results();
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
                for row in rows.iter() {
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
        } else if let Some(row) = archive_row_at(&rows, index) {
            let id = row.id.to_string();
            if s.sizes.contains_key(&id) && !s.chosen.remove(&id) {
                s.chosen.insert(id);
            }
        }
        s.show(&w, ru);
    });
    let (weak, list) = (win.as_weak(), selection.clone());
    win.on_storage_prepare(move |action|{
        let Some(w)=weak.upgrade() else{return};
        let mut s=list.borrow_mut();
        if !w.get_storage_open() || w.get_storage_busy() || s.chosen.is_empty(){return;}
        let ids:Vec<_>=s.chosen.iter().filter(|id|s.sizes.get(*id).is_some_and(|size|match action{
            0=>size.raw>0,1=>size.packed>0,2=>size.packed+size.raw>0,3=>true,_=>false
        })).cloned().collect();
        let n=ids.len();
        if n==0{
            w.set_notice(if ru{"Нет подходящих записей."}else{"No matching recordings."}.into());
            return;
        }
        let what=match (action,ru){
            (0,true)=>"Сжать звук без потерь? Текст останется в поиске. Для прослушивания восстановите звук. Автоочистка не затронет сжатые файлы.",
            (0,false)=>"Compress audio losslessly? Text remains searchable. Restore audio to play it. Compressed files are exempt from automatic cleanup.",
            (1,true)=>"Вернуть звук для прослушивания? Снова начнут действовать правила хранения записей.",
            (1,false)=>"Restore audio for playback? Recording retention rules will apply again.",
            (2,true)=>"Удалить звук навсегда? Текст и ответы останутся. Если расшифровки нет, сделать её позднее будет невозможно.",
            (2,false)=>"Permanently delete audio? Text and answers stay. Missing transcripts cannot be generated later.",
            (3,true)=>"Удалить сессии навсегда вместе со звуком, текстом и итогами?",
            _=>"Permanently delete sessions, audio, transcripts and summaries?",
        };
        w.set_notice("".into());
        w.set_storage_confirmation(if ru{format!("Сессий: {n}. {what}")}else{format!("{n} sessions. {what}")}.into());
        s.pending=Some((action,ids));
    });
    let weak = win.as_weak();
    win.on_storage_confirm(move |yes| {
        let Some(w) = weak.upgrade() else { return };
        w.set_storage_confirmation("".into());
        let Some((action, ids)) = selection.borrow_mut().pending.take() else {
            return;
        };
        if !yes || !w.get_storage_open() || w.get_storage_busy() {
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
            transcript_player::reset();
        }
        w.set_storage_busy(true);
        let (weak, store, rt_work) = (w.as_weak(), store.clone(), slint_rt.clone());
        std::thread::spawn(move || {
            let _guard = guard;
            let _diar_guard = diar_guard;
            let (mut done, mut failed, mut saved, mut added) = (0usize, 0usize, 0u64, 0u64);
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
                if let Ok(after) = audio::inspect(&id) {
                    let prev_bytes = before.raw + before.packed;
                    let next_bytes = after.raw + after.packed;
                    saved += prev_bytes.saturating_sub(next_bytes);
                    added += next_bytes.saturating_sub(prev_bytes);
                }
            }
            let total = lock_store(&store)
                .as_ref()
                .and_then(|s| s.list_sessions().ok())
                .map(|r| r.len());
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = weak.upgrade() {
                    w.set_storage_busy(false);
                    w.set_storage_changed(true);
                    if let Some(n) = total {
                        w.set_summary(format!("{n}").into());
                    }
                    w.invoke_query_changed(w.get_query());
                    let msg = if action == 1 {
                        let mb = added as f64 / 1e6;
                        if ru {
                            format!("Восстановлено {done}, ошибок {failed}. Дополнительно занято {mb:.1} МБ.")
                        } else {
                            format!("{done} restored, {failed} failed. Added {mb:.1} MB.")
                        }
                    } else {
                        let mb = saved as f64 / 1e6;
                        if ru {
                            format!("Обработано {done}, ошибок {failed}. Освобождено {mb:.1} МБ.")
                        } else {
                            format!("{done} completed, {failed} failed. Freed {mb:.1} MB.")
                        }
                    };
                    w.set_notice(msg.into());
                }
            });
        });
    });
}
