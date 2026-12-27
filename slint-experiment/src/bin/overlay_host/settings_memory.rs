//! Review personal memory. All SQLite work runs on workers. A failed read
//! leaves the last loaded lists visible, and a failed write keeps the draft.

use std::collections::HashSet;

use overlay_backend::memory::extract_heuristic;
use overlay_backend::persistence::{
    open_default_store, MemoryCandidate, MemoryItem, NewMemoryItem, Store,
};

use super::{ComponentHandle, MemoryRow, ModelRc, SettingsWindow, SharedString, VecModel};

/// The single memory profile (multi-profile is an open question — see 3b.1).
const PROFILE: &str = "default";
/// How many of the most-recent sessions the Extract action mines.
const EXTRACT_RECENT_SESSIONS: usize = 12;
/// Cap on rows loaded into the review tab: the newest N candidates / items.
/// A DISPLAY bound only — the DB keeps everything and the AI context reads the full
/// set. The rows render in UN-VIRTUALIZED lists inside a ScrollView, so the tab's
/// content height ≈ 2·N·(row height). The Slint software renderer holds coordinates
/// in i16 (max 32767px); once content exceeds that, a rounded-rect row's wrapped
/// coordinate panics the SW renderer (`draw_rounded_rectangle_line` → `Shifted::new`)
/// and corrupts skia (Баг5). With each row clamped to ≤120px in settings_panel.slint,
/// N=100 keeps content well under the i16 limit (see the guard test below).
const MEMORY_TAB_CAP: i64 = 100;

// Баг5 guard (compile-time): keep the un-virtualized lists under the SW renderer's
// i16 (32767px) coordinate limit. 2 lists · cap · per-row px (120px clamp in
// settings_panel.slint + headroom) + a generous card allowance must stay under.
// Raising MEMORY_TAB_CAP without lowering the per-row clamp fails the build.
const _: () = assert!(MEMORY_TAB_CAP * 2 * 140 + 800 < 32_767);

/// Guards re-entering the (worker-thread) extractor while a run is in flight, so
/// a double-click can't launch two scans (P1-3).
static EXTRACT_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// A mutation schedules a fresh read only after SQLite acknowledges it.
// Ignore an older read if a newer read has been scheduled in the meantime.
static REFRESH_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn bump_refresh_gen() -> u64 {
    REFRESH_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

fn is_latest_refresh(gen: u64) -> bool {
    REFRESH_GEN.load(std::sync::atomic::Ordering::SeqCst) == gen
}

thread_local! {
    // The tab and these sets both live on the UI thread. Do not deduplicate
    // the database itself. A later intentional submission remains valid.
    static ADDING: std::cell::RefCell<HashSet<String>> = std::cell::RefCell::new(HashSet::new());
    static EDITING: std::cell::RefCell<HashSet<i32>> = std::cell::RefCell::new(HashSet::new());
}

fn begin_add(text: &str) -> bool {
    !text.is_empty() && ADDING.with(|pending| pending.borrow_mut().insert(text.into()))
}

fn write_error(w: &SettingsWindow) {
    w.set_memory_status(
        if w.get_ui_language_index() == 0 {
            "Не удалось сохранить изменения. Проверьте доступ к базе памяти и повторите попытку."
        } else {
            "Could not save changes. Check access to the memory database and try again."
        }
        .into(),
    );
}

fn now_ms() -> i64 {
    i64::try_from(overlay_backend::journal::now_unix_ms()).unwrap_or(0)
}

pub(crate) fn wire_memory(win: &SettingsWindow, cfg: &overlay_backend::config::SharedConfig) {
    reload_memory(win);

    let bind = |action: fn(&mut Store, i64) -> anyhow::Result<()>| {
        let weak = win.as_weak();
        move |id: i32| {
            let Some(w) = weak.upgrade() else { return };
            mutate_and_reload(&w, move |store| action(store, i64::from(id)), |_, _| {});
        }
    };
    win.on_memory_approve(bind(|store, id| {
        store.approve_candidate(id, now_ms()).map(|_| ())
    }));
    win.on_memory_reject(bind(|store, id| store.set_candidate_status(id, "rejected")));
    win.on_memory_delete_item(bind(Store::delete_memory_item));
    win.on_memory_restore_item(bind(|store, id| {
        store.restore_memory_item_source(id).map(|_| ())
    }));

    {
        let weak = win.as_weak();
        let cfg = cfg.clone();
        win.on_memory_extract(move || {
            let Some(w) = weak.upgrade() else { return };
            if EXTRACT_RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let ru = cfg.read().ui_is_ru();
            w.set_memory_status(
                if ru {
                    "Ищу предложения…"
                } else {
                    "Looking for suggestions…"
                }
                .into(),
            );
            let done = w.as_weak();
            std::thread::spawn(move || {
                let result = open_default_store().and_then(|mut store| run_extract(&mut store));
                let _ = slint::invoke_from_event_loop(move || {
                    EXTRACT_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
                    if let Some(w) = done.upgrade() {
                        w.set_memory_status(extract_status(ru, result).into());
                        // An interrupted scan may already have inserted suggestions.
                        reload_memory(&w);
                    }
                });
            });
        });
    }
    {
        let weak = win.as_weak();
        win.on_memory_add_fact(move |text| {
            let Some(w) = weak.upgrade() else { return };
            let submitted = text.trim().to_owned();
            if w.get_memory_add_text().trim() != submitted || !begin_add(&submitted) {
                return;
            }
            let fact = submitted.clone();
            mutate_and_reload(
                &w,
                move |store| {
                    store
                        .insert_memory_item(
                            &NewMemoryItem {
                                profile_id: PROFILE.into(),
                                kind: "note".into(),
                                text: fact,
                                source_session_id: None,
                                source_text: None,
                                entity: None,
                                norm_status: "none".into(),
                            },
                            now_ms(),
                        )
                        .map(|_| ())
                },
                move |w, ok| finish_add(w, &submitted, ok),
            );
        });
    }
    {
        let weak = win.as_weak();
        win.on_memory_edit_save(move |id, text| {
            let Some(w) = weak.upgrade() else { return };
            let submitted = text.trim().to_owned();
            if w.get_memory_editing_id() != id || w.get_memory_edit_text().trim() != submitted {
                return;
            }
            if submitted.is_empty() {
                w.set_memory_editing_id(-1);
                return;
            }
            if !EDITING.with(|pending| pending.borrow_mut().insert(id)) {
                return;
            }
            let edit = submitted.clone();
            mutate_and_reload(
                &w,
                move |store| store.update_memory_item_text(i64::from(id), &edit),
                move |w, ok| finish_edit(w, id, &submitted, ok),
            );
        });
    }
}

fn finish_add(w: &SettingsWindow, submitted: &str, ok: bool) {
    ADDING.with(|pending| pending.borrow_mut().remove(submitted));
    if ok {
        if w.get_memory_add_text().trim() == submitted {
            w.set_memory_add_text(SharedString::default());
        }
        w.set_memory_status(
            if w.get_ui_language_index() == 0 {
                "Факт добавлен"
            } else {
                "Fact added"
            }
            .into(),
        );
    }
}

fn finish_edit(w: &SettingsWindow, id: i32, submitted: &str, ok: bool) {
    EDITING.with(|pending| pending.borrow_mut().remove(&id));
    if ok && w.get_memory_editing_id() == id && w.get_memory_edit_text().trim() == submitted {
        w.set_memory_editing_id(-1);
    }
}

fn mutate_and_reload(
    win: &SettingsWindow,
    mutate: impl FnOnce(&mut Store) -> anyhow::Result<()> + Send + 'static,
    finished: impl FnOnce(&SettingsWindow, bool) + Send + 'static,
) {
    let weak = win.as_weak();
    std::thread::spawn(move || {
        let ok = open_default_store()
            .and_then(|mut store| mutate(&mut store))
            .is_ok();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = weak.upgrade() else { return };
            if ok {
                w.set_memory_status(SharedString::default());
                reload_memory(&w);
            } else {
                write_error(&w);
            }
            finished(&w, ok);
        });
    });
}

type MemoryLists = (Vec<MemoryCandidate>, Vec<MemoryItem>);

fn read_memory_lists(store: &Store) -> anyhow::Result<MemoryLists> {
    Ok((
        store.list_candidates(PROFILE, "pending", MEMORY_TAB_CAP)?,
        store.list_memory_items(PROFILE, false, MEMORY_TAB_CAP)?,
    ))
}

pub(crate) fn reload_memory(win: &SettingsWindow) {
    let weak = win.as_weak();
    let generation = bump_refresh_gen();
    std::thread::spawn(move || {
        let lists = open_default_store().and_then(|store| read_memory_lists(&store));
        let _ = slint::invoke_from_event_loop(move || {
            if is_latest_refresh(generation) {
                if let Some(w) = weak.upgrade() {
                    apply_memory_rows(&w, lists);
                }
            }
        });
    });
}

fn apply_memory_rows(w: &SettingsWindow, lists: anyhow::Result<MemoryLists>) {
    let failure = if w.get_ui_language_index() == 0 {
        "Не удалось прочитать базу памяти. Откройте вкладку заново."
    } else {
        "Could not read the memory database. Reopen this tab to try again."
    };
    let Ok((cands, items)) = lists else {
        w.set_memory_status(failure.into());
        return;
    };
    if w.get_memory_status().as_str() == failure {
        w.set_memory_status(SharedString::default());
    }
    let c_rows: Vec<MemoryRow> = cands.iter().map(candidate_row).collect();
    let i_rows: Vec<MemoryRow> = items.iter().map(item_row).collect();
    w.set_memory_candidates(ModelRc::new(VecModel::from(c_rows)));
    w.set_memory_items(ModelRc::new(VecModel::from(i_rows)));
}

/// Deduplicate against every prior suggestion, including rejected ones.
fn run_extract(store: &mut Store) -> anyhow::Result<usize> {
    let mut seen: HashSet<String> = store.candidate_texts(PROFILE)?.into_iter().collect();
    let sessions = store.list_sessions()?;
    let mut inserted = 0usize;
    let now = now_ms();
    for s in sessions.into_iter().take(EXTRACT_RECENT_SESSIONS) {
        let turns = store.session_ai_turns(&s.id)?;
        for cand in extract_heuristic(&s.id, &turns) {
            if seen.insert(cand.text.clone()) {
                store.insert_candidate(&cand, now)?;
                inserted += 1;
            }
        }
    }
    Ok(inserted)
}

fn extract_status(ru: bool, inserted: anyhow::Result<usize>) -> String {
    match (ru, inserted) {
        (true, Ok(0)) => "Новых предложений нет".into(),
        (true, Ok(n)) => format!("Новых предложений: {n}"),
        (false, Ok(0)) => "No new suggestions".into(),
        (false, Ok(n)) => format!("New suggestions: {n}"),
        (true, Err(_)) => {
            "Не удалось завершить поиск предложений. Проверьте доступ к базе памяти.".into()
        }
        (false, Err(_)) => {
            "Could not finish finding suggestions. Check access to the memory database.".into()
        }
    }
}

/// Candidate → row: kind glyph + the heuristic reason + the candidate text.
/// The DB id is i64; an out-of-range value down-casts to `-1` (a guaranteed
/// no-op on the next callback) rather than silently wrapping onto a real row.
fn candidate_row(c: &MemoryCandidate) -> MemoryRow {
    MemoryRow {
        id: i32::try_from(c.id).unwrap_or(-1),
        kind: SharedString::from(kind_glyph(&c.kind)),
        text: SharedString::from(c.text.clone()),
        reason: SharedString::from(c.reason.clone()),
        source_text: SharedString::default(),
        norm_status: SharedString::from("none"),
    }
}

/// Approved item → row: kind glyph + the item text (no reason).
fn item_row(m: &MemoryItem) -> MemoryRow {
    MemoryRow {
        id: i32::try_from(m.id).unwrap_or(-1),
        kind: SharedString::from(kind_glyph(&m.kind)),
        text: SharedString::from(m.text.clone()),
        reason: SharedString::default(),
        source_text: SharedString::from(m.source_text.clone().unwrap_or_default()),
        norm_status: SharedString::from(m.norm_status.clone()),
    }
}

/// A small glyph per memory kind (language-neutral, like the candidate reasons).
fn kind_glyph(kind: &str) -> &'static str {
    match kind {
        "answer" => "📝",
        "weak_topic" => "🔁",
        "preference" => "⚙",
        "experience" => "⭐",
        "note" => "📌",
        _ => "•",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_status_follows_ui_language() -> anyhow::Result<()> {
        let mut store = Store::open_in_memory()?;
        assert_eq!(
            extract_status(false, run_extract(&mut store)),
            "No new suggestions"
        );
        assert_eq!(extract_status(false, Ok(19)), "New suggestions: 19");
        assert_eq!(extract_status(true, Ok(0)), "Новых предложений нет");
        assert_eq!(extract_status(true, Ok(3)), "Новых предложений: 3");
        for ru in [true, false] {
            let failed = extract_status(ru, Err(anyhow::anyhow!("private")));
            assert_ne!(failed, extract_status(ru, Ok(0)));
            assert!(!failed.contains("private"));
        }
        Ok(())
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn memory_failures_keep_the_last_list_and_edit_and_add_cannot_submit_twice(
    ) -> anyhow::Result<()> {
        use slint::Model;
        i_slint_backend_testing::init_no_event_loop();
        let w = SettingsWindow::new().map_err(|_| anyhow::anyhow!("create test window"))?;
        let mut store = Store::open_in_memory()?;
        let id = store.insert_memory_item(
            &NewMemoryItem {
                profile_id: PROFILE.into(),
                kind: "note".into(),
                text: "saved".into(),
                source_session_id: None,
                source_text: None,
                entity: None,
                norm_status: "none".into(),
            },
            0,
        )? as i32;
        apply_memory_rows(&w, read_memory_lists(&store));
        assert_eq!(w.get_memory_items().row_count(), 1);
        apply_memory_rows(&w, Err(anyhow::anyhow!("private")));
        assert_eq!(w.get_memory_items().row_count(), 1);
        assert!(!w.get_memory_status().is_empty() && !w.get_memory_status().contains("private"));
        w.set_memory_editing_id(id);
        w.set_memory_edit_text("my draft".into());
        finish_edit(&w, id, "my draft", false);
        assert_eq!(w.get_memory_editing_id(), id);
        assert_eq!(w.get_memory_edit_text(), "my draft");
        finish_edit(&w, id, "earlier draft", true);
        assert_eq!(w.get_memory_editing_id(), id);
        finish_edit(&w, id, "my draft", true);
        assert_eq!(w.get_memory_editing_id(), -1);

        w.set_memory_add_text("new".into());
        assert!(begin_add("new"));
        assert!(!begin_add("new"));
        finish_add(&w, "new", false);
        assert_eq!(w.get_memory_add_text(), "new");
        assert!(begin_add("new"));
        w.set_memory_add_text("next".into());
        finish_add(&w, "new", true);
        assert_eq!(w.get_memory_add_text(), "next");
        assert!(begin_add("next"));
        finish_add(&w, "next", true);
        assert!(w.get_memory_add_text().is_empty());
        Ok(())
    }
}
