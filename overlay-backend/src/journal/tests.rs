#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::recovery::*;
use super::writer::*;
use super::*;
use parking_lot::Mutex;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn unix_to_ymdhms_known_dates() {
    let (y, mo, d, h, mi, s) = unix_to_ymdhms(1_779_580_800);
    assert_eq!((y, mo, d, h, mi, s), (2026, 5, 24, 0, 0, 0));
    let (y, mo, d, _, _, _) = unix_to_ymdhms(946_684_800);
    assert_eq!((y, mo, d), (2000, 1, 1));
}

#[test]
fn format_msk_label_follows_ui_language() {
    for (ms, label) in [
        (1_779_580_800_000, "24.05.2026 03:00:00"),
        ((1_779_580_800 - 1800) * 1000, "24.05.2026 02:30:00"),
        (-5, "01.01.1970 03:00:00"),
    ] {
        assert_eq!(format_msk_label(ms, true), format!("{label} (МСК)"));
        assert_eq!(format_msk_label(ms, false), format!("{label} (MSK)"));
    }
}

#[test]
fn stamp_to_unix_secs_round_trips_chrono_like_stamp() {
    // Round-trip: unix → stamp text → unix.
    for secs in [946_684_800u64, 1_779_580_800, 1_780_000_000, 86_399] {
        let (y, mo, d, h, m, s) = unix_to_ymdhms(secs);
        let stamp = format!("{y:04}-{mo:02}-{d:02}_{h:02}-{m:02}-{s:02}_abc123");
        assert_eq!(stamp_to_unix_secs(&stamp), Some(secs), "stamp {stamp}");
    }
    // Malformed ids → None (caller falls back to the raw id).
    assert_eq!(stamp_to_unix_secs("session_12345"), None);
    assert_eq!(stamp_to_unix_secs("2026-13-01_10-00-00_x"), None);
    assert_eq!(stamp_to_unix_secs("short"), None);
}

#[test]
fn stamp_format_is_sortable() {
    let s = chrono_like_stamp();
    assert_eq!(s.len(), 19);
    assert!(s.chars().nth(4) == Some('-'));
    assert!(s.chars().nth(10) == Some('_'));
}

#[test]
fn event_serializes_with_kind_tag() {
    let ev = JournalEvent::TranscriptLine {
        unix_ms: 12345,
        source: "system",
        text: "hello",
        audio_ms: 0,
    };
    let s = serde_json::to_string(&ev).unwrap();
    assert!(s.contains(r#""kind":"transcript_line""#));
    assert!(s.contains(r#""text":"hello""#));
}

#[test]
fn new_session_survives_an_older_log_with_a_future_timestamp() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("sessions");
    std::fs::create_dir(&dir)?;
    let old = dir.join("previous.jsonl");
    let future = std::time::SystemTime::now() + Duration::from_secs(3600);
    std::fs::File::create(&old)?.set_modified(future)?;
    let journal = Journal::open_in(&dir, 1, 0)?;
    let live = journal.current_path().unwrap();
    journal.write(&JournalEvent::SessionStop { unix_ms: 42 });
    journal.shutdown(Duration::from_secs(2))?;
    assert!(live.exists(), "the newly opened transcript was deleted");
    assert!(std::fs::read_to_string(live)?.contains("session_stop"));
    assert!(!old.exists());
    Ok(())
}

#[test]
fn default_journal_write_is_noop() {
    // No file opened — write must not panic.
    let j = Journal::default();
    j.write(&JournalEvent::SessionStop { unix_ms: 0 });
    assert!(j.current_path().is_none());
}

// Exercise the production writer and shutdown path in a temporary directory.
#[test]
fn shutdown_drains_burst_and_terminal_stop_durably() {
    let root = tempfile::tempdir().unwrap();
    let j = Journal::open_in(root.path(), 1, 0).unwrap();
    let tmp = j.current_path().unwrap();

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
    assert_eq!(
        j.snapshot_counters().unwrap().transcript_mic,
        50,
        "durable counters reflect all 50 flushed lines"
    );
}

#[test]
fn shutdown_is_idempotent_and_rejects_later_writes() {
    let root = tempfile::tempdir().unwrap();
    let j = Journal::open_in(root.path(), 1, 0).unwrap();
    let tmp = j.current_path().unwrap();
    j.write(&JournalEvent::TranscriptLine {
        unix_ms: 1,
        source: "mic",
        text: "before",
        audio_ms: 1,
    });
    j.shutdown(Duration::from_secs(5)).unwrap();
    let durable = std::fs::read_to_string(&tmp).unwrap();
    assert_eq!(durable.lines().count(), 1, "the one pre-shutdown line");

    // Repeat shutdown after success → no-op Ok (never a false Err, never a
    // re-join hang).
    j.shutdown(Duration::from_secs(5))
        .expect("repeat shutdown after success is a no-op Ok");

    // A write after shutdown is rejected: the writer is closed and joined,
    // so it must NOT reach the file.
    assert_eq!(
        j.try_write(&JournalEvent::TranscriptLine {
            unix_ms: 2,
            source: "mic",
            text: "after",
            audio_ms: 2,
        }),
        Err(JournalWriteError::Closed)
    );
    let after = std::fs::read_to_string(&tmp).unwrap();
    assert_eq!(
        after, durable,
        "writes after shutdown must not mutate the journal"
    );
}

// ── Prune-old-sessions tests ──
// Manipulate `dir` directly rather than going via APPDATA so we don't
// pollute the real journal directory on the dev machine.

fn make_jsonl_file(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, "x").unwrap();
    p
}

fn isolated_sessions_dir() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    (root, sessions)
}

#[test]
fn prune_keeps_newest_n_files() {
    let (_root, tmp) = isolated_sessions_dir();

    // Create 10 .jsonl files with strictly increasing mtimes.
    for i in 0..10 {
        make_jsonl_file(&tmp, &format!("s_{i:02}.jsonl"));
        // sleep ≥ filesystem mtime resolution (NTFS = 100ns, fs cache ≥ 1ms)
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    let deleted = prune_old_sessions(&tmp, 3).unwrap();
    assert_eq!(deleted, 7, "should delete 7 of 10");

    let remaining: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .collect();
    assert_eq!(remaining.len(), 3, "exactly `keep` files left");
}

#[test]
fn prune_keep_larger_than_count_is_noop() {
    let (_root, tmp) = isolated_sessions_dir();
    for i in 0..3 {
        make_jsonl_file(&tmp, &format!("s_{i}.jsonl"));
    }
    let deleted = prune_old_sessions(&tmp, 100).unwrap();
    assert_eq!(deleted, 0, "nothing to prune when keep > count");
}

#[test]
fn prune_ignores_non_jsonl_files() {
    let (_root, tmp) = isolated_sessions_dir();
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
}

#[test]
fn prune_keep_zero_deletes_all_jsonl() {
    let (_root, tmp) = isolated_sessions_dir();
    for i in 0..4 {
        make_jsonl_file(&tmp, &format!("s_{i}.jsonl"));
    }
    let deleted = prune_old_sessions(&tmp, 0).unwrap();
    assert_eq!(deleted, 4);
}

#[test]
fn prune_empty_dir_returns_zero() {
    let (_root, tmp) = isolated_sessions_dir();
    let deleted = prune_old_sessions(&tmp, 10).unwrap();
    assert_eq!(deleted, 0);
}

#[test]
fn v015_unlimited_spelling_deletes_nothing() {
    // `open_new_session_with_limits(0, 0)` translates "keep all" to exactly
    // this call — it must NEVER delete (the raw prune's keep==0 means the
    // OPPOSITE, "delete all", so the translation is load-bearing).
    let (_root, tmp) = isolated_sessions_dir();
    for i in 0..5 {
        make_jsonl_file(&tmp, &format!("s_{i}.jsonl"));
    }
    let deleted = prune_old_sessions_with_size_cap(&tmp, usize::MAX, 0).unwrap();
    assert_eq!(deleted, 0, "unlimited count + disabled size cap = no-op");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 5);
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
fn size_cap_zero_disables_size_based_prune() {
    // max_bytes=0 should skip the size check entirely.
    let (_root, tmp) = isolated_sessions_dir();
    make_jsonl_files(&tmp, 5, 10_000); // 5 files × 10 KB = 50 KB
                                       // keep=10 (no count prune), max_bytes=0 (disabled) → 0 deleted.
    let deleted = prune_old_sessions_with_size_cap(&tmp, 10, 0).unwrap();
    assert_eq!(deleted, 0, "max_bytes=0 should disable size cap");
}

#[test]
fn size_cap_under_budget_no_op() {
    let (_root, tmp) = isolated_sessions_dir();
    make_jsonl_files(&tmp, 3, 1000); // 3 KB total
                                     // 10 KB cap, 3 KB used → no prune.
    let deleted = prune_old_sessions_with_size_cap(&tmp, 100, 10_000).unwrap();
    assert_eq!(deleted, 0);
}

#[test]
fn size_cap_evicts_oldest_first() {
    let (_root, tmp) = isolated_sessions_dir();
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
}

#[test]
fn size_cap_combines_with_count_prune() {
    let (_root, tmp) = isolated_sessions_dir();
    make_jsonl_files(&tmp, 6, 10_000); // 6 × 10 KB = 60 KB
                                       // keep=4 (count prune evicts 2), then 40 KB → cap 25 KB → evict 2 more.
                                       // Total deleted = 4 (2 by count, 2 by size).
    let deleted = prune_old_sessions_with_size_cap(&tmp, 4, 25_000).unwrap();
    assert_eq!(deleted, 4, "2 by count + 2 by size = 4 total");
    let remaining = std::fs::read_dir(&tmp).unwrap().count();
    assert_eq!(remaining, 2);
}

#[test]
fn size_cap_exactly_at_budget_no_op() {
    let (_root, tmp) = isolated_sessions_dir();
    make_jsonl_files(&tmp, 2, 10_000); // 20 KB total
                                       // 20 KB cap, 20 KB used — boundary case. Total > cap? `total > max_bytes`
                                       // check uses strict >. Equal → no prune.
    let deleted = prune_old_sessions_with_size_cap(&tmp, 100, 20_000).unwrap();
    assert_eq!(deleted, 0, "at-boundary total should NOT trigger prune");
}

// ── bump_counters: SessionSummary feeders ──

#[test]
fn bump_transcript_lines_per_source() {
    let mut c = SessionCounters::default();
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 0,
            source: "mic",
            text: "",
            audio_ms: 0,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 0,
            source: "system",
            text: "",
            audio_ms: 0,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 0,
            source: "mic",
            text: "",
            audio_ms: 0,
        },
    );
    assert_eq!(c.transcript_mic, 2);
    assert_eq!(c.transcript_system, 1);
}

#[test]
fn bump_transcript_unknown_source_ignored() {
    let mut c = SessionCounters::default();
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 0,
            source: "weird",
            text: "",
            audio_ms: 0,
        },
    );
    assert_eq!(c.transcript_mic, 0);
    assert_eq!(c.transcript_system, 0);
}

#[test]
fn bump_detector_decision_split_by_triggered() {
    let mut c = SessionCounters::default();
    bump_counters(
        &mut c,
        &JournalEvent::DetectorDecision {
            unix_ms: 0,
            text: "",
            triggered: true,
            trigger_kind: Some("question"),
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::DetectorDecision {
            unix_ms: 0,
            text: "",
            triggered: false,
            trigger_kind: None,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::DetectorDecision {
            unix_ms: 0,
            text: "",
            triggered: false,
            trigger_kind: None,
        },
    );
    assert_eq!(c.detector_triggered, 1);
    assert_eq!(c.detector_skipped, 2);
}

#[test]
fn bump_ai_response_accumulates_cost_microcents() {
    let mut c = SessionCounters::default();
    bump_counters(
        &mut c,
        &JournalEvent::AiResponse {
            unix_ms: 0,
            purpose: "live_ask",
            model: "haiku",
            latency_ms: 100,
            finish_reason: "stop",
            text: "",
            output_tokens_est: 0,
            cost_microcents: 12_345,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::AiResponse {
            unix_ms: 0,
            purpose: "auto_tile",
            model: "haiku",
            latency_ms: 200,
            finish_reason: "stop",
            text: "",
            output_tokens_est: 0,
            cost_microcents: 6_789,
        },
    );
    assert_eq!(c.ai_responses_ok, 2);
    assert_eq!(c.total_cost_microcents, 19_134);
}

#[test]
fn bump_ai_response_cost_saturates_no_panic() {
    let mut c = SessionCounters {
        total_cost_microcents: u64::MAX - 10,
        ..Default::default()
    };
    bump_counters(
        &mut c,
        &JournalEvent::AiResponse {
            unix_ms: 0,
            purpose: "x",
            model: "y",
            latency_ms: 0,
            finish_reason: "stop",
            text: "",
            output_tokens_est: 0,
            cost_microcents: 1_000_000,
        },
    );
    assert_eq!(
        c.total_cost_microcents,
        u64::MAX,
        "should saturate, not wrap"
    );
}

#[test]
fn bump_session_meta_events_do_not_count() {
    let mut c = SessionCounters::default();
    bump_counters(
        &mut c,
        &JournalEvent::SessionStart {
            unix_ms: 0,
            meeting_context_chars: 100,
            ai_model: "haiku",
            prep_model: "sonnet",
            stt_language: None,
            response_language: "ru",
            recovered_from_session_id: None,
        },
    );
    bump_counters(&mut c, &JournalEvent::SessionStop { unix_ms: 0 });
    bump_counters(
        &mut c,
        &JournalEvent::SessionSummary {
            unix_ms: 0,
            duration_ms: 0,
            transcript_lines: 0,
            transcript_mic: 0,
            transcript_system: 0,
            detector_triggered: 0,
            detector_skipped: 0,
            ai_requests_total: 0,
            ai_responses_ok: 0,
            ai_errors: 0,
            tiles_spawned: 0,
            rate_limited: 0,
            total_cost_microcents: 0,
        },
    );
    // Nothing should have incremented.
    assert_eq!(c.transcript_mic, 0);
    assert_eq!(c.ai_requests_total, 0);
}

#[test]
fn bump_full_event_mix_aggregates_correctly() {
    let mut c = SessionCounters::default();
    // Simulate a mini-session: 2 mic + 1 sys lines, 1 detected, 1 ai req, 1 ai resp, 1 tile, 1 error.
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 1,
            source: "mic",
            text: "a",
            audio_ms: 0,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 2,
            source: "mic",
            text: "b",
            audio_ms: 0,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::TranscriptLine {
            unix_ms: 3,
            source: "system",
            text: "c?",
            audio_ms: 0,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::DetectorDecision {
            unix_ms: 4,
            text: "c?",
            triggered: true,
            trigger_kind: Some("question"),
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::AiRequest {
            unix_ms: 5,
            purpose: "auto_tile",
            model: "haiku",
            system_prompt: "sys",
            user_prompt: "usr",
            attached_screenshot: false,
            input_tokens_est: 100,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::AiResponse {
            unix_ms: 6,
            purpose: "auto_tile",
            model: "haiku",
            latency_ms: 500,
            finish_reason: "stop",
            text: "answer",
            output_tokens_est: 50,
            cost_microcents: 500,
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::TileSpawn {
            unix_ms: 7,
            label: "tile-1",
            question: "c?",
            answer: "answer",
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::RateLimited {
            unix_ms: 8,
            what: "auto_tile",
            text: "skipped",
        },
    );
    bump_counters(
        &mut c,
        &JournalEvent::Error {
            unix_ms: 9,
            module: "auto_tile_ai",
            message: "timeout",
        },
    );
    assert_eq!(c.transcript_mic, 2);
    assert_eq!(c.transcript_system, 1);
    assert_eq!(c.detector_triggered, 1);
    assert_eq!(c.ai_requests_total, 1);
    assert_eq!(c.ai_responses_ok, 1);
    assert_eq!(c.tiles_spawned, 1);
    assert_eq!(c.rate_limited, 1);
    assert_eq!(c.ai_errors, 1);
    assert_eq!(c.total_cost_microcents, 500);
}

#[test]
fn snapshot_counters_returns_independent_clone() {
    let journal = Journal::counting_for_test();
    let line = JournalEvent::TranscriptLine {
        unix_ms: 0,
        source: "mic",
        text: "",
        audio_ms: 0,
    };
    journal.write(&line);
    let snap = journal.snapshot_counters().unwrap();
    journal.write(&line);
    assert_eq!(snap.transcript_mic, 1);
    assert_eq!(journal.snapshot_counters().unwrap().transcript_mic, 2);
}

#[test]
fn session_summary_serializes_with_kind_tag() {
    let ev = JournalEvent::SessionSummary {
        unix_ms: 1000,
        duration_ms: 5000,
        transcript_lines: 10,
        transcript_mic: 4,
        transcript_system: 6,
        detector_triggered: 2,
        detector_skipped: 8,
        ai_requests_total: 2,
        ai_responses_ok: 2,
        ai_errors: 0,
        tiles_spawned: 2,
        rate_limited: 0,
        total_cost_microcents: 12_500,
    };
    let s = serde_json::to_string(&ev).unwrap();
    assert!(s.contains(r#""kind":"session_summary""#));
    assert!(s.contains(r#""total_cost_microcents":12500"#));
    assert!(s.contains(r#""duration_ms":5000"#));
}

// ── Deliverable B: recovered_from_session_id back-compat ──

#[test]
fn session_start_normal_serializes_without_recovery_field() {
    // A cold start (recovered_from_session_id = None) must serialize
    // byte-for-byte as before: the key is SKIPPED, so an old reader sees
    // the exact same shape it always did.
    let ev = JournalEvent::SessionStart {
        unix_ms: 1700,
        meeting_context_chars: 42,
        ai_model: "haiku",
        prep_model: "sonnet",
        stt_language: Some("ru"),
        response_language: "ru",
        recovered_from_session_id: None,
    };
    let s = serde_json::to_string(&ev).unwrap();
    assert!(s.contains(r#""kind":"session_start""#));
    assert!(
        !s.contains("recovered_from_session_id"),
        "None must be skipped so a normal start is unchanged: {s}"
    );
}

#[test]
fn session_start_recovered_serializes_with_recovery_field() {
    let ev = JournalEvent::SessionStart {
        unix_ms: 1700,
        meeting_context_chars: 42,
        ai_model: "haiku",
        prep_model: "sonnet",
        stt_language: None,
        response_language: "ru",
        recovered_from_session_id: Some("2026-06-02_15-30-12_abc123"),
    };
    let s = serde_json::to_string(&ev).unwrap();
    assert!(s.contains(r#""recovered_from_session_id":"2026-06-02_15-30-12_abc123""#));
}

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
fn graceful_stop_returns_none() {
    let dir = fresh_dir("graceful");
    write_jsonl(
        &dir,
        "s.jsonl",
        &[
            start_line(60_000),
            transcript_line("system", "hello"),
            r#"{"kind":"session_stop","unix_ms":2}"#.to_string(),
        ],
    );
    assert!(find_unfinished_session(&dir).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn graceful_summary_returns_none() {
    // A terminal SessionSummary also marks a clean close (it's emitted
    // just before SessionStop on the graceful path).
    let dir = fresh_dir("summary");
    write_jsonl(
            &dir,
            "s.jsonl",
            &[
                start_line(60_000),
                transcript_line("mic", "hi"),
                r#"{"kind":"session_summary","unix_ms":2,"duration_ms":1,"transcript_lines":1,"transcript_mic":1,"transcript_system":0,"detector_triggered":0,"detector_skipped":0,"ai_requests_total":0,"ai_responses_ok":0,"ai_errors":0,"tiles_spawned":0,"rate_limited":0,"total_cost_microcents":0}"#.to_string(),
            ],
        );
    assert!(find_unfinished_session(&dir).is_none());
    std::fs::remove_dir_all(&dir).ok();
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

#[test]
fn stale_unfinished_returns_none() {
    // Unfinished, but the start is older than the 12h cutoff → no nag.
    let dir = fresh_dir("stale");
    write_jsonl(
        &dir,
        "old.jsonl",
        &[
            start_line(RECOVERY_MAX_AGE_MS + 60_000),
            transcript_line("system", "ancient line"),
        ],
    );
    assert!(find_unfinished_session(&dir).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn empty_dir_returns_none() {
    let dir = fresh_dir("empty");
    assert!(find_unfinished_session(&dir).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_dir_returns_none_no_panic() {
    let dir = std::env::temp_dir().join(format!("overlay-recover-missing-{}", now_unix_ms()));
    // Deliberately do NOT create it.
    assert!(find_unfinished_session(&dir).is_none());
}

#[test]
fn only_start_no_lines_returns_some_with_empty_context() {
    // A crash right after start: unfinished, recent, but no transcript /
    // Q&A yet. Sensible result: Some with empty last_lines + None last_qa.
    let dir = fresh_dir("startonly");
    write_jsonl(&dir, "s.jsonl", &[start_line(5_000)]);
    let got = find_unfinished_session(&dir).expect("start-only is still unfinished");
    assert!(got.last_lines.is_empty());
    assert_eq!(got.last_qa, None);
    assert_eq!(got.summary, None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn no_start_at_all_returns_none() {
    // A file with lines but no SessionStart is not a recoverable session.
    let dir = fresh_dir("nostart");
    write_jsonl(
        &dir,
        "s.jsonl",
        &[transcript_line("system", "orphan line without a start")],
    );
    assert!(find_unfinished_session(&dir).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn newest_file_is_chosen() {
    // Two journals: an OLDER crashed one and a NEWER cleanly-stopped one.
    // Only the NEWEST is inspected → clean stop → None (we must NOT fall
    // back to the older crashed file).
    let dir = fresh_dir("newest");
    write_jsonl(
        &dir,
        "old_crash.jsonl",
        &[start_line(120_000), transcript_line("system", "old crash")],
    );
    std::thread::sleep(std::time::Duration::from_millis(25));
    write_jsonl(
        &dir,
        "new_clean.jsonl",
        &[
            start_line(60_000),
            transcript_line("system", "new clean"),
            r#"{"kind":"session_stop","unix_ms":2}"#.to_string(),
        ],
    );
    assert!(
        find_unfinished_session(&dir).is_none(),
        "newest is clean; must not recover the older crashed file"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn last_qa_uses_the_most_recent_pair() {
    // Two completed Q&As; last_qa must reflect the SECOND one.
    let dir = fresh_dir("lastqa");
    write_jsonl(
        &dir,
        "s.jsonl",
        &[
            start_line(30_000),
            ai_request_line("first question"),
            ai_response_line("first answer"),
            ai_request_line("second question"),
            ai_response_line("second answer"),
        ],
    );
    let got = find_unfinished_session(&dir).expect("unfinished");
    assert_eq!(
        got.last_qa,
        Some(("second question".to_string(), "second answer".to_string()))
    );
    std::fs::remove_dir_all(&dir).ok();
}

fn indexed_pairs(path: &Path) -> Vec<(String, String)> {
    let mut store = crate::persistence::Store::open_in_memory().unwrap();
    let session = crate::persistence::index_journal_file(&mut store, path)
        .unwrap()
        .unwrap();
    store
        .session_ai_turns(&session.id)
        .unwrap()
        .into_iter()
        .map(|turn| (turn.question, turn.answer))
        .collect()
}

#[test]
fn overlapping_requests_recover_and_index_by_request_id() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open_in(dir.path(), 1, 0).unwrap();
    let path = journal.current_path().unwrap();
    journal.write(&JournalEvent::SessionStart {
        unix_ms: now_unix_ms(),
        meeting_context_chars: 0,
        ai_model: "m",
        prep_model: "m",
        stt_language: None,
        response_language: "ru",
        recovered_from_session_id: None,
    });
    let a = journal.clone().for_ai_request();
    let b = journal.clone().for_ai_request();
    for (handle, question) in [(&a, "A"), (&b, "B")] {
        handle.write(&JournalEvent::AiRequest {
            unix_ms: 1,
            purpose: "auto_tile",
            model: "m",
            system_prompt: "",
            user_prompt: question,
            attached_screenshot: false,
            input_tokens_est: 1,
        });
    }
    for (handle, answer) in [(&b, "second"), (&a, "first")] {
        handle.write(&JournalEvent::AiResponse {
            unix_ms: 2,
            purpose: "auto_tile",
            model: "m",
            latency_ms: 1,
            finish_reason: "stop",
            text: answer,
            output_tokens_est: 1,
            cost_microcents: 1,
        });
    }
    journal.shutdown(Duration::from_secs(5)).unwrap();
    let first = ("A".to_string(), "first".to_string());
    assert_eq!(
        parse_unfinished(&path).unwrap().last_qa,
        Some(first.clone())
    );
    assert_eq!(indexed_pairs(&path), [first, ("B".into(), "second".into())]);
}

#[test]
fn old_journals_pair_by_purpose_and_never_guess_ambiguous_answers() {
    let dir = tempfile::tempdir().unwrap();
    let first = ("A".to_string(), "first".to_string());
    let mut events = [
        r#"{"kind":"session_start"}"#.to_owned(),
        start_line(0),
        ai_request_line("A"),
        ai_request_line("B").replace("auto_tile", "live_ask"),
        ai_response_line("first"),
    ];
    let path = write_jsonl(dir.path(), "session.jsonl", &events);
    assert_eq!(
        parse_unfinished(&path).unwrap().last_qa,
        Some(first.clone())
    );
    assert_eq!(indexed_pairs(&path), [first, ("B".into(), String::new())]);
    events[3] = ai_request_line("B");
    write_jsonl(dir.path(), "session.jsonl", &events);
    assert_eq!(parse_unfinished(&path).unwrap().last_qa, None);
    let pairs = indexed_pairs(&path);
    assert_eq!(pairs.len(), 3);
    assert!(pairs.iter().all(|(q, a)| q.is_empty() || a.is_empty()));
    assert_eq!(pairs[2].1, "first");
}

#[test]
fn responses_without_a_purpose_need_one_unambiguous_legacy_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut events = vec![
        start_line(0),
        ai_request_line("A"),
        r#"{"kind":"ai_response","text":"first"}"#.to_owned(),
    ];
    let path = write_jsonl(dir.path(), "session.jsonl", &events);
    let pair = ("A".to_string(), "first".to_string());
    assert_eq!(parse_unfinished(&path).unwrap().last_qa, Some(pair.clone()));
    assert_eq!(indexed_pairs(&path), [pair]);
    events.insert(2, ai_request_line("B").replace("auto_tile", "live_ask"));
    events.push(ai_response_line("second"));
    write_jsonl(dir.path(), "session.jsonl", &events);
    assert_eq!(parse_unfinished(&path).unwrap().last_qa, None);
    let pairs = indexed_pairs(&path);
    assert_eq!(pairs.len(), 4);
    assert!(pairs.iter().all(|(q, a)| q.is_empty() || a.is_empty()));
}

#[test]
fn torn_utf8_tail_does_not_hide_valid_recovery_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let mut content =
        format!("{}\n{}\n", start_line(0), transcript_line("mic", "готово")).into_bytes();
    content.extend_from_slice(b"{\"kind\":\"transcript_line\",\"text\":\"\xd0");
    std::fs::write(&path, content).unwrap();
    assert_eq!(parse_unfinished(&path).unwrap().last_lines, ["mic: готово"]);
}

#[test]
fn last_lines_capped_at_recovery_limit() {
    let dir = fresh_dir("cap");
    let mut lines = vec![start_line(30_000)];
    for i in 0..(RECOVERY_LAST_LINES + 5) {
        lines.push(transcript_line("system", &format!("line {i}")));
    }
    write_jsonl(&dir, "s.jsonl", &lines);
    let got = find_unfinished_session(&dir).expect("unfinished");
    assert_eq!(got.last_lines.len(), RECOVERY_LAST_LINES);
    // Oldest evicted: first surviving line is "line 5".
    assert_eq!(got.last_lines[0], "sys: line 5");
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

struct GatedSink {
    gate: Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)>,
    entered: Arc<std::sync::atomic::AtomicBool>,
    written: Arc<parking_lot::Mutex<Vec<u8>>>,
}

impl std::io::Write for GatedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.entered
            .store(true, std::sync::atomic::Ordering::Release);
        let mut released = self.gate.0.lock();
        while !*released {
            self.gate.1.wait(&mut released);
        }
        self.written.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct GatedJournalHarness {
    journal: Journal,
    gate: Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)>,
    entered: Arc<std::sync::atomic::AtomicBool>,
    written: Arc<parking_lot::Mutex<Vec<u8>>>,
}

fn open_gated_journal(max_events: usize, max_bytes: usize) -> GatedJournalHarness {
    let gate = Arc::new((parking_lot::Mutex::new(false), parking_lot::Condvar::new()));
    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let written = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink = GatedSink {
        gate: gate.clone(),
        entered: entered.clone(),
        written: written.clone(),
    };
    let counters = Arc::new(Mutex::new(SessionCounters::default()));
    let queue = BoundedQueue::new(max_events, max_bytes);
    let join = spawn_writer(queue.clone(), sink, counters.clone()).unwrap();
    let journal = Journal {
        request_id: None,
        path: None,
        counters: Some(counters),
        writer: Some(Arc::new(Mutex::new(WriterState {
            queue: Some(queue),
            capture_tx: None,
            join: Some(join),
            shutdown: None,
        }))),
    };
    GatedJournalHarness {
        journal,
        gate,
        entered,
        written,
    }
}

#[test]
fn bounded_queue_enforces_event_limit_honest_counters_and_dedicated_shutdown() {
    let GatedJournalHarness {
        journal: j,
        gate,
        entered,
        written,
    } = open_gated_journal(3, 1024 * 1024);

    // First write enters the blocked sink (stalling the writer thread).
    j.try_write(&JournalEvent::TranscriptLine {
        unix_ms: 1,
        source: "mic",
        text: "first",
        audio_ms: 1,
    })
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !entered.load(std::sync::atomic::Ordering::Acquire)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(entered.load(std::sync::atomic::Ordering::Acquire));

    // Fill the bounded queue to capacity (3 events).
    for i in 0..3u64 {
        j.try_write(&JournalEvent::TranscriptLine {
            unix_ms: u128::from(i + 2),
            source: "mic",
            text: "queued",
            audio_ms: i,
        })
        .unwrap();
    }
    // Unflushed events must NOT yet advance durable counters.
    assert_eq!(j.snapshot_counters().unwrap().transcript_mic, 0);

    // 4th queued event hits the event cap and records an explicit unsaved entry.
    let overflow = j.try_write(&JournalEvent::TranscriptLine {
        unix_ms: 99,
        source: "mic",
        text: "overflow",
        audio_ms: 99,
    });
    assert!(matches!(overflow, Err(JournalWriteError::QueueFull { .. })));
    let st = j.status();
    assert_eq!(st.queued_events, 3);
    assert_eq!(st.unsaved_events, 1);
    assert!(st.has_unsaved());

    // Dedicated shutdown wakes the writer even while the queue is 100% full.
    let gate_release = gate.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        *gate_release.0.lock() = true;
        gate_release.1.notify_all();
    });

    let err = j
        .shutdown(Duration::from_secs(3))
        .expect_err("shutdown must not claim success when an event was unsaved");
    assert!(
        err.to_string().contains("1 unsaved event"),
        "unexpected shutdown error: {err}"
    );
    // The 4 accepted events (1 in-flight + 3 queued) reached disk & counters.
    let text = String::from_utf8(written.lock().clone()).unwrap();
    assert_eq!(text.lines().count(), 4);
    assert_eq!(j.snapshot_counters().unwrap().transcript_mic, 4);
}

#[test]
fn bounded_queue_enforces_byte_limit_and_rejects_oversized_event() {
    let GatedJournalHarness {
        journal: j,
        gate,
        entered,
        ..
    } = open_gated_journal(100, 200);
    j.try_write(&JournalEvent::TranscriptLine {
        unix_ms: 1,
        source: "mic",
        text: "hold",
        audio_ms: 1,
    })
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !entered.load(std::sync::atomic::Ordering::Acquire)
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }

    let huge = "x".repeat(300);
    assert!(matches!(
        j.try_write(&JournalEvent::TranscriptLine {
            unix_ms: 2,
            source: "mic",
            text: &huge,
            audio_ms: 2,
        }),
        Err(JournalWriteError::EventTooLarge { .. })
    ));

    let chunk = "a".repeat(80);
    j.try_write(&JournalEvent::TranscriptLine {
        unix_ms: 3,
        source: "mic",
        text: &chunk,
        audio_ms: 3,
    })
    .unwrap();
    // Second 80-char JSON line exceeds the 200-byte queue cap.
    assert!(matches!(
        j.try_write(&JournalEvent::TranscriptLine {
            unix_ms: 4,
            source: "mic",
            text: &chunk,
            audio_ms: 4,
        }),
        Err(JournalWriteError::QueueFull { .. })
    ));

    *gate.0.lock() = true;
    gate.1.notify_all();
    assert!(j.shutdown(Duration::from_secs(3)).is_err());
}

#[tokio::test]
async fn write_async_applies_backpressure_and_times_out_explicitly() {
    let GatedJournalHarness {
        journal: j,
        gate,
        entered,
        written,
    } = open_gated_journal(1, 1024 * 1024);
    j.try_write(&JournalEvent::TranscriptLine {
        unix_ms: 1,
        source: "mic",
        text: "first",
        audio_ms: 1,
    })
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !entered.load(std::sync::atomic::Ordering::Acquire)
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Fill the 1-slot queue.
    j.try_write(&JournalEvent::TranscriptLine {
        unix_ms: 2,
        source: "mic",
        text: "second",
        audio_ms: 2,
    })
    .unwrap();

    // Timeout case while stalled.
    let timed_out = j
        .write_async(
            &JournalEvent::TranscriptLine {
                unix_ms: 3,
                source: "mic",
                text: "timed-out",
                audio_ms: 3,
            },
            Duration::from_millis(30),
        )
        .await;
    assert!(matches!(
        timed_out,
        Err(JournalWriteError::QueueFull { .. })
    ));
    assert_eq!(j.status().unsaved_events, 1);

    // Backpressure success once disk catches up.
    let gate_release = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        *gate_release.0.lock() = true;
        gate_release.1.notify_all();
    });
    j.write_async(
        &JournalEvent::TranscriptLine {
            unix_ms: 4,
            source: "mic",
            text: "recovered",
            audio_ms: 4,
        },
        Duration::from_secs(2),
    )
    .await
    .expect("write_async should succeed once space frees up");
    j.flush(Duration::from_secs(2)).unwrap();
    let text = String::from_utf8(written.lock().clone()).unwrap();
    assert_eq!(text.lines().count(), 3);
    assert!(text.contains("recovered"));
    let _ = j.shutdown(Duration::from_secs(2));
}

#[test]
fn recovery_streams_journals_larger_than_16_mib_both_unfinished_and_completed() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let big_unfinished = dir.path().join("big_unfinished.jsonl");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&big_unfinished).unwrap());
        writeln!(f, "{}", start_line(30_000)).unwrap();
        let pad = "a".repeat(2000);
        // ~17 MiB (> old 16 MiB bailout).
        for i in 0..8600 {
            writeln!(
                f,
                r#"{{"kind":"transcript_line","unix_ms":{},"source":"system","text":"{} line {i}"}}"#,
                i, pad
            )
            .unwrap();
        }
        writeln!(f, "{}", ai_request_line("final question")).unwrap();
        writeln!(f, "{}", ai_response_line("final answer")).unwrap();
        f.flush().unwrap();
    }
    assert!(std::fs::metadata(&big_unfinished).unwrap().len() > 16 * 1024 * 1024);

    let got = parse_unfinished(&big_unfinished)
        .expect("unfinished journal > 16 MiB must still be recovered");
    assert_eq!(got.session_id, "big_unfinished");
    assert_eq!(got.last_lines.len(), RECOVERY_LAST_LINES);
    assert!(got.last_lines.last().unwrap().ends_with("line 8599"));
    assert_eq!(
        got.last_qa,
        Some(("final question".to_string(), "final answer".to_string()))
    );

    // Appending SessionStop marks the > 16 MiB journal completed → None.
    {
        let mut f = OpenOptions::new()
            .append(true)
            .open(&big_unfinished)
            .unwrap();
        writeln!(f, r#"{{"kind":"session_stop","unix_ms":1}}"#).unwrap();
    }
    assert!(
        parse_unfinished(&big_unfinished).is_none(),
        "completed journal > 16 MiB must NOT trigger recovery"
    );
}
