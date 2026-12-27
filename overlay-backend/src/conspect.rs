//! Persisted, resumable meeting-summary **conspect** — the durable artifact
//! that makes the map-reduce summary crash-proof and retryable.
//!
//! v0.18.6 (tester summary bugs 2/3/4). The map-reduce summary
//! ([`crate::runtime::run_meeting_summary`]) splits a long transcript into
//! parts, summarises each ("conspectus"), then merges the part summaries into
//! the final recap. Before this module those part summaries lived only in
//! memory: any AI error at the merge step discarded them, the summary window
//! came back empty, and a re-request had nothing to work from — so the model
//! ended up asking the user to paste the conspect text by hand.
//!
//! A `Conspect` is a per-session sidecar at
//! `%APPDATA%\suflyor\conspects\<session_id>.json` that records each part's
//! SOURCE slice + its summary (filled in as the map progresses) + the final
//! recap (filled in when the reduce succeeds). It is written incrementally and
//! atomically, so:
//!
//! - a model error never loses completed parts;
//! - a **retry** re-maps only the parts that failed, then re-runs the cheap
//!   reduce — no re-STT, no re-summarising the parts that already succeeded;
//! - a **re-request** over the same transcript returns the saved recap (or
//!   re-reduces the saved parts) instead of begging for input.
//!
//! Uniform across the LIVE bar-button path and the ARCHIVE re-transcribe path
//! (both have a `session_id`; the archive session's original journal is closed,
//! so a sidecar — not a journal append — is the only home that serves both).

use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// Sub-directory under the data root holding the per-session sidecars.
const DIR: &str = "conspects";

/// Retention cap — keep the newest N sidecar files, pruned on each save. Applies
/// to BOTH the conspect (`*.json`) and debrief (`*.txt`) dirs: one file per
/// session, a few KB–100 KB each, so this bounds an otherwise unbounded directory
/// without coupling to the journal/recording retention policies. A pruned sidecar
/// for a still-listed session degrades to the viewer's empty-state (the gating
/// `session_ids` / `debrief_session_ids` listings stop reporting it).
const KEEP_NEWEST: usize = 500;

/// One map part: the raw transcript slice it was built from + its conspectus.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConspectPart {
    /// The raw (formatted) transcript slice for this part. Retained so a retry
    /// can RE-MAP a part whose summary is missing without re-running STT.
    pub source: String,
    /// The bullet conspectus for this part, or `None` if the map call for it
    /// failed or has not run yet. The reduce uses only the `Some` summaries.
    pub summary: Option<String>,
}

/// The persisted summary state for one session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Conspect {
    /// Session key = journal stem (live) or archive row id. Also the filename.
    pub session_id: String,
    /// Unix-ms the conspect was first built (best-effort; 0 if the clock is
    /// unavailable). Diagnostic only — retention prunes by file mtime, not this.
    pub created_ms: u64,
    /// Language the part conspectuses were built in — the reduce prompt's
    /// default when a retry can't re-read config (it normally re-reads it).
    pub is_ru: bool,
    /// Hash of the formatted transcript at build time. A bar re-press reuses a
    /// saved conspect only when this still matches (transcript unchanged);
    /// otherwise it rebuilds from scratch. The explicit error-tile retry
    /// ignores it (the user asked to retry THIS summary).
    pub fingerprint: u64,
    /// `true` = the transcript fit the budget and was summarised in a SINGLE
    /// pass — `parts` then holds exactly one entry whose `source` is the whole
    /// formatted transcript and whose `summary` is unused (the reduce re-runs
    /// the single-pass seed over `source`). `false` = genuine map-reduce.
    pub single_pass: bool,
    /// The parts. For `single_pass` exactly one; otherwise one per map slice.
    pub parts: Vec<ConspectPart>,
    /// The finished recap, set once the reduce succeeds. Lets a re-request /
    /// reopen return instantly with zero AI calls.
    pub final_summary: Option<String>,
}

// Keep the last finished result in the existing top-level format, including
// *its* source transcript. A failed or interrupted rebuild is a separate
// resumable draft in the same atomic file. Older readers ignore the extra key.
#[derive(Deserialize)]
struct Stored {
    #[serde(flatten)]
    published: Conspect,
    retry: Option<Conspect>,
}

#[derive(Serialize)]
struct Rebuilding<'a> {
    #[serde(flatten)]
    published: &'a Conspect,
    retry: &'a Conspect,
}

impl Conspect {
    /// Build a fresh conspect with all part SOURCES recorded up front (summaries
    /// `None`), so even a crash before the first part completes leaves a
    /// resumable artifact on disk.
    #[must_use]
    pub fn new(
        session_id: String,
        is_ru: bool,
        fingerprint: u64,
        single_pass: bool,
        sources: Vec<String>,
    ) -> Self {
        Self {
            session_id,
            // Best-effort unix-ms (0 when the clock is before the epoch / unavailable).
            created_ms: u64::try_from(crate::journal::now_unix_ms()).unwrap_or(0),
            is_ru,
            fingerprint,
            single_pass,
            parts: sources
                .into_iter()
                .map(|source| ConspectPart {
                    source,
                    summary: None,
                })
                .collect(),
            final_summary: None,
        }
    }

    /// The non-empty part conspectuses, in order — the exact input a reduce-only
    /// re-run needs. Empty when nothing has been (successfully) mapped yet.
    #[must_use]
    pub fn usable_summaries(&self) -> Vec<String> {
        self.parts
            .iter()
            .filter_map(|p| p.summary.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// True when at least one part has a usable conspectus (map-reduce) — i.e. a
    /// reduce can run without re-mapping. Always false for an empty single-pass
    /// (single-pass reduces from `parts[0].source`, not from a summary).
    #[must_use]
    pub fn has_usable_parts(&self) -> bool {
        !self.usable_summaries().is_empty()
    }

    /// Indices of parts still missing a summary (a retry re-maps these).
    #[must_use]
    pub fn missing_part_indices(&self) -> Vec<usize> {
        self.parts
            .iter()
            .enumerate()
            .filter(|(_, p)| p.summary.as_deref().map(str::trim).unwrap_or("").is_empty())
            .map(|(i, _)| i)
            .collect()
    }
}

/// Stable hash of the formatted transcript — the reuse key for a bar re-press.
#[must_use]
pub fn fingerprint(formatted: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    formatted.hash(&mut h);
    h.finish()
}

/// The conspects directory under the resolved data root, if resolvable.
fn conspects_dir() -> Option<PathBuf> {
    crate::paths::data_root().map(|root| root.join(DIR))
}

/// Reject anything that isn't a plain filename component (defence-in-depth — the
/// session id is a journal stem / archive id, already path-safe, but never let a
/// `..` / separator escape the conspects dir).
fn safe_stem(session_id: &str) -> Option<String> {
    let s = session_id.trim();
    if s.is_empty() || s.contains(['/', '\\', ':']) || s.contains("..") {
        return None;
    }
    // Must be a bare filename component (no parent dirs / specials).
    if Path::new(s).file_name() != Some(std::ffi::OsStr::new(s)) {
        return None;
    }
    Some(s.to_owned())
}

/// Persist the conspect atomically (tmp + rename, NTFS-atomic like config save),
/// then prune the directory to [`KEEP_NEWEST`]. Returns whether it was written;
/// a failure is logged (never panics) and degrades to the in-memory-only
/// behaviour rather than blocking the summary.
pub fn save(c: &Conspect) -> bool {
    match conspects_dir() {
        Some(dir) => save_in(&dir, c).is_ok(),
        None => {
            log::warn!("conspect save skipped: data root unresolved");
            false
        }
    }
}

/// Pure save (test seam): operate on an explicit directory.
fn save_in(dir: &Path, c: &Conspect) -> anyhow::Result<()> {
    let stem =
        safe_stem(&c.session_id).ok_or_else(|| anyhow::anyhow!("unsafe conspect session id"))?;
    // SECURITY: Enforce owner-only permissions (0o700) on sidecar directory on POSIX/Unix.
    crate::paths::ensure_private_dir(dir)?;
    let path = dir.join(format!("{stem}.json"));
    let tmp = dir.join(format!("{stem}.json.tmp"));
    let previous = if let Some(summary) = c.final_summary.as_deref() {
        anyhow::ensure!(clean_summary(summary).is_some(), "empty meeting summary");
        None
    } else {
        stored_in(dir, &stem)?
            .map(|s| s.published)
            .filter(|s| s.final_summary.is_some())
    };
    let bytes = match previous {
        Some(published) => serde_json::to_vec_pretty(&Rebuilding {
            published: &published,
            retry: c,
        })?,
        None => serde_json::to_vec_pretty(c)?,
    };
    // SECURITY: Enforce owner-only permissions (0o600) on temporary sidecar file on POSIX/Unix.
    crate::paths::write_private(&tmp, &bytes)?;
    // Atomic replace — same proven pattern as config::save (MoveFileEx replace).
    std::fs::rename(&tmp, &path)?;
    prune_in(dir, KEEP_NEWEST, "json");
    Ok(())
}

/// Load a session's conspect, or `None` if absent / unreadable / corrupt
/// (treated as "no conspect" — the caller rebuilds).
#[must_use]
pub fn load(session_id: &str) -> Option<Conspect> {
    let dir = conspects_dir()?;
    load_in(&dir, session_id)
}

/// Pure load (test seam).
fn load_in(dir: &Path, session_id: &str) -> Option<Conspect> {
    stored_in(dir, &safe_stem(session_id)?)
        .ok()
        .flatten()
        .map(|s| s.published)
}

pub(crate) fn load_for_retry(session_id: &str) -> Option<Conspect> {
    retry_in(&conspects_dir()?, session_id)
}

fn retry_in(dir: &Path, session_id: &str) -> Option<Conspect> {
    let stored = stored_in(dir, &safe_stem(session_id)?).ok()??;
    Some(stored.retry.unwrap_or(stored.published))
}

fn read_stored(path: &Path, id: &str) -> anyhow::Result<Option<Stored>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut stored: Stored = serde_json::from_slice(&bytes)?;
    for c in std::iter::once(&mut stored.published).chain(stored.retry.iter_mut()) {
        anyhow::ensure!(c.session_id == id, "summary session mismatch");
        c.final_summary = c.final_summary.as_deref().and_then(clean_summary);
    }
    Ok(Some(stored))
}

fn stored_in(dir: &Path, stem: &str) -> anyhow::Result<Option<Stored>> {
    let live = read_stored(&dir.join(format!("{stem}.json")), stem);
    if matches!(&live, Ok(Some(s)) if s.published.final_summary.is_some()) {
        return live;
    }
    // Previous builds moved the good copy aside before saving a draft.
    // Recover that pair even after a crash between the two operations.
    if let Some(mut old) = read_stored(&dir.join(format!("{stem}.json.bak")), stem)? {
        if old.published.final_summary.is_some() {
            if let Ok(Some(draft)) = live {
                old.retry = Some(draft.published);
            }
            return Ok(Some(old));
        }
    }
    live
}

pub(crate) fn clean_summary(text: &str) -> Option<String> {
    let cleaned = sanitize_summary(text);
    (!cleaned.trim().is_empty()).then_some(cleaned)
}

/// Strip LaTeX / math-mode markup an LLM sometimes emits into a summary
/// (`$\rightarrow$`, `\to`, `\( … \)`) so the plain-text markdown view shows real
/// symbols, not source (Баг1). Applied on save (new) AND on load (legacy).
///
/// A command is converted only when terminated by a non-letter (LaTeX command
/// boundary), so legit backslash tokens (`C:\tools`, `\network`) survive intact.
///
/// ponytail ceilings: a `$` glued to a digit/letter (`$100`, a price) is kept —
/// only a math-delimiter `$` (non-alphanumeric on both sides) is dropped, so a
/// spaced price `$ 100` loses its `$` and a variable span `$x+y$` is left as-is
/// (rare; the prompt nudge covers it). A path segment literally named after a
/// command (`C:\to\bin`) is still converted — vanishingly rare.
fn replace_latex_command(s: &str, cmd: &str, sym: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find(cmd) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + cmd.len()..];
        // A following ascii letter means this is a longer token (e.g. `\tools`
        // for `\to`), NOT the command — leave it verbatim.
        if after
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphabetic())
        {
            out.push_str(sym);
        } else {
            out.push_str(cmd);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[must_use]
pub fn sanitize_summary(s: &str) -> String {
    // 1) LaTeX arrow/relation commands → their unicode symbol (± `$` wrappers),
    //    boundary-checked so legit backslash tokens (paths) are left alone.
    let mut out = s.to_string();
    for (cmd, sym) in [
        ("\\rightarrow", "→"),
        ("\\Rightarrow", "⇒"),
        ("\\leftrightarrow", "↔"),
        ("\\leftarrow", "←"),
        ("\\Leftarrow", "⇐"),
        ("\\to", "→"),
        ("\\times", "×"),
        ("\\approx", "≈"),
        ("\\leq", "≤"),
        ("\\geq", "≥"),
        ("\\neq", "≠"),
        ("\\ne", "≠"),
        ("\\ldots", "…"),
        ("\\dots", "…"),
    ] {
        out = replace_latex_command(&out, cmd, sym);
    }
    // 2) inline / display math delimiters → gone.
    for d in ["\\(", "\\)", "\\[", "\\]"] {
        out = out.replace(d, "");
    }
    // 3) drop `$` used as a math delimiter (non-alnum on both sides); keep a `$`
    //    glued to a digit/letter (prices).
    let chars: Vec<char> = out.chars().collect();
    let mut cleaned = String::with_capacity(out.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '$' {
            let prev_alnum = i
                .checked_sub(1)
                .and_then(|j| chars.get(j))
                .is_some_and(|c| c.is_alphanumeric());
            let next_alnum = chars.get(i + 1).is_some_and(|c| c.is_alphanumeric());
            if !prev_alnum && !next_alnum {
                continue;
            }
        }
        cleaned.push(ch);
    }
    cleaned
}

/// True if a session has a saved conspect sidecar — a CHEAP path check (no read /
/// parse). Used to gate the "re-create summary?" confirm (F3): a present file
/// means a summary was already built, so overwriting needs confirmation. A
/// corrupt-but-present file still counts (the user saw a summary).
#[must_use]
pub fn exists(session_id: &str) -> bool {
    conspects_dir().is_some_and(|dir| exists_in(&dir, session_id))
}

/// Pure existence check (test seam).
fn exists_in(dir: &Path, session_id: &str) -> bool {
    match safe_stem(session_id) {
        Some(stem) => {
            dir.join(format!("{stem}.json")).exists()
                || dir.join(format!("{stem}.json.bak")).exists()
        }
        None => false,
    }
}

/// Session ids that have a conspect sidecar on disk — a CHEAP single dir listing
/// (including backups left by earlier builds), so the archive can check without a
/// stat per row. The caller still `load`s to get the final text, which may be
/// absent (built but reduce never finished) → the viewer shows an empty-state.
#[must_use]
pub fn session_ids() -> std::collections::HashSet<String> {
    conspects_dir()
        .map(|dir| session_ids_in(&dir))
        .unwrap_or_default()
}

fn session_ids_in(dir: &Path) -> std::collections::HashSet<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Default::default();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            file.strip_suffix(".json")
                .or_else(|| file.strip_suffix(".json.bak"))
                .and_then(safe_stem)
        })
        .collect()
}

// ===== Post-meeting debrief sidecar (D) — coaching text, re-viewable in the
// archive next to the summary. Same dir / safe_stem / atomic pattern as the
// conspect above, but ONE plain-text string per session (no map-reduce). =====

/// The debriefs directory under the resolved data root, if resolvable.
fn debriefs_dir() -> Option<PathBuf> {
    crate::paths::data_root().map(|root| root.join("debriefs"))
}

/// Save a session's post-meeting debrief (coaching) text. Best-effort, atomic
/// tmp+rename. Returns false on any failure (the live tile still showed it).
pub fn save_debrief(session_id: &str, text: &str) -> bool {
    debriefs_dir().is_some_and(|dir| save_debrief_in(&dir, session_id, text).is_ok())
}

fn save_debrief_in(dir: &Path, session_id: &str, text: &str) -> anyhow::Result<()> {
    let stem = safe_stem(session_id).ok_or_else(|| anyhow::anyhow!("unsafe debrief session id"))?;
    // SECURITY: Enforce owner-only permissions (0o700) on sidecar directory on POSIX/Unix.
    crate::paths::ensure_private_dir(dir)?;
    let path = dir.join(format!("{stem}.txt"));
    let tmp = dir.join(format!("{stem}.txt.tmp"));
    // SECURITY: Enforce owner-only permissions (0o600) on temporary sidecar file on POSIX/Unix.
    crate::paths::write_private(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    // Bound the dir to the newest N, same policy as the conspect store (a debrief
    // is written once per session, so mtime == creation order).
    prune_in(dir, KEEP_NEWEST, "txt");
    Ok(())
}

/// Load a session's saved debrief text, or `None` if absent / unreadable.
#[must_use]
pub fn load_debrief(session_id: &str) -> Option<String> {
    debriefs_dir().and_then(|dir| load_debrief_in(&dir, session_id))
}

fn load_debrief_in(dir: &Path, session_id: &str) -> Option<String> {
    let stem = safe_stem(session_id)?;
    std::fs::read_to_string(dir.join(format!("{stem}.txt"))).ok()
}

/// Session ids that have a saved debrief — a CHEAP dir listing (`*.txt` stems),
/// so the archive gates the per-row "Коучинг" button without a stat per row.
#[must_use]
pub fn debrief_session_ids() -> std::collections::HashSet<String> {
    debriefs_dir()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "txt") {
                        p.file_stem().map(|s| s.to_string_lossy().into_owned())
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Hard deletion must preserve the catalog row on *any* cleanup failure.
/// A missing file, including on a retry, is already in the requested state.
pub(crate) fn remove_session_in(root: &Path, session_id: &str) -> anyhow::Result<()> {
    let stem = safe_stem(session_id).ok_or_else(|| anyhow::anyhow!("unsafe session id"))?;
    for (dir, extensions) in [
        (DIR, &["json.tmp", "json.bak", "json"][..]),
        ("debriefs", &["txt.tmp", "txt"][..]),
    ] {
        for ext in extensions {
            match std::fs::remove_file(root.join(dir).join(format!("{stem}.{ext}"))) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}

/// Delete a session's saved debrief sidecar (best-effort, safe-stem guarded).
/// Archive deletion uses the checked `remove_session_in` instead.
pub fn delete_debrief(session_id: &str) -> bool {
    match debriefs_dir() {
        Some(dir) => delete_debrief_in(&dir, session_id),
        None => false,
    }
}

/// Pure delete (test seam) — mirrors [`delete_in`].
fn delete_debrief_in(dir: &Path, session_id: &str) -> bool {
    let Some(stem) = safe_stem(session_id) else {
        return false;
    };
    let _ = std::fs::remove_file(dir.join(format!("{stem}.txt.tmp")));
    std::fs::remove_file(dir.join(format!("{stem}.txt"))).is_ok()
}

/// Delete a session's conspect sidecar (and any stale `.tmp`). Idempotent +
/// safe-stem guarded; returns true if the main `.json` was removed.
pub fn delete(session_id: &str) -> bool {
    match conspects_dir() {
        Some(dir) => delete_in(&dir, session_id),
        None => false,
    }
}

/// Pure delete (test seam).
fn delete_in(dir: &Path, session_id: &str) -> bool {
    let Some(stem) = safe_stem(session_id) else {
        return false;
    };
    let _ = std::fs::remove_file(dir.join(format!("{stem}.json.tmp")));
    let _ = std::fs::remove_file(dir.join(format!("{stem}.json.bak")));
    std::fs::remove_file(dir.join(format!("{stem}.json"))).is_ok()
}

/// Compatibility for callers using the legacy move-aside protocol. New runs
/// keep the last good summary and the draft together in the atomic JSON file.
#[must_use]
pub fn backup(session_id: &str) -> bool {
    conspects_dir().is_some_and(|dir| backup_in(&dir, session_id))
}

/// Pure backup (test seam).
fn backup_in(dir: &Path, session_id: &str) -> bool {
    let Some(stem) = safe_stem(session_id) else {
        return false;
    };
    let path = dir.join(format!("{stem}.json"));
    let bak = dir.join(format!("{stem}.json.bak"));
    !bak.exists() && path.exists() && std::fs::rename(&path, bak).is_ok()
}

/// Restore a [`backup`] after a FAILED forced rebuild: `<stem>.json.bak` →
/// `<stem>.json`, recovering the previous good recap. No-op without a backup.
pub fn restore_backup(session_id: &str) {
    if let Some(dir) = conspects_dir() {
        let _ = restore_backup_in(&dir, session_id);
    }
}

/// Pure restore (test seam); true if a backup was restored.
fn restore_backup_in(dir: &Path, session_id: &str) -> bool {
    let Some(stem) = safe_stem(session_id) else {
        return false;
    };
    let bak = dir.join(format!("{stem}.json.bak"));
    bak.exists() && std::fs::rename(&bak, dir.join(format!("{stem}.json"))).is_ok()
}

/// Drop a [`backup`] after a SUCCESSFUL forced rebuild (the fresh recap is committed).
pub fn drop_backup(session_id: &str) {
    if let Some(dir) = conspects_dir() {
        drop_backup_in(&dir, session_id);
    }
}

/// Pure drop (test seam).
fn drop_backup_in(dir: &Path, session_id: &str) {
    if let Some(stem) = safe_stem(session_id) {
        let _ = std::fs::remove_file(dir.join(format!("{stem}.json.bak")));
    }
}

/// Keep the newest `keep` `*.<ext>` sidecars by mtime (falling back to name
/// order when mtime is unreadable); delete the rest. Best-effort, never panics.
/// `ext` is the bare extension (`"json"` conspects, `"txt"` debriefs) — the
/// `.tmp`/`.bak` companions have a different final extension and are left alone.
fn prune_in(dir: &Path, keep: usize, ext: &str) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .map(|p| {
            let mtime = p
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (mtime, p)
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    // Newest first; drop everything past `keep`.
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, path) in files.into_iter().skip(keep) {
        if let Err(e) = std::fs::remove_file(&path) {
            log::debug!("sidecar prune: could not remove {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn sample(id: &str) -> Conspect {
        Conspect::new(
            id.to_owned(),
            true,
            fingerprint("formatted transcript"),
            false,
            vec!["part one source".into(), "part two source".into()],
        )
    }

    #[test]
    fn save_load_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = sample("session_123");
        c.parts[0].summary = Some("- topic A\n- decision B".into());
        c.final_summary = Some("final recap".into());
        save_in(tmp.path(), &c).unwrap();
        let back = load_in(tmp.path(), "session_123").expect("loads back");
        assert_eq!(back, c);
    }

    #[test]
    fn load_missing_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load_in(tmp.path(), "nope").is_none());
    }

    #[test]
    fn sanitize_summary_strips_latex_keeps_prices() {
        assert_eq!(
            sanitize_summary("Командно $\\rightarrow$ обсудить"),
            "Командно → обсудить"
        );
        assert_eq!(sanitize_summary("A \\to B"), "A → B");
        assert_eq!(sanitize_summary("cost \\(x\\) done"), "cost x done");
        // prices with `$` glued to a digit survive
        assert_eq!(sanitize_summary("бюджет $100 и $250"), "бюджет $100 и $250");
        assert_eq!(sanitize_summary("обычный текст"), "обычный текст");
        // CRIT-1 regression: legit backslash tokens (paths) survive the command-
        // boundary check ('\to' in '\tools', '\ne' in '\network', '\times' in
        // '\timestamp' are letter-continued → not commands).
        assert_eq!(sanitize_summary("dump C:\\tools\\db"), "dump C:\\tools\\db");
        assert_eq!(sanitize_summary("share \\network\\x"), "share \\network\\x");
        assert_eq!(
            sanitize_summary("field \\timestamp now"),
            "field \\timestamp now"
        );
    }

    #[test]
    fn load_cleans_legacy_latex_summary() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = sample("s_latex");
        c.final_summary = Some("Итого $\\rightarrow$ готово".into());
        save_in(tmp.path(), &c).unwrap();
        assert_eq!(
            load_in(tmp.path(), "s_latex")
                .and_then(|c| c.final_summary)
                .as_deref(),
            Some("Итого → готово")
        );
    }

    #[test]
    fn debrief_save_load_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(load_debrief_in(dir, "s1").is_none()); // absent → None
        save_debrief_in(dir, "s1", "pace: ok\nfillers: few 'эээ'").unwrap();
        assert_eq!(
            load_debrief_in(dir, "s1").as_deref(),
            Some("pace: ok\nfillers: few 'эээ'")
        );
        // path-escape rejected by safe_stem
        assert!(save_debrief_in(dir, "../escape", "x").is_err());
    }

    #[test]
    fn delete_debrief_in_removes_txt_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        save_debrief_in(dir, "s1", "coaching text").unwrap();
        assert!(dir.join("s1.txt").exists());
        assert!(delete_debrief_in(dir, "s1")); // removed
        assert!(!dir.join("s1.txt").exists());
        assert!(!delete_debrief_in(dir, "s1")); // already gone → false, no panic
        assert!(!delete_debrief_in(dir, "../escape")); // unsafe id rejected
                                                       // A delete does not disturb a different session's debrief.
        save_debrief_in(dir, "s2", "other").unwrap();
        assert!(!delete_debrief_in(dir, "s1"));
        assert_eq!(load_debrief_in(dir, "s2").as_deref(), Some("other"));
    }

    #[test]
    fn save_debrief_prunes_to_keep_newest() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // Default KEEP_NEWEST is large; prune directly to assert the txt filter.
        for i in 0..5 {
            save_debrief_in(dir, &format!("s{i}"), "x").unwrap();
        }
        prune_in(dir, 2, "txt");
        let remaining = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
            .count();
        assert_eq!(remaining, 2, "debrief prune keeps exactly the newest 2");
    }

    #[test]
    fn exists_in_reflects_file_presence() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!exists_in(tmp.path(), "session_123")); // absent → false
        save_in(tmp.path(), &sample("session_123")).unwrap();
        assert!(exists_in(tmp.path(), "session_123")); // present → true
        assert!(!exists_in(tmp.path(), "other")); // a different id → false
        assert!(!exists_in(tmp.path(), "../escape")); // unsafe stem → false
    }

    #[test]
    fn backup_restore_drop_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(!backup_in(dir, "s1")); // nothing to back up yet
        let mut c = sample("s1");
        c.final_summary = Some("good recap".into());
        save_in(dir, &c).unwrap();
        // Backup moves the live .json aside (B3 — before a forced rebuild).
        assert!(backup_in(dir, "s1"));
        assert!(!dir.join("s1.json").exists());
        assert!(dir.join("s1.json.bak").exists());
        // Restore (FAILED rebuild) brings the previous recap back intact.
        assert!(restore_backup_in(dir, "s1"));
        assert!(!dir.join("s1.json.bak").exists());
        assert_eq!(
            load_in(dir, "s1").and_then(|c| c.final_summary).as_deref(),
            Some("good recap")
        );
        // Drop (SUCCESSFUL rebuild): back up, the rebuild writes a fresh .json, drop
        // the backup — the new .json stays, the .bak is gone.
        assert!(backup_in(dir, "s1"));
        save_in(dir, &c).unwrap(); // stand-in for the rebuild's fresh save
        drop_backup_in(dir, "s1");
        assert!(!dir.join("s1.json.bak").exists());
        assert!(dir.join("s1.json").exists());
    }

    #[test]
    fn interrupted_rebuild_keeps_the_good_result_and_its_own_retry_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut published = sample("rebuild");
        published.final_summary = Some("good".into());
        save_in(dir, &published).unwrap();
        let mut next = sample("rebuild");
        next.parts[0].source = "new transcript".into();
        for partial in [None, Some("first map result".to_owned())] {
            next.parts[0].summary = partial;
            save_in(dir, &next).unwrap();
            assert_eq!(load_in(dir, "rebuild").unwrap(), published);
            assert_eq!(retry_in(dir, "rebuild").unwrap(), next);
            let old_reader: Conspect =
                serde_json::from_slice(&std::fs::read(dir.join("rebuild.json")).unwrap()).unwrap();
            assert_eq!(old_reader, published);
        }
        for empty in ["  \n", "\\( \\)"] {
            next.final_summary = Some(empty.into());
            assert!(save_in(dir, &next).is_err());
            assert_eq!(load_in(dir, "rebuild").unwrap(), published);
        }
        next.final_summary = Some("new".into());
        save_in(dir, &next).unwrap();
        assert_eq!(load_in(dir, "rebuild").unwrap(), next);
        assert_eq!(retry_in(dir, "rebuild").unwrap(), next);
    }

    #[test]
    fn second_rebuild_after_old_style_crash_cannot_replace_good_backup_with_draft() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut previous = sample("crash");
        previous.final_summary = Some("previous".into());
        save_in(dir, &previous).unwrap();
        assert!(backup_in(dir, "crash"));
        assert!(exists_in(dir, "crash"));
        assert!(session_ids_in(dir).contains("crash"));
        assert_eq!(load_in(dir, "crash").unwrap(), previous);
        let mut draft = sample("crash");
        std::fs::write(dir.join("crash.json"), serde_json::to_vec(&draft).unwrap()).unwrap();
        assert!(!backup_in(dir, "crash"));
        assert_eq!(load_in(dir, "crash").unwrap(), previous);
        assert_eq!(retry_in(dir, "crash").unwrap(), draft);
        draft.parts[0].summary = Some("new attempt".into());
        save_in(dir, &draft).unwrap();
        assert_eq!(load_in(dir, "crash").unwrap(), previous);
        assert_eq!(retry_in(dir, "crash").unwrap(), draft);
        std::fs::create_dir(dir.join("crash.json.tmp")).unwrap();
        draft.final_summary = Some("cannot commit".into());
        assert!(save_in(dir, &draft).is_err());
        assert_eq!(load_in(dir, "crash").unwrap(), previous);
        std::fs::remove_dir(dir.join("crash.json.tmp")).unwrap();
        save_in(dir, &draft).unwrap();
        assert_eq!(load_in(dir, "crash").unwrap(), draft);
        drop_backup_in(dir, "crash");
        assert!(!dir.join("crash.json.bak").exists());
    }

    #[test]
    fn blank_legacy_summary_is_retryable_instead_of_a_cached_success() {
        let tmp = tempfile::tempdir().unwrap();
        let mut legacy = sample("legacy");
        legacy.final_summary = Some("   ".into());
        std::fs::write(
            tmp.path().join("legacy.json"),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        assert_eq!(load_in(tmp.path(), "legacy").unwrap().final_summary, None);
    }

    #[test]
    fn usable_summaries_skips_none_and_blank() {
        let mut c = sample("s");
        c.parts[0].summary = Some("real conspectus".into());
        c.parts[1].summary = Some("   ".into()); // blank → not usable
        assert_eq!(c.usable_summaries(), vec!["real conspectus".to_string()]);
        assert!(c.has_usable_parts());
        assert_eq!(c.missing_part_indices(), vec![1]);
    }

    #[test]
    fn fingerprint_is_stable_and_distinguishes() {
        assert_eq!(fingerprint("abc"), fingerprint("abc"));
        assert_ne!(fingerprint("abc"), fingerprint("abd"));
    }

    #[test]
    fn safe_stem_rejects_traversal_and_separators() {
        assert!(safe_stem("session_2026").is_some());
        assert!(safe_stem("../escape").is_none());
        assert!(safe_stem("a/b").is_none());
        assert!(safe_stem("a\\b").is_none());
        assert!(safe_stem("c:evil").is_none());
        assert!(safe_stem("   ").is_none());
    }

    #[test]
    fn delete_in_removes_json_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("S1.json"), b"{}").unwrap();
        assert!(delete_in(dir, "S1")); // removed
        assert!(!dir.join("S1.json").exists());
        assert!(!delete_in(dir, "S1")); // already gone → false, no panic
        assert!(!delete_in(dir, "../escape")); // unsafe id rejected
    }

    #[test]
    fn prune_keeps_newest_n() {
        let tmp = tempfile::tempdir().unwrap();
        // Write 5 conspects; keep 2.
        for i in 0..5 {
            let c = sample(&format!("s{i}"));
            save_in(tmp.path(), &c).unwrap();
        }
        prune_in(tmp.path(), 2, "json");
        let remaining = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count();
        assert_eq!(remaining, 2, "prune keeps exactly the newest 2");
    }

    #[test]
    fn incremental_save_overwrites_same_session() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = sample("dup");
        save_in(tmp.path(), &c).unwrap();
        c.parts[0].summary = Some("now mapped".into());
        save_in(tmp.path(), &c).unwrap();
        // One file, latest content.
        let n = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count();
        assert_eq!(n, 1, "same session id keeps a single sidecar");
        assert_eq!(
            load_in(tmp.path(), "dup").unwrap().parts[0]
                .summary
                .as_deref(),
            Some("now mapped")
        );
    }

    #[cfg(unix)]
    #[test]
    fn posix_sidecars_and_directories_have_mode_0600_and_0700() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("conspects");

        let c = sample("s_perm");
        save_in(&dir, &c).unwrap();

        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "conspects dir must have mode 0o700");

        let file_path = dir.join("s_perm.json");
        let file_mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "conspect file must have mode 0o600");

        let debrief_dir = tmp.path().join("debriefs");
        save_debrief_in(&debrief_dir, "s_perm", "debrief text").unwrap();

        let debrief_dir_mode = std::fs::metadata(&debrief_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(debrief_dir_mode, 0o700, "debriefs dir must have mode 0o700");

        let debrief_file_path = debrief_dir.join("s_perm.txt");
        let debrief_file_mode = std::fs::metadata(&debrief_file_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            debrief_file_mode, 0o600,
            "debrief file must have mode 0o600"
        );
    }
}
