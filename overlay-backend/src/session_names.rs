//! Persistent session-name sidecar — a single, atomically-written JSON map of
//! `session_id → human title`, at `%APPDATA%\suflyor\session_names.json`.
//!
//! v0.22.0. The live overlay bar shows the auto-generated name from RAM; THIS
//! persists it so the archive can title past sessions and the user can rename
//! them — deliberately WITHOUT a SQLite migration. Low-risk by construction:
//! one small file, written atomically (tmp + rename), pruned to the newest
//! [`MAX_ENTRIES`]. The session id is a journal stem / archive id (already
//! path-safe) and is used only as a map KEY here, so there is no path-traversal
//! surface — nothing is ever joined onto a filesystem path from it.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

const FILE: &str = "session_names.json";
// The live namer, the archive editor and bulk deletion share one file. The
// entire read/modify/replace must be serialized, even for *different* ids.
static UPDATE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Cap on stored titles. Far above a heavy user's session count; the file is a
/// few tens of KB at the cap. On overflow the OLDEST (by `ts`) are dropped.
const MAX_ENTRIES: usize = 2000;

#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    name: String,
    /// Unix-ms of the last edit, for pruning and rejecting stale model replies.
    ts: u128,
}

type Map = HashMap<String, Entry>;

fn file_path_in(root: &Path) -> PathBuf {
    root.join(FILE)
}

fn load_in(root: &Path) -> io::Result<Map> {
    match std::fs::read(file_path_in(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e),
    }
}

fn write_in(root: &Path, map: &Map) -> std::io::Result<()> {
    let json = serde_json::to_string(map)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::paths::replace_private(&file_path_in(root), json.as_bytes())
}

fn prune(map: &mut Map) {
    if map.len() <= MAX_ENTRIES {
        return;
    }
    let mut by_recency: Vec<(String, u128)> = map.iter().map(|(k, e)| (k.clone(), e.ts)).collect();
    by_recency.sort_by_key(|(_, ts)| std::cmp::Reverse(*ts)); // newest first
    let keep: std::collections::HashSet<String> = by_recency
        .into_iter()
        .take(MAX_ENTRIES)
        .map(|(k, _)| k)
        .collect();
    map.retain(|k, _| keep.contains(k));
}

/// Set/replace a session's title (atomically), pruning to the newest entries.
/// `ts` is unix-ms. Empty `session_id` is a no-op (ephemeral / test sessions).
pub fn set_in(root: &Path, session_id: &str, name: &str, ts: u128) -> std::io::Result<()> {
    save_name_in(root, session_id, name, ts, None).map(|_| ())
}

fn save_name_in(
    root: &Path,
    session_id: &str,
    name: &str,
    ts: u128,
    generated_since: Option<u128>,
) -> io::Result<bool> {
    if session_id.is_empty() {
        return Ok(false);
    }
    let _guard = UPDATE.lock();
    if crate::session_admin::is_removing_or_deleted(session_id) {
        return Err(io::Error::new(io::ErrorKind::NotFound, "session removed"));
    }
    let mut map = load_in(root)?;
    // A manual rename, including clearing the field, wins over a late model
    // reply. Treat an equal millisecond as ambiguous and keep the saved edit.
    if let Some(start) = generated_since {
        if map.get(session_id).is_some_and(|entry| entry.ts >= start) {
            return Ok(false);
        }
    }
    map.insert(
        session_id.to_string(),
        Entry {
            name: name.to_string(),
            ts,
        },
    );
    prune(&mut map);
    write_in(root, &map)?;
    Ok(true)
}

fn data_root() -> io::Result<PathBuf> {
    crate::paths::data_root().ok_or_else(|| io::Error::other("session storage unavailable"))
}

/// Checked manual edit. Leave the editor open on failure.
pub fn try_set(session_id: &str, name: &str) -> io::Result<()> {
    set_in(
        &data_root()?,
        session_id,
        name,
        crate::journal::now_unix_ms(),
    )
}

/// Ignore a generated title if the user edited this session during inference.
pub fn set_generated(session_id: &str, name: &str, started_ms: u128) -> io::Result<bool> {
    save_name_in(
        &data_root()?,
        session_id,
        name,
        crate::journal::now_unix_ms(),
        Some(started_ms),
    )
}

pub(crate) fn remove_in(root: &Path, session_id: &str) -> io::Result<()> {
    let _guard = UPDATE.lock();
    let mut map = load_in(root)?;
    if map.remove(session_id).is_some() {
        write_in(root, &map)?;
    }
    Ok(())
}

/// Read once per list or search result, not once per row. A new snapshot sees
/// the latest rename without a process-wide cache or an invalidation protocol.
#[derive(Default)]
pub struct Snapshot(Map);

impl Snapshot {
    fn read_in(root: &Path) -> Self {
        Self(load_in(root).unwrap_or_default())
    }

    #[must_use]
    pub fn read() -> Self {
        crate::paths::data_root()
            .as_deref()
            .map(Self::read_in)
            .unwrap_or_default()
    }

    /// A cleared title falls back to the timestamp, as does a missing entry.
    #[must_use]
    pub fn get(&self, session_id: &str) -> Option<&str> {
        self.0
            .get(session_id)
            .map(|e| e.name.as_str())
            .filter(|n| !n.is_empty())
    }
}

/// The human title for a single session, if one was set.
#[must_use]
pub fn get_in(root: &Path, session_id: &str) -> Option<String> {
    Snapshot::read_in(root).get(session_id).map(str::to_owned)
}

/// Convenience: set against `%APPDATA%\suflyor`. Best-effort — a failed write is
/// logged, not propagated (the live name in RAM is the source of truth).
pub fn set(session_id: &str, name: &str, ts: u128) {
    if let Some(root) = crate::paths::data_root() {
        if let Err(e) = set_in(&root, session_id, name, ts) {
            log::warn!("session_names: persist failed: {e}");
        }
    }
}

/// Convenience: read against `%APPDATA%\suflyor`.
#[must_use]
pub fn get(session_id: &str) -> Option<String> {
    crate::paths::data_root().and_then(|root| get_in(&root, session_id))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests assert directly; runtime code stays strict"
)]
mod tests {
    use super::*;

    #[test]
    fn list_titles_use_one_consistent_snapshot_and_refresh_after_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(Snapshot::read_in(root).get("a"), None);
        set_in(root, "a", "first", 1).unwrap();
        set_in(root, "b", "other", 2).unwrap();
        let before = Snapshot::read_in(root);
        set_in(root, "a", "second", 3).unwrap();
        set_in(root, "b", "", 4).unwrap();
        let after = Snapshot::read_in(root);
        assert_eq!(before.get("a"), Some("first"));
        assert_eq!(before.get("b"), Some("other"));
        assert_eq!(after.get("a"), Some("second"));
        assert_eq!(after.get("b"), None);
        remove_in(root, "a").unwrap();
        assert_eq!(Snapshot::read_in(root).get("a"), None);
        std::fs::write(file_path_in(root), b"{").unwrap();
        assert_eq!(Snapshot::read_in(root).get("a"), None);
    }

    #[test]
    fn unreadable_or_malformed_map_is_never_replaced_on_edit_or_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let path = file_path_in(tmp.path());
        let invalid = br#"{"other":{"name":"keep","ts":1},"broken":false}"#;
        std::fs::write(&path, invalid).unwrap();
        assert!(set_in(tmp.path(), "new", "later", 9).is_err());
        assert!(remove_in(tmp.path(), "other").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), invalid);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(set_in(tmp.path(), "new", "later", 9).is_err());
        assert!(path.is_dir());
    }

    #[test]
    fn simultaneous_writes_preserve_each_session_and_remove_only_one() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for n in 0..8 {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    set_in(root, &format!("session-{n}"), "name", n).unwrap();
                });
            }
        });
        assert_eq!(load_in(root).unwrap().len(), 8);
        remove_in(root, "session-3").unwrap();
        remove_in(root, "session-3").unwrap();
        assert_eq!(load_in(root).unwrap().len(), 7);
        assert!(get_in(root, "session-3").is_none());
        assert_eq!(get_in(root, "session-4").as_deref(), Some("name"));
    }

    #[test]
    fn late_generated_title_cannot_overwrite_an_edit_or_clear() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for title in ["mine", ""] {
            set_in(root, "session", title, 12).unwrap();
            for start in [7, 12] {
                assert!(!save_name_in(root, "session", "late", 15, Some(start)).unwrap());
            }
            assert_eq!(
                get_in(root, "session").as_deref().unwrap_or_default(),
                title
            );
        }
        assert!(save_name_in(root, "session", "fresh", 15, Some(13)).unwrap());
        assert_eq!(get_in(root, "session").as_deref(), Some("fresh"));
    }

    #[cfg(unix)]
    #[test]
    fn session_names_file_is_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        set_in(temp.path(), "sess-perm-1", "Private Title", 100).unwrap();
        let path = file_path_in(temp.path());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "session_names.json must be owner-only (0600) on Unix"
        );
    }

    #[test]
    fn set_then_get_round_trips() {
        let dir = std::env::temp_dir().join(format!("sn_rt_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        set_in(&dir, "sess-1", "Обзор функций", 100).unwrap();
        assert_eq!(get_in(&dir, "sess-1").as_deref(), Some("Обзор функций"));
        assert_eq!(get_in(&dir, "missing"), None);
        // Replace.
        set_in(&dir, "sess-1", "Новое имя", 200).unwrap();
        assert_eq!(get_in(&dir, "sess-1").as_deref(), Some("Новое имя"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_id_is_noop() {
        let dir = std::env::temp_dir().join(format!("sn_empty_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        set_in(&dir, "", "ghost", 1).unwrap();
        assert!(!file_path_in(&dir).exists(), "no file written for empty id");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = std::env::temp_dir().join(format!("sn_miss_{}", std::process::id()));
        assert_eq!(get_in(&dir, "anything"), None);
    }

    #[test]
    fn prune_keeps_newest_by_ts() {
        let mut map: Map = HashMap::new();
        for i in 0..(MAX_ENTRIES + 50) {
            map.insert(
                format!("s{i}"),
                Entry {
                    name: format!("n{i}"),
                    ts: i as u128, // higher i = newer
                },
            );
        }
        prune(&mut map);
        assert_eq!(map.len(), MAX_ENTRIES);
        // The newest (highest ts) must survive; the oldest must be gone.
        assert!(map.contains_key(&format!("s{}", MAX_ENTRIES + 49)));
        assert!(!map.contains_key("s0"));
    }
}
