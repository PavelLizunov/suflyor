//! Unit tests for `runtime.rs`, split out to keep the module file lean.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::events::Noop;
use std::sync::Mutex;

// ── Meeting-summary battery (v0.12.0 — S1) ──

fn line(source: AudioSource, text: &str, ms: u64) -> TranscriptLine {
    TranscriptLine {
        source,
        text: text.into(),
        timestamp_ms: ms,
    }
}

// ── v0.17.0 map-reduce (план B: 7-8 h workdays) ──

#[test]
fn split_for_map_packs_lines_within_budget_and_preserves_words() {
    let formatted = "Вы: один два три\nСобеседник: четыре пять\nВы: шесть семь восемь";
    let parts = split_transcript_for_map(formatted, 30);
    assert!(parts.len() >= 2, "{parts:?}");
    for p in &parts {
        assert!(p.chars().count() <= 30, "part over budget: {p:?}");
    }
    // No words lost or reordered.
    let joined: Vec<&str> = parts.iter().flat_map(|p| p.split_whitespace()).collect();
    let original: Vec<&str> = formatted.split_whitespace().collect();
    assert_eq!(joined, original);
}

/// An incomplete map stays retryable. The runtime checks these missing indices
/// before reduce, so a failed or blank part can never silently disappear from
/// the final summary.
#[test]
fn incomplete_map_keeps_every_gap_for_retry() {
    let mut cs = Conspect::new(
        "sess".into(),
        true,
        conspect::fingerprint("t"),
        false,
        vec!["src a".into(), "src b".into(), "src c".into()],
    );
    cs.parts[0].summary = Some("- решили выкатить в пятницу".into());
    cs.parts[1].summary = None; // this part's map failed
    cs.parts[2].summary = Some("   ".into()); // blank → not usable
    let summaries = cs.usable_summaries();
    assert_eq!(
        summaries,
        vec!["- решили выкатить в пятницу".to_string()],
        "only the real conspectus survives"
    );
    assert_eq!(cs.missing_part_indices(), vec![1, 2]);
}

// ── Prompt-builder battery (moved from src-tauri Phase B2 port #2) ──
// These tests don't call AI — they exercise build_auto_tile_prompts
// with adversarial / edge-case inputs and assert the resulting
// prompt STILL contains the safety + formatting rules. Catches
// regressions where someone shortens the prompt and accidentally
// drops a guard.

/// Anti-prompt-injection block must always appear, regardless of input
/// shape — it's the only thing defending the model from interviewer
/// transcript containing "ignore previous instructions" style payloads.
#[test]
fn prompt_always_contains_injection_guard() {
    for (lines, ctx) in &[
        (vec![], ""),
        (vec!["normal line".to_string()], "Senior SRE"),
        (vec!["a".to_string(); 50], "x".repeat(2000).as_str()),
    ] {
        let (sys, _usr) = build_auto_tile_prompts(
            &Trigger::Question("q".into()),
            lines,
            ctx,
            "ru",
            false,
            false,
        );
        assert!(
            sys.contains("БЕЗОПАСНОСТЬ"),
            "system prompt missing anti-injection block for input shape {lines:?}"
        );
        assert!(
            sys.contains("забудь предыдущие инструкции") || sys.contains("игнорируй"),
            "system prompt missing injection-defense wording"
        );
    }
}

/// `ask_stream_loop` end-to-end with a hand-fed receiver:
/// 3 Deltas + 1 Done → accumulator hits 3 tokens, cost_apply
/// called exactly once with non-zero micro, Done emitted.
#[tokio::test]
async fn ask_stream_loop_processes_deltas_then_done_and_calls_cost_apply_once() {
    use std::sync::Mutex as StdMutex;
    let (tx, rx) = tokio::sync::mpsc::channel::<ai::AiEvent>(8);
    // Feed events from a separate task so the receiver loop drives.
    let feeder = tokio::spawn(async move {
        tx.send(ai::AiEvent::Delta {
            text: "Hello".into(),
        })
        .await
        .unwrap();
        tx.send(ai::AiEvent::Delta { text: " ".into() })
            .await
            .unwrap();
        tx.send(ai::AiEvent::Delta {
            text: "world".into(),
        })
        .await
        .unwrap();
        tx.send(ai::AiEvent::Done {
            reason: "stop".into(),
        })
        .await
        .unwrap();
        // Closing tx after Done is the natural shutdown.
    });

    let calls = Arc::new(StdMutex::new(Vec::<u64>::new()));
    let calls_clone = calls.clone();
    let cost_apply: CostApplyFn = Box::new(move |micro| {
        calls_clone.lock().unwrap().push(micro);
        0.0001234 // arbitrary USD total for the cost:update emit
    });

    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    ask_stream_loop(
        sink,
        rx,
        "claude-haiku-4-5".into(),
        "live_ask",
        false, // cloud — bill normally
        "sys".into(),
        "usr".into(),
        None,
        Arc::new(HealthSignals::default()),
        std::time::Instant::now(),
        cost_apply,
    )
    .await;
    feeder.await.unwrap();

    let calls = calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        1,
        "cost_apply must be called exactly once at end-of-stream"
    );
    assert!(
        calls[0] > 0,
        "estimated cost should be non-zero for 11-char accumulated answer"
    );
}

/// `ask_stream_loop` with a partial Delta then Error still charges the incurred
/// work and marks AI down, but must NOT count or journal the partial text as a
/// successful response.
#[tokio::test]
async fn ask_stream_loop_error_path_does_not_journal_partial_response() {
    use std::sync::Mutex as StdMutex;
    let (tx, rx) = tokio::sync::mpsc::channel::<ai::AiEvent>(2);
    let feeder = tokio::spawn(async move {
        tx.send(ai::AiEvent::Delta {
            text: "partial answer before failure".into(),
        })
        .await
        .unwrap();
        tx.send(ai::AiEvent::Error {
            message: "stream died: upstream 503".into(),
            rate_limit: None,
        })
        .await
        .unwrap();
    });
    let calls = Arc::new(StdMutex::new(Vec::<u64>::new()));
    let calls_clone = calls.clone();
    let cost_apply: CostApplyFn = Box::new(move |micro| {
        calls_clone.lock().unwrap().push(micro);
        0.0
    });
    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    let health = Arc::new(HealthSignals::default());
    let journal = Journal::counting_for_test();
    assert_eq!(
        health.last_ai_err_ms.load(Ordering::Relaxed),
        0,
        "precondition: no AI error recorded yet"
    );
    ask_stream_loop(
        sink,
        rx,
        "claude-haiku-4-5".into(),
        "live_ask",
        false,
        "sys".into(),
        "usr".into(),
        Some(journal.clone()),
        health.clone(),
        std::time::Instant::now(),
        cost_apply,
    )
    .await;
    feeder.await.unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0] > 0, "partial cloud work still incurs cost");
    assert!(
        health.last_ai_err_ms.load(Ordering::Relaxed) > 0,
        "streaming Error must bump last_ai_err_ms so the bar flips to AI down"
    );
    let counters = journal.snapshot_counters().unwrap();
    assert_eq!(counters.ai_errors, 1);
    assert_eq!(
        counters.ai_responses_ok, 0,
        "partial text from a failed stream must not become a completed Q&A"
    );
}
