//! SAFE catalog diagnostics + repair — a non-destructive "fix the SQLite file"
//! backend for the session archive. Runs `integrity_check` / `foreign_key_check`,
//! then applies ONLY repairs that cannot lose a user row: WAL checkpoint, REINDEX,
//! FTS5 index rebuild, VACUUM.
//!
//! Repair does not remove user rows. The separate memory clears delete only
//! rows from a whitelisted table. Both require a published SQLite snapshot
//! before running write operations.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use std::path::{Path, PathBuf};

use super::catalog_files;

/// Outcome of a diagnose+repair pass. All strings are plain (the UI localizes its
/// own labels); `actions`/`issues` are for showing the user what happened.
pub struct DbHealth {
    /// `integrity_check` AND `foreign_key_check` came back clean AFTER repair.
    pub healthy: bool,
    /// Problems still present after repair (empty iff `healthy`).
    pub issues: Vec<String>,
    /// Repairs actually performed (checkpoint / reindex / fts rebuild / vacuum).
    pub actions: Vec<String>,
    /// Where the pre-repair snapshot was published, if one was made.
    pub backup_path: Option<String>,
}

/// Diagnose + non-destructively repair the DEFAULT on-disk catalog. Backs up
/// first, then checks, repairs (best-effort per step), and re-checks. See
/// [`diagnose_and_repair_at`] for the mechanics.
///
/// # Errors
/// Returns an error if the data root can't be resolved or the catalog's
/// existence can't be checked. Snapshot and repair failures are reported in [`DbHealth`].
pub fn diagnose_and_repair_default() -> Result<DbHealth> {
    let path = default_catalog_path()?;
    let backups = backups_dir()?;
    diagnose_and_repair_at(&path, &backups)
}

/// The testable core: back up `path` into `backups`, check, non-destructively
/// repair, re-check. Parameterized over paths so tests need no `data_root`.
///
/// # Errors
/// Returns an error if the catalog's existence can't be checked.
/// Snapshot and repair failures are reported in [`DbHealth`].
pub fn diagnose_and_repair_at(path: &Path, backups: &Path) -> Result<DbHealth> {
    // (1) Nothing to repair if the file was never created.
    if !path.try_exists().context("check catalog path")? {
        return Ok(DbHealth {
            healthy: true,
            issues: Vec::new(),
            actions: vec!["база ещё не создана".to_string()],
            backup_path: None,
        });
    }

    // (2) BACKUP FIRST — before ANY write to the live DB.
    let default_catalog = super::Store::default_path();
    let backup_path = match backup_before_repair(path, backups, default_catalog.as_deref()) {
        Ok(path) => path,
        Err(e) => {
            log::warn!("maintenance: SQLite snapshot failed ({e})");
            return Ok(DbHealth {
                healthy: false,
                issues: vec!["не удалось создать резервную копию — ремонт пропущен".to_string()],
                actions: Vec::new(),
                backup_path: None,
            });
        }
    };

    // (3) Open the MAIN db (no migrations). If it won't open we can't repair —
    // but the backup is safe, so report rather than bail.
    let conn = match open_main(path, backups, default_catalog.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            return Ok(DbHealth {
                healthy: false,
                issues: vec![format!("база не открывается: {e}")],
                actions: Vec::new(),
                backup_path: Some(backup_path.to_string_lossy().into_owned()),
            })
        }
    };

    // (4) CHECK (pre-repair) — result feeds the log only; the FINAL verdict is the
    // post-repair re-check in (6).
    let before = run_checks(&conn).len();

    // (5) REPAIR — non-destructive ops only, each best-effort.
    let mut actions = Vec::new();
    repair(&conn, &mut actions);

    // (6) RE-CHECK → final verdict.
    let issues = run_checks(&conn);
    log::info!(
        "maintenance: issue count before repair {before}, after {}",
        issues.len()
    );
    prune_backups(backups, 5, Some(&backup_path));

    Ok(DbHealth {
        healthy: issues.is_empty(),
        issues,
        actions,
        backup_path: Some(backup_path.to_string_lossy().into_owned()),
    })
}

/// Open the main catalog with the SAME pragmas as `Store::open` (WAL + FK +
/// busy_timeout) but WITHOUT running migrations — repair must not mutate schema.
fn open_main(path: &Path, backups: &Path, default_catalog: Option<&Path>) -> Result<Connection> {
    prepare_backup_dir(path, backups, default_catalog, true)?;
    if !catalog_files::prepare(path, false)? {
        bail!("catalog disappeared after the snapshot");
    }
    let conn = catalog_files::open_existing(path).context("open catalog")?;
    catalog_files::configure(&conn, true)?;
    Ok(conn)
}

/// `integrity_check(50)` + `foreign_key_check` → a list of remaining problems
/// (empty = clean). Read-only; used both pre- and post-repair.
fn run_checks(conn: &Connection) -> Vec<String> {
    let mut issues = Vec::new();

    // integrity_check(N) returns N rows max; a single "ok" row means clean.
    match conn.prepare("PRAGMA integrity_check(50)") {
        Ok(mut stmt) => match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok(v) if v != "ok" => issues.push(format!("integrity: {v}")),
                        Ok(_) => {}
                        Err(e) => issues.push(format!("integrity_check read failed: {e}")),
                    }
                }
            }
            Err(e) => issues.push(format!("integrity_check failed: {e}")),
        },
        Err(e) => issues.push(format!("integrity_check failed: {e}")),
    }

    // foreign_key_check: EACH returned row is a violation (table, rowid, parent,
    // fkid). No rows = clean.
    match conn.prepare("PRAGMA foreign_key_check") {
        Ok(mut stmt) => {
            let cols = stmt.column_count();
            match stmt.query_map([], move |r| {
                let mut parts = Vec::with_capacity(cols);
                for i in 0..cols {
                    // Columns are TEXT/INTEGER/NULL; render each defensively.
                    let v = r
                        .get::<_, Option<String>>(i)
                        .or_else(|_| r.get::<_, i64>(i).map(|n| Some(n.to_string())))
                        .unwrap_or(None);
                    parts.push(v.unwrap_or_default());
                }
                Ok(parts.join(" "))
            }) {
                Ok(rows) => {
                    for row in rows {
                        match row {
                            Ok(v) => issues.push(format!("foreign_key: {v}")),
                            Err(e) => issues.push(format!("foreign_key_check read failed: {e}")),
                        }
                    }
                }
                Err(e) => issues.push(format!("foreign_key_check failed: {e}")),
            }
        }
        Err(e) => issues.push(format!("foreign_key_check failed: {e}")),
    }

    issues
}

/// Apply the non-destructive repair ops in order, recording successes in
/// `actions` and logging (never bailing on) failures. NO DROP / DELETE / CREATE.
fn repair(conn: &Connection, actions: &mut Vec<String>) {
    // WAL checkpoint (TRUNCATE) — folds the -wal back into the main file. Returns
    // a row, so query_row, not execute.
    match conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        r.get::<_, i32>(0)
    }) {
        Ok(0) => actions.push("wal_checkpoint(TRUNCATE)".to_string()),
        Ok(_) => log::warn!("maintenance: wal_checkpoint busy"),
        Err(e) => log::warn!("maintenance: wal_checkpoint failed: {e}"),
    }

    // REINDEX — rebuild all b-tree indexes from the table data (non-destructive).
    match conn.execute_batch("REINDEX;") {
        Ok(()) => actions.push("reindex".to_string()),
        Err(e) => log::warn!("maintenance: reindex failed: {e}"),
    }

    // Rebuild every FTS5 full-text index from its content (non-destructive: the
    // 'rebuild' command re-derives the index, it does not touch source rows).
    for tbl in fts5_tables(conn) {
        let quoted = quote_ident(&tbl);
        let sql = format!("INSERT INTO {quoted}({quoted}) VALUES('rebuild');");
        match conn.execute_batch(&sql) {
            Ok(()) => actions.push(format!("fts rebuild: {tbl}")),
            Err(e) => log::warn!("maintenance: fts rebuild of {tbl} failed: {e}"),
        }
    }

    // VACUUM — rewrite the DB file, defragmenting and dropping free pages. Moves
    // no user rows; purely a physical repack.
    match conn.execute_batch("VACUUM;") {
        Ok(()) => actions.push("vacuum".to_string()),
        Err(e) => log::warn!("maintenance: vacuum failed: {e}"),
    }
}

/// Discover FTS5 virtual tables by their CREATE sql (case-insensitive `fts5`).
fn fts5_tables(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    let sql = "SELECT name FROM sqlite_master \
               WHERE type='table' AND lower(sql) LIKE '%fts5%'";
    match conn.prepare(sql) {
        Ok(mut stmt) => match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok(name) => out.push(name),
                        Err(e) => log::warn!("maintenance: fts table row read failed: {e}"),
                    }
                }
            }
            Err(e) => log::warn!("maintenance: fts table discovery query failed: {e}"),
        },
        Err(e) => log::warn!("maintenance: fts table discovery prepare failed: {e}"),
    }
    out
}

/// Quote a SQL identifier (double-quote, doubling any embedded `"`). Table names
/// come from `sqlite_master` (trusted), but quoting keeps the interpolation safe.
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Check the source and sidecar names before opening any SQLite connection.
fn check_snapshot_source(path: &Path, default_catalog: Option<&Path>) -> Result<()> {
    if !catalog_files::check_existing(path)? {
        bail!("catalog disappeared before the snapshot");
    }
    #[cfg(unix)]
    if default_catalog == Some(path) {
        let root = catalog_files::open_managed_dir(catalog_files::parent_dir(path), false)
            .context("open catalog dir")?;
        if !catalog_files::user_controlled_dir(&root.metadata()?) {
            bail!("snapshot requires a user-controlled catalog directory");
        }
    }
    #[cfg(not(unix))]
    let _ = default_catalog;
    Ok(())
}

/// VACUUM INTO includes committed WAL data in a standalone snapshot. SQLite
/// may use WAL/SHM coordination even in read-only mode.
fn backup_before_repair(
    path: &Path,
    backups: &Path,
    default_catalog: Option<&Path>,
) -> Result<PathBuf> {
    check_snapshot_source(path, default_catalog)?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context("open catalog read-only for snapshot")?;
    // Detect an unreadable catalog before creating the backup directory.
    conn.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
        .context("read catalog header for snapshot")?;
    prepare_backup_dir(path, backups, default_catalog, false)?;
    let millis = crate::journal::now_unix_ms();
    let backup = backups.join(format!("catalog-{millis}.sqlite"));
    catalog_files::vacuum_backup(&conn, &backup, false).context("write SQLite snapshot")?;
    Ok(backup)
}

/// Keep the current snapshot and fill the remaining slots with the newest
/// `catalog-<millis>.sqlite` backups. Older backups and their WAL/SHM are pruned.
fn prune_backups(backups: &Path, keep: usize, snapshot: Option<&Path>) {
    let mut ours: Vec<PathBuf> = match std::fs::read_dir(backups) {
        Ok(rd) => rd
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .filter(|p| is_backup_file(p) && Some(p.as_path()) != snapshot)
            .collect(),
        Err(e) => {
            log::warn!("maintenance: read backups dir failed: {e}");
            return;
        }
    };
    let keep = keep.saturating_sub(usize::from(snapshot.is_some()));
    if ours.len() <= keep {
        return;
    }
    // Newest first by filename — the embedded unix-millis sorts lexicographically
    // in time order (fixed width until year ~2286).
    ours.sort();
    ours.reverse();
    for old in ours.into_iter().skip(keep) {
        if let Err(e) = std::fs::remove_file(&old) {
            log::warn!("maintenance: prune {} failed: {e}", old.display());
        }
        for suffix in ["-wal", "-shm"] {
            let sib = catalog_files::sidecar(&old, suffix);
            if sib.exists() {
                let _ = std::fs::remove_file(&sib);
            }
        }
    }
}

/// True for our backup files: `catalog-<digits>.sqlite`. Excludes the live
/// `catalog.sqlite` and anything not matching the pattern, so pruning can't touch
/// the working DB.
fn is_backup_file(p: &Path) -> bool {
    let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    if p.extension().and_then(|e| e.to_str()) != Some("sqlite") {
        return false;
    }
    match stem.strip_prefix("catalog-") {
        Some(rest) => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

// ── USER-INITIATED targeted clears of the memory tables ────────────────────────
//
// These DELETE rows ON PURPOSE (the user asked to "clear the accumulated queue").
// Two hard safety rules, enforced by `clear_table_at`:
//   1. BACK UP FIRST — reuse `backup_before_repair`; if no backup lands, bail
//      WITHOUT deleting anything.
//   2. Delete the ONE requested table ONLY — `table` is a FIXED whitelist of the
//      two memory tables; nothing else ever reaches SQL. Sessions/utterances/
//      ai_turns/FTS and previous candidate decisions are never touched.

/// Outcome of a targeted clear: how many rows went, and where the pre-delete
/// backup landed (`backup_path` empty iff there was no DB to clear).
pub struct ClearResult {
    pub cleared: usize,
    pub backup_path: String,
}

/// Clear the pending "Suggestions" queue (`memory_candidates`) for profile
/// `default`. Keeps approved and rejected suggestions for deduplication.
///
/// # Errors
/// If paths can't be resolved, or (STRICT) if the pre-delete backup couldn't be
/// written — in which case nothing is deleted.
pub fn clear_memory_candidates_default() -> Result<ClearResult> {
    clear_table_at(
        &default_catalog_path()?,
        &backups_dir()?,
        "memory_candidates",
    )
}

/// Clear approved curated memory (`memory_items`) for profile `default`. Backs up
/// first; deletes ONLY that table's `default` rows.
///
/// # Errors
/// As [`clear_memory_candidates_default`].
pub fn clear_memory_items_default() -> Result<ClearResult> {
    clear_table_at(&default_catalog_path()?, &backups_dir()?, "memory_items")
}

/// Testable core of the targeted clear. `table` MUST be one of the two memory
/// tables — any other value bails BEFORE any I/O, so no arbitrary name is ever
/// interpolated into SQL. A missing database is a no-op.
///
/// # Errors
/// Non-whitelisted `table`; the backups dir can't be created; the backup fails
/// (nothing is deleted); or the DB can't be opened / the DELETE fails.
fn clear_table_at(path: &Path, backups: &Path, table: &str) -> Result<ClearResult> {
    // (0) WHITELIST — the ONLY table names that may reach SQL. Reject everything
    // else up front (sessions/utterances/ai_turns/FTS can never be passed here).
    let sql = match table {
        "memory_candidates" => {
            "DELETE FROM memory_candidates WHERE profile_id = ?1 AND status = 'pending'"
        }
        "memory_items" => "DELETE FROM memory_items WHERE profile_id = ?1",
        _ => bail!("отказ: очистка разрешена только для таблиц памяти, не «{table}»"),
    };

    // (1) Nothing to clear if the DB was never created.
    if !path.try_exists().context("check catalog path")? {
        return Ok(ClearResult {
            cleared: 0,
            backup_path: String::new(),
        });
    }

    let default_catalog = super::Store::default_path();
    let default_catalog = default_catalog.as_deref();
    check_snapshot_source(path, default_catalog)?;
    let mut conn = catalog_files::open_existing(path).context("open catalog for clear")?;
    catalog_files::configure(&conn, false)?;
    let (cleared, backup) = clear_with_snapshot(&mut conn, sql, || {
        let backup = backup_before_repair(path, backups, default_catalog).map_err(|e| {
            log::warn!("maintenance: SQLite snapshot failed ({e})");
            anyhow::anyhow!("резервная копия не создана — очистка отменена")
        })?;
        prepare_backup_dir(path, backups, default_catalog, true)?;
        if !catalog_files::prepare(path, false)? {
            bail!("catalog disappeared after the snapshot");
        }
        Ok(backup)
    })?;
    prune_backups(backups, 5, Some(&backup));

    Ok(ClearResult {
        cleared,
        backup_path: backup.to_string_lossy().into_owned(),
    })
}

/// Reserve the writer before the snapshot. VACUUM INTO requires a second
/// connection outside the transaction. No new fact can commit between the
/// snapshot and the DELETE, and a failed snapshot rolls back the reservation.
fn clear_with_snapshot(
    conn: &mut Connection,
    sql: &str,
    snapshot: impl FnOnce() -> Result<PathBuf>,
) -> Result<(usize, PathBuf)> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let backup = snapshot()?;
    let cleared = tx
        .execute(sql, params!["default"])
        .context("clear memory")?;
    tx.commit().context("commit memory clear")?;
    Ok((cleared, backup))
}

fn prepare_backup_dir(
    path: &Path,
    backups: &Path,
    default_catalog: Option<&Path>,
    tighten: bool,
) -> Result<()> {
    #[cfg(unix)]
    if default_catalog == Some(path) {
        let root_path = catalog_files::parent_dir(path);
        if tighten {
            let root =
                catalog_files::open_managed_dir(root_path, false).context("open catalog dir")?;
            catalog_files::restrict_dir(&root).context("secure catalog dir")?;
        }
        if backups == root_path.join("backups") {
            let dir = catalog_files::open_managed_dir(backups, true).context("open backups dir")?;
            if tighten {
                catalog_files::restrict_dir(&dir).context("secure backups dir")?;
            } else if !catalog_files::user_controlled_dir(&dir.metadata()?) {
                bail!("snapshot requires a user-controlled backup directory");
            }
            return Ok(());
        }
    }
    #[cfg(not(unix))]
    let _ = (path, default_catalog, tighten);
    catalog_files::create_dir(backups, false).context("create backups dir")
}

/// Resolve the default catalog path via `Store::default_path`, erroring if the OS
/// config dir can't be resolved.
fn default_catalog_path() -> Result<PathBuf> {
    match super::Store::default_path() {
        Some(p) => Ok(p),
        None => bail!("cannot resolve catalog path (no OS config dir)"),
    }
}

/// `data_root()/backups`, erroring if the data root can't be resolved.
fn backups_dir() -> Result<PathBuf> {
    match crate::paths::data_root() {
        Some(r) => Ok(r.join("backups")),
        None => bail!("cannot resolve data root (no OS config dir)"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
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

    fn catalog_fixture_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        set_mode(dir.path(), 0o700);
        dir
    }

    /// Build a small, valid catalog with real user data + an FTS5 index at `path`.
    fn seed_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
             CREATE VIRTUAL TABLE notes_fts USING fts5(body, content='notes', content_rowid='id');
             CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
                 INSERT INTO notes_fts(rowid, body) VALUES (new.id, new.body);
             END;",
        )
        .unwrap();
        for (i, body) in [
            (1, "hash map lookup"),
            (2, "binary tree"),
            (3, "b-tree index"),
        ] {
            conn.execute(
                "INSERT INTO notes (id, body) VALUES (?1, ?2)",
                params![i, body],
            )
            .unwrap();
        }
    }

    #[test]
    fn repair_is_healthy_backs_up_and_preserves_rows() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_db(&db);
        #[cfg(unix)]
        {
            std::fs::create_dir(&backups).unwrap();
            set_mode(&db, 0o644);
            set_mode(&backups, 0o755);
        }
        assert_eq!(count_of(&db, "notes"), 3, "precondition: 3 user rows");

        let health = diagnose_and_repair_at(&db, &backups).unwrap();

        assert!(
            health.healthy,
            "clean DB should verify healthy: {:?}",
            health.issues
        );
        assert!(health.issues.is_empty());
        // A backup was written and exists on disk.
        let bp = health.backup_path.expect("backup path recorded");
        assert!(Path::new(&bp).exists(), "backup file exists at {bp}");
        assert_eq!(count_of(Path::new(&bp), "notes"), 3);
        #[cfg(unix)]
        {
            assert_eq!(mode(&db), 0o600);
            assert_eq!(mode(Path::new(&bp)), 0o600);
            assert_eq!(mode(&backups), 0o755, "caller-owned directory");
        }
        // The repair ops we promise actually ran.
        assert!(
            health.actions.iter().any(|a| a == "vacuum"),
            "actions: {:?}",
            health.actions
        );
        assert!(
            health.actions.iter().any(|a| a == "reindex"),
            "actions: {:?}",
            health.actions
        );
        assert!(
            health.actions.iter().any(|a| a.starts_with("fts rebuild")),
            "actions: {:?}",
            health.actions
        );
        // NO DATA LOSS — every user row still present after repair.
        assert_eq!(
            count_of(&db, "notes"),
            3,
            "repair must not lose any user row"
        );
    }

    #[test]
    fn busy_checkpoint_is_not_reported_as_completed() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        seed_db(&db);
        let writer = Connection::open(&db).unwrap();
        writer.busy_timeout(std::time::Duration::ZERO).unwrap();
        let reader = Connection::open(&db).unwrap();
        reader.execute_batch("BEGIN; SELECT * FROM notes;").unwrap();
        writer
            .execute_batch("INSERT INTO notes VALUES (4, 'new');")
            .unwrap();
        let mut actions = Vec::new();
        repair(&writer, &mut actions);
        assert!(!actions.iter().any(|a| a.starts_with("wal_checkpoint")));
        reader.execute_batch("ROLLBACK").unwrap();
        repair(&writer, &mut actions);
        assert!(actions.iter().any(|a| a.starts_with("wal_checkpoint")));
    }

    #[cfg(unix)]
    #[test]
    fn catalog_backup_permissions_only_harden_managed_directories() {
        let tmp = catalog_fixture_dir();
        set_mode(tmp.path(), 0o755);
        let root = tmp.path().join("suflyor");
        let db = root.join("catalog.sqlite");
        let backups = root.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        set_mode(&root, 0o755);
        set_mode(&backups, 0o755);

        prepare_backup_dir(&db, &backups, Some(&db), true).unwrap();

        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&backups), 0o700);
        assert_eq!(mode(tmp.path()), 0o755);
    }

    #[test]
    fn corrupt_catalog_blocks_repair_and_clear_and_preserves_old_backups() {
        use std::io::{Seek, SeekFrom, Write};

        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_memory_db(&db);
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE damaged (value TEXT);
             INSERT INTO damaged VALUES ('fixture');",
        )
        .unwrap();
        let page_size: i64 = conn
            .query_row("PRAGMA page_size", [], |r| r.get(0))
            .unwrap();
        let root_page: i64 = conn
            .query_row(
                "SELECT rootpage FROM sqlite_schema WHERE name = 'damaged'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        drop(conn);
        assert!(root_page > 1 && page_size > 0);
        let page_offset = u64::try_from((root_page - 1) * page_size).unwrap();
        let mut file = std::fs::OpenOptions::new().write(true).open(&db).unwrap();
        file.seek(SeekFrom::Start(page_offset)).unwrap();
        file.write_all(&[0]).unwrap(); // Invalid b-tree page type, schema remains readable.
        drop(file);
        let damaged = std::fs::read(&db).unwrap();
        #[cfg(unix)]
        set_mode(&db, 0o644);
        assert_eq!(count_of(&db, "memory_candidates"), 3);

        std::fs::create_dir(&backups).unwrap();
        #[cfg(unix)]
        set_mode(&backups, 0o755);
        let mut previous = Vec::new();
        for i in 0..6 {
            let path = backups.join(format!("catalog-{:013}.sqlite", 1_000_000_000_000u64 + i));
            let contents = format!("fixture-{i}");
            std::fs::write(&path, contents.as_bytes()).unwrap();
            previous.push((path, contents));
        }
        let sidecar = catalog_files::sidecar(&previous[0].0, "-wal");
        std::fs::write(&sidecar, "older WAL").unwrap();
        previous.push((sidecar, "older WAL".to_owned()));

        let error = backup_before_repair(&db, &backups, None).unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code),
            Some(rusqlite::ErrorCode::DatabaseCorrupt)
        );
        let health = diagnose_and_repair_at(&db, &backups).unwrap();
        assert!(!health.healthy);
        assert!(health.backup_path.is_none());
        assert!(health.actions.is_empty());
        assert!(clear_table_at(&db, &backups, "memory_candidates").is_err());
        assert_eq!(count_of(&db, "memory_candidates"), 3);
        assert_eq!(std::fs::read(&db).unwrap(), damaged);
        #[cfg(unix)]
        {
            assert_eq!(mode(&db), 0o644);
            assert_eq!(mode(&backups), 0o755);
        }
        assert_eq!(std::fs::read_dir(&backups).unwrap().count(), previous.len());
        for (path, contents) in previous {
            assert_eq!(std::fs::read_to_string(path).unwrap(), contents);
        }
    }

    #[test]
    fn missing_db_is_healthy_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("does-not-exist.sqlite");
        let backups = tmp.path().join("backups");
        let health = diagnose_and_repair_at(&db, &backups).unwrap();
        assert!(health.healthy);
        assert!(health.backup_path.is_none(), "nothing to back up");
        assert!(health.actions.iter().any(|a| a.contains("не создана")));
    }

    #[test]
    fn prune_keeps_at_most_five_backups() {
        let tmp = tempfile::tempdir().unwrap();
        let backups = tmp.path().join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        // 8 backup files with strictly increasing millis-stamped names.
        for i in 0..8 {
            let f = backups.join(format!("catalog-{:013}.sqlite", 1_000_000_000_000u64 + i));
            std::fs::write(&f, b"x").unwrap();
        }
        // A non-backup file must be left untouched by pruning.
        let keeper = backups.join("catalog.sqlite");
        std::fs::write(&keeper, b"live").unwrap();

        // A clock rollback can give the current snapshot the oldest stamp.
        let current = backups.join("catalog-1000000000000.sqlite");
        prune_backups(&backups, 5, Some(&current));

        let remaining: Vec<String> = std::fs::read_dir(&backups)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|e| e.path())
            .filter(|p| is_backup_file(p))
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(remaining.len(), 5, "current + newest four: {remaining:?}");
        assert!(current.exists());
        assert!(remaining.iter().any(|n| n.contains("1000000000007")));
        assert!(!remaining.iter().any(|n| n.contains("1000000000003")));
        // The live DB (not a catalog-<digits> file) survived.
        assert!(
            keeper.exists(),
            "prune must never touch the live catalog.sqlite"
        );
    }

    /// Seed a DB with the two memory tables (3 candidates + 2 items, all
    /// profile 'default') plus a `sessions` table (1 row) that the clears must
    /// NEVER touch.
    fn seed_memory_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id INTEGER PRIMARY KEY, title TEXT);
             CREATE TABLE memory_candidates (id INTEGER PRIMARY KEY, profile_id TEXT NOT NULL, text TEXT, status TEXT NOT NULL DEFAULT 'pending');
             CREATE TABLE memory_items (id INTEGER PRIMARY KEY, profile_id TEXT NOT NULL, text TEXT);
             INSERT INTO sessions (title) VALUES ('a meeting');",
        )
        .unwrap();
        for t in ["q1", "q2", "q3"] {
            conn.execute(
                "INSERT INTO memory_candidates (profile_id, text) VALUES ('default', ?1)",
                params![t],
            )
            .unwrap();
        }
        for t in ["fact1", "fact2"] {
            conn.execute(
                "INSERT INTO memory_items (profile_id, text) VALUES ('default', ?1)",
                params![t],
            )
            .unwrap();
        }
    }

    fn count_of(path: &Path, table: &str) -> i64 {
        let conn = Connection::open(path).unwrap();
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn clear_candidates_clears_only_the_queue_and_backs_up() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_memory_db(&db);

        let res = clear_table_at(&db, &backups, "memory_candidates").unwrap();

        assert_eq!(res.cleared, 3, "all 3 pending candidates removed");
        assert_eq!(
            count_of(Path::new(&res.backup_path), "memory_candidates"),
            3
        );
        assert_eq!(count_of(&db, "memory_candidates"), 0, "queue emptied");
        // The OTHER tables are untouched — proves only the queue was cleared.
        assert_eq!(count_of(&db, "memory_items"), 2, "curated items untouched");
        assert_eq!(count_of(&db, "sessions"), 1, "sessions untouched");
    }

    #[test]
    fn clear_queue_preserves_previous_decisions_and_other_profiles() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        seed_memory_db(&db);
        let reader = Connection::open(&db).unwrap();
        reader
            .execute_batch(
                "UPDATE memory_candidates SET status = 'approved' WHERE id = 1;
             UPDATE memory_candidates SET status = 'rejected' WHERE id = 2;
             INSERT INTO memory_candidates (profile_id, text) VALUES ('other', 'keep');",
            )
            .unwrap();
        let res = clear_table_at(&db, &tmp.path().join("backups"), "memory_candidates").unwrap();
        assert_eq!(res.cleared, 1);
        let ids: String = reader
            .query_row(
                "SELECT group_concat(id) FROM (SELECT id FROM memory_candidates ORDER BY id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ids, "1,2,4");
    }

    #[test]
    fn clear_excludes_competing_writers_until_commit() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        seed_memory_db(&db);
        let mut writer = Connection::open(&db).unwrap();
        catalog_files::configure(&writer, true).unwrap();
        let other = Connection::open(&db).unwrap();
        other.busy_timeout(std::time::Duration::ZERO).unwrap();
        let insert = "INSERT INTO memory_items (profile_id, text) VALUES ('default', 'new')";
        let (cleared, backup) = clear_with_snapshot(
            &mut writer,
            "DELETE FROM memory_items WHERE profile_id = ?1",
            || {
                let backup = backup_before_repair(&db, &tmp.path().join("backups"), None)?;
                let error = other.execute(insert, []).unwrap_err();
                assert_eq!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy)
                );
                Ok(backup)
            },
        )
        .unwrap();
        assert_eq!(cleared, 2);
        assert_eq!(count_of(&backup, "memory_items"), 2);
        other.execute(insert, []).unwrap();
        assert_eq!(count_of(&db, "memory_items"), 1);
    }

    #[test]
    fn clear_publishes_standalone_snapshot_of_committed_wal_rows() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_memory_db(&db);

        let writer = Connection::open(&db).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        let old_reader = Connection::open(&db).unwrap();
        old_reader.execute_batch("BEGIN").unwrap();
        let query = "SELECT COUNT(*) FROM memory_candidates WHERE text = 'only in WAL'";
        assert_eq!(
            old_reader
                .query_row(query, [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        writer.execute_batch(
            "INSERT INTO memory_candidates (profile_id, text) VALUES ('default', 'only in WAL');"
        ).unwrap();

        let result = clear_table_at(&db, &backups, "memory_candidates").unwrap();
        assert_eq!(result.cleared, 4);
        let backup = Path::new(&result.backup_path);
        assert!(!catalog_files::sidecar(backup, "-wal").exists());
        assert!(!catalog_files::sidecar(backup, "-shm").exists());
        #[cfg(unix)]
        assert_eq!(mode(backup), 0o600);
        let restored =
            Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(
            restored
                .query_row(query, [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        let checks = run_checks(&restored);
        assert!(checks.is_empty(), "{checks:?}");
        assert_eq!(count_of(&db, "memory_candidates"), 0);
    }

    #[cfg(unix)]
    #[test]
    fn catalog_backup_permissions_failure_stops_repair_and_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_memory_db(&db);
        let invalid = catalog_files::sidecar(&db, "-wal");
        std::fs::create_dir(&invalid).unwrap();
        set_mode(&invalid, 0o755);

        let health = diagnose_and_repair_at(&db, &backups).unwrap();
        assert!(!health.healthy);
        assert!(health.backup_path.is_none());
        assert!(health.actions.is_empty());
        assert!(clear_table_at(&db, &backups, "memory_candidates").is_err());
        assert_eq!(mode(&invalid), 0o755);
        assert!(!backups.exists());

        std::fs::remove_dir(invalid).unwrap();
        assert_eq!(count_of(&db, "memory_candidates"), 3);
    }

    #[test]
    fn clear_items_clears_only_curated_memory() {
        let tmp = catalog_fixture_dir();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_memory_db(&db);

        let res = clear_table_at(&db, &backups, "memory_items").unwrap();

        assert_eq!(res.cleared, 2, "both curated items removed");
        assert_eq!(count_of(Path::new(&res.backup_path), "memory_items"), 2);
        assert_eq!(count_of(&db, "memory_items"), 0, "items emptied");
        assert_eq!(count_of(&db, "memory_candidates"), 3, "queue untouched");
        assert_eq!(count_of(&db, "sessions"), 1, "sessions untouched");
    }

    #[test]
    fn clear_rejects_non_whitelisted_table() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("catalog.sqlite");
        let backups = tmp.path().join("backups");
        seed_memory_db(&db);

        // A real, populated table — the whitelist, not a missing table, must reject it.
        let error = clear_table_at(&db, &backups, "sessions").err().unwrap();
        assert!(error.to_string().contains("только для таблиц памяти"));
        assert!(clear_table_at(&db, &backups, "utterances").is_err());
        assert!(clear_table_at(&db, &backups, "memory_candidates; DROP TABLE sessions").is_err());
        assert!(!backups.exists());
        // The rejected attempt deleted nothing.
        assert_eq!(count_of(&db, "sessions"), 1, "reject must not delete");
    }

    #[test]
    fn clear_missing_db_is_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("does-not-exist.sqlite");
        let backups = tmp.path().join("backups");
        let res = clear_table_at(&db, &backups, "memory_candidates").unwrap();
        assert_eq!(res.cleared, 0);
        assert!(res.backup_path.is_empty(), "no backup for a missing DB");
    }

    #[test]
    fn is_backup_file_matches_only_our_pattern() {
        assert!(is_backup_file(Path::new("catalog-1700000000000.sqlite")));
        assert!(!is_backup_file(Path::new("catalog.sqlite"))); // the live DB
        assert!(!is_backup_file(Path::new("catalog-.sqlite"))); // empty stamp
        assert!(!is_backup_file(Path::new("catalog-abc.sqlite"))); // non-digit
        assert!(!is_backup_file(Path::new("catalog-123.bak"))); // wrong ext
    }
}
