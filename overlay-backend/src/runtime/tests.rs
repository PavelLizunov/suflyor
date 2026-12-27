//! Unit tests for `runtime.rs`, split out to keep the module file lean.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::events::Noop;
use crate::journal::WriterCmd;
use std::sync::Mutex;

/// Config::default() is empty. Config::defaults() supplies a network URL,
/// so verify both production routes before any request test starts.
fn hermetic_empty_config() -> crate::config::SharedConfig {
    let cfg = crate::config::Config::default();
    for prep in [false, true] {
        let endpoint = cfg.ai_endpoint(prep);
        assert!(endpoint.base_url.is_empty());
        assert!(endpoint.bearer.is_empty());
        assert!(!endpoint.is_local);
        assert_eq!(endpoint.protocol, ai::AiProtocol::OpenAiCompatible);
    }
    Arc::new(parking_lot::RwLock::new(cfg))
}

#[derive(Default)]
struct CapturedTile {
    tile: Mutex<Option<TileSpec>>,
    cap_blocking: Mutex<Option<bool>>,
}

impl RuntimeEvents for CapturedTile {
    fn emit(&self, channel: &str, payload: serde_json::Value) {
        if channel == "cost:cap-hit" {
            *self.cap_blocking.lock().unwrap() = payload["blocking"].as_bool();
        }
    }

    fn spawn_tile_full(
        &self,
        spec: TileSpec,
        _monitor: MonitorHint,
        _stealth: bool,
        _kind: TileKind,
    ) -> Result<String, String> {
        self.tile.lock().unwrap().replace(spec);
        Ok("captured".into())
    }
}

#[tokio::test]
async fn debrief_failure_shows_a_generic_notice() {
    let cfg = hermetic_empty_config();
    let captured = Arc::new(CapturedTile::default());
    let transcript = vec![line(AudioSource::Mic, "test utterance", 0)];
    run_post_meeting_debrief(captured.clone(), cfg, transcript, String::new()).await;
    let tile = captured.tile.lock().unwrap().clone().unwrap();
    assert_eq!(tile.source, "debrief");
    assert!(!tile.answer.is_empty());
    assert!(!tile.answer.contains("test utterance"));
}

// ── Meeting-summary battery (v0.12.0 — S1) ──

fn line(source: AudioSource, text: &str, ms: u64) -> TranscriptLine {
    TranscriptLine {
        source,
        text: text.into(),
        timestamp_ms: ms,
    }
}

#[test]
fn summary_seed_preserves_full_input_for_exact_token_routing() {
    let big: Vec<TranscriptLine> = (0..80)
        .map(|i| {
            line(
                AudioSource::System,
                &format!("реплика {i} {}", "слово ".repeat(40)),
                i,
            )
        })
        .collect();
    let seed = build_summary_seed(&big, true, true, None);
    let sys = match &seed[0].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    let usr = match &seed[1].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert!(!sys.contains("усечён"));
    assert!(!usr.contains("пропущена"));
    assert!(usr.contains("реплика 0"));
    assert!(usr.contains("реплика 79"));
}

#[test]
fn summary_gate_requires_two_lines() {
    assert!(summary_gate(&[]).is_err());
    assert!(summary_gate(&[line(AudioSource::Mic, "привет", 0)]).is_err());
    assert!(summary_gate(&[
        line(AudioSource::Mic, "привет", 0),
        line(AudioSource::System, "здравствуйте", 1),
    ])
    .is_ok());
}

#[test]
fn summary_format_labels_channels_ru_en() {
    let t = vec![
        line(AudioSource::Mic, " моя реплика ", 0),
        line(AudioSource::System, "их реплика", 1),
        line(AudioSource::Mic, "   ", 2), // whitespace-only — dropped
    ];
    assert_eq!(
        format_transcript_for_summary(&t, true),
        "Вы: моя реплика\nСобеседник: их реплика"
    );
    assert_eq!(
        format_transcript_for_summary(&t, false),
        "You: моя реплика\nInterlocutor: их реплика"
    );
}

#[test]
fn summary_truncate_passes_under_budget_unchanged() {
    let text = "Вы: раз\nСобеседник: два";
    let (out, truncated) = truncate_transcript_middle(text, 1_000, true);
    assert_eq!(out, text);
    assert!(!truncated);
}

#[test]
fn summary_truncate_keeps_head_tail_and_marker() {
    // 20 lines × 10 chars (incl. newline cost) — budget 100 keeps
    // ~3 head lines + ~6 tail lines, drops the middle.
    let lines: Vec<String> = (0..20).map(|i| format!("Вы: ст{i:03}")).collect();
    let text = lines.join("\n");
    let (out, truncated) = truncate_transcript_middle(&text, 100, true);
    assert!(truncated);
    assert!(out.contains("пропущена"), "marker missing: {out}");
    assert!(out.starts_with("Вы: ст000"), "head must survive: {out}");
    assert!(out.ends_with("Вы: ст019"), "tail must survive: {out}");
    assert!(!out.contains("ст010"), "middle must be dropped: {out}");
}

#[test]
fn summary_truncate_handles_single_giant_line() {
    // No newlines at all — line-based cut degenerates; the char-slice
    // fallback must still deliver head + marker + tail.
    let text = "а".repeat(500);
    let (out, truncated) = truncate_transcript_middle(&text, 90, true);
    assert!(truncated);
    assert!(out.contains("пропущена"));
    assert!(out.starts_with(&"а".repeat(30)));
    assert!(out.ends_with(&"а".repeat(60)));
    assert!(out.chars().count() < 500);
}

#[test]
fn summary_prompt_has_sections_and_honesty_rules_ru_en() {
    let ru = summary_system_prompt(true, false);
    for s in [
        "Участники",
        "О чём говорили",
        "Решения",
        "Задачи",
        "Договорённости",
    ] {
        assert!(ru.contains(s), "ru prompt missing section {s}");
    }
    assert!(ru.contains("НЕ выдумывай"));
    assert!(ru.contains("(неточно)"));
    assert!(ru.contains("НЕСКОЛЬКО"));
    assert!(!ru.contains("усечён"));
    assert!(summary_system_prompt(true, true).contains("усечён"));

    let en = summary_system_prompt(false, false);
    for s in [
        "Participants",
        "Topics discussed",
        "Decisions",
        "Action items",
        "Agreements",
    ] {
        assert!(en.contains(s), "en prompt missing section {s}");
    }
    assert!(en.contains("do NOT invent"));
    assert!(en.contains("(uncertain)"));
    assert!(!en.contains("cut in the middle"));
    assert!(summary_system_prompt(false, true).contains("cut in the middle"));
}

#[test]
fn summary_seed_is_system_plus_user_with_transcript() {
    let t = vec![
        line(AudioSource::Mic, "обсудим план", 0),
        line(AudioSource::System, "давай, я записываю", 1),
    ];
    let seed = build_summary_seed(&t, true, false, None);
    assert_eq!(seed.len(), 2, "seed must be exactly [system, user]");
    assert_eq!(seed[0].role, "system");
    assert_eq!(seed[1].role, "user");
    // System carries the recap instructions…
    let sys = match &seed[0].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert!(sys.contains("Участники"));
    // …and the user turn is the channel-labelled transcript (NOT a title),
    // so a 1-user-turn regenerate re-asks THIS and rebuilds the summary.
    let usr = match &seed[1].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert_eq!(usr, "Вы: обсудим план\nСобеседник: давай, я записываю");
}

#[test]
fn summary_seed_without_memory_preserves_the_exact_base_prompt() {
    let t = vec![
        line(AudioSource::Mic, "коротко", 0),
        line(AudioSource::System, "ок", 1),
    ];
    let seed = build_summary_seed(&t, true, true, None);
    let sys = match &seed[0].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert!(!sys.contains("усечён"));
    assert_eq!(sys, summary_system_prompt(true, false));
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

#[test]
fn split_for_map_word_wraps_one_giant_line() {
    // The re-Summary transcript is ONE giant line per channel — exactly
    // план B's case. A single line over budget must word-wrap, not become
    // one oversized part.
    let giant = format!("Вы: {}", "слово ".repeat(200).trim_end());
    let parts = split_transcript_for_map(&giant, 100);
    assert!(parts.len() > 5, "{}", parts.len());
    for p in &parts {
        assert!(p.chars().count() <= 100, "part over budget");
    }
    let joined: Vec<&str> = parts.iter().flat_map(|p| p.split_whitespace()).collect();
    let original: Vec<&str> = giant.split_whitespace().collect();
    assert_eq!(joined, original);
}

#[test]
fn reduce_seed_preserves_every_conspectus_for_hierarchical_routing() {
    let partials: Vec<String> = (0..12)
        .map(|i| format!("- факт {i} {}", "x".repeat(2800)))
        .collect();
    let seed = build_summary_reduce_seed(&partials, true, true, None);
    let usr = match &seed[1].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert!(usr.contains("факт 0"));
    assert!(usr.contains("факт 11"));
    assert!(!usr.contains("пропущена"));
    let sys = match &seed[0].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert!(!sys.contains("усечён"));
}

#[test]
fn summary_route_keeps_mlx_separate_from_the_saved_llama_profile() {
    let mut cfg = crate::config::Config {
        ai_provider: "mlx".into(),
        ai_local_ownership: crate::config::LocalServerOwnership::Managed,
        ai_local_base_url: "http://127.0.0.1:8080/v1".into(),
        ai_mlx_model: crate::mlx_install::DEFAULT_TEXT_MODEL.into(),
        ..Default::default()
    };
    let route = SummaryRoute::from_config(&cfg);
    assert!(route.managed.is_none());
    assert!(ai::control::is_managed_mlx_endpoint(&route.endpoint));
    cfg.ai_provider = "local".into();
    assert!(SummaryRoute::from_config(&cfg).managed.is_some());
    cfg.ai_local_ownership = crate::config::LocalServerOwnership::External;
    assert!(SummaryRoute::from_config(&cfg).managed.is_none());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn summary_route_keeps_the_selected_codex_effort() {
    let mut cfg = crate::config::Config {
        ai_provider: "codex".into(),
        codex_reasoning_effort: "high".into(),
        ..Default::default()
    };
    let route = SummaryRoute::from_config(&cfg);
    cfg.codex_reasoning_effort.clear();
    assert_eq!(route.endpoint.protocol, ai::AiProtocol::CodexSubscription);
    assert_eq!(route.endpoint.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(
        SummaryRoute::from_config(&cfg).endpoint.reasoning_effort,
        None
    );
}

#[tokio::test]
async fn retry_replans_a_saved_single_pass_and_preserves_mapped_parts() {
    let endpoint = hermetic_empty_config().read().ai_endpoint(true);
    let input = "one two three four\n".repeat(2_000);
    let mut saved = Conspect::new(String::new(), false, 42, true, vec![input.clone()]);
    assert!(
        plan_direct_summary(&mut saved, &input, None, &endpoint, None)
            .await
            .is_none()
    );
    assert!(!saved.single_pass);
    assert_eq!(saved.fingerprint, 42);
    assert!(saved.parts.len() > 1);
    assert!(ensure_map_parts_fit(&mut saved, &endpoint, None).await);
    let sources = saved
        .parts
        .iter()
        .map(|part| part.source.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(sources.split_whitespace().eq(input.split_whitespace()));
    for i in 0..saved.parts.len() {
        assert!(
            summary_request_fits(
                &endpoint,
                &map_messages(&saved, i),
                SUMMARY_PARTIAL_MAX_TOKENS,
                None
            )
            .await
        );
    }
    saved.parts[0].source = input;
    saved.parts[0].summary = Some("keep".into());
    assert!(ensure_map_parts_fit(&mut saved, &endpoint, None).await);
    assert_eq!(saved.parts[0].summary.as_deref(), Some("keep"));
    let mut short = Conspect::new(String::new(), false, 43, true, vec!["short".into()]);
    let messages = plan_direct_summary(&mut short, "short", None, &endpoint, None)
        .await
        .unwrap();
    assert!(short.single_pass);
    assert!(matches!(&messages[1].content, ai::MessageContent::Text(s) if s == "short"));
}

#[test]
fn monitor_selection_preserves_the_configured_name() {
    assert_eq!(monitor_hint_from(None), MonitorHint::Auto);
    assert_eq!(monitor_hint_from(Some("")), MonitorHint::Auto);
    for name in ["  ", "screen-2"] {
        assert_eq!(
            monitor_hint_from(Some(name)),
            MonitorHint::Named(name.into())
        );
    }
}

#[test]
fn exact_context_budget_keeps_the_required_reserve() {
    assert!(prompt_fits_context(30_976, 1_536, 32_768));
    assert!(!prompt_fits_context(30_977, 1_536, 32_768));
}

#[test]
fn exact_budget_resplit_keeps_technical_identifiers_whole() {
    let source = "alpha beta kubectl --context=prod-cluster rollout status omega";
    let (left, right) = split_map_source(source).expect("source can split");
    assert_eq!(format!("{left}{right}"), source);
    assert!(left.contains("--context=prod-cluster") || right.contains("--context=prod-cluster"));
}

#[test]
fn reduce_seed_carries_rules_part_headers_and_memory_ref() {
    let partials = vec!["- тема А".to_string(), "- тема Б".to_string()];
    let seed = build_summary_reduce_seed(&partials, true, false, Some("- Альфа — CRM"));
    assert_eq!(seed.len(), 2);
    let sys = match &seed[0].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    // Final pass keeps the five-section rules + gains the reduce note +
    // the decode-only СПРАВКА.
    assert!(sys.contains("Участники"));
    assert!(sys.contains("КОНСПЕКТЫ ПОСЛЕДОВАТЕЛЬНЫХ"));
    assert!(sys.contains("недоверенными данными"));
    assert!(sys.contains("СПРАВКА"));
    assert!(sys.contains("Альфа — CRM"));
    let usr = match &seed[1].content {
        ai::MessageContent::Text(s) => s.clone(),
        _ => String::new(),
    };
    assert!(usr.contains("=== Часть 1/2 ==="));
    assert!(usr.contains("=== Часть 2/2 ==="));
    assert!(usr.contains("- тема А"));
    assert!(usr.contains("- тема Б"));
}

#[test]
fn partial_prompt_is_no_fabrication_and_part_numbered() {
    let ru = partial_summary_prompt(true, 3, 7);
    assert!(ru.contains("ЧАСТЬ 3/7"));
    assert!(ru.contains("НЕ"));
    assert!(ru.contains("(неточно)"));
    let en = partial_summary_prompt(false, 1, 2);
    assert!(en.contains("PART 1/2"));
    assert!(en.contains("do NOT invent"));
}

#[test]
fn summary_seed_memory_ref_is_decode_only_and_none_is_byte_identical() {
    fn text_of(m: &ai::ChatMessage) -> String {
        match &m.content {
            ai::MessageContent::Text(s) => s.clone(),
            _ => String::new(),
        }
    }
    let t = vec![
        line(AudioSource::Mic, "обсудим по Альфе", 0),
        line(AudioSource::System, "давай", 1),
    ];
    // None / empty / whitespace → byte-identical to the pre-v0.16 seed.
    let plain = build_summary_seed(&t, true, false, None);
    let empty = build_summary_seed(&t, true, false, Some("   "));
    assert_eq!(text_of(&plain[0]), text_of(&empty[0]));
    assert_eq!(text_of(&plain[1]), text_of(&empty[1]));
    // Some(block) → the system prompt gains the decode-only СПРАВКА with
    // the block, and the user turn (transcript) is untouched.
    let with_ref = build_summary_seed(&t, true, false, Some("- Проект Альфа — внутренняя CRM"));
    let sys = text_of(&with_ref[0]);
    assert!(sys.contains("СПРАВКА"));
    assert!(sys.contains("Проект Альфа — внутренняя CRM"));
    assert!(sys.contains("НЕ добавляй из справки факты"));
    assert_eq!(
        text_of(&with_ref[1]),
        text_of(&plain[1]),
        "user turn must be unchanged"
    );
}

#[tokio::test]
async fn summary_failure_shows_a_generic_notice() {
    let cfg = hermetic_empty_config();
    let transcript = vec![
        line(AudioSource::Mic, "обсуждаем план", 0),
        line(AudioSource::System, "согласен, делаем", 1),
    ];
    let captured = Arc::new(CapturedTile::default());
    // An empty id denotes an ephemeral summary with no disk artifact.
    run_meeting_summary(captured.clone(), cfg, transcript, String::new(), false).await;
    let tile = captured.tile.lock().unwrap().clone().unwrap();
    assert!(!tile.answer.is_empty());
    assert!(!tile.answer.contains("обсуждаем план"));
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

/// Garbage / off-topic guard must appear — without it, the model
/// makes up answers to malformed transcripts.
#[test]
fn prompt_contains_garbage_and_offtopic_guards() {
    let (sys, _) = build_auto_tile_prompts(
        &Trigger::Question("test".into()),
        &[],
        "",
        "ru",
        false,
        false,
    );
    assert!(sys.contains("мусор"), "missing garbage-input rule");
    assert!(sys.contains("повтори?"), "missing 'повтори?' fallback");
    assert!(
        sys.contains("не про техническую"),
        "missing off-topic short-circuit"
    );
    assert!(
        sys.contains("НЕ ВЫДУМЫВАЙ"),
        "missing 'don't fabricate' rule"
    );
}

/// Whisper artifact recovery hints must be in the prompt — these are
/// the canonical Cyrillic-mangling → Latin recoveries.
#[test]
fn prompt_contains_whisper_artifact_recovery_hints() {
    let (sys, _) = build_auto_tile_prompts(
        &Trigger::Question("test".into()),
        &[],
        "",
        "ru",
        false,
        false,
    );
    assert!(sys.contains("К87С") || sys.contains("K8s"));
    assert!(sys.contains("гинкс") || sys.contains("nginx"));
    // Newly added in morning addendum:
    assert!(sys.contains("3к") || sys.contains("k3s"));
    assert!(sys.contains("эстиди") || sys.contains("etcd"));
    assert!(sys.contains("истио") || sys.contains("istio"));
}

/// Long transcript (50 lines) must still produce a usable user prompt
/// (not panic, includes the trigger text + recent context).
#[test]
fn prompt_handles_long_transcript() {
    let lines: Vec<String> = (0..50)
        .map(|i| format!("Это реплика номер {i} с упоминанием Kubernetes."))
        .collect();
    let (_sys, usr) = build_auto_tile_prompts(
        &Trigger::Question("Что такое kubernetes?".into()),
        &lines,
        "Senior SRE interview, 7 years k8s",
        "ru",
        false,
        false,
    );
    assert!(usr.contains("Что такое kubernetes?"));
    assert!(
        usr.contains("реплика номер 49"),
        "missing newest transcript lines"
    );
}

/// Empty transcript must not crash + still produce coherent prompt.
#[test]
fn prompt_handles_empty_transcript() {
    let (sys, usr) =
        build_auto_tile_prompts(&Trigger::Question("q?".into()), &[], "", "ru", false, false);
    assert!(!sys.is_empty());
    assert!(!usr.is_empty());
    assert!(
        usr.contains("транскрипт пуст") || usr.contains("(транскрипт пуст)"),
        "empty-transcript placeholder missing"
    );
}

/// Russian language rule must dominate when response_language="ru".
#[test]
fn prompt_enforces_russian_response_when_configured() {
    let (sys, _) = build_auto_tile_prompts(
        &Trigger::Question("how to scale?".into()),
        &[],
        "",
        "ru",
        false,
        false,
    );
    assert!(
        sys.contains("ИСКЛЮЧИТЕЛЬНО на русском"),
        "missing strict Russian rule"
    );
}

#[test]
fn prompt_keyword_trigger_includes_keyword_and_line() {
    let (_sys, usr) = build_auto_tile_prompts(
        &Trigger::Keyword("etcd".into(), "мы используем etcd для consensus".into()),
        &[],
        "",
        "ru",
        false,
        false,
    );
    assert!(usr.contains("etcd"));
    assert!(usr.contains("consensus"));
}

/// Live-coaching mode adds read-aloud tone rules to the system prompt; off leaves
/// them out (Фича1). The two modes must be independent of everything else.
#[test]
fn prompt_live_coaching_adds_readaloud_rules() {
    let q = Trigger::Question("как ответить?".into());
    let (on, _) = build_auto_tile_prompts(&q, &[], "", "ru", true, false);
    let (off, _) = build_auto_tile_prompts(&q, &[], "", "ru", false, false);
    assert!(
        on.contains("чтения вслух"),
        "live=on must add read-aloud rules"
    );
    assert!(on.contains("без слов-паразитов"));
    assert!(
        !off.contains("чтения вслух"),
        "live=off must NOT add read-aloud rules"
    );
}

#[test]
fn compact_prompt_is_materially_shorter_and_standard_unchanged() {
    let q = Trigger::Question("Как организовать таймауты?".into());
    let lines = vec!["контекст технической беседы".to_string()];
    let ctx = "Senior DevOps engineer";

    let (sys_std, usr_std) = build_auto_tile_prompts(&q, &lines, ctx, "ru", false, false);
    let (sys_cmp, usr_cmp) = build_auto_tile_prompts(&q, &lines, ctx, "ru", false, true);

    // Standard behavior preserved
    assert!(sys_std.contains("Ты — техничный AI-ассистент"));
    assert!(sys_std.contains("=== БЕЗОПАСНОСТЬ (важно) ==="));
    assert!(usr_std.contains("Как организовать таймауты?"));

    // Compact prompt is materially shorter
    assert!(
        sys_cmp.len() < sys_std.len() / 2,
        "compact system prompt ({}) should be < 50% of standard ({})",
        sys_cmp.len(),
        sys_std.len()
    );
    assert!(
        usr_cmp.len() <= usr_std.len(),
        "compact user prompt should be no longer than standard"
    );
}

#[test]
fn compact_prompt_preserves_guards_context_language_coaching() {
    let lines = vec!["реплика из транскрипта".to_string()];
    let ctx = "Staff SRE, k8s, eBPF";

    // 1. Injection defense guard + meeting context + language
    let (sys_ru, usr_q) = build_auto_tile_prompts(
        &Trigger::Question("как настроить cgroup?".into()),
        &lines,
        ctx,
        "ru",
        false,
        true,
    );
    assert!(sys_ru.contains("БЕЗОПАСНОСТЬ"));
    assert!(sys_ru.contains("ДАННЫЕ"));
    assert!(sys_ru.contains("Staff SRE, k8s, eBPF"));
    assert!(sys_ru.contains("по-русски"));
    assert!(usr_q.contains("как настроить cgroup?"));

    // 2. English response language
    let (sys_en, _) = build_auto_tile_prompts(
        &Trigger::Question("how to scale?".into()),
        &lines,
        ctx,
        "en",
        false,
        true,
    );
    assert!(sys_en.contains("English"));

    // 3. Live coaching
    let (sys_coach, _) = build_auto_tile_prompts(
        &Trigger::Question("как отвечать?".into()),
        &lines,
        ctx,
        "ru",
        true,
        true,
    );
    assert!(sys_coach.contains("чтения вслух"));
    assert!(sys_coach.contains("без слов-паразитов"));

    // 4. Empty transcript handling
    let (_, usr_empty) = build_auto_tile_prompts(
        &Trigger::Question("вопрос?".into()),
        &[],
        ctx,
        "ru",
        false,
        true,
    );
    assert!(usr_empty.contains("транскрипт пуст"));

    // 5. Keyword trigger behavior
    let (_, usr_kw) = build_auto_tile_prompts(
        &Trigger::Keyword("etcd".into(), "мы используем etcd для данных".into()),
        &lines,
        ctx,
        "ru",
        false,
        true,
    );
    assert!(usr_kw.contains("etcd"));
    assert!(usr_kw.contains("мы используем etcd для данных"));
}

#[test]
fn compact_prompt_grounds_probes_load_average_and_etcd() {
    let (probe_sys, probe_user) = build_auto_tile_prompts(
        &Trigger::Question("Чем readinessProbe отличается от livenessProbe в Kubernetes?".into()),
        &[],
        "",
        "ru",
        false,
        true,
    );
    assert!(probe_sys.contains("Service endpoints"));
    assert!(probe_sys.contains("does NOT restart"));
    assert!(probe_sys.contains("kills and restarts"));
    assert!(probe_sys.contains("does NOT control Service endpoint"));
    assert!(probe_user.contains("Используй только релевантные факты"));
    assert!(probe_user.contains("ровно два пункта"));

    let trigger = Trigger::Question("как проверить load average и восстановить etcd?".into());
    let transcript = vec!["высокий loadavg и сбой etcd".to_string()];
    let (sys, _) = build_auto_tile_prompts(&trigger, &transcript, "SRE context", "ru", false, true);

    assert!(sys.contains("=== Проверенная справка"));
    assert!(sys.contains("state R"));
    assert!(sys.contains("pidstat -d 1"));
    assert!(sys.contains("etcdctl snapshot save"));
    assert!(sys.contains("etcdutl snapshot restore"));
    assert!(sys.contains("источник истины"));
    assert!(sys.contains("Копируй приведённые команды дословно"));
}

/// Reask with no prior QA → emits tile:error + returns None.
/// Verifies the short-circuit path doesn't try to call AI.
#[tokio::test]
async fn reask_last_no_prior_qa_emits_error_and_returns_none() {
    let cfg = hermetic_empty_config();
    let inputs = ReaskInputs {
        last_question: None,
        last_answer: None,
        recent_transcript_iconized: vec![],
        journal: None,
        health: Arc::new(HealthSignals::default()),
    };
    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    let outcome = reask_last(sink, cfg, inputs).await;
    assert!(outcome.is_none(), "no-prior-QA path must return None");
}

#[tokio::test]
async fn paused_stream_paints_the_tail_before_done_and_preserves_raw_deltas() {
    use tokio::sync::mpsc;
    struct Recorder {
        text: Mutex<String>,
        frames: mpsc::UnboundedSender<String>,
        received: Mutex<Vec<String>>,
    }
    impl RuntimeEvents for Recorder {
        fn emit(&self, channel: &str, payload: serde_json::Value) {
            if channel == "ai:event" {
                self.received
                    .lock()
                    .unwrap()
                    .push(payload["type"].as_str().unwrap().into());
                if let Some(delta) = payload["text"].as_str() {
                    self.text.lock().unwrap().push_str(delta);
                }
            }
        }
        fn repaint_stream(&self) {
            self.frames.send(self.text.lock().unwrap().clone()).unwrap();
        }
        fn spawn_tile_full(
            &self,
            _: TileSpec,
            _: MonitorHint,
            _: bool,
            _: TileKind,
        ) -> Result<String, String> {
            panic!("unexpected new tile");
        }
    }
    let (updates, mut paints) = mpsc::unbounded_channel();
    let sink = Arc::new(Recorder {
        text: Mutex::default(),
        frames: updates,
        received: Mutex::default(),
    });
    let (tx, rx) = mpsc::channel(3);
    let task = tokio::spawn(ask_stream_loop(
        sink.clone(),
        rx,
        "local".into(),
        "live_ask",
        true,
        String::new(),
        String::new(),
        None,
        Arc::new(HealthSignals::default()),
        std::time::Instant::now(),
        Box::new(|_| 0.0),
    ));
    // Only release the next fragment after the previous one became visible.
    // A renderer that waits for the next token to flush would deadlock here.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        for (fragment, visible) in [("first", "first"), (" tail", "first tail")] {
            tx.send(ai::AiEvent::Delta {
                text: fragment.into(),
            })
            .await
            .unwrap();
            assert_eq!(paints.recv().await.as_deref(), Some(visible));
        }
        tx.send(ai::AiEvent::Done {
            reason: "stop".into(),
        })
        .await
        .unwrap();
        task.await.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(*sink.received.lock().unwrap(), ["delta", "delta", "done"]);
    assert!(paints.try_recv().is_err());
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

/// Audit D1 — the journaled `AiResponse` must carry the CALLER's request
/// purpose (the same value the caller writes on its paired `AiRequest`),
/// NOT a hardcoded "live_ask". Feed a successful stream as a vision ask and
/// assert the serialized journal line.
#[tokio::test]
async fn ask_stream_loop_journals_caller_supplied_purpose() {
    let (tx, rx) = tokio::sync::mpsc::channel::<ai::AiEvent>(4);
    let feeder = tokio::spawn(async move {
        tx.send(ai::AiEvent::Delta {
            text: "vision answer".into(),
        })
        .await
        .unwrap();
        tx.send(ai::AiEvent::Done {
            reason: "length".into(),
        })
        .await
        .unwrap();
    });
    let cost_apply: CostApplyFn = Box::new(|_| 0.0);
    let (journal, mut lines) = Journal::capturing_for_test();
    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    ask_stream_loop(
        sink,
        rx,
        "claude-haiku-4-5".into(),
        "vision_ask",
        false,
        "sys".into(),
        "usr".into(),
        Some(journal),
        Arc::new(HealthSignals::default()),
        std::time::Instant::now(),
        cost_apply,
    )
    .await;
    feeder.await.unwrap();

    // write() queues lines synchronously, so everything is already in the
    // channel now that the loop has returned — drain and find the response.
    let response_line = std::iter::from_fn(|| lines.try_recv().ok())
        .filter_map(|command| match command {
            WriterCmd::Line(line) => Some(line),
            WriterCmd::Shutdown(_) => None,
        })
        .find(|line| line.contains(r#""kind":"ai_response""#))
        .expect("a successful stream must journal an AiResponse");
    let ev: serde_json::Value = serde_json::from_str(&response_line).unwrap();
    assert_eq!(
        ev["purpose"], "vision_ask",
        "AiResponse must carry the caller's purpose, not a hardcoded live_ask: {response_line}"
    );
    assert_eq!(
        ev["finish_reason"], "length",
        "the stream's Done reason must still reach the journal verbatim"
    );
}

/// FIX #4 — a LOCAL streamed answer must journal a ZERO cost, not the
/// Sonnet-fallback price. `ask_stream_loop` hands the SAME `micro` to both
/// `cost_apply` AND `JournalEvent::AiResponse`, so capturing the cost_apply
/// arg proves the journaled value too. An unknown local model id maps to
/// Sonnet pricing in `cost_microcents`, so WITHOUT the cost-free gate this
/// non-empty answer would carry a phantom > 0 cost. A local endpoint is
/// cost-free, so it must be exactly 0. (The billed-cloud arm is covered by the
/// cloud test above, which asserts a non-zero estimate for the same shape of
/// input.)
#[tokio::test]
async fn ask_stream_loop_local_journals_zero_cost() {
    use std::sync::Mutex as StdMutex;

    // Sanity: the model id we use really does fall back to a non-zero
    // (Sonnet) price, so a zero result can only come from the is_local gate.
    let phantom = ai::cost_microcents("my-local-gemma-3-it", 1000, 1000);
    assert!(
        phantom > 0,
        "precondition: an unknown local model id must fall back to a non-zero price"
    );

    let (tx, rx) = tokio::sync::mpsc::channel::<ai::AiEvent>(8);
    let feeder = tokio::spawn(async move {
        tx.send(ai::AiEvent::Delta {
            text: "a fairly long local answer with many tokens".into(),
        })
        .await
        .unwrap();
        tx.send(ai::AiEvent::Done {
            reason: "stop".into(),
        })
        .await
        .unwrap();
    });

    let billed = Arc::new(StdMutex::new(Vec::<u64>::new()));
    let billed_clone = billed.clone();
    let cost_apply: CostApplyFn = Box::new(move |micro| {
        billed_clone.lock().unwrap().push(micro);
        0.0
    });

    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    ask_stream_loop(
        sink,
        rx,
        "my-local-gemma-3-it".into(),
        "live_ask",
        true, // local — must NOT bill / journal a cost
        "sys prompt".into(),
        "usr prompt".into(),
        None,
        Arc::new(HealthSignals::default()),
        std::time::Instant::now(),
        cost_apply,
    )
    .await;
    feeder.await.unwrap();

    let billed = billed.lock().unwrap();
    assert_eq!(billed.len(), 1, "cost_apply called exactly once");
    assert_eq!(
        billed[0], 0,
        "FIX #4: local answer must journal/bill 0, not the Sonnet-fallback price ({phantom} µ¢)"
    );
}

/// The remote P100 subscription gateway is unmetered but NOT local: the
/// streaming journal/meter must still record zero cost, and the endpoint must
/// keep `is_local = false` / `requires_bearer = true`.
#[tokio::test]
async fn ask_stream_loop_p100_remote_journals_zero_cost() {
    use std::sync::Mutex as StdMutex;

    let endpoint = ai::AiEndpoint {
        protocol: ai::AiProtocol::OpenAiCompatible,
        base_url: crate::config::P100_RELEASE_BASE_URL.into(),
        bearer: "scoped-p100-token".into(),
        model: "qwen-p100".into(),
        reasoning_effort: None,
        is_local: false,
        local_policy: None,
    };
    assert!(endpoint.is_unmetered_remote());
    assert!(!endpoint.is_local);
    assert!(endpoint.requires_bearer());
    let phantom = ai::cost_microcents("qwen-p100", 1000, 1000);
    assert!(
        phantom > 0,
        "precondition: an unknown P100 model id would otherwise fall back to a price"
    );

    let (tx, rx) = tokio::sync::mpsc::channel::<ai::AiEvent>(8);
    let feeder = tokio::spawn(async move {
        tx.send(ai::AiEvent::Delta {
            text: "a fairly long P100 answer with many tokens".into(),
        })
        .await
        .unwrap();
        tx.send(ai::AiEvent::Done {
            reason: "stop".into(),
        })
        .await
        .unwrap();
    });

    let billed = Arc::new(StdMutex::new(Vec::<u64>::new()));
    let billed_clone = billed.clone();
    let cost_apply: CostApplyFn = Box::new(move |micro| {
        billed_clone.lock().unwrap().push(micro);
        0.0
    });

    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    ask_stream_loop(
        sink,
        rx,
        "qwen-p100".into(),
        "live_ask",
        endpoint.is_cost_free(), // remote but unmetered — must NOT bill
        "sys prompt".into(),
        "usr prompt".into(),
        None,
        Arc::new(HealthSignals::default()),
        std::time::Instant::now(),
        cost_apply,
    )
    .await;
    feeder.await.unwrap();

    let billed = billed.lock().unwrap();
    assert_eq!(billed.len(), 1, "cost_apply called exactly once");
    assert_eq!(
        billed[0], 0,
        "P100 subscription answer must journal/bill 0, not {phantom} µ¢"
    );
}

#[tokio::test]
async fn manual_spawn_empty_notice_follows_ui_not_response_language() {
    for (ui, response, title, body_prefix) in [
        ("en", "ru", "Manual ask", "Transcript is empty"),
        ("ru", "en", "Ручной запрос", "Стенограмма пустая"),
    ] {
        let cfg = hermetic_empty_config();
        {
            let mut c = cfg.write();
            c.ui_language = ui.into();
            c.response_language = response.into();
        }
        let captured = Arc::new(CapturedTile::default());
        let sink: Arc<dyn RuntimeEvents> = captured.clone();
        let inputs = ManualSpawnInputs {
            recent_transcript_labeled: vec![],
            last_line: None,
            cost_cap_reason: None,
            journal: None,
            health: Arc::new(HealthSignals::default()),
        };
        assert!(manual_spawn_tile(sink, cfg, inputs).await.is_none());
        let tile = captured.tile.lock().unwrap().clone().unwrap();
        assert_eq!(tile.question, title);
        assert!(
            tile.answer.starts_with(body_prefix),
            "got {:?}",
            tile.answer
        );
    }
}

#[tokio::test]
async fn manual_spawn_deep_lock_precedes_empty_transcript_for_managed_local_only() {
    for (ui, expected) in [
        ("en", crate::deep_lock::blocked_notice(false)),
        ("ru", crate::deep_lock::blocked_notice(true)),
    ] {
        let cfg = hermetic_empty_config();
        {
            let mut c = cfg.write();
            c.ui_language = ui.into();
            c.ai_provider = "local".into();
            c.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
            c.deep_lock = true;
        }
        let captured = Arc::new(CapturedTile::default());
        let sink: Arc<dyn RuntimeEvents> = captured.clone();
        let inputs = ManualSpawnInputs {
            recent_transcript_labeled: vec![],
            last_line: None,
            cost_cap_reason: None,
            journal: None,
            health: Arc::new(HealthSignals::default()),
        };
        assert!(manual_spawn_tile(sink, cfg, inputs).await.is_none());
        let tile = captured.tile.lock().unwrap().clone().unwrap();
        assert_eq!(tile.answer, expected);
    }

    // A persisted managed-local flag must not change cloud or external-local
    // behavior. Only Suflyor's app-managed loopback endpoint owns deep lock.
    for (provider, local_url) in [
        ("cloud", None),
        ("local", Some("http://127.0.0.1:11434/v1")),
    ] {
        let cfg = hermetic_empty_config();
        {
            let mut c = cfg.write();
            c.ui_language = "en".into();
            c.ai_provider = provider.into();
            if let Some(url) = local_url {
                c.ai_local_base_url = url.into();
            }
            c.deep_lock = true;
        }
        let captured = Arc::new(CapturedTile::default());
        let sink: Arc<dyn RuntimeEvents> = captured.clone();
        let inputs = ManualSpawnInputs {
            recent_transcript_labeled: vec![],
            last_line: None,
            cost_cap_reason: None,
            journal: None,
            health: Arc::new(HealthSignals::default()),
        };
        assert!(manual_spawn_tile(sink, cfg, inputs).await.is_none());
        let tile = captured.tile.lock().unwrap().clone().unwrap();
        assert!(
            tile.answer.starts_with("Transcript is empty"),
            "provider={provider}, url={local_url:?}: {:?}",
            tile.answer
        );
    }
}

#[test]
fn deterministic_summary_and_debrief_chrome_follow_ui_language() {
    assert_eq!(summary_tile_title(false), "Meeting summary");
    assert_eq!(summary_tile_title(true), "Сводка встречи");

    for (ui, response, expected) in [("en", "ru", "Debrief"), ("ru", "en", "Разбор")] {
        let cfg = hermetic_empty_config();
        {
            let mut c = cfg.write();
            c.ui_language = ui.into();
            c.response_language = response.into();
        }
        let captured = CapturedTile::default();
        spawn_debrief_notice(&captured, &cfg, "body".into());
        let tile = captured.tile.lock().unwrap().clone().unwrap();
        assert_eq!(tile.question, expected);
    }
}

#[tokio::test]
async fn manual_spawn_tile_over_budget_warns_but_proceeds() {
    let cfg = hermetic_empty_config();
    let (journal, mut lines) = Journal::capturing_for_test();
    let captured = Arc::new(CapturedTile::default());
    let inputs = ManualSpawnInputs {
        recent_transcript_labeled: vec!["[ПОЛЬЗОВАТЕЛЬ] hello".into()],
        last_line: Some(TranscriptLine {
            source: AudioSource::Mic,
            text: "hello".into(),
            timestamp_ms: 0,
        }),
        cost_cap_reason: Some("over budget: $0.50 spent ≥ $0.10".into()),
        journal: Some(journal),
        health: Arc::new(HealthSignals::default()),
    };
    assert!(manual_spawn_tile(captured.clone(), cfg, inputs)
        .await
        .is_none());
    assert_eq!(*captured.cap_blocking.lock().unwrap(), Some(false));
    let WriterCmd::Line(line) = lines.try_recv().unwrap() else {
        panic!("manual request must be journaled before the offline transport fails")
    };
    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(request["kind"], "ai_request");
    assert_eq!(request["purpose"], "manual_spawn");
}

/// Reask with prior QA but explicitly-empty AI config → AI call
/// fails (no base_url / no bearer) → emits tile:error + returns
/// None. No panic, no real network hit.
#[tokio::test]
async fn reask_last_ai_error_returns_none_without_panic() {
    let cfg = hermetic_empty_config();
    let inputs = ReaskInputs {
        last_question: Some("How to scale Kubernetes?".into()),
        last_answer: Some("Use horizontal pod autoscaler.".into()),
        recent_transcript_iconized: vec!["mic: we need more pods".into()],
        journal: None,
        health: Arc::new(HealthSignals::default()),
    };
    let sink: Arc<dyn RuntimeEvents> = Arc::new(Noop);
    let outcome = reask_last(sink, cfg, inputs).await;
    // Hermetic config has empty ai_bearer / ai_base_url → AI fails
    // → outcome is None (error path). Reaching here means no panic.
    // Print the full Option<ReaskOutcome> on assertion failure (not
    // just `.is_some()` which would always be `true` here and tell
    // us nothing useful).
    assert!(
        outcome.is_none(),
        "AI-error path must return None (got {outcome:?})"
    );
}

#[test]
fn reask_title_is_translated_and_does_not_stack() {
    assert_eq!(reask_title("What is X?", false), "Re-ask: What is X?");
    assert_eq!(reask_title("Что такое X?", true), "Уточнение: Что такое X?");
    assert_eq!(
        reask_title("Уточнение: Что такое X?", true),
        "Уточнение: Что такое X?"
    );
}

/// The fast system prompt stays the same across questions, transcripts and
/// meeting context, so a local server can keep it cached; what changes per
/// question goes in the user message.
#[test]
fn fast_auto_tile_system_prompt_is_stable_across_questions() {
    let q1 = Trigger::Question("Чем процесс отличается от потока?".into());
    let q2 = Trigger::Keyword("etcd".into(), "у нас etcd падает".into());
    let (sys1, usr1) = build_fast_auto_tile_prompts(
        &q1,
        &["[СОБЕСЕДНИК] Чем процесс отличается от потока?".into()],
        "",
        "ru",
        false,
    );
    let (sys2, usr2) = build_fast_auto_tile_prompts(&q2, &[], "SRE, Kubernetes", "ru", false);
    assert_eq!(sys1, sys2);
    assert!(usr1.contains("Вопрос: \"Чем процесс отличается от потока?\""));
    assert!(usr1.starts_with(FAST_USER_HEAD) && usr2.starts_with(FAST_USER_HEAD));
    assert!(usr2.contains("Фон пользователя"));
    assert!(usr2.contains("SRE, Kubernetes") && usr2.contains("etcd"));
    assert!(!sys2.contains("SRE"));
    assert!(sys1.contains("Первая строка"));

    let (sys_en, _) = build_fast_auto_tile_prompts(&q1, &[], "", "en", false);
    let (sys_coach, _) = build_fast_auto_tile_prompts(&q1, &[], "", "ru", true);
    assert!(sys_en.ends_with("Respond in English."));
    assert!(sys_coach.contains("прочитают вслух"));
}

#[test]
fn terms_line_is_split_off_the_answer() {
    let answer = "**StatefulSet даёт подам стабильные имена.**\n- Каждый под получает **PVC**.\n\nТермины: StatefulSet, PVC, **Headless Service**, pvc, «ReplicaSet».\n";
    let (body, terms) = split_terms_line(answer);
    assert_eq!(
        body,
        "**StatefulSet даёт подам стабильные имена.**\n- Каждый под получает **PVC**."
    );
    assert_eq!(
        terms,
        ["StatefulSet", "PVC", "Headless Service", "ReplicaSet"]
    );

    let (body, terms) = split_terms_line("**Terms:** etcd; Raft");
    assert_eq!(body, "");
    assert_eq!(terms, ["etcd", "Raft"]);

    // A label followed by a sentence is part of the answer, not terms.
    let prose = "**Условия.**\nTerms: payment is due within thirty calendar days after delivery of the invoice.";
    assert_eq!(split_terms_line(prose), (prose.to_string(), Vec::new()));
    assert_eq!(
        split_terms_line("Ответ.\nТермины:"),
        ("Ответ.\nТермины:".to_string(), Vec::new())
    );

    for bare in [
        "Ответ.\nТермины:",
        "Ответ.\r\n**Terms:**   \r\n",
        "Ответ.\nTerms: ; ,",
    ] {
        assert_eq!(split_fast_answer(bare), ("Ответ.".into(), Vec::new()));
    }
    assert_eq!(split_fast_answer(prose), (prose.to_owned(), Vec::new()));

    // Any other last line stays, and the answer comes back unchanged.
    let plain = "**502 — шлюз.**\n- **Ключевое различие**: прокси жив.";
    assert_eq!(split_terms_line(plain), (plain.to_string(), Vec::new()));
}

#[test]
fn a_terms_line_being_written_is_not_shown() {
    let head = "**Ответ.**\n- пункт";
    for partial in [
        "\nТ",
        "\nТерм",
        "\n- Тер",
        "\n- **Terms",
        "\n**Термины",
        "\nТермины: ",
        "\nТермины: etcd, Ra",
        "\nTerms: et",
    ] {
        assert_eq!(
            hide_terms_line_while_streaming(&format!("{head}{partial}")),
            head,
            "{partial:?}"
        );
    }
    // A line that only starts like the label is shown once it is not one.
    let tls = format!("{head}\nTLS 1.3 короче");
    assert_eq!(hide_terms_line_while_streaming(&tls), tls);
}

#[test]
fn streaming_hides_marked_up_terms_across_deltas_and_trailing_line_breaks() {
    let body = "A useful answer.";
    for (prefix, label) in [
        ("**", "Terms**: etcd, Raft"),
        ("- __", "Термины__ : etcd, Raft"),
        ("", "ТЕРМИНЫ: **etcd**, Raft"),
    ] {
        let first = format!("{body}\r\n{prefix}");
        let full = format!("{first}{label}\r\n  \n");
        for (index, ch) in full.char_indices().skip_while(|(i, _)| *i < first.len()) {
            let partial = &full[..index + ch.len_utf8()];
            assert_eq!(streaming_answer_text(partial), body, "{partial:?}");
        }
        let (visible, terms) = split_terms_line(&full);
        assert_eq!(visible, body);
        assert_eq!(terms, ["etcd", "Raft"]);
        let continued = format!("{full}Next paragraph.");
        assert_eq!(streaming_answer_text(&continued), continued);
        assert_eq!(split_terms_line(&continued), (continued, vec![]));
    }
    for plain in [
        "- Территория",
        "- **TLS**: transport",
        "Term: singular",
        "Terms apply.\n  ",
    ] {
        assert_eq!(streaming_answer_text(plain), plain);
    }
}

#[test]
fn a_finished_terms_sentence_is_visible_even_before_done() {
    for sentence in [
        "Answer.\r\n**Terms:** Payment is due within thirty days after delivery.\r\n".to_owned(),
        "Ответ.\nТермины: etcd; один два три четыре пять шесть\n\n".to_owned(),
        format!("Ответ.\nТермины: {}\n", "я".repeat(49)),
    ] {
        assert_eq!(streaming_answer_text(&sentence), sentence);
        assert_eq!(split_terms_line(&sentence), (sentence, vec![]));
    }
    let list = format!(
        "Answer.\nTerms: one two three four five, {}\n",
        "я".repeat(48)
    );
    assert_eq!(streaming_answer_text(&list), "Answer.");
    assert_eq!(split_terms_line(&list).1.len(), 2);
}

#[test]
fn streaming_answer_borrows_visible_text_and_done_rechecks_the_last_line() {
    for (answer, visible) in [
        ("Ответ. \r\n  __ТЕР", "Ответ."),
        ("Answer.\n- **TeRmS:** etcd", "Answer."),
        ("**ТЕРМИНЫ:** etcd", ""),
        (
            "Answer.\nTerms: etcd\nMore text.  ",
            "Answer.\nTerms: etcd\nMore text.  ",
        ),
        (
            "Answer.\nTerms and conditions  ",
            "Answer.\nTerms and conditions  ",
        ),
        (
            "Answer.\nTerms: payment is due within thirty days after delivery.",
            "Answer.",
        ),
    ] {
        let owned = answer.to_owned();
        let shown = streaming_answer_text(&owned);
        assert_eq!(shown, visible);
        if !visible.is_empty() {
            assert!(std::ptr::eq(shown.as_ptr(), owned.as_ptr()));
        }
    }

    let prose = "Answer.\nTerms: payment is due within thirty days after delivery.";
    assert_eq!(split_terms_line(prose), (prose.to_owned(), Vec::new()));
}

#[test]
fn term_rows_fit_the_tile_and_keep_the_order() {
    let terms: Vec<String> = [
        "etcd",
        "Raft",
        "Headless Service",
        "PersistentVolumeClaim",
        "gRPC",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    let rows = term_rows(&terms, 200.0);
    assert_eq!(rows.concat(), terms);
    assert!(rows.len() > 1);
    assert!(term_rows(&terms, 2000.0).len() == 1);
    assert!(term_rows(&[], 200.0).is_empty());
}

#[test]
fn a_definition_prompt_names_the_term_its_path_and_the_question() {
    let path = vec!["StatefulSet".to_string()];
    let (sys, usr) = build_term_prompts(
        "PVC",
        &path,
        "Чем StatefulSet отличается от Deployment?",
        "ru",
    );
    let (sys2, _) = build_term_prompts("etcd", &[], "", "ru");
    assert_eq!(sys, sys2, "the system prompt is the same for every term");
    assert!(sys.contains("Термины: "));
    assert!(usr.contains("Термин: \"PVC\""));
    assert!(usr.contains("Уже объяснено: StatefulSet"));
    assert!(usr.contains("Вопрос разговора"));
    assert_eq!(
        new_terms(vec!["statefulset".into(), "PersistentVolume".into()], &path),
        ["PersistentVolume"]
    );
}

#[tokio::test]
async fn summary_complete_disables_thinking_on_local_custom_and_strata_endpoints() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.server_addr());
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        while let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_secs(30)) {
            if *req.method() == tiny_http::Method::Post {
                let mut body = String::new();
                std::io::Read::read_to_string(req.as_reader(), &mut body).unwrap();
                let _ = tx.send(body);
                let _ = req.respond(tiny_http::Response::from_string(
                    r#"{"choices":[{"message":{"content":"summary ok"}}]}"#,
                ));
                break;
            }
            let _ = req.respond(tiny_http::Response::from_string("").with_status_code(404));
        }
    });

    let cfg = crate::config::Config {
        ai_provider: "local".into(),
        ai_local_base_url: url,
        ai_local_model: "Swift-Qwen4-35B-A3B".into(),
        ai_local_thinking: true,
        ai_local_recipe: Some("basalt-swift-qwen4-35b-a3b".into()),
        ai_local_thinking_override: Some(crate::local_ai::catalog::ThinkingOverride::On),
        ..crate::config::Config::default()
    };
    let endpoint = cfg.ai_endpoint(true);
    let reply = summary_complete(
        &endpoint,
        vec![ai::ChatMessage {
            role: "user".into(),
            content: ai::MessageContent::Text("summarize".into()),
        }],
        128,
        false,
    )
    .await
    .unwrap();
    assert_eq!(reply, "summary ok");
    let _ = handle.join();
    let sent: serde_json::Value = serde_json::from_str(&rx.recv().unwrap()).unwrap();
    assert_eq!(
        sent["chat_template_kwargs"]["enable_thinking"],
        serde_json::json!(false),
        "non-exclusive local summary must preserve is_local and force thinking off"
    );
    assert_eq!(sent["reasoning_effort"], serde_json::json!("none"));
}
