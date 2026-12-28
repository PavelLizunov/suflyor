//! The manual archive action proposes a draft. Only confirming the editor
//! persists a title. The independent live namer remains local-only.
use super::*;
use overlay_backend::config::{AiEndpoint, Config, SharedConfig, P100_PROVIDER};
use tokio::task::AbortHandle;

pub(super) fn refresh_route(win: &ArchiveWindow, cfg: &SharedConfig) {
    win.set_name_via_ninitux(cfg.read().ai_provider == P100_PROVIDER);
}

#[derive(Debug, PartialEq)]
enum Unavailable {
    Changed,
    Unsupported,
    Disconnected,
    Locked,
}

fn endpoint(cfg: &Config, displayed_ninitux: bool) -> Result<AiEndpoint, Unavailable> {
    let ninitux = cfg.ai_provider == P100_PROVIDER;
    // Never send an excerpt remotely on a click that still says "local".
    if ninitux != displayed_ninitux {
        return Err(Unavailable::Changed);
    }
    let ep = cfg.ai_endpoint(!ninitux);
    if ninitux {
        if ep.base_url.is_empty() || ep.bearer.is_empty() || ep.model.trim().is_empty() {
            return Err(Unavailable::Disconnected);
        }
    } else if !ep.is_local {
        return Err(Unavailable::Unsupported);
    } else if cfg.deep_lock && overlay_backend::deep_lock::cfg_is_managed_local(cfg) {
        return Err(Unavailable::Locked);
    }
    Ok(ep)
}

// Search can reorder the rows before a click from a remote view arrives.
// Bind both the request and confirmation to what the user actually saw.
pub(super) fn displayed(win: &ArchiveWindow, idx: i32, sid: &str) -> Option<ArchiveRow> {
    archive_row_at(&win.get_results(), idx).filter(|row| !sid.is_empty() && row.id.as_str() == sid)
}

#[derive(Default)]
struct Pending(Mutex<Option<AbortHandle>>);
impl Pending {
    fn replace(&self, job: Option<AbortHandle>) {
        let mut current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = std::mem::replace(&mut *current, job) {
            old.abort();
        }
    }

    // An old completion can already be queued on the UI thread when the
    // user cancels and requests another title, even for the very same row.
    fn finish(&self, id: tokio::task::Id) -> bool {
        let mut current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        current.take_if(|job| job.id() == id).is_some()
    }
}

pub(super) fn wire(
    win: &ArchiveWindow,
    store: StoreSlot,
    cfg: SharedConfig,
    rt: tokio::runtime::Handle,
) {
    refresh_route(win, &cfg);
    let pending = Arc::new(Pending::default());
    {
        let weak = win.as_weak();
        win.on_rename_requested(move |idx, shown| {
            let Some(p) = weak.upgrade() else { return };
            if p.get_renaming_index() >= 0 || p.get_storage_open() {
                return;
            }
            let Some(row) = displayed(&p, idx, &shown) else {
                return;
            };
            p.set_notice(SharedString::default());
            p.set_rename_text(row.name);
            p.set_renaming_index(idx);
        });
    }
    {
        let weak = win.as_weak();
        let pending = pending.clone();
        win.on_rename_cancelled(move || {
            pending.replace(None);
            if let Some(p) = weak.upgrade() {
                p.set_renaming_index(-1);
                p.set_name_pending(false);
                p.set_rename_text(SharedString::default());
            }
        });
    }
    {
        let weak = win.as_weak();
        let cfg = cfg.clone();
        let store = store.clone();
        win.on_rename_confirmed(move |idx, shown, text| {
            let Some(p) = weak.upgrade() else { return };
            if displayed(&p, idx, &shown).is_none() || p.get_rename_text() != text {
                return;
            }
            submit_rename(
                &p,
                &cfg,
                &store,
                idx,
                overlay_backend::session_names::try_set,
            );
        });
    }

    let weak = win.as_weak();
    win.on_regen_name_requested(move |idx, shown, via_ninitux| {
        let Some(p) = weak.upgrade() else { return };
        if p.get_renaming_index() >= 0 || p.get_storage_open() {
            return;
        }
        let Some(row) = displayed(&p, idx, &shown) else { return };
        let sid = row.id.to_string();
        p.set_notice(SharedString::default());
        if !actions::current(&store, &p.get_query(), idx, &sid) {
            p.invoke_query_changed(p.get_query());
            return;
        }
        let lines: Vec<String> = {
            let slot = lock_store(&store);
            let Some(st) = slot.as_ref() else { return };
            st.session_utterances(&sid).unwrap_or_default().into_iter()
                .map(|u| u.text).filter(|s| !s.trim().is_empty()).collect()
        };
        if lines.is_empty() {
            show_notice(&p, &cfg,
                "There is no transcript. Use the pencil to enter a name.",
                "Стенограммы нет. Нажмите карандаш и введите название.");
            return;
        }
        let route = if via_ninitux == p.get_name_via_ninitux() {
            endpoint(&cfg.read(), via_ninitux)
        } else {
            Err(Unavailable::Changed)
        };
        let ep = match route {
            Ok(ep) => ep,
            Err(reason) => {
                refresh_route(&p, &cfg);
                let (en, ru) = match reason {
                    Unavailable::Changed => ("The provider changed. Check it and click again.", "Провайдер изменился. Проверьте его и нажмите ещё раз."),
                    Unavailable::Disconnected => ("Connect Ninitux in Settings or use the pencil.", "Подключите Ninitux в настройках или введите название карандашом."),
                    Unavailable::Unsupported => ("Select Ninitux or a local model, or use the pencil.", "Выберите Ninitux или локальную модель. Карандаш позволяет ввести название вручную."),
                    Unavailable::Locked => ("Unlock the local model or use the pencil.", "Разблокируйте локальную модель или введите название карандашом."),
                };
                show_notice(&p, &cfg, en, ru);
                return;
            }
        };
        p.set_name_pending(true);
        p.set_rename_text(SharedString::default());
        p.set_renaming_index(idx);
        let weak = weak.clone();
        let cfg = cfg.clone();
        let store = store.clone();
        let request = pending.clone();
        let job = rt.spawn(async move {
            let id = tokio::task::id();
            let name = slint_replay::session_namer::suggest_archive_name(&ep, &lines).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(p) = weak.upgrade() else { return };
                if !request.finish(id) {
                    return;
                }
                p.set_name_pending(false);
                if p.get_renaming_index() != idx || p.get_storage_open()
                    || displayed(&p, idx, &sid).is_none()
                    || !actions::current(&store, &p.get_query(), idx, &sid)
                {
                    p.invoke_rename_cancelled();
                    p.invoke_query_changed(p.get_query());
                } else if let Some(name) = name {
                    p.set_rename_text(name.into());
                } else {
                    p.invoke_rename_cancelled();
                    show_notice(&p, &cfg, "Could not suggest a name. Try again or use the pencil.",
                        "Не удалось подобрать название. Попробуйте ещё раз или нажмите карандаш.");
                }
            });
        });
        pending.replace(Some(job.abort_handle()));
    });
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions"
)]
mod tests {
    use super::*;

    #[test]
    fn archive_requires_the_displayed_provider_and_a_bound_ninitux_connection() {
        let mut cfg = Config::defaults();
        cfg.ai_provider = "cloud".into();
        assert!(matches!(
            endpoint(&cfg, false),
            Err(Unavailable::Unsupported)
        ));
        cfg.ai_provider = "local".into();
        assert!(endpoint(&cfg, false).unwrap().is_local);
        assert!(matches!(endpoint(&cfg, true), Err(Unavailable::Changed)));
        cfg.ai_provider = P100_PROVIDER.into();
        cfg.ai_p100_base_url = overlay_backend::config::P100_RELEASE_BASE_URL.into();
        cfg.ai_p100_bearer_url.clear();
        cfg.ai_p100_bearer = "synthetic".into();
        cfg.ai_p100_model = "test".into();
        assert!(matches!(endpoint(&cfg, false), Err(Unavailable::Changed)));
        assert!(matches!(
            endpoint(&cfg, true),
            Err(Unavailable::Disconnected)
        ));
        cfg.ai_p100_bearer_url.clone_from(&cfg.ai_p100_base_url);
        assert!(!endpoint(&cfg, true).unwrap().is_local);
    }

    #[tokio::test]
    async fn cancellation_ignores_a_queued_reply_even_for_the_same_row() {
        let pending = Pending::default();
        let old = tokio::spawn(async {});
        pending.replace(Some(old.abort_handle()));
        let id = old.id();
        old.await.unwrap();
        pending.replace(None);
        let new = tokio::spawn(async {});
        pending.replace(Some(new.abort_handle()));
        assert!(!pending.finish(id));
        assert!(pending.finish(new.id()));
        assert!(!pending.finish(new.id()));
    }
}
