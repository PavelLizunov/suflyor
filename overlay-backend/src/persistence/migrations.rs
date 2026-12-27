//! Declarative schema migrations for the catalog. The schema lives in immutable
//! SQL files under `overlay-backend/migrations/`, embedded here via `include_str!`
//! and versioned with SQLite's `PRAGMA user_version` (per the architecture doc).
//!
//! Rules: applied migration files are NEVER edited — a change is a NEW file + a
//! new entry below. Each migration runs in its own transaction, so a failure
//! rolls back and leaves the DB at the last good version (the on-disk backup is
//! taken by [`super::sqlite_store::Store::open`] BEFORE migrating).

use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};

/// The newest schema version this build knows how to produce.
pub(crate) const LATEST_VERSION: i32 = 6;

/// Ordered `(target_user_version, sql)` migrations. Index = order applied.
const MIGRATIONS: &[(i32, &str)] = &[
    (1, include_str!("../../migrations/0001_session_catalog.sql")),
    (2, include_str!("../../migrations/0002_fts.sql")),
    (3, include_str!("../../migrations/0003_memory.sql")),
    (
        4,
        include_str!("../../migrations/0004_utterance_audio_ms.sql"),
    ),
    (5, include_str!("../../migrations/0005_memory_v2.sql")),
    (6, include_str!("../../migrations/0006_diarization.sql")),
];

pub(super) fn user_version(conn: &Connection) -> Result<i32> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .context("read user_version")
}

/// Use the observed version for the fast path only. Each step checks again
/// after acquiring the write lock, as another opener can migrate in between.
pub(super) fn run_migrations(
    conn: &mut Connection,
    observed: i32,
    before_first: impl FnOnce(),
) -> Result<()> {
    if observed >= LATEST_VERSION {
        return Ok(());
    }
    let mut snapshot = Some(before_first);
    for (version, sql) in MIGRATIONS {
        if *version <= observed {
            continue;
        }
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("begin migration tx")?;
        if *version <= user_version(&tx)? {
            // Keep the snapshot taken by the opener that got here first.
            snapshot = None;
            continue;
        }
        if let Some(backup) = snapshot.take() {
            backup();
        }
        tx.execute_batch(sql)
            .with_context(|| format!("apply migration {version}"))?;
        // `user_version` takes a literal, not a bound param; `version` is a
        // trusted in-crate constant, so the format is safe.
        tx.execute_batch(&format!("PRAGMA user_version = {version};"))
            .with_context(|| format!("bump user_version to {version}"))?;
        tx.commit()
            .with_context(|| format!("commit migration {version}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    #[test]
    fn stale_opener_does_not_repeat_schema_change_or_replace_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        let mut first = Connection::open(&path).unwrap();
        let mut second = Connection::open(&path).unwrap();
        let observed = user_version(&second).unwrap();
        run_migrations(&mut first, observed, || {}).unwrap();
        run_migrations(&mut second, observed, || panic!("unexpected second backup")).unwrap();
        assert_eq!(user_version(&second).unwrap(), LATEST_VERSION);
    }
}
