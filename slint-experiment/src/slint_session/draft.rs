//! A local preview has no tile, journal, cache entry, speech or output
//! channel. The normal transcript consumer is the only possible claimant.
use super::*;
use overlay_backend::{config::Config, local_ai};

pub(super) fn take(
    state: &mut SlintRuntime,
    source: AudioSource,
    segment: u64,
) -> Option<ai::PreparedLiveRequest> {
    // Even an intervening mic transcript invalidates the context snapshot.
    state
        .pending_preview
        .take()
        .filter(|p| source == AudioSource::System && p.segment() == Some(segment))
}

pub(super) fn allowed(c: &Config) -> bool {
    auto_tile_fast(c)
        && auto_allowed(c, AudioSource::System)
        && !c.semantic_uses_question_queue()
        && !hybrid_auto_enabled(c)
        && !c.auto_tile_every_line
        && !ai::tools::web_enabled()
        && local_ai::supports_live_preview(c)
}

// These profiles are compared only under the isolated QA build.
const LEAD: &str = "- Первая строка — **ответ до 10 слов**. Если спрашивают «как», предложи одно действие с учётом условия. Если «сколько», сразу назови число и единицу. Учитывай последнюю поправку. Не повторяй вопрос.";
const MULTIPLE: &str = "Если в последней реплике два самостоятельных вопроса, кратко ответь на оба в первой строке. При исправлении дай только уточнённый ответ.";
const ONE_LINE: &str = "- Если достаточно короткого факта, числа или названия, на этом остановись. В других случаях добавь 2–3 коротких пункта по делу и последнюю строку «Термины: » с 2–3 терминами через запятую.";
pub(super) fn lead(c: &Config) -> Option<&'static str> {
    if !cfg!(feature = "ui-mcp") || !allowed(c) || !stt::overlap::enabled_for(&c.stt_backend()) {
        return None;
    }
    match std::env::var("SUFLYOR_QA_LEAD").as_deref() {
        Ok("limit") => Some("limit"),
        Ok("pair") => Some("pair"),
        Ok("compact") => Some("compact"),
        Ok("single") => Some("single"),
        Ok("several") => Some("several"),
        _ => None,
    }
}

pub(super) fn with_lead(system: String, lead: Option<&str>) -> String {
    let Some(lead) = lead else { return system };
    let old = backend_runtime::FAST_ANSWER_FORMAT;
    let format = match lead {
        "single" | "compact" => format!("Формат быстрого ответа:\n{LEAD}\n{ONE_LINE}"),
        _ => old.replacen(old.lines().nth(1).unwrap_or_default(), LEAD, 1),
    };
    let system = system.replacen(old, &format, 1);
    if lead == "several" {
        format!("{system}\n{MULTIPLE}")
    } else {
        system
    }
}

/// Two question marks are also common in corrections. Only combine two
/// direct, adjacent questions which stand on their own without punctuation.
fn adjacent_questions(text: &str, last: &str) -> bool {
    let Some((a, b)) = text.trim().split_once('?') else {
        return false;
    };
    if b.trim() != last {
        return false;
    }
    let Some(b) = last.strip_suffix('?') else {
        return false;
    };
    let direct = |part: &str| {
        let part = part.trim();
        let lower = part.to_lowercase();
        !part.contains(['?', '.', ';', '!', ',', ':', '\n', '\r'])
            && backend_runtime::strip_filler_prefix(&lower) == lower
            && backend_runtime::extract_question_candidate(part).as_deref() == Some(part)
    };
    direct(a)
        && direct(b)
        && a.starts_with(|c: char| c.is_ascii_alphabetic())
            == b.starts_with(|c: char| c.is_ascii_alphabetic())
}

pub(super) fn with_question(
    user: String,
    text: &str,
    trigger: &backend_runtime::Trigger,
    lead: Option<&str>,
) -> String {
    let backend_runtime::Trigger::Question(last) = trigger else {
        return user;
    };
    if matches!(lead, Some("pair" | "compact" | "single")) && adjacent_questions(text, last) {
        if let Some(block) = user.strip_suffix(&format!("\nВопрос: \"{last}\"")) {
            return format!("{block}\n{MULTIPLE}");
        }
    }
    if lead == Some("single")
        && user
            == format!(
                "{}```\n[СОБЕСЕДНИК] {text}\n```\nВопрос: \"{text}\"",
                backend_runtime::FAST_USER_HEAD
            )
    {
        return format!(
            "{}```\n[СОБЕСЕДНИК] {text}\n```",
            backend_runtime::FAST_USER_HEAD
        );
    }
    user
}

pub(super) fn make_offer(rt: &SharedSlintRuntime, cfg: &SharedConfig) -> stt::overlap::Offer {
    let generation = lock(rt).session_gen;
    let rt = Arc::downgrade(rt);
    let cfg = cfg.clone();
    Arc::new(move |preview| {
        if !matches!(preview.commit.has_changed(), Ok(false)) {
            return;
        }
        let Some(rt) = rt.upgrade() else { return };
        let source = AudioSource::System;
        let (endpoint, trigger, context, language, coaching, rule) = {
            let Some(c) = cfg.try_read() else { return };
            if !allowed(&c) {
                return;
            }
            let Some(trigger) = auto_tile_trigger(&preview.text, false, &c.trigger_keywords) else {
                return;
            };
            (
                c.ai_endpoint(false),
                trigger,
                c.meeting_context.clone(),
                c.response_language.clone(),
                c.live_coaching_tiles_enabled,
                lead(&c),
            )
        };
        let normalized = overlay_backend::text::collapse_ws(&preview.text.to_lowercase());
        let (mut history, revision, scope) = {
            let Ok(mut s) = rt.try_lock() else { return };
            if !s.accepts_request(generation) || !s.accepts_audio(source) {
                return;
            }
            s.pending_preview.take_if(|p| p.expired());
            if s.pending_preview.is_some() || s.active_semantic().is_some() {
                return;
            }
            // The normal path alone can reserve a place or report a limit.
            if admit_in_window(
                &mut s.recent_questions.clone(),
                &normalized,
                Instant::now(),
                MAX_TILES_PER_MIN,
            ) != Admission::Accepted
            {
                return;
            }
            (
                s.transcript.clone(),
                s.transcript_revision,
                s.session_request_scope(),
            )
        };
        crate::runtime_state::push_rolling_line(
            &mut history,
            TranscriptLine {
                source,
                text: preview.text.clone(),
                timestamp_ms: 0,
            },
        );
        let recent = recent_for_auto(&history);
        if !matches!(preview.commit.has_changed(), Ok(false)) {
            return;
        }
        let Some(context) =
            overlay_backend::memory::preview_context_for_meeting(&context, &preview.text)
        else {
            return;
        };
        let (system, user) = backend_runtime::build_fast_auto_tile_prompts(
            &trigger, &recent, &context, &language, coaching,
        );
        let commit = preview.commit;
        let Some(prepared) = ai::try_preview(
            endpoint,
            auto_messages(
                with_lead(system, rule),
                with_question(user, &preview.text, &trigger, rule),
            ),
            AUTO_TILE_MAX_TOKENS_FAST,
            commit.clone(),
            scope,
        ) else {
            return;
        };
        let Ok(mut s) = rt.try_lock() else { return };
        if s.pending_preview.is_some()
            || s.transcript_revision != revision
            || !s.accepts_request(generation)
            || !s.accepts_audio(source)
            || !matches!(commit.has_changed(), Ok(false))
        {
            return;
        }
        s.pending_preview = Some(prepared);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_questions_do_not_include_retractions_or_language_changes() {
        let check = |text| {
            let last = backend_runtime::extract_question_candidate(text).unwrap_or_default();
            adjacent_questions(text, &last)
        };
        assert!(check("Какая столица Франции? Какая столица Германии?"));
        assert!(check("What is the capital of Italy? Where is Berlin?"));
        assert!(check(
            "Какое число идёт после четырёх? Сколько секунд в двух минутах?"
        ));
        for line in [
            "Какая столица Франции? Нет, я ошибся. Какая столица Германии?",
            "Какая столица Франции? Ой какая столица Германии?",
            "Сколько секунд в пяти минутах? Нет, я хотел спросить, сколько в семи?",
            "Сколько секунд в пяти минутах? Нет, спасибо.",
            "Сколько секунд в пяти минутах? А в семи?",
            "Сколько секунд в пяти минутах? Сколько в семи? А в десяти?",
            "Как называется столица Италии? What is the capital of Spain?",
            "Как ускорить запуск программы, если её нельзя оставлять в памяти?",
        ] {
            assert!(!check(line), "{line}");
        }
    }

    #[test]
    fn a_preview_does_not_reserve_a_question_or_extend_either_history() {
        let mut state = SlintRuntime::default();
        let line = |text: &str| TranscriptLine {
            source: AudioSource::System,
            text: text.to_owned(),
            timestamp_ms: 0,
        };
        for k in 0..crate::runtime_state::TRANSCRIPT_MAX_LINES {
            push_transcript_line(&mut state, line(&format!("confirmed {k}")));
        }
        let revision = state.transcript_revision;
        let mut preview = state.transcript.clone();
        let mut recent = state.recent_questions.clone();
        let now = Instant::now();
        let next = "new question?";
        crate::runtime_state::push_rolling_line(&mut preview, line(next));
        assert_eq!(
            admit_in_window(&mut recent, next, now, 1),
            Admission::Accepted
        );
        assert_eq!(
            admit_in_window(&mut recent, next, now, 1),
            Admission::Duplicate
        );
        assert_eq!(
            admit_in_window(&mut recent, "other?", now, 1),
            Admission::Limited
        );
        assert!(state.recent_questions.is_empty());
        assert!(state.qa_cache.is_empty());
        assert!(state.last_answer.is_none() && state.last_question.is_none());
        assert_eq!(state.transcript_revision, revision);
        for public in [&state.transcript, &state.full_transcript] {
            assert!(public.iter().all(|l| l.text.starts_with("confirmed")));
        }
        assert_eq!(
            admit_question(&mut state, next, now, 1),
            Admission::Accepted
        );
        push_transcript_line(&mut state, line(next));
        assert_eq!(preview.len(), state.transcript.len());
        assert_eq!(
            recent_for_auto(&preview),
            recent_for_auto(&state.transcript)
        );
    }

    #[test]
    fn explicitly_external_server_never_receives_a_preview() {
        let c = Config {
            ai_provider: "local".into(),
            ai_local_base_url: local_ai::LLAMA_BASE_URL.into(),
            ai_local_ownership: overlay_backend::config::LocalServerOwnership::External,
            ai_fast_answers: true,
            auto_tiles_enabled: true,
            ..Config::default()
        };
        assert!(!allowed(&c));
    }
}
