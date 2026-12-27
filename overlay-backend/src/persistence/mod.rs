//! SQLite stores a searchable session archive and personal memory.
//! Re-indexing restores transcript lines and AI turns only from surviving
//! JSONL journals. The catalog retains older sessions when their journals
//! expire. Recovery of those sessions, personal facts, suggestion decisions
//! and speaker labels requires a database backup.
//!
//! The indexer and FTS search use [`Store`] and owned records. Callers never
//! need a SQLite handle or raw SQL.

mod catalog_files;
mod indexer;
pub mod maintenance;
mod migrations;
pub mod models;
mod sqlite_store;

pub use indexer::{index_all, index_journal_file, IndexStats};
pub use models::{
    AiTurn, DiarSegment, Diarization, MemoryCandidate, MemoryItem, NewMemoryCandidate,
    NewMemoryItem, SearchHit, Session, Utterance,
};
pub use sqlite_store::Store;

use anyhow::{Context, Result};
use std::path::PathBuf;

/// `%APPDATA%\suflyor\sessions` (legacy `overlay-mvp` until migrated) — where the
/// JSONL journals are written. Routed through [`crate::paths::data_root`] so it
/// stays in lock-step with the writer's `journal::sessions_dir`.
#[must_use]
pub fn sessions_dir() -> Option<PathBuf> {
    crate::journal::sessions_dir().ok()
}

/// One-call startup entry point: open the default catalog and idempotently index
/// every finished JSONL session under the default `sessions/` dir. `skip_active`
/// is the live session id to skip (its file is still being written), or `None` at
/// app launch. Meant to run OFF the hot path (the caller spawns it on a detached
/// thread) so the live audio / AI pipeline never waits on it.
pub fn reindex_default(skip_active: Option<&str>) -> Result<IndexStats> {
    let db = Store::default_path().context("resolve catalog path")?;
    let sessions = sessions_dir().context("resolve sessions dir")?;
    let mut store = Store::open(&db)?;
    let stats = index_all(&mut store, &sessions, skip_active)?;
    // v0.22.x — recompute every session's headline model from what its AI turns
    // actually ran on (a turnless session → NULL → "—"). Best-effort: a stale
    // model is cosmetic, never fail the catalog refresh over it. Idempotent.
    if let Err(e) = store.backfill_session_models() {
        log::warn!("reindex: session-model backfill failed: {e:#}");
    }
    Ok(stats)
}

/// Open the default catalog for reads and edits. This can create the file,
/// enable WAL, take a snapshot and migrate the schema. The archive reuses a
/// handle across list, search and detail queries and explicit user actions.
#[cfg(not(test))]
pub fn open_default_store() -> Result<Store> {
    let db = Store::default_path().context("resolve catalog path")?;
    Store::open(&db)
}

/// Unit tests of prompts and tools must never load a developer's memory.
/// Persistence tests open their own named temporary database across calls.
#[cfg(test)]
pub fn open_default_store() -> Result<Store> {
    Store::open_in_memory()
}
