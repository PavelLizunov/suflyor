//! The SQLite catalog stores the session index and user-owned records. Only
//! sessions with surviving journals can be re-indexed. Recovery of personal
//! memory, speaker labels and older sessions requires a database backup.
//!
//! Not shared across threads: the indexer opens its own `Store` on a detached
//! worker (a `rusqlite::Connection` is `!Sync`), so the live audio / AI pipeline
//! never blocks on SQLite (architecture-doc invariant).

use anyhow::{Context, Result};
use rusqlite::{params, Connection, Row};
use std::path::{Path, PathBuf};

use super::models::{
    AiTurn, DiarSegment, Diarization, MemoryCandidate, MemoryItem, NewMemoryCandidate,
    NewMemoryItem, SearchHit, Session, Utterance,
};
use super::{catalog_files, migrations};

/// The catalog handle. Owns one SQLite connection.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Default catalog location: `%APPDATA%\suflyor\catalog.sqlite` (legacy
    /// `overlay-mvp` until migrated), next to the `sessions/` JSONL dir. `None`
    /// if the OS config dir can't be resolved.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        crate::paths::data_root().map(|r| r.join("catalog.sqlite"))
    }

    /// Open (creating if absent) the on-disk catalog: ensure the parent dir,
    /// enable WAL + foreign keys, back up the file if a schema migration is
    /// pending, then migrate to [`migrations::LATEST_VERSION`].
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_at(path, Self::default_path().as_deref() == Some(path))
    }

    /// A tentative question must not create, migrate or repair a catalog.
    /// A missing, locked or out-of-date snapshot simply skips the prediction.
    /// The question itself never reaches SQLite.
    pub(crate) fn approved_for_preview(path: &Path) -> Option<Vec<MemoryItem>> {
        if !catalog_files::check_existing(path).ok()? {
            return None;
        }
        let conn =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        conn.busy_timeout(std::time::Duration::ZERO).ok()?;
        if migrations::user_version(&conn).ok()? != migrations::LATEST_VERSION {
            return None;
        }
        // The live context ranks the entire approved set in memory. Keep
        // tentative work bounded, and never build it from a partial set.
        const MAX_PREVIEW_ITEMS: i64 = 200;
        let items = Self { conn }
            .list_memory_items("default", false, MAX_PREVIEW_ITEMS + 1)
            .ok()?;
        (items.len() <= MAX_PREVIEW_ITEMS as usize).then_some(items)
    }

    fn open_at(path: &Path, managed: bool) -> Result<Self> {
        catalog_files::create_dir(catalog_files::parent_dir(path), managed)
            .context("create catalog dir")?;
        let preexisting = catalog_files::prepare(path, true)?;
        let bak = path.with_extension("sqlite.bak");
        #[cfg(unix)]
        if managed {
            if let Err(e) = catalog_files::restrict_existing(&bak) {
                log::warn!("could not restrict pre-migration backup permissions: {e}");
            }
        }
        #[cfg(unix)]
        let mut conn = catalog_files::open_existing(path).context("open catalog")?;
        #[cfg(not(unix))]
        let mut conn = Connection::open(path).context("open catalog")?;
        catalog_files::configure(&conn, true)?;
        let observed = migrations::user_version(&conn)?;
        migrations::run_migrations(&mut conn, observed, || {
            if !preexisting {
                return;
            }
            // VACUUM INTO needs a separate reader while the schema writer holds
            // its reservation. A failed backup remains non-fatal for migration.
            let replace = cfg!(not(unix)) || managed;
            let reader =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
            if let Err(e) = reader
                .context("open catalog for migration backup")
                .and_then(|db| catalog_files::vacuum_backup(&db, &bak, replace))
            {
                log::warn!("catalog pre-migration backup failed: {e}");
            }
        })?;
        Ok(Self { conn })
    }

    /// In-memory catalog (tests + ephemeral use): same schema, no file, no WAL.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory().context("open in-memory catalog")?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .context("enable foreign_keys")?;
        migrations::run_migrations(&mut conn, 0, || {})?;
        Ok(Self { conn })
    }

    /// Idempotently (re)index one session: replace its row plus ALL its
    /// utterances / ai_turns in a single transaction. Re-running with the same
    /// `session.id` overwrites — so re-indexing a JSONL never duplicates rows
    /// (ON DELETE CASCADE clears the children when the session row is removed).
    pub fn replace_session(
        &mut self,
        session: &Session,
        utterances: &[Utterance],
        ai_turns: &[AiTurn],
    ) -> Result<()> {
        let tx = self.conn.transaction().context("begin index tx")?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![session.id])
            .context("clear prior session rows")?;
        // The FTS5 index isn't FK-cascaded; clear this session's rows explicitly
        // (the AFTER INSERT triggers repopulate it as the rows below re-insert).
        tx.execute(
            "DELETE FROM search_index WHERE session_id = ?1",
            params![session.id],
        )
        .context("clear prior search rows")?;
        tx.execute(
            "INSERT INTO sessions (id, journal_path, started_at_ms, finished_at_ms, status, \
             ai_model, transcript_lines, ai_turns_count, total_cost_microcents, indexed_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                session.id,
                session.journal_path,
                session.started_at_ms,
                session.finished_at_ms,
                session.status,
                session.ai_model,
                session.transcript_lines,
                session.ai_turns_count,
                session.total_cost_microcents,
                session.indexed_at_ms,
            ],
        )
        .context("insert session")?;
        {
            let mut stmt = tx
                .prepare("INSERT INTO utterances (session_id, unix_ms, source, text, audio_ms) VALUES (?1, ?2, ?3, ?4, ?5)")
                .context("prepare utterance insert")?;
            for u in utterances {
                stmt.execute(params![
                    u.session_id,
                    u.unix_ms,
                    u.source,
                    u.text,
                    u.audio_ms
                ])
                .context("insert utterance")?;
            }
        }
        {
            let mut stmt = tx
                .prepare("INSERT INTO ai_turns (session_id, unix_ms, purpose, model, question, \
                          answer, latency_ms, attached_screenshot) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")
                .context("prepare ai_turn insert")?;
            for t in ai_turns {
                stmt.execute(params![
                    t.session_id,
                    t.unix_ms,
                    t.purpose,
                    t.model,
                    t.question,
                    t.answer,
                    t.latency_ms,
                    t.attached_screenshot,
                ])
                .context("insert ai_turn")?;
            }
        }
        tx.commit().context("commit index tx")?;
        Ok(())
    }

    /// Hard-delete a session from the catalog: its row (ON DELETE CASCADE drops
    /// the utterances / ai_turns), its FTS rows (cleared explicitly — the FTS5
    /// index isn't FK-cascaded, same as `replace_session`), and its diarization
    /// row (also cleared explicitly — the side-table isn't FK'd to the
    /// projection so it survives re-indexing, but not a hard delete).
    /// Idempotent: deleting an absent session affects 0 rows and still commits.
    pub fn delete_session(&mut self, session_id: &str) -> Result<()> {
        let tx = self.conn.transaction().context("begin delete tx")?;
        tx.execute(
            "DELETE FROM search_index WHERE session_id = ?1",
            params![session_id],
        )
        .context("clear search rows")?;
        tx.execute(
            "DELETE FROM diarization WHERE session_id = ?1",
            params![session_id],
        )
        .context("clear diarization row")?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
            .context("delete session row")?;
        tx.commit().context("commit delete tx")?;
        Ok(())
    }

    /// All sessions, newest first (by `started_at_ms`, NULLs last).
    pub fn list_sessions(&self) -> Result<Vec<Session>> {
        self.list_sessions_up_to(-1)
    }

    /// Read the visible rows and the full header count from one snapshot.
    /// Older rows remain available to search and to callers of `list_sessions`.
    pub fn archive_page(&self, limit: usize) -> Result<(Vec<Session>, usize)> {
        let tx = self
            .conn
            .unchecked_transaction()
            .context("open archive page")?;
        let total = self.session_count()?;
        let rows = self.list_sessions_up_to(i64::try_from(limit).unwrap_or(i64::MAX))?;
        tx.commit().context("finish archive page")?;
        Ok((rows, total))
    }

    pub fn session_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .context("count sessions")?;
        usize::try_from(count).context("session count out of range")
    }

    /// Revalidate a displayed row against the current order before acting on it.
    pub fn session_id_at(&self, index: usize) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                "SELECT id FROM sessions ORDER BY started_at_ms DESC NULLS LAST, id DESC \
                 LIMIT 1 OFFSET ?1",
                [i64::try_from(index).unwrap_or(i64::MAX)],
                |row| row.get(0),
            )
            .optional()
            .context("read archive row id")
    }

    fn list_sessions_up_to(&self, limit: i64) -> Result<Vec<Session>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, journal_path, started_at_ms, finished_at_ms, status, ai_model, \
                 transcript_lines, ai_turns_count, total_cost_microcents, indexed_at_ms \
                 FROM sessions ORDER BY started_at_ms DESC NULLS LAST, id DESC LIMIT ?1",
            )
            .context("prepare list_sessions")?;
        let rows = stmt
            .query_map([limit], row_to_session)
            .context("query list_sessions")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map session row")
    }

    /// One session by id, or `None` if it isn't indexed.
    pub fn get_session(&self, id: &str) -> Result<Option<Session>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, journal_path, started_at_ms, finished_at_ms, status, ai_model, \
                 transcript_lines, ai_turns_count, total_cost_microcents, indexed_at_ms \
                 FROM sessions WHERE id = ?1",
            )
            .context("prepare get_session")?;
        let mut rows = stmt
            .query_map(params![id], row_to_session)
            .context("query get_session")?;
        match rows.next() {
            Some(r) => Ok(Some(r.context("map session row")?)),
            None => Ok(None),
        }
    }

    /// Utterance count for a session (cheap; used by the session-detail view +
    /// tests).
    pub fn count_utterances(&self, session_id: &str) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM utterances WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .context("count utterances")
    }

    /// A search result only needs to know whether the transcript can open.
    /// Stop at the first indexed utterance, even for a multi-hour lecture.
    pub fn has_utterances(&self, session_id: &str) -> Result<bool> {
        self.conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM utterances WHERE session_id = ?1)")?
            .query_row([session_id], |r| r.get(0))
            .context("check transcript availability")
    }

    /// AI-turn count for a session.
    pub fn count_ai_turns(&self, session_id: &str) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM ai_turns WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .context("count ai_turns")
    }

    /// The stored speaker-diarization result survives re-indexing. A missing
    /// row yields `None`, malformed segments or speaker names yield an error.
    pub fn get_diarization(&self, session_id: &str) -> Result<Option<Diarization>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT created_at_ms, num_speakers, model_id, segments_json, speaker_names_json \
                 FROM diarization WHERE session_id = ?1",
            )
            .context("prepare get_diarization")?;
        let mut rows = stmt
            .query_map(params![session_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .context("query get_diarization")?;
        let Some(row) = rows.next() else {
            return Ok(None);
        };
        let (created_at_ms, num_speakers, model_id, segments_json, names_json) =
            row.context("map diarization row")?;
        let segments: Vec<DiarSegment> =
            serde_json::from_str(&segments_json).context("parse segments_json")?;
        let speaker_names: std::collections::BTreeMap<i32, String> =
            serde_json::from_str(&names_json).context("parse speaker_names_json")?;
        Ok(Some(Diarization {
            session_id: session_id.to_string(),
            created_at_ms,
            num_speakers,
            model_id,
            segments,
            speaker_names,
        }))
    }

    /// Insert or replace a session's diarization. A re-run REPLACEs the row — the
    /// caller is responsible for clearing renames (cluster ids permute across runs).
    pub fn put_diarization(&self, d: &Diarization) -> Result<()> {
        let segments_json = serde_json::to_string(&d.segments).context("serialize segments")?;
        let names_json =
            serde_json::to_string(&d.speaker_names).context("serialize speaker_names")?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO diarization \
                 (session_id, created_at_ms, num_speakers, model_id, segments_json, speaker_names_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    d.session_id,
                    d.created_at_ms,
                    d.num_speakers,
                    d.model_id,
                    segments_json,
                    names_json
                ],
            )
            .context("insert diarization")?;
        Ok(())
    }

    /// A long-running job may only replace the exact row the user reviewed.
    /// Reserve the writer before comparing so even a concurrent rename survives.
    pub fn put_diarization_if_unchanged(
        &self,
        result: &Diarization,
        expected: Option<&Diarization>,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )
        .context("begin diarization update")?;
        if self.get_diarization(&result.session_id)?.as_ref() != expected {
            anyhow::bail!("speaker data changed during update");
        }
        self.put_diarization(result)?;
        tx.commit().context("commit diarization update")
    }

    /// Rename one display speaker (or clear it with an empty/blank `name`), leaving
    /// the segments untouched. No-op if the session has no diarization row.
    pub fn rename_speaker(&self, session_id: &str, speaker: i32, name: &str) -> Result<()> {
        let Some(d) = self.get_diarization(session_id)? else {
            return Ok(());
        };
        self.rename_displayed_speaker(&d, speaker, name).map(drop)
    }

    /// Return the committed state directly. A second read could fail or see a
    /// different run whose speaker indices no longer identify the same people.
    pub fn rename_displayed_speaker(
        &self,
        displayed: &Diarization,
        speaker: i32,
        name: &str,
    ) -> Result<Diarization> {
        let mut d = displayed.clone();
        let name = name.trim();
        if name.is_empty() {
            d.speaker_names.remove(&speaker);
        } else {
            d.speaker_names.insert(speaker, name.to_string());
        }
        self.put_diarization_if_unchanged(&d, Some(displayed))?;
        Ok(d)
    }

    /// v0.22.x — recompute each session's headline `ai_model` from the model its
    /// AI turns ACTUALLY ran on: the most-frequent non-empty `ai_turns.model`
    /// (ties broken toward the most recent). The per-turn model is the resolved
    /// local/cloud endpoint, so this corrects rows whose `SessionStart` logged the
    /// raw cloud `ai_model` config field — a local session that showed e.g.
    /// `claude-sonnet-4-6` now reflects its real local model.
    ///
    /// A session with NO AI turns has no model to attribute: the correlated
    /// subquery returns no row → `ai_model` is cleared to NULL, which the archive
    /// renders as "—" (an honest "no AI was used here", not the stale configured
    /// default it was journaled with). Idempotent; returns the rows touched.
    pub fn backfill_session_models(&self) -> Result<usize> {
        self.conn
            .execute(
                "UPDATE sessions SET ai_model = ( \
                     SELECT t.model FROM ai_turns t \
                     WHERE t.session_id = sessions.id AND t.model <> '' \
                     GROUP BY t.model \
                     ORDER BY COUNT(*) DESC, MAX(t.unix_ms) DESC \
                     LIMIT 1 \
                 )",
                [],
            )
            .context("backfill session models")
    }

    /// The set of FINALIZED session ids (status ≠ 'crashed') already in the
    /// catalog — lets the indexer skip immutable, finished journals while still
    /// re-indexing rows frozen as 'crashed' so a later graceful `SessionStop`
    /// heals them to 'completed' (audit G1). A crashed row is deliberately NOT
    /// in this set, so `index_all` re-projects it on every sweep until a stop
    /// marker finalizes it.
    pub fn finalized_session_ids(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM sessions WHERE status <> 'crashed'")
            .context("prepare finalized ids")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .context("query finalized ids")?;
        rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()
            .context("map id")
    }

    /// All utterances for a session, time-ordered (the session-detail view).
    pub fn session_utterances(&self, session_id: &str) -> Result<Vec<Utterance>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT session_id, unix_ms, source, text, audio_ms FROM utterances \
                 WHERE session_id = ?1 ORDER BY unix_ms ASC, id ASC",
            )
            .context("prepare session_utterances")?;
        let rows = stmt
            .query_map(params![session_id], row_to_utterance)
            .context("query session_utterances")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map utterance")
    }

    /// All AI turns for a session, time-ordered.
    pub fn session_ai_turns(&self, session_id: &str) -> Result<Vec<AiTurn>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT session_id, unix_ms, purpose, model, question, answer, latency_ms, \
                 attached_screenshot FROM ai_turns WHERE session_id = ?1 ORDER BY unix_ms ASC, id ASC",
            )
            .context("prepare session_ai_turns")?;
        let rows = stmt
            .query_map(params![session_id], row_to_ai_turn)
            .context("query session_ai_turns")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map ai_turn")
    }

    /// Full-text search the catalog (FTS5 + BM25, best match first). `query` is a
    /// raw FTS5 MATCH expression — a bare word or `"a phrase"` works. Returns up
    /// to `limit` hits across utterances + AI questions/answers; an FTS syntax
    /// error in `query` surfaces as `Err` (the caller can show "no results").
    pub fn search(&self, query: &str, limit: i64) -> Result<Vec<SearchHit>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT session_id, kind, CAST(unix_ms AS INTEGER), body, bm25(search_index) \
                 FROM search_index WHERE search_index MATCH ?1 ORDER BY bm25(search_index) LIMIT ?2",
            )
            .context("prepare search")?;
        let rows = stmt
            .query_map(params![query, limit], |r| {
                Ok(SearchHit {
                    session_id: r.get(0)?,
                    kind: r.get(1)?,
                    unix_ms: r.get(2)?,
                    body: r.get(3)?,
                    rank: r.get(4)?,
                })
            })
            .context("query search")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map search hit")
    }

    // ======================================================================
    // Curated personal memory (Phase 3b) — candidates + approved items. These
    // tables are USER-OWNED (not a rebuildable projection): the indexer never
    // touches them, so they survive a catalog re-index. Timestamps are
    // caller-stamped (like `Session::indexed_at_ms`) so callers control the
    // clock and tests stay deterministic.
    // ======================================================================

    /// Insert a memory candidate (status defaults `pending`). Returns its id.
    pub fn insert_candidate(&mut self, c: &NewMemoryCandidate, created_at_ms: i64) -> Result<i64> {
        self.conn
            .execute(
                "INSERT INTO memory_candidates \
                 (profile_id, source_session_id, kind, text, reason, status, created_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
                params![
                    c.profile_id,
                    c.source_session_id,
                    c.kind,
                    c.text,
                    c.reason,
                    created_at_ms
                ],
            )
            .context("insert memory candidate")?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Candidates for a profile in a status (e.g. `pending`), newest first.
    /// `limit` caps the rows (a NEGATIVE value = unlimited, SQLite `LIMIT`
    /// semantics): the review UI passes a small cap so a huge backlog can't freeze
    /// or blow up the tab (F8), while callers needing the full set pass -1. The
    /// rendered text columns are COALESCE'd to '' so a corrupt NULL row degrades to
    /// blank instead of failing the whole query.
    pub fn list_candidates(
        &self,
        profile_id: &str,
        status: &str,
        limit: i64,
    ) -> Result<Vec<MemoryCandidate>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, profile_id, source_session_id, COALESCE(kind, ''), \
                 COALESCE(text, ''), COALESCE(reason, ''), status, created_at_ms \
                 FROM memory_candidates WHERE profile_id = ?1 AND status = ?2 \
                 ORDER BY created_at_ms DESC, id DESC LIMIT ?3",
            )
            .context("prepare list_candidates")?;
        let rows = stmt
            .query_map(params![profile_id, status, limit], row_to_candidate)
            .context("query list_candidates")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map candidate")
    }

    /// Just the candidate TEXTS for a profile across ALL statuses — for the
    /// extractor's dedup (never re-suggest an existing text). One query selecting
    /// only the `text` column, instead of three unbounded `list_candidates(-1)`
    /// full-row scans (P1-3). profile_id is indexed.
    pub fn candidate_texts(&self, profile_id: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT COALESCE(text, '') FROM memory_candidates WHERE profile_id = ?1")
            .context("prepare candidate_texts")?;
        let rows = stmt
            .query_map(params![profile_id], |r| r.get::<_, String>(0))
            .context("query candidate_texts")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map candidate text")
    }

    /// Count candidates for a profile in a status (e.g. `pending` → a badge).
    pub fn count_candidates(&self, profile_id: &str, status: &str) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM memory_candidates WHERE profile_id = ?1 AND status = ?2",
                params![profile_id, status],
                |r| r.get(0),
            )
            .context("count candidates")
    }

    /// Set a candidate's status. A delayed rejection cannot reverse a decision.
    /// To approve, use [`Self::approve_candidate`] to create the item as well.
    pub fn set_candidate_status(&mut self, id: i64, status: &str) -> Result<()> {
        let changed = self
            .conn
            .execute(
                "UPDATE memory_candidates SET status = ?2 WHERE id = ?1 \
                 AND (?2 <> 'rejected' OR status = 'pending')",
                params![id, status],
            )
            .context("set candidate status")?;
        anyhow::ensure!(changed == 1, "candidate no longer available");
        Ok(())
    }

    /// Edit a candidate's text (refine before approving).
    pub fn update_candidate_text(&mut self, id: i64, text: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE memory_candidates SET text = ?2 WHERE id = ?1",
                params![id, text],
            )
            .context("update candidate text")?;
        Ok(())
    }

    /// Approve a candidate: mark it `approved` AND mint a [`MemoryItem`] from it,
    /// in ONE transaction. Returns the new item id. Errors if the candidate
    /// doesn't exist or is no longer pending (the tx rolls back).
    pub fn approve_candidate(&mut self, candidate_id: i64, approved_at_ms: i64) -> Result<i64> {
        let tx = self.conn.transaction().context("begin approve tx")?;
        let (profile_id, kind, text, source): (String, String, String, Option<String>) = tx
            .query_row(
                "SELECT profile_id, kind, text, source_session_id \
                 FROM memory_candidates WHERE id = ?1 AND status = 'pending'",
                params![candidate_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .context("load candidate to approve")?;
        tx.execute(
            "UPDATE memory_candidates SET status = 'approved' WHERE id = ?1",
            params![candidate_id],
        )
        .context("mark candidate approved")?;
        tx.execute(
            "INSERT INTO memory_items \
             (profile_id, kind, text, source_session_id, approved_at_ms, embedding_status) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'none')",
            params![profile_id, kind, text, source, approved_at_ms],
        )
        .context("mint memory item")?;
        let item_id = tx.last_insert_rowid();
        tx.commit().context("commit approve tx")?;
        Ok(item_id)
    }

    /// Insert a memory item directly (a manual note). Returns its id.
    pub fn insert_memory_item(&mut self, m: &NewMemoryItem, approved_at_ms: i64) -> Result<i64> {
        self.conn
            .execute(
                "INSERT INTO memory_items \
                 (profile_id, kind, text, source_session_id, approved_at_ms, embedding_status, \
                  source_text, entity, norm_status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'none', ?6, ?7, ?8)",
                params![
                    m.profile_id,
                    m.kind,
                    m.text,
                    m.source_session_id,
                    approved_at_ms,
                    m.source_text,
                    m.entity,
                    m.norm_status
                ],
            )
            .context("insert memory item")?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Memory items for a profile, newest first. By default ACTIVE only;
    /// `include_archived` adds the soft-deleted ones.
    /// `limit` caps the rows (NEGATIVE = unlimited, SQLite `LIMIT` semantics): the
    /// review UI passes a small cap (F8); the AI-context callers pass -1. Text
    /// columns are COALESCE'd so a corrupt NULL row degrades to blank.
    pub fn list_memory_items(
        &self,
        profile_id: &str,
        include_archived: bool,
        limit: i64,
    ) -> Result<Vec<MemoryItem>> {
        let mut stmt = self
            .conn
            .prepare(if include_archived {
                "SELECT id, profile_id, COALESCE(kind, ''), COALESCE(text, ''), \
                 source_session_id, approved_at_ms, archived_at_ms, embedding_status, \
                 source_text, entity, COALESCE(norm_status, 'none') \
                 FROM memory_items WHERE profile_id = ?1 \
                 ORDER BY approved_at_ms DESC, id DESC LIMIT ?2"
            } else {
                "SELECT id, profile_id, COALESCE(kind, ''), COALESCE(text, ''), \
                 source_session_id, approved_at_ms, archived_at_ms, embedding_status, \
                 source_text, entity, COALESCE(norm_status, 'none') \
                 FROM memory_items WHERE profile_id = ?1 \
                 AND archived_at_ms IS NULL ORDER BY approved_at_ms DESC, id DESC LIMIT ?2"
            })
            .context("prepare list_memory_items")?;
        let rows = stmt
            .query_map(params![profile_id, limit], row_to_item)
            .context("query list_memory_items")?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("map memory item")
    }

    /// A user edit invalidates both the normalization badge and the old search
    /// label. Keep the original source for provenance.
    pub fn update_memory_item_text(&mut self, id: i64, text: &str) -> Result<()> {
        let changed = self.conn
            .execute(
                "UPDATE memory_items SET text = ?2, entity = NULL, norm_status = 'none' WHERE id = ?1",
                params![id, text],
            )
            .context("update memory item text")?;
        anyhow::ensure!(changed == 1, "memory item no longer available");
        Ok(())
    }

    /// Restore the verbatim capture kept beside a previously normalized item.
    /// This is deliberately user-triggered: approved memory is never rewritten
    /// automatically. `entity` is legacy normalizer metadata, so restoring the
    /// raw source clears it. Returns whether a source was available and restored.
    pub fn restore_memory_item_source(&mut self, id: i64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "UPDATE memory_items SET text = source_text, source_text = NULL, \
                 entity = NULL, norm_status = 'none' \
                 WHERE id = ?1 AND source_text IS NOT NULL AND source_text != '' \
                 AND COALESCE(norm_status, 'none') != 'none'",
                params![id],
            )
            .context("restore memory item source")?;
        Ok(changed > 0)
    }

    /// Soft-delete (archive) an item — it stops feeding context but stays on
    /// record. Pass the archive timestamp.
    pub fn archive_memory_item(&mut self, id: i64, archived_at_ms: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE memory_items SET archived_at_ms = ?2 WHERE id = ?1",
                params![id, archived_at_ms],
            )
            .context("archive memory item")?;
        Ok(())
    }

    /// Hard-delete an item (the user's "delete" — gone for good).
    pub fn delete_memory_item(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM memory_items WHERE id = ?1", params![id])
            .context("delete memory item")?;
        Ok(())
    }
}

/// Map a `sessions` row (column order matches the SELECTs above) to a [`Session`].
fn row_to_session(row: &Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        journal_path: row.get(1)?,
        started_at_ms: row.get(2)?,
        finished_at_ms: row.get(3)?,
        status: row.get(4)?,
        ai_model: row.get(5)?,
        transcript_lines: row.get(6)?,
        ai_turns_count: row.get(7)?,
        total_cost_microcents: row.get(8)?,
        indexed_at_ms: row.get(9)?,
    })
}

/// Map an `utterances` row (column order matches the SELECTs above).
fn row_to_utterance(row: &Row) -> rusqlite::Result<Utterance> {
    Ok(Utterance {
        session_id: row.get(0)?,
        unix_ms: row.get(1)?,
        source: row.get(2)?,
        text: row.get(3)?,
        audio_ms: row.get(4)?,
    })
}

/// Map an `ai_turns` row (column order matches the SELECTs above).
fn row_to_ai_turn(row: &Row) -> rusqlite::Result<AiTurn> {
    Ok(AiTurn {
        session_id: row.get(0)?,
        unix_ms: row.get(1)?,
        purpose: row.get(2)?,
        model: row.get(3)?,
        question: row.get(4)?,
        answer: row.get(5)?,
        latency_ms: row.get(6)?,
        attached_screenshot: row.get(7)?,
    })
}

/// Map a `memory_candidates` row (column order matches the SELECTs above).
fn row_to_candidate(row: &Row) -> rusqlite::Result<MemoryCandidate> {
    Ok(MemoryCandidate {
        id: row.get(0)?,
        profile_id: row.get(1)?,
        source_session_id: row.get(2)?,
        kind: row.get(3)?,
        text: row.get(4)?,
        reason: row.get(5)?,
        status: row.get(6)?,
        created_at_ms: row.get(7)?,
    })
}

/// Map a `memory_items` row (column order matches the SELECTs above).
fn row_to_item(row: &Row) -> rusqlite::Result<MemoryItem> {
    Ok(MemoryItem {
        id: row.get(0)?,
        profile_id: row.get(1)?,
        kind: row.get(2)?,
        text: row.get(3)?,
        source_session_id: row.get(4)?,
        approved_at_ms: row.get(5)?,
        archived_at_ms: row.get(6)?,
        embedding_status: row.get(7)?,
        source_text: row.get(8)?,
        entity: row.get(9)?,
        norm_status: row.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn catalog_permissions_harden_live_files_but_leave_shared_parent_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("shared");
        std::fs::create_dir(&parent).unwrap();
        set_mode(&parent, 0o755);
        let path = parent.join("catalog.sqlite");
        let wal = catalog_files::sidecar(&path, "-wal");
        let shm = catalog_files::sidecar(&path, "-shm");

        let store = Store::open(&path).unwrap();
        for file in [&path, &wal, &shm] {
            assert_eq!(mode(file), 0o600, "new file {file:?}");
            set_mode(file, 0o644);
        }
        let reopened = Store::open(&path).unwrap();
        for file in [&path, &wal, &shm] {
            assert_eq!(mode(file), 0o600, "legacy file {file:?}");
        }
        assert_eq!(mode(&parent), 0o755);
        assert!(reopened.list_sessions().unwrap().is_empty());
        drop(store);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_permissions_secure_only_the_managed_leaf_directory() {
        let tmp = tempfile::tempdir().unwrap();
        set_mode(tmp.path(), 0o755);
        let managed = tmp.path().join("suflyor");
        let path = managed.join("catalog.sqlite");
        drop(Store::open_at(&path, true).unwrap());
        assert_eq!(mode(&managed), 0o700);
        set_mode(&managed, 0o755);
        drop(Store::open_at(&path, true).unwrap());
        assert_eq!(mode(&managed), 0o700);
        assert_eq!(mode(tmp.path()), 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_permissions_refuse_managed_directory_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let managed = tmp.path().join("suflyor");
        let external = tmp.path().join("external");
        std::fs::create_dir(&external).unwrap();
        set_mode(&external, 0o755);
        std::os::unix::fs::symlink(&external, &managed).unwrap();

        assert!(Store::open_at(&managed.join("catalog.sqlite"), true).is_err());
        assert_eq!(mode(&external), 0o755);
        assert_eq!(std::fs::read_dir(external).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_permissions_reject_invalid_sidecar_without_chmod_or_creation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("catalog.sqlite");
        let unrelated = tmp.path().join("shared");
        std::fs::create_dir(&unrelated).unwrap();
        set_mode(&unrelated, 0o755);
        std::os::unix::fs::symlink(&unrelated, catalog_files::sidecar(&path, "-wal")).unwrap();

        assert!(Store::open(&path).is_err());
        assert_eq!(mode(&unrelated), 0o755);
        assert!(!path.exists());
    }

    #[test]
    fn pre_migration_backup_includes_committed_wal_and_preserves_old_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("suflyor");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("catalog.sqlite");
        let backup = path.with_extension("sqlite.bak");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
                 PRAGMA user_version = 1; CREATE TABLE fixture (value TEXT NOT NULL);",
            )
            .unwrap();
        writer
            .execute_batch(include_str!("../../migrations/0001_session_catalog.sql"))
            .unwrap();
        let reader = Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let before: i64 = reader
            .query_row("SELECT COUNT(*) FROM fixture", [], |row| row.get(0))
            .unwrap();
        assert_eq!(before, 0);
        writer
            .execute_batch("INSERT INTO fixture VALUES ('committed in WAL')")
            .unwrap();
        std::fs::write(&backup, b"old backup").unwrap();
        #[cfg(unix)]
        set_mode(&backup, 0o644);

        let store = Store::open_at(&path, true).unwrap();
        let version: i32 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, migrations::LATEST_VERSION);
        #[cfg(unix)]
        assert_eq!(mode(&backup), 0o600);
        let snapshot = Connection::open(&backup).unwrap();
        let old_version: i32 = snapshot
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(old_version, 1);
        let value: String = snapshot
            .query_row("SELECT value FROM fixture", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "committed in WAL");
        drop(snapshot);

        #[cfg(unix)]
        {
            // Tighten an old backup on a normal open without redoing migration.
            let contents = std::fs::read(&backup).unwrap();
            set_mode(&backup, 0o644);
            drop(Store::open_at(&path, true).unwrap());
            assert_eq!(mode(&backup), 0o600);
            assert_eq!(std::fs::read(&backup).unwrap(), contents);
        }
    }

    #[cfg(unix)]
    #[test]
    fn custom_catalog_leaves_existing_backup_alone_even_during_migration() {
        let tmp = tempfile::tempdir().unwrap();
        set_mode(tmp.path(), 0o700);
        let path = tmp.path().join("custom.db");
        let backup = path.with_extension("sqlite.bak");
        std::fs::write(&backup, b"unrelated file").unwrap();
        set_mode(&backup, 0o644);
        drop(Connection::open(&path).unwrap());

        for _ in 0..2 {
            drop(Store::open(&path).unwrap());
            assert_eq!(mode(&backup), 0o644);
            assert_eq!(std::fs::read(&backup).unwrap(), b"unrelated file");
        }
    }

    fn sample_session(id: &str) -> Session {
        Session {
            id: id.to_string(),
            journal_path: format!("C:/sessions/{id}.jsonl"),
            started_at_ms: Some(1_000),
            finished_at_ms: Some(2_000),
            status: "completed".into(),
            ai_model: Some("gemma-4-E4B".into()),
            transcript_lines: 2,
            ai_turns_count: 1,
            total_cost_microcents: 0,
            indexed_at_ms: 3_000,
        }
    }

    fn utt(id: &str, ms: i64, source: &str, text: &str) -> Utterance {
        Utterance {
            session_id: id.into(),
            unix_ms: ms,
            source: source.into(),
            text: text.into(),
            audio_ms: None,
        }
    }

    #[test]
    fn delete_session_removes_row_children_and_search() {
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("2026-06-04_10-00-00_ab12");
        store
            .replace_session(&s, &[utt(&s.id, 1, "mic", "hash map lookup")], &[])
            .unwrap();
        store
            .put_diarization(&Diarization {
                session_id: s.id.clone(),
                created_at_ms: 111,
                num_speakers: 0,
                model_id: "test".into(),
                segments: vec![],
                speaker_names: Default::default(),
            })
            .unwrap();
        assert_eq!(store.count_utterances(&s.id).unwrap(), 1);
        assert!(!store.search("hash", 10).unwrap().is_empty());
        assert!(store.get_diarization(&s.id).unwrap().is_some());

        store.delete_session(&s.id).unwrap();
        assert_eq!(store.count_utterances(&s.id).unwrap(), 0); // FK cascade
        assert!(store.search("hash", 10).unwrap().is_empty()); // FTS cleared
        assert!(store.get_diarization(&s.id).unwrap().is_none());
        assert!(store.session_utterances(&s.id).unwrap().is_empty());
        // Idempotent: deleting an absent session is a no-op.
        store.delete_session(&s.id).unwrap();
    }

    #[test]
    fn replace_session_round_trips() {
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("2026-06-04_10-00-00_ab12");
        let utts = vec![
            utt(&s.id, 1, "mic", "what is a hash map"),
            utt(&s.id, 2, "system", "interviewer speaks"),
        ];
        let turns = vec![AiTurn {
            session_id: s.id.clone(),
            unix_ms: 3,
            purpose: "live_ask".into(),
            model: "gemma-4-E4B".into(),
            question: "what is a hash map".into(),
            answer: "a key-value structure".into(),
            latency_ms: Some(120),
            attached_screenshot: false,
        }];
        store.replace_session(&s, &utts, &turns).unwrap();

        let got = store.get_session(&s.id).unwrap().unwrap();
        assert_eq!(got, s);
        assert_eq!(store.count_utterances(&s.id).unwrap(), 2);
        assert_eq!(store.count_ai_turns(&s.id).unwrap(), 1);
    }

    #[test]
    fn utterance_audio_ms_round_trips() {
        // F1: the per-line audio offset survives insert→select; NULL (old lines)
        // round-trips as None.
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("2026-06-25_10-00-00_aud0");
        let mut u0 = utt(&s.id, 10, "mic", "first");
        u0.audio_ms = Some(0);
        let mut u1 = utt(&s.id, 20, "system", "second");
        u1.audio_ms = Some(4_200);
        let u2 = utt(&s.id, 30, "mic", "third"); // audio_ms stays None
        store.replace_session(&s, &[u0, u1, u2], &[]).unwrap();

        let got = store.session_utterances(&s.id).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].audio_ms, Some(0));
        assert_eq!(got[1].audio_ms, Some(4_200));
        assert_eq!(got[2].audio_ms, None);
    }

    #[test]
    fn backfill_sets_headline_to_turn_mode() {
        let mut store = Store::open_in_memory().unwrap();
        // A session journaled with the WRONG cloud headline (the historical bug:
        // SessionStart logged the raw cloud `ai_model` even on a local session)…
        let mut s = sample_session("sess-backfill");
        s.ai_model = Some("claude-sonnet-4-6".into());
        // …but whose turns actually ran on a local model (gemma twice → mode).
        let turns = vec![
            AiTurn {
                session_id: s.id.clone(),
                unix_ms: 10,
                purpose: "live_ask".into(),
                model: "gemma-4-12B".into(),
                question: "q1".into(),
                answer: "a1".into(),
                latency_ms: None,
                attached_screenshot: false,
            },
            AiTurn {
                session_id: s.id.clone(),
                unix_ms: 20,
                purpose: "summary".into(),
                model: "gemma-4-12B".into(),
                question: String::new(),
                answer: "a2".into(),
                latency_ms: None,
                attached_screenshot: false,
            },
        ];
        store.replace_session(&s, &[], &turns).unwrap();

        let n = store.backfill_session_models().unwrap();
        assert!(n >= 1);
        let got = store.get_session(&s.id).unwrap().unwrap();
        assert_eq!(got.ai_model.as_deref(), Some("gemma-4-12B"));
    }

    #[test]
    fn backfill_nulls_turnless_sessions() {
        let mut store = Store::open_in_memory().unwrap();
        let mut s = sample_session("sess-noturns");
        s.ai_model = Some("claude-sonnet-4-6".into());
        store.replace_session(&s, &[], &[]).unwrap();
        store.backfill_session_models().unwrap();
        let got = store.get_session(&s.id).unwrap().unwrap();
        // No AI turns → no model to attribute → headline cleared (archive "—"),
        // not the stale cloud default it was journaled with.
        assert_eq!(got.ai_model, None);
    }

    fn model_turn(id: &str, ms: i64, model: &str) -> AiTurn {
        AiTurn {
            session_id: id.into(),
            unix_ms: ms,
            purpose: "live_ask".into(),
            model: model.into(),
            question: String::new(),
            answer: "a".into(),
            latency_ms: None,
            attached_screenshot: false,
        }
    }

    #[test]
    fn backfill_ignores_blank_models_and_uses_recency_only_for_ties() {
        let mut store = Store::open_in_memory().unwrap();
        for (id, models, expected) in [
            (
                "sess-mode",
                &["gemma", "gemma", "claude", "", "", ""][..],
                "gemma",
            ),
            ("sess-tie", &["older", "newer"][..], "newer"),
        ] {
            let turns: Vec<_> = models
                .iter()
                .enumerate()
                .map(|(ms, model)| model_turn(id, ms as i64, model))
                .collect();
            store
                .replace_session(&sample_session(id), &[], &turns)
                .unwrap();
            store.backfill_session_models().unwrap();
            let got = store.get_session(id).unwrap().unwrap();
            assert_eq!(got.ai_model.as_deref(), Some(expected), "{id}");
        }
    }

    #[test]
    fn reindex_is_idempotent_no_duplicates() {
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("sess-1");
        let utts = vec![utt(&s.id, 1, "mic", "a"), utt(&s.id, 2, "mic", "b")];
        store.replace_session(&s, &utts, &[]).unwrap();
        // Re-index the SAME session — counts must stay, not double.
        store.replace_session(&s, &utts, &[]).unwrap();
        assert_eq!(store.count_utterances(&s.id).unwrap(), 2);
        assert_eq!(store.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn list_sessions_orders_newest_first() {
        let mut store = Store::open_in_memory().unwrap();
        let mut older = sample_session("old");
        older.started_at_ms = Some(100);
        let mut newer = sample_session("new");
        newer.started_at_ms = Some(900);
        store.replace_session(&older, &[], &[]).unwrap();
        store.replace_session(&newer, &[], &[]).unwrap();
        let ids: Vec<String> = store
            .list_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["new".to_string(), "old".to_string()]);
    }

    #[test]
    fn archive_page_preserves_total_order_and_older_search_results() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(store.archive_page(300).unwrap(), (vec![], 0));
        for id in ["old", "first", "second", "missing-time"] {
            let mut s = sample_session(id);
            s.started_at_ms = match id {
                "old" => Some(1),
                "missing-time" => None,
                _ => Some(2),
            };
            let text = if id == "old" {
                vec![utt(id, 1, "system", "distinctive note")]
            } else {
                Vec::new()
            };
            store.replace_session(&s, &text, &[]).unwrap();
        }
        let all = store.list_sessions().unwrap();
        for n in 0..=5 {
            let (rows, count) = store.archive_page(n).unwrap();
            assert_eq!(count, 4);
            assert_eq!(rows, all[..n.min(4)]);
            let id = store.session_id_at(n).unwrap();
            assert_eq!(id.as_deref(), all.get(n).map(|s| s.id.as_str()));
        }
        assert_eq!(all[0].id, "second");
        assert_eq!(all[3].id, "missing-time");
        assert!(store.has_utterances("old").unwrap());
        assert!(!store.has_utterances("first").unwrap());
        assert_eq!(
            store.search("distinctive", 60).unwrap()[0].session_id,
            "old"
        );
        store.delete_session("second").unwrap();
        assert_eq!(store.session_count().unwrap(), 3);
        assert_eq!(store.session_id_at(0).unwrap().as_deref(), Some("first"));
    }

    #[test]
    fn get_missing_session_is_none() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.get_session("nope").unwrap().is_none());
    }

    #[test]
    fn fts_search_finds_question_answer_and_utterance() {
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("s1");
        let utts = vec![utt(&s.id, 1, "mic", "tell me about binary trees")];
        let turns = vec![AiTurn {
            session_id: s.id.clone(),
            unix_ms: 2,
            purpose: "live_ask".into(),
            model: "gemma".into(),
            question: "what is a hash map".into(),
            answer: "a key-value structure".into(),
            latency_ms: Some(10),
            attached_screenshot: false,
        }];
        store.replace_session(&s, &utts, &turns).unwrap();

        assert!(store
            .search("hash", 10)
            .unwrap()
            .iter()
            .any(|h| h.kind == "question" && h.body.contains("hash")));
        assert!(store
            .search("structure", 10)
            .unwrap()
            .iter()
            .any(|h| h.kind == "answer"));
        assert!(store
            .search("binary", 10)
            .unwrap()
            .iter()
            .any(|h| h.kind == "utterance"));
    }

    #[test]
    fn fts_reindex_does_not_duplicate_hits() {
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("s1");
        let utts = vec![utt(&s.id, 1, "mic", "uniquetoken here")];
        store.replace_session(&s, &utts, &[]).unwrap();
        assert_eq!(store.search("uniquetoken", 10).unwrap().len(), 1);
        // Re-index the same session — the explicit search_index clear must keep
        // it at one hit, not two.
        store.replace_session(&s, &utts, &[]).unwrap();
        assert_eq!(store.search("uniquetoken", 10).unwrap().len(), 1);
    }

    #[test]
    fn fts_search_matches_russian() {
        let mut store = Store::open_in_memory().unwrap();
        let s = sample_session("ru1");
        let utts = vec![utt(&s.id, 1, "mic", "расскажи про хеш-таблицу и деревья")];
        store.replace_session(&s, &utts, &[]).unwrap();
        // unicode61 splits on the hyphen, so "хеш" is its own searchable token.
        assert!(!store.search("хеш", 10).unwrap().is_empty());
        assert!(!store.search("деревья", 10).unwrap().is_empty());
    }

    // ---- Curated memory (Phase 3b) ----

    fn new_cand(text: &str) -> NewMemoryCandidate {
        NewMemoryCandidate {
            profile_id: "default".into(),
            source_session_id: Some("sess-1".into()),
            kind: "answer".into(),
            text: text.into(),
            reason: "asked twice".into(),
        }
    }

    #[test]
    fn latest_migration_version_is_6() {
        let store = Store::open_in_memory().unwrap();
        let v: i32 = store
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, migrations::LATEST_VERSION);
        // Literal pin — bump deliberately when adding a migration (now incl. 0006
        // diarization: per-session speaker segments + renames, D2).
        assert_eq!(v, 6);
    }

    #[test]
    fn candidate_insert_then_list_pending() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store
            .insert_candidate(&new_cand("explain B-trees"), 100)
            .unwrap();
        assert!(id > 0);
        let pending = store.list_candidates("default", "pending", -1).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].text, "explain B-trees");
        assert_eq!(pending[0].status, "pending");
        assert_eq!(store.count_candidates("default", "pending").unwrap(), 1);
    }

    #[test]
    fn list_candidates_respects_limit_newest_first() {
        // F8 — the review tab caps how many rows it loads: a positive limit returns
        // the newest N (created_at_ms DESC); a negative limit returns all.
        let mut store = Store::open_in_memory().unwrap();
        store.insert_candidate(&new_cand("oldest"), 100).unwrap();
        store.insert_candidate(&new_cand("middle"), 200).unwrap();
        store.insert_candidate(&new_cand("newest"), 300).unwrap();
        let capped = store.list_candidates("default", "pending", 2).unwrap();
        assert_eq!(capped.len(), 2); // capped
        assert_eq!(capped[0].text, "newest"); // newest first
        assert_eq!(capped[1].text, "middle");
        let all = store.list_candidates("default", "pending", -1).unwrap();
        assert_eq!(all.len(), 3); // negative = unlimited
    }

    #[test]
    fn reject_candidate_leaves_no_item() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store.insert_candidate(&new_cand("x"), 1).unwrap();
        store.set_candidate_status(id, "rejected").unwrap();
        assert!(store.approve_candidate(id, 2).is_err());
        assert_eq!(store.count_candidates("default", "pending").unwrap(), 0);
        assert_eq!(store.count_candidates("default", "rejected").unwrap(), 1);
        assert!(store
            .list_memory_items("default", false, -1)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn approve_candidate_mints_item_and_marks_approved() {
        let mut store = Store::open_in_memory().unwrap();
        let cid = store
            .insert_candidate(&new_cand("use a hash map"), 5)
            .unwrap();
        let item_id = store.approve_candidate(cid, 50).unwrap();
        assert!(item_id > 0);
        assert!(store.set_candidate_status(cid, "rejected").is_err());
        assert_eq!(store.count_candidates("default", "rejected").unwrap(), 0);
        assert_eq!(store.count_candidates("default", "pending").unwrap(), 0);
        assert_eq!(store.count_candidates("default", "approved").unwrap(), 1);
        let items = store.list_memory_items("default", false, -1).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "use a hash map");
        assert_eq!(items[0].kind, "answer");
        assert_eq!(items[0].source_session_id.as_deref(), Some("sess-1"));
        assert_eq!(items[0].approved_at_ms, 50);
        assert!(items[0].archived_at_ms.is_none());
    }

    #[test]
    fn approve_candidate_twice_mints_only_one_item() {
        let mut store = Store::open_in_memory().unwrap();
        let cid = store
            .insert_candidate(&new_cand("use a hash map"), 5)
            .unwrap();
        store.approve_candidate(cid, 50).unwrap();

        assert!(store.approve_candidate(cid, 51).is_err());
        let items = store.list_memory_items("default", true, -1).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].approved_at_ms, 50);
    }

    #[test]
    fn approve_missing_candidate_errs() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.approve_candidate(999, 1).is_err());
        // The failed transaction left no item behind.
        assert!(store
            .list_memory_items("default", true, -1)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn edit_candidate_then_approve_keeps_edit() {
        let mut store = Store::open_in_memory().unwrap();
        let cid = store.insert_candidate(&new_cand("raw"), 1).unwrap();
        store.update_candidate_text(cid, "refined").unwrap();
        store.approve_candidate(cid, 2).unwrap();
        let items = store.list_memory_items("default", false, -1).unwrap();
        assert_eq!(items[0].text, "refined");
    }

    #[test]
    fn preview_reads_only_approved_items_and_never_bootstraps_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("catalog.sqlite");
        assert!(Store::approved_for_preview(&path).is_none());
        assert!(!path.exists());
        let mut store = Store::open(&path).unwrap();
        let active = store.insert_candidate(&new_cand("visible"), 1).unwrap();
        store.approve_candidate(active, 2).unwrap();
        store.insert_candidate(&new_cand("pending"), 3).unwrap();
        let hidden = store.insert_candidate(&new_cand("archived"), 4).unwrap();
        let id = store.approve_candidate(hidden, 5).unwrap();
        store.archive_memory_item(id, 6).unwrap();
        let version = || {
            store
                .conn
                .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        let before = version();
        let items = Store::approved_for_preview(&path).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "visible");
        assert_eq!(version(), before);
        store.conn.execute_batch("PRAGMA user_version = 1").unwrap();
        assert!(Store::approved_for_preview(&path).is_none());
        assert_eq!(migrations::user_version(&store.conn).unwrap(), 1);
        assert!(!path.with_extension("sqlite.bak").exists());
    }

    #[test]
    fn preview_skips_large_catalogs_without_truncating_the_real_context() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("catalog.sqlite");
        let mut store = Store::open(&path).unwrap();
        for i in 1..=201 {
            let id = store
                .insert_candidate(&new_cand(&format!("item {i}")), i)
                .unwrap();
            store.approve_candidate(id, i).unwrap();
        }
        assert!(Store::approved_for_preview(&path).is_none());
        let all = store.list_memory_items("default", false, -1).unwrap();
        assert_eq!(all.len(), 201);
        assert_eq!(all.last().unwrap().text, "item 1");
    }

    #[test]
    fn live_preview_abandons_a_busy_catalog_without_waiting_for_the_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("catalog.sqlite");
        let store = Store::open(&path).unwrap();
        store
            .conn
            .execute_batch("PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE;")
            .unwrap();
        let start = std::time::Instant::now();
        assert!(Store::approved_for_preview(&path).is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        store.conn.execute_batch("ROLLBACK").unwrap();
        assert!(Store::approved_for_preview(&path).unwrap().is_empty());
    }

    #[test]
    fn archive_hides_from_active_but_kept() {
        let mut store = Store::open_in_memory().unwrap();
        let cid = store.insert_candidate(&new_cand("y"), 1).unwrap();
        let item_id = store.approve_candidate(cid, 2).unwrap();
        store.archive_memory_item(item_id, 99).unwrap();
        assert!(store
            .list_memory_items("default", false, -1)
            .unwrap()
            .is_empty());
        let all = store.list_memory_items("default", true, -1).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].archived_at_ms, Some(99));
    }

    #[test]
    fn manual_item_insert_then_hard_delete() {
        let mut store = Store::open_in_memory().unwrap();
        let item_id = store
            .insert_memory_item(
                &NewMemoryItem {
                    profile_id: "default".into(),
                    kind: "note".into(),
                    text: "manual note".into(),
                    source_session_id: None,
                    source_text: None,
                    entity: None,
                    norm_status: "none".into(),
                },
                10,
            )
            .unwrap();
        assert_eq!(
            store.list_memory_items("default", true, -1).unwrap().len(),
            1
        );
        store.delete_memory_item(item_id).unwrap();
        assert!(store
            .list_memory_items("default", true, -1)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn normalization_columns_round_trip_and_manual_edit() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store
            .insert_memory_item(
                &NewMemoryItem {
                    profile_id: "default".into(),
                    kind: "note".into(),
                    text: "бекап сервер z14".into(),
                    source_session_id: None,
                    source_text: Some("ну это бекап сервер z14".into()),
                    entity: Some("z14".into()),
                    norm_status: "pending".into(),
                },
                10,
            )
            .unwrap();
        // Provenance + status round-trip through the read.
        let it = &store.list_memory_items("default", true, -1).unwrap()[0];
        assert_eq!(it.source_text.as_deref(), Some("ну это бекап сервер z14"));
        assert_eq!(it.norm_status, "pending");
        assert_eq!(it.entity.as_deref(), Some("z14"));
        // A manual text edit resets the legacy normalization status.
        store
            .update_memory_item_text(id, "мой правленый факт")
            .unwrap();
        let it = &store.list_memory_items("default", true, -1).unwrap()[0];
        assert_eq!(it.text, "мой правленый факт");
        assert_eq!(it.norm_status, "none");
        assert_eq!(it.entity, None);
        assert_eq!(it.source_text.as_deref(), Some("ну это бекап сервер z14"));
        store.delete_memory_item(id).unwrap();
        assert!(store.update_memory_item_text(id, "late edit").is_err());
    }

    #[test]
    fn restore_memory_item_source_is_explicit_and_lossless() {
        let mut store = Store::open_in_memory().unwrap();
        let raw = "BI-Портал | 03.08.2026 – 09.08.2026\n\
АльфаОтчетность | 07.09.2026 – 13.09.2026\n\
АльфаРепликация | 14.09.2026 – 20.09.2026\n\
Финансовое хранилище данных | 14.09.2026 – 20.09.2026";
        let id = store
            .insert_memory_item(
                &NewMemoryItem {
                    profile_id: "default".into(),
                    kind: "note".into(),
                    text: "BI-Портал; АльфаОтчетность; АльфаРепликация".into(),
                    source_session_id: None,
                    source_text: Some(raw.into()),
                    entity: Some("DRP".into()),
                    norm_status: "llm".into(),
                },
                10,
            )
            .unwrap();

        assert!(store.restore_memory_item_source(id).unwrap());
        let item = &store.list_memory_items("default", false, -1).unwrap()[0];
        assert_eq!(item.text, raw);
        assert_eq!(item.source_text, None);
        assert_eq!(item.entity, None);
        assert_eq!(item.norm_status, "none");
        assert!(!store.restore_memory_item_source(id).unwrap());

        let empty_source_id = store
            .insert_memory_item(
                &NewMemoryItem {
                    profile_id: "default".into(),
                    kind: "note".into(),
                    text: "keep me".into(),
                    source_session_id: None,
                    source_text: Some(String::new()),
                    entity: None,
                    norm_status: "pending".into(),
                },
                11,
            )
            .unwrap();
        assert!(!store.restore_memory_item_source(empty_source_id).unwrap());
        assert_eq!(
            store.list_memory_items("default", false, -1).unwrap()[0].text,
            "keep me"
        );

        let edited_id = store
            .insert_memory_item(
                &NewMemoryItem {
                    profile_id: "default".into(),
                    kind: "note".into(),
                    text: "normalized".into(),
                    source_session_id: None,
                    source_text: Some("original".into()),
                    entity: None,
                    norm_status: "llm".into(),
                },
                12,
            )
            .unwrap();
        store
            .update_memory_item_text(edited_id, "manual edit")
            .unwrap();
        assert!(!store.restore_memory_item_source(edited_id).unwrap());
        assert_eq!(
            store.list_memory_items("default", false, -1).unwrap()[0].text,
            "manual edit"
        );
    }

    #[test]
    fn diarization_round_trips_and_rename_updates_names() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.get_diarization("s1").unwrap().is_none());

        let d = Diarization {
            session_id: "s1".into(),
            created_at_ms: 111,
            num_speakers: 2,
            model_id: "pyannote-3.0+wespeaker-resnet34".into(),
            segments: vec![
                DiarSegment {
                    start_ms: 0,
                    end_ms: 1500,
                    speaker: 0,
                },
                DiarSegment {
                    start_ms: 1500,
                    end_ms: 4200,
                    speaker: 1,
                },
            ],
            speaker_names: std::collections::BTreeMap::new(),
        };
        store.put_diarization(&d).unwrap();
        assert_eq!(store.get_diarization("s1").unwrap().unwrap(), d);

        // Rename display speaker 1 → "Тимур"; segments untouched.
        store.rename_speaker("s1", 1, "Тимур").unwrap();
        let got = store.get_diarization("s1").unwrap().unwrap();
        assert_eq!(got.speaker_names.get(&1).map(String::as_str), Some("Тимур"));
        assert_eq!(got.segments, d.segments);

        // Neither a missed initial read nor a late result may erase a rename.
        assert!(store.put_diarization_if_unchanged(&d, None).is_err());
        assert!(store.put_diarization_if_unchanged(&d, Some(&d)).is_err());
        assert!(store.rename_displayed_speaker(&d, 0, "late").is_err());
        assert_eq!(store.get_diarization("s1").unwrap().unwrap(), got);
        let edited = store.rename_displayed_speaker(&got, 1, "  Alex  ").unwrap();
        assert_eq!(edited.speaker_names[&1], "Alex");
        assert_eq!(store.get_diarization("s1").unwrap().unwrap(), edited);

        // Blank name clears the rename.
        store.rename_speaker("s1", 1, "   ").unwrap();
        assert!(store
            .get_diarization("s1")
            .unwrap()
            .unwrap()
            .speaker_names
            .is_empty());

        // A re-run REPLACEs the row (new segments + count).
        let d2 = Diarization {
            num_speakers: 3,
            segments: vec![DiarSegment {
                start_ms: 0,
                end_ms: 9,
                speaker: 2,
            }],
            ..d.clone()
        };
        store.put_diarization(&d2).unwrap();
        let got = store.get_diarization("s1").unwrap().unwrap();
        assert_eq!(got.num_speakers, 3);
        assert_eq!(got.segments.len(), 1);

        // Rename on a session with no diarization is a silent no-op.
        store.rename_speaker("missing", 0, "X").unwrap();
        store
            .conn
            .execute(
                "UPDATE diarization SET speaker_names_json = 'malformed'",
                [],
            )
            .unwrap();
        assert!(store.get_diarization("s1").is_err());
        assert!(store.put_diarization_if_unchanged(&d, None).is_err());
        assert!(store.get_diarization("s1").is_err());
    }
}
