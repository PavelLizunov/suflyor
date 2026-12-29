//! Both Slint and Omarchy echo the integer from the confirmation overlay.
//! It is a one-use request number. Only the host knows which row and session
//! were reviewed, so a delayed click cannot confirm a newer prompt.
use super::*;
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Delete,
    Create,
    Rebuild,
}

struct Pending {
    token: i32,
    action: Action,
    index: i32,
    id: SharedString,
}

#[derive(Default)]
pub(super) struct Review {
    next: Cell<i32>,
    pending: RefCell<Option<Pending>>,
}

impl Review {
    pub(super) fn update(&self, win: &ArchiveWindow, rows: &[ArchiveRow]) {
        let changed = self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|p| rows.get(p.index as usize).is_none_or(|r| r.id != p.id));
        if changed {
            self.clear(win);
        }
    }

    fn clear(&self, win: &ArchiveWindow) {
        self.pending.borrow_mut().take();
        win.set_confirm_delete_index(-1);
        win.set_confirm_resummary_index(-1);
    }

    fn ask(&self, win: &ArchiveWindow, action: Action, index: i32, row: ArchiveRow) {
        let token = self.next.get().checked_add(1).unwrap_or(1);
        self.next.set(token);
        self.pending.replace(Some(Pending {
            token,
            action,
            index,
            id: row.id,
        }));
        if action == Action::Delete {
            win.set_confirm_delete_title(row.title);
            win.set_confirm_delete_index(token);
        } else {
            win.set_confirm_resummary_title(row.title);
            win.set_confirm_resummary_index(token);
        }
    }

    fn take(&self, win: &ArchiveWindow, action: Action, token: i32) -> Option<Pending> {
        let reviewed = self
            .pending
            .borrow_mut()
            .take_if(|p| p.action == action && p.token == token)?;
        self.clear(win);
        Some(reviewed)
    }
}

// An indexing worker can add a session before the next UI refresh. Check the
// live query as well as the displayed model. Never use the new row as a target.
pub(super) fn current(store: &StoreSlot, query: &str, index: i32, id: &str) -> bool {
    let Ok(index) = usize::try_from(index) else {
        return false;
    };
    let slot = lock_store(store);
    let Some(st) = slot.as_ref() else {
        return false;
    };
    if query.trim().is_empty() {
        st.session_id_at(index)
            .is_ok_and(|current| current.as_deref() == Some(id))
    } else {
        let fts = fts_query(query);
        !fts.is_empty()
            && st
                .search(&fts, 60)
                .is_ok_and(|rows| rows.get(index).is_some_and(|r| r.session_id == id))
            && st.get_session(id).is_ok_and(|s| s.is_some())
    }
}

enum Input {
    Request(i32, SharedString),
    Confirm(i32),
    Cancel,
}

pub(super) fn wire(
    win: &ArchiveWindow,
    review: Rc<Review>,
    store: StoreSlot,
    cfg: overlay_backend::config::SharedConfig,
    active_id: impl Fn() -> Option<String> + 'static,
    has_summary: impl Fn(&str) -> bool + 'static,
    run: impl Fn(&ArchiveWindow, Action, String, BusyGuard<'static>) + 'static,
) {
    let weak = win.as_weak();
    let handle = Rc::new(move |action: Action, input: Input| {
        let Some(w) = weak.upgrade() else { return };
        let (index, shown, reviewed) = match input {
            Input::Cancel => {
                let matches = review
                    .pending
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| p.action == action);
                if matches {
                    review.clear(&w);
                }
                return;
            }
            Input::Request(index, shown) => {
                if review.pending.borrow().is_some() {
                    return;
                }
                (index, shown, false)
            }
            Input::Confirm(token) => {
                // Consume *before* checking storage, busy latches or active id.
                // A rejected attempt never becomes valid again after a retry.
                let Some(p) = review.take(&w, action, token) else {
                    return;
                };
                (p.index, p.id, true)
            }
        };
        if w.get_unavailable()
            || w.get_storage_open()
            || w.get_storage_busy()
            || w.get_retranscribe_busy()
            || !w.get_storage_confirmation().is_empty()
        {
            return;
        }
        let Some(row) = displayed(&w, index, &shown) else {
            return;
        };
        let id = row.id.as_str();
        w.set_notice(SharedString::default());
        if !current(&store, &w.get_query(), index, id) {
            w.invoke_query_changed(w.get_query());
            return;
        }
        if active_id().as_deref() == Some(id) {
            if action == Action::Delete {
                show_notice(
                    &w,
                    &cfg,
                    "The session that is running now cannot be deleted.",
                    "Активную сессию удалить нельзя.",
                );
            } else {
                show_notice(
                    &w,
                    &cfg,
                    "Wait for the session to end.",
                    "Дождитесь окончания сессии.",
                );
            }
            return;
        }
        let action = if reviewed {
            action
        } else if action == Action::Delete || has_summary(id) {
            review.ask(&w, action, index, row);
            return;
        } else {
            Action::Create
        };
        let Some(guard) = try_acquire_busy(&RETRANSCRIBE_BUSY) else {
            show_notice(
                &w,
                &cfg,
                "Wait for the previous operation to finish.",
                "Дождитесь завершения предыдущей операции.",
            );
            return;
        };
        let _diar_guard = if action == Action::Delete {
            let Some(diar) = try_acquire_busy(&super::super::transcript::DIAR_BUSY) else {
                show_notice(
                    &w,
                    &cfg,
                    "Wait for speaker detection to finish.",
                    "Дождитесь завершения определения говорящих.",
                );
                return;
            };
            Some(diar)
        } else {
            None
        };
        run(&w, action, id.to_owned(), guard);
    });
    for action in [Action::Delete, Action::Rebuild] {
        let h = handle.clone();
        let request = move |index, shown| h(action, Input::Request(index, shown));
        let h = handle.clone();
        let confirm = move |token| h(action, Input::Confirm(token));
        let h = handle.clone();
        let cancel = move || h(action, Input::Cancel);
        if action == Action::Delete {
            win.on_delete_requested(request);
            win.on_delete_confirmed(confirm);
            win.on_delete_cancelled(cancel);
        } else {
            win.on_retranscribe_requested(request);
            win.on_resummary_confirmed(confirm);
            win.on_resummary_cancelled(cancel);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn insert(store: &StoreSlot, id: &str, start: i64, text: &str) {
        let session = Session {
            id: id.into(),
            journal_path: "synthetic.jsonl".into(),
            started_at_ms: Some(start),
            finished_at_ms: Some(start + 1),
            status: "completed".into(),
            ai_model: None,
            transcript_lines: 1,
            ai_turns_count: 0,
            total_cost_microcents: 0,
            indexed_at_ms: start + 2,
        };
        let line = Utterance {
            session_id: id.into(),
            unix_ms: start,
            source: "mic".into(),
            text: text.into(),
            audio_ms: None,
        };
        lock_store(store)
            .as_mut()
            .unwrap()
            .replace_session(&session, &[line], &[])
            .unwrap();
    }

    fn rows(store: &StoreSlot, query: &str) -> Vec<ArchiveRow> {
        let slot = lock_store(store);
        let st = slot.as_ref().unwrap();
        let ids: Vec<_> = if query.is_empty() {
            st.list_sessions()
                .unwrap()
                .into_iter()
                .map(|s| s.id)
                .collect()
        } else {
            st.search(&fts_query(query), 60)
                .unwrap()
                .into_iter()
                .map(|h| h.session_id)
                .collect()
        };
        ids.into_iter()
            .map(|id| ArchiveRow {
                title: format!("Meeting {id}").into(),
                id: id.into(),
                has_data: true,
                ..Default::default()
            })
            .collect()
    }

    #[cfg(feature = "remote-ui")]
    fn call(w: &ArchiveWindow, name: &str, arg: Option<i32>, shown: Option<&str>) {
        let id = slint_replay::remote_ui::native_id(w.window()).unwrap();
        let mut args: Vec<_> = arg.into_iter().map(serde_json::Value::from).collect();
        if let Some(id) = shown {
            args.push(id.into());
        }
        slint_replay::remote_ui::dispatch(&serde_json::json!({
            "t": "call", "name": name, "win": format!("ArchiveWindow-{id}"),
            "args": args,
        }));
    }

    #[cfg(not(feature = "remote-ui"))]
    fn call(w: &ArchiveWindow, name: &str, arg: Option<i32>, shown: Option<&str>) {
        match name {
            "delete-requested" => w.invoke_delete_requested(arg.unwrap(), shown.unwrap().into()),
            "delete-confirmed" => w.invoke_delete_confirmed(arg.unwrap()),
            "delete-cancelled" => w.invoke_delete_cancelled(),
            "retranscribe-requested" => {
                w.invoke_retranscribe_requested(arg.unwrap(), shown.unwrap().into())
            }
            "resummary-confirmed" => w.invoke_resummary_confirmed(arg.unwrap()),
            "resummary-cancelled" => w.invoke_resummary_cancelled(),
            _ => panic!("unexpected callback {name}"),
        }
    }

    // The Omarchy suite installs its remote platform only once, in the audio
    // window test. That test also invokes this scenario via real IPC dispatch.
    #[cfg_attr(not(feature = "remote-ui"), test)]
    pub(crate) fn archive_callbacks_never_redirect_an_action_after_sqlite_reorders_the_rows() {
        #[cfg(not(feature = "remote-ui"))]
        i_slint_backend_testing::init_no_event_loop();

        // Real window, real FTS and ordering. Capture authorized ids instead
        // of deleting files, contacting a model, or reading session sidecars.
        let w = ArchiveWindow::new().unwrap();
        let store = Arc::new(Mutex::new(Some(Store::open_in_memory().unwrap())));
        insert(&store, "A", 1, "alpha");
        insert(&store, "B", 2, "beta");
        let review = Rc::new(Review::default());
        let (weak, db, refresh) = (w.as_weak(), store.clone(), review.clone());
        w.on_query_changed(move |query| {
            let window = weak.upgrade().unwrap();
            let results = rows(&db, &query);
            refresh.update(&window, &results);
            window.set_results(ModelRc::new(VecModel::from(results)));
        });
        let active = Rc::new(RefCell::new(None::<String>));
        let saved = Rc::new(Cell::new(true));
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (live, existing, captured) = (active.clone(), saved.clone(), calls.clone());
        wire(
            &w,
            review,
            store.clone(),
            Default::default(),
            move || live.borrow().clone(),
            move |_| existing.get(),
            move |_, action, id, _| captured.borrow_mut().push((action, id)),
        );

        // Text entered while the worker was still opening must win over the unfiltered result.
        w.set_query("alp".into());
        publish_initial(&w, None);
        assert!(w.get_unavailable());
        publish_initial(&w, Some((rows(&store, ""), 2)));
        assert!(!w.get_unavailable());
        assert_eq!(w.get_results().row_count(), 1);
        assert_eq!(w.get_results().row_data(0).unwrap().id.as_str(), "A");
        assert_eq!(w.get_summary().as_str(), "2");
        assert!(!current(&store, "bet", 0, "A"));
        assert!(displayed(&w, 0, "A").is_some());
        // The Omarchy view may still be displaying A when a search has
        // already put B at the same index in the host model.
        w.set_query("bet".into());
        w.invoke_query_changed(w.get_query());
        assert!(displayed(&w, 0, "A").is_none());
        assert!(displayed(&w, 0, "").is_none());
        assert!(displayed(&w, 0, "B").is_some());
        // A new summary normally starts immediately. Neither a stale request
        // nor an empty ID may select B or open a confirmation about it.
        saved.set(false);
        for stale in ["A", ""] {
            call(&w, "retranscribe-requested", Some(0), Some(stale));
            call(&w, "delete-requested", Some(0), Some(stale));
            assert_eq!(w.get_confirm_delete_index(), -1);
            assert_eq!(w.get_confirm_resummary_index(), -1);
            assert!(calls.borrow().is_empty());
        }
        saved.set(true);
        w.set_query("alp".into());
        w.invoke_query_changed(w.get_query());

        // The first click after a local -> cloud change only shows a warning.
        assert!(audio_route_ready(&w, true, false));
        assert!(!audio_route_ready(&w, true, true));
        assert!(w.get_stt_is_cloud());
        assert!(audio_route_ready(&w, true, true));
        assert!(audio_route_ready(&w, true, false));
        assert!(!w.get_stt_is_cloud());
        assert!(audio_route_ready(&w, false, true));

        let cfg = Default::default();
        w.set_renaming_index(0);
        w.set_rename_text("  draft  ".into());
        w.set_name_pending(true);
        submit_rename(&w, &cfg, &store, 0, |_, _| panic!("pending draft saved"));
        assert_eq!(w.get_renaming_index(), 0);
        w.set_name_pending(false);
        submit_rename(&w, &cfg, &store, 0, |_, _| {
            Err(std::io::Error::other("synthetic"))
        });
        assert_eq!(w.get_renaming_index(), 0);
        assert_eq!(w.get_rename_text().as_str(), "  draft  ");
        assert!(!w.get_notice().is_empty());
        submit_rename(&w, &cfg, &store, 0, |id, title| {
            assert_eq!((id, title), ("A", "draft"));
            Ok(())
        });
        assert_eq!(w.get_renaming_index(), -1);
        assert!(w.get_notice().is_empty());

        let show = |query: &str| {
            w.set_query(query.into());
            w.invoke_query_changed(w.get_query());
        };
        for (action, request, confirm_event, cancel, other) in [
            (
                Action::Delete,
                "delete-requested",
                "delete-confirmed",
                "delete-cancelled",
                "resummary-confirmed",
            ),
            (
                Action::Rebuild,
                "retranscribe-requested",
                "resummary-confirmed",
                "resummary-cancelled",
                "delete-confirmed",
            ),
        ] {
            let token = || match action {
                Action::Delete => w.get_confirm_delete_index(),
                _ => w.get_confirm_resummary_index(),
            };
            let ask = || {
                call(&w, request, Some(0), Some("A"));
                let id = token();
                assert!(id >= 0);
                id
            };
            let confirm = |id| call(&w, confirm_event, Some(id), None);
            insert(&store, "B", 2, "beta");
            insert(&store, "A", 10, "alpha");
            show("");
            assert_eq!(w.get_results().row_data(0).unwrap().id.as_str(), "A");
            let t = ask();
            // A delayed title completion refreshes the list after B is indexed.
            insert(&store, "B", 20, "beta");
            w.invoke_query_changed(w.get_query());
            assert_eq!(w.get_results().row_data(0).unwrap().id.as_str(), "B");
            assert_eq!(token(), -1);
            confirm(t);
            assert!(calls.borrow().is_empty());

            // A new item is already in SQLite, but the model still shows A.
            insert(&store, "A", 30, "alpha");
            w.invoke_query_changed(w.get_query());
            let t = ask();
            insert(&store, "B", 40, "beta");
            confirm(t);
            assert_eq!(token(), -1);
            assert_eq!(w.get_results().row_data(0).unwrap().id.as_str(), "B");

            show("alp");
            // Also reject an externally replaced model that skipped update().
            let t = ask();
            w.set_results(ModelRc::new(VecModel::from(rows(&store, "bet"))));
            confirm(t);
            w.invoke_query_changed(w.get_query());
            let t = ask();
            show("absent");
            assert_eq!(w.get_results().row_count(), 0);
            confirm(t);
            show("alp");
            let stale = ask();
            call(&w, cancel, None, None);
            confirm(stale);
            let t = ask();
            confirm(stale);
            call(&w, other, Some(t), None);
            assert_eq!(token(), t);
            let reject_while_busy = |latch: &AtomicBool, id| {
                let busy = try_acquire_busy(latch).unwrap();
                confirm(id);
                drop(busy);
                confirm(id);
                assert!(calls.borrow().is_empty());
            };
            reject_while_busy(&RETRANSCRIBE_BUSY, t);
            if action == Action::Delete {
                reject_while_busy(&super::super::super::transcript::DIAR_BUSY, ask());
            }
            let t = ask();
            w.set_storage_busy(true);
            confirm(t);
            w.set_storage_busy(false);
            confirm(t);
            let t = ask();
            active.replace(Some("A".into()));
            confirm(t);
            call(&w, request, Some(0), Some("A"));
            assert_eq!(token(), -1);
            active.replace(None);
            confirm(t);
            assert!(calls.borrow().is_empty());

            let t = ask();
            confirm(t);
            confirm(t);
            assert_eq!(calls.take(), vec![(action, "A".to_string())]);
        }
        saved.set(false);
        call(&w, "retranscribe-requested", Some(0), Some("A"));
        assert_eq!(w.get_confirm_resummary_index(), -1);
        assert_eq!(calls.take(), vec![(Action::Create, "A".to_string())]);
    }
}
