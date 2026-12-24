#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::recovery::*;
use super::writer::*;
use super::*;
use parking_lot::Mutex;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

// ── C3: per-journal shutdown contract ──
// Exercise the real writer thread against a temp file (via the
// `spawn_writer` seam) so we never touch the user's `%APPDATA%` journals.

/// Open a real journal (writer thread + file) at an explicit path.
fn open_journal_at(path: &Path) -> Journal {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    let (tx, rx) = mpsc::unbounded_channel::<WriterCmd>();
    let join = spawn_writer(rx, file).unwrap();
    Journal {
        path: Some(Arc::new(path.to_path_buf())),
        counters: Some(Arc::new(Mutex::new(SessionCounters::default()))),
        writer: Some(Arc::new(Mutex::new(WriterState {
            tx: Some(tx),
            join: Some(join),
            shutdown: None,
        }))),
    }
}

#[test]
fn shutdown_drains_burst_and_terminal_stop_durably() {
    let tmp =
        std::env::temp_dir().join(format!("overlay-journal-shutdown-{}.jsonl", now_unix_ms()));
    let _ = std::fs::remove_file(&tmp);
    let j = open_journal_at(&tmp);

    // Queue a burst INCLUDING the terminal SessionStop, then shut down.
    for i in 0..50u64 {
        j.write(&JournalEvent::TranscriptLine {
            unix_ms: u128::from(i),
            source: "mic",
            text: "line",
            audio_ms: i,
        });
    }
    j.write(&JournalEvent::SessionStop { unix_ms: 999 });

    j.shutdown(Duration::from_secs(5))
        .expect("shutdown must confirm durability");

    // No sleep: a successful shutdown guarantees every queued line is on
    // disk and the writer is joined.
    let content = std::fs::read_to_string(&tmp).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 51, "50 transcript + 1 stop, all durable");
    assert!(lines[49].contains(r#""kind":"transcript_line""#));
    assert!(
        lines[50].contains(r#""kind":"session_stop""#),
        "stop is last"
    );
    let _ = std::fs::remove_file(&tmp);
}

// ── Prune-old-sessions tests ──
// Manipulate `dir` directly rather than going via APPDATA so we don't
// pollute the real journal directory on the dev machine.

fn make_jsonl_file(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, "x").unwrap();
    p
}

#[test]
fn prune_ignores_non_jsonl_files() {
    let tmp = std::env::temp_dir().join(format!("overlay-prune-ext-{}", now_unix_ms()));
    std::fs::create_dir_all(&tmp).unwrap();
    // 2 jsonl + 3 other extensions
    make_jsonl_file(&tmp, "s_1.jsonl");
    std::thread::sleep(std::time::Duration::from_millis(15));
    make_jsonl_file(&tmp, "s_2.jsonl");
    std::fs::write(tmp.join("notes.txt"), "hi").unwrap();
    std::fs::write(tmp.join("config.json"), "{}").unwrap();
    std::fs::write(tmp.join("backup.jsonl.bak"), "x").unwrap();

    let deleted = prune_old_sessions(&tmp, 1).unwrap();
    assert_eq!(deleted, 1, "only the older .jsonl should be deleted");
    // The 3 non-jsonl files MUST still be there.
    assert!(tmp.join("notes.txt").exists());
    assert!(tmp.join("config.json").exists());
    assert!(tmp.join("backup.jsonl.bak").exists());

    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
fn v015_unlimited_spelling_deletes_nothing() {
    // `open_new_session_with_limits(0, 0)` translates "keep all" to exactly
    // this call — it must NEVER delete (the raw prune's keep==0 means the
    // OPPOSITE, "delete all", so the translation is load-bearing).
    let tmp = std::env::temp_dir().join(format!("overlay-prune-unlim-{}", now_unix_ms()));
    std::fs::create_dir_all(&tmp).unwrap();
    for i in 0..5 {
        make_jsonl_file(&tmp, &format!("s_{i}.jsonl"));
    }
    let deleted = prune_old_sessions_with_size_cap(&tmp, usize::MAX, 0).unwrap();
    assert_eq!(deleted, 0, "unlimited count + disabled size cap = no-op");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 5);
    std::fs::remove_dir_all(&tmp).ok();
}

// ── prune_old_sessions_with_size_cap — v0.0.2 size-based prune ──

/// Helper: create N jsonl files in `dir` each `kb` bytes large, with
/// per-file mtime offset so iteration order is deterministic (newest
/// last). Returns sorted file paths newest-last.
fn make_jsonl_files(dir: &Path, count: usize, size_bytes: usize) -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(count);
    let payload = vec![b'x'; size_bytes];
    for i in 0..count {
        let path = dir.join(format!("session-{:03}.jsonl", i));
        std::fs::write(&path, &payload).unwrap();
        // Small sleep so mtimes are distinguishable (some FS round to seconds).
        std::thread::sleep(std::time::Duration::from_millis(10));
        paths.push(path);
    }
    paths
}

#[test]
fn size_cap_evicts_oldest_first() {
    let tmp = std::env::temp_dir().join(format!("overlay-sizecap-oldest-{}", now_unix_ms()));
    std::fs::create_dir_all(&tmp).unwrap();
    let files = make_jsonl_files(&tmp, 5, 10_000); // 50 KB total
                                                   // 25 KB cap → must delete 3 oldest (15 KB+ for total ≤ 25 KB after).
                                                   // After deleting 3 oldest, remaining = 2 × 10 KB = 20 KB ≤ 25 KB ✓.
    let deleted = prune_old_sessions_with_size_cap(&tmp, 100, 25_000).unwrap();
    assert_eq!(deleted, 3, "should delete 3 oldest to fit under 25 KB cap");
    // Verify the 2 NEWEST survive.
    let survivors: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    assert_eq!(survivors.len(), 2);
    assert!(survivors.contains(&files[3]), "newest-second survives");
    assert!(survivors.contains(&files[4]), "newest survives");
    std::fs::remove_dir_all(&tmp).ok();
}

// ── bump_counters: SessionSummary feeders ──

// ── Deliverable B: recovered_from_session_id back-compat ──

// ── Deliverable A: find_unfinished_session ──
//
// Each test writes synthetic JSONL into a fresh temp dir, then drives the
// pure detector. We set mtimes implicitly via write order + tiny sleeps
// where "newest" matters, mirroring the existing prune tests.

/// Build a JSONL `session_start` line `age_ms` milliseconds in the past.
fn start_line(age_ms: u64) -> String {
    let started = (now_unix_ms() as u64).saturating_sub(age_ms);
    format!(
        r#"{{"kind":"session_start","unix_ms":{started},"meeting_context_chars":0,"ai_model":"haiku","prep_model":"sonnet","stt_language":null,"response_language":"ru"}}"#
    )
}

fn transcript_line(source: &str, text: &str) -> String {
    format!(r#"{{"kind":"transcript_line","unix_ms":1,"source":"{source}","text":"{text}"}}"#)
}

fn ai_request_line(user_prompt: &str) -> String {
    format!(
        r#"{{"kind":"ai_request","unix_ms":1,"purpose":"auto_tile","model":"haiku","system_prompt":"sys","user_prompt":"{user_prompt}","attached_screenshot":false,"input_tokens_est":1}}"#
    )
}

fn ai_response_line(text: &str) -> String {
    format!(
        r#"{{"kind":"ai_response","unix_ms":1,"purpose":"auto_tile","model":"haiku","latency_ms":1,"finish_reason":"stop","text":"{text}","output_tokens_est":1,"cost_microcents":1}}"#
    )
}

fn write_jsonl(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("{}\n", lines.join("\n"))).unwrap();
    p
}

fn fresh_dir(tag: &str) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!("overlay-recover-{tag}-{}", now_unix_ms()));
    std::fs::create_dir_all(&tmp).unwrap();
    tmp
}

#[test]
fn crash_returns_some_with_last_lines_and_qa() {
    let dir = fresh_dir("crash");
    write_jsonl(
        &dir,
        "crashed.jsonl",
        &[
            start_line(120_000),
            transcript_line("system", "what is your experience"),
            ai_request_line("what is your experience"),
            ai_response_line("seven years of kubernetes"),
            transcript_line("mic", "let me explain my background"),
            // NO session_stop / session_summary → unfinished.
        ],
    );
    let got = find_unfinished_session(&dir).expect("should detect unfinished session");
    assert_eq!(got.session_id, "crashed");
    assert_eq!(got.path, dir.join("crashed.jsonl"));
    // last_qa pairs the request prompt with the following response text.
    assert_eq!(
        got.last_qa,
        Some((
            "what is your experience".to_string(),
            "seven years of kubernetes".to_string()
        ))
    );
    // last_lines preserves order + source markers, newest last.
    assert_eq!(got.last_lines.len(), 2);
    assert_eq!(got.last_lines[0], "sys: what is your experience");
    assert_eq!(got.last_lines[1], "mic: let me explain my background");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn truncated_tail_parses_rest_no_panic() {
    // The final line is a half-written JSON object (crash mid-flush). The
    // detector must parse everything before it and skip the garbage tail.
    let dir = fresh_dir("trunc");
    let p = dir.join("t.jsonl");
    let body = format!(
        "{}\n{}\n{}\n{}\n{{\"kind\":\"transcript_line\",\"unix_ms\":1,\"sou",
        start_line(30_000),
        transcript_line("system", "tell me about a hard outage"),
        ai_request_line("tell me about a hard outage"),
        ai_response_line("the time the etcd quorum was lost"),
    );
    std::fs::write(&p, body).unwrap();
    let got = find_unfinished_session(&dir).expect("rest parses despite truncated tail");
    assert_eq!(
        got.last_qa,
        Some((
            "tell me about a hard outage".to_string(),
            "the time the etcd quorum was lost".to_string()
        ))
    );
    // Only the ONE complete transcript line survives; the truncated tail
    // is skipped, not panicked on.
    assert_eq!(got.last_lines.len(), 1);
    assert_eq!(got.last_lines[0], "sys: tell me about a hard outage");
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn session_journal_and_its_directory_are_owner_only_on_unix() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("sessions");
    // A directory left wide by an older version: independent of the process umask.
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let journal = Journal::open_in(&dir, 10, 1 << 20).unwrap();
    let file = journal.current_path().unwrap();
    journal.close();

    let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    let file_mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "other users must not list transcripts");
    assert_eq!(file_mode, 0o600, "a session journal holds the transcript");
}
