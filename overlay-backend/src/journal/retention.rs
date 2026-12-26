use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const KEEP_LAST_SESSIONS: usize = 100;
pub const MAX_TOTAL_BYTES: u64 = 500 * 1024 * 1024; // 500 MB

pub fn prune_old_sessions(dir: &Path, keep: usize) -> Result<usize> {
    prune_old_sessions_with_size_cap(dir, keep, MAX_TOTAL_BYTES)
}

pub fn prune_old_sessions_with_size_cap(dir: &Path, keep: usize, max_bytes: u64) -> Result<usize> {
    prune_except(dir, keep, max_bytes, None)
}

/// A new journal is still empty and may not have the newest timestamp.
/// Its caller reserves one place for it regardless of the system clock.
pub(super) fn prune_except(
    dir: &Path,
    keep: usize,
    max_bytes: u64,
    active: Option<&Path>,
) -> Result<usize> {
    let mut entries: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for e in std::fs::read_dir(dir).context("read sessions dir")? {
        let Ok(e) = e else { continue };
        let path = e.path();
        if active == Some(path.as_path())
            || path.extension().and_then(|x| x.to_str()) != Some("jsonl")
        {
            continue;
        }
        // Keep the rebuildable source of an archived transcript alongside
        // its compressed channels until the user restores or removes the audio.
        if let (Some(root), Some(id)) = (dir.parent(), path.file_stem()) {
            if crate::recording_storage::is_transferring(root, id)
                || crate::recording_storage::has_archive(root, id)
            {
                continue;
            }
        }
        let Ok(meta) = e.metadata() else { continue };
        let Ok(mtime) = meta.modified() else { continue };
        let size = meta.len();
        entries.push((mtime, size, path));
    }
    Ok(prune_entries(entries, keep, max_bytes, |path| {
        remove_if_unarchived(dir, path)
    }))
}

// A transfer can start after the directory scan. Recheck under the same
// lease as the audio transfer and hold it until the transcript is removed.
fn remove_if_unarchived(dir: &Path, path: &Path) -> std::io::Result<bool> {
    let (Some(root), Some(id)) = (dir.parent(), path.file_stem()) else {
        return Ok(false);
    };
    let live = root.join("recordings").join(id);
    let Some(_lease) = crate::recording_storage::RecordingLease::acquire(&live) else {
        return Ok(false);
    };
    if crate::recording_storage::has_archive(root, id) {
        return Ok(false);
    }
    std::fs::remove_file(path)?;
    Ok(true)
}

fn prune_entries(
    mut entries: Vec<(SystemTime, u64, PathBuf)>,
    keep: usize,
    max_bytes: u64,
    mut remove: impl FnMut(&Path) -> std::io::Result<bool>,
) -> usize {
    entries.sort_by_key(|e| std::cmp::Reverse(e.0));

    let mut deleted = 0usize;
    for (_, _, path) in entries.iter().skip(keep) {
        match remove(path) {
            Ok(true) => deleted += 1,
            Ok(false) => {}
            Err(e) => log::warn!("failed to prune old session: {e}"),
        }
    }

    entries.truncate(keep);

    if max_bytes > 0 {
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total > max_bytes {
            for (_, size, path) in entries.iter().rev() {
                if total <= max_bytes {
                    break;
                }
                match remove(path) {
                    Ok(true) => {
                        total = total.saturating_sub(*size);
                        deleted += 1;
                    }
                    Ok(false) => {}
                    Err(e) => log::warn!("failed to prune session for size: {e}"),
                }
            }
        }
    }

    deleted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_recordings_keep_their_transcript_outside_both_limits() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let logs = temp.path().join("sessions");
        let archived = temp.path().join("archived-recordings/kept");
        std::fs::create_dir_all(&logs)?;
        std::fs::create_dir_all(&archived)?;
        std::fs::write(archived.join("system.wav.gz"), b"fixture")?;
        std::fs::write(logs.join("kept.jsonl"), b"kept")?;
        std::fs::write(logs.join("other.jsonl"), b"other")?;
        assert_eq!(prune_old_sessions_with_size_cap(&logs, 0, 1)?, 1);
        assert!(logs.join("kept.jsonl").exists());
        std::fs::remove_file(archived.join("system.wav.gz"))?;
        assert_eq!(prune_old_sessions_with_size_cap(&logs, 10, 1)?, 1);
        Ok(())
    }

    #[test]
    fn transfer_started_after_scan_keeps_transcript() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let logs = temp.path().join("sessions");
        let path = logs.join("kept.jsonl");
        std::fs::create_dir_all(&logs)?;
        std::fs::write(&path, b"kept")?;
        let live = temp.path().join("recordings/kept");
        let lease =
            crate::recording_storage::RecordingLease::acquire(&live).context("test lease")?;
        assert!(!remove_if_unarchived(&logs, &path)?);
        let archive = temp.path().join("archived-recordings/kept");
        std::fs::create_dir_all(&archive)?;
        std::fs::write(archive.join("mic.flac"), b"test")?;
        drop(lease);
        assert!(!remove_if_unarchived(&logs, &path)?);
        assert!(path.exists());
        Ok(())
    }

    #[test]
    fn failed_count_prune_does_not_delete_recent_sessions_for_size() {
        let entries = [0, 10, 20, 100, 1]
            .into_iter()
            .enumerate()
            .map(|(i, size)| {
                (
                    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(5 - i as u64),
                    size,
                    PathBuf::from(format!("{i}.jsonl")),
                )
            })
            .collect();
        let mut attempted = Vec::new();
        let deleted = prune_entries(entries, 3, 50, |path| {
            attempted.push(path.to_path_buf());
            if path == Path::new("4.jsonl") {
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            } else {
                Ok(true)
            }
        });
        assert_eq!(deleted, 1);
        assert_eq!(
            attempted,
            [PathBuf::from("3.jsonl"), PathBuf::from("4.jsonl")]
        );
    }
}
