//! Hard-delete every artifact of an archived session — the user-initiated
//! "delete from archive" (ТЗ2a). The SQLite catalog deliberately outlives
//! journal/audio retention (see the `persistence` module docs), so an explicit
//! user delete must reach BOTH the on-disk artifacts AND the catalog row.
//!
//! Order is load-bearing: filesystem artifacts FIRST, the catalog row LAST. The
//! catalog row is what lists a session in the archive, so it is removed ONLY once
//! every file is gone — a locked file leaves the row, the user sees an error, and
//! a retry (idempotent: a missing artifact is success) finishes the job. Files
//! already removed by an earlier step cannot be rolled back.

use crate::persistence::Store;
use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

// The archive, the live bar, retry tiles and the post-meeting task all write
// session files. Reserve just the affected session, without holding a mutex
// over inference or I/O. A task queued before deletion may first run *after*
// the row is gone, so remember deleted ids until those tasks die at exit.
#[derive(Default)]
struct SessionJobs {
    summaries: HashSet<String>,
    debriefs: HashSet<String>,
    removing: HashSet<String>,
    deleted: HashSet<String>,
}
static JOBS: LazyLock<parking_lot::Mutex<SessionJobs>> = LazyLock::new(Default::default);

pub(crate) enum Job {
    Summary,
    Debrief,
    Remove,
}
pub(crate) struct SessionLease {
    id: String,
    job: Job,
}

impl SessionLease {
    pub(crate) fn acquire(id: &str, job: Job) -> Option<Self> {
        // Empty ids denote ephemeral summaries, which never touch the archive.
        if !id.is_empty() {
            let mut jobs = JOBS.lock();
            if jobs.removing.contains(id) {
                return None;
            }
            let acquired = match job {
                Job::Remove => {
                    !jobs.summaries.contains(id)
                        && !jobs.debriefs.contains(id)
                        && jobs.removing.insert(id.into())
                }
                _ if jobs.deleted.contains(id) => false,
                Job::Summary => jobs.summaries.insert(id.into()),
                Job::Debrief => jobs.debriefs.insert(id.into()),
            };
            if !acquired {
                return None;
            }
        }
        Some(Self { id: id.into(), job })
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if !self.id.is_empty() {
            let mut jobs = JOBS.lock();
            match self.job {
                Job::Summary => jobs.summaries.remove(&self.id),
                Job::Debrief => jobs.debriefs.remove(&self.id),
                Job::Remove => jobs.removing.remove(&self.id),
            };
        }
    }
}

pub(crate) fn is_removing_or_deleted(id: &str) -> bool {
    let jobs = JOBS.lock();
    jobs.removing.contains(id) || jobs.deleted.contains(id)
}

/// A session id is a journal file stem (e.g. `2026-06-04_10-00-00_ab12`). Reject
/// anything that could escape the data dirs (defense-in-depth before we join it
/// onto `sessions/` / `recordings/`).
pub(crate) fn is_safe_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.trim() == session_id
        && !session_id.contains(':')
        && !session_id.contains('/')
        && !session_id.contains('\\')
        && !session_id.contains("..")
        // The id must be EXACTLY its own file name. This rejects "." (which would
        // make `<recordings_dir>.join(".")` resolve to the recordings ROOT and
        // `remove_dir_all` wipe every session's audio) and any other component
        // trickery. Mirrors conspect::safe_stem's round-trip guard.
        && Path::new(session_id).file_name() == Some(std::ffi::OsStr::new(session_id))
}

/// Remove `<sessions_dir>/<id>.jsonl` and `<recordings_dir>/<id>/`, idempotently
/// (a missing artifact is success). Both are attempted even if the first errors;
/// the first real IO error (e.g. a file held open) is returned, so the caller can
/// leave the catalog row in place and retry. Test seam for
/// [`delete_session_everywhere`].
///
/// # Errors
/// The first non-`NotFound` filesystem error encountered.
pub fn delete_session_files_in(
    sessions_dir: &Path,
    recordings_dir: &Path,
    session_id: &str,
) -> Result<()> {
    if !is_safe_id(session_id) {
        bail!("unsafe session id: {session_id:?}");
    }
    let mut first_err: Option<anyhow::Error> = None;

    let jsonl = sessions_dir.join(format!("{session_id}.jsonl"));
    match std::fs::remove_file(&jsonl) {
        Ok(()) => log::info!("session-delete: removed journal {}", jsonl.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            log::warn!("session-delete: journal {} failed: {e}", jsonl.display());
            first_err.get_or_insert_with(|| anyhow::anyhow!("delete journal: {e}"));
        }
    }

    let rec = recordings_dir.join(session_id);
    match std::fs::remove_dir_all(&rec) {
        Ok(()) => log::info!("session-delete: removed recordings {}", rec.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            log::warn!("session-delete: recordings {} failed: {e}", rec.display());
            first_err.get_or_insert_with(|| anyhow::anyhow!("delete recordings: {e}"));
        }
    }

    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Hard-delete EVERY artifact of `session_id`: the journal `.jsonl`, the
/// `recordings/<id>/` audio, the conspect sidecar, and the catalog row (cascading
/// to its utterances / ai_turns / FTS rows). Idempotent. Filesystem first,
/// catalog last (see module docs).
///
/// The caller MUST ensure this is not the live/active session — a session still
/// being written is not guarded here.
///
/// # Errors
/// The first filesystem error (leaving the catalog row intact for a retry), or a
/// catalog-delete error.
pub fn delete_session_everywhere(store: &mut Store, session_id: &str) -> Result<()> {
    if !is_safe_id(session_id) {
        bail!("unsafe session id: {session_id:?}");
    }
    let _lease = SessionLease::acquire(session_id, Job::Remove).context("session busy")?;
    let root = crate::paths::data_root().context("storage unavailable")?;
    let sessions_dir = crate::journal::sessions_dir()?;
    let recordings_dir = crate::recorder::recordings_dir()?;
    crate::recording_storage::change(session_id, crate::recording_storage::Operation::RemoveAudio)?;
    delete_session_files_in(&sessions_dir, &recordings_dir, session_id)?;
    finish_delete_in(store, &root, session_id)
}

fn finish_delete_in(store: &mut Store, root: &Path, session_id: &str) -> Result<()> {
    crate::conspect::remove_session_in(root, session_id)?;
    crate::session_names::remove_in(root, session_id)?;
    // Preserve the retry entry until all the files and the title are gone.
    store.delete_session(session_id)?;
    JOBS.lock().deleted.insert(session_id.to_owned());
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn deleting_and_background_jobs_exclude_each_other_for_one_session() {
        let id = "session-lease-test";
        let summary = SessionLease::acquire(id, Job::Summary).unwrap();
        let debrief = SessionLease::acquire(id, Job::Debrief).unwrap();
        assert!(SessionLease::acquire(id, Job::Summary).is_none());
        assert!(SessionLease::acquire(id, Job::Remove).is_none());
        assert!(SessionLease::acquire("another-session", Job::Remove).is_some());
        drop(summary);
        assert!(SessionLease::acquire(id, Job::Remove).is_none());
        drop(debrief);
        let removal = SessionLease::acquire(id, Job::Remove).unwrap();
        assert!(SessionLease::acquire(id, Job::Summary).is_none());
        assert!(SessionLease::acquire(id, Job::Debrief).is_none());
        assert!(is_removing_or_deleted(id));
        drop(removal);
        assert!(!is_removing_or_deleted(id));
        assert!(SessionLease::acquire(id, Job::Summary).is_some());
    }

    #[test]
    fn failed_sidecar_or_name_cleanup_keeps_catalog_entry_for_retry() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let mut db = Store::open_in_memory()?;
        let id = "retry-files-test";
        let session = crate::persistence::Session {
            id: id.into(),
            journal_path: "synthetic.jsonl".into(),
            started_at_ms: Some(1),
            finished_at_ms: Some(2),
            status: "completed".into(),
            ai_model: None,
            transcript_lines: 0,
            ai_turns_count: 0,
            total_cost_microcents: 0,
            indexed_at_ms: 3,
        };
        db.replace_session(&session, &[], &[])?;
        // A directory in place of a file fails even when tests run as root.
        for (dir, ext) in [
            ("conspects", "json.tmp"),
            ("conspects", "json.bak"),
            ("conspects", "json"),
            ("debriefs", "txt.tmp"),
            ("debriefs", "txt"),
        ] {
            let file = root.join(dir).join(format!("{id}.{ext}"));
            std::fs::create_dir_all(&file)?;
            assert!(finish_delete_in(&mut db, root, id).is_err());
            assert!(db.get_session(id)?.is_some());
            std::fs::remove_dir(&file)?;
            std::fs::write(file, b"synthetic")?;
        }
        let names = root.join("session_names.json");
        std::fs::write(&names, b"{")?;
        assert!(finish_delete_in(&mut db, root, id).is_err());
        assert!(db.get_session(id)?.is_some());
        std::fs::remove_file(&names)?;
        crate::session_names::set_in(root, id, "deleted", 1)?;
        crate::session_names::set_in(root, "unrelated", "kept", 2)?;
        finish_delete_in(&mut db, root, id)?;
        assert!(db.get_session(id)?.is_none());
        assert!(crate::session_names::get_in(root, id).is_none());
        assert!(SessionLease::acquire(id, Job::Summary).is_none());
        assert!(SessionLease::acquire(id, Job::Debrief).is_none());
        assert!(crate::session_names::set_in(root, id, "late", 3).is_err());
        assert_eq!(
            crate::session_names::get_in(root, "unrelated").as_deref(),
            Some("kept")
        );
        assert_eq!(std::fs::read_dir(root.join("conspects"))?.count(), 0);
        assert_eq!(std::fs::read_dir(root.join("debriefs"))?.count(), 0);
        Ok(())
    }

    #[test]
    fn rejects_unsafe_ids() {
        let d = std::env::temp_dir();
        for bad in [
            "../escape",
            "a/b",
            "a\\b",
            "",
            ".",
            "..",
            "./x",
            " x ",
            "a:b",
        ] {
            assert!(
                delete_session_files_in(&d, &d, bad).is_err(),
                "expected reject: {bad:?}"
            );
        }
    }

    #[test]
    fn deletes_jsonl_and_recordings_then_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        let recordings = tmp.path().join("recordings");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(recordings.join("S1")).unwrap();
        std::fs::write(sessions.join("S1.jsonl"), b"{}").unwrap();
        std::fs::write(recordings.join("S1").join("mic.wav"), b"x").unwrap();

        delete_session_files_in(&sessions, &recordings, "S1").unwrap();
        assert!(!sessions.join("S1.jsonl").exists());
        assert!(!recordings.join("S1").exists());

        // Retry on a fully-cleaned session is still Ok (idempotent).
        delete_session_files_in(&sessions, &recordings, "S1").unwrap();
    }

    #[test]
    fn missing_artifacts_are_ok() {
        let tmp = tempfile::tempdir().unwrap();
        delete_session_files_in(
            &tmp.path().join("sessions"),
            &tmp.path().join("recordings"),
            "S2",
        )
        .unwrap();
    }
}
