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

pub(super) fn format(c: &Config) -> backend_runtime::FastAnswerFormat {
    use backend_runtime::FastAnswerFormat;
    if stt::overlap::enabled() && allowed(c) {
        FastAnswerFormat::Concise
    } else {
        FastAnswerFormat::Standard
    }
}

/// A short answer model may still answer the question before "never mind".
/// Only honor an explicit, complete withdrawal at the end of the utterance.
/// A new question after it, quoted words and ordinary negations must survive.
pub(super) fn withdrawn(text: &str) -> bool {
    let last = text.rsplit('?').next().unwrap_or_default();
    let normalized = last
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let tail = ["нет ", "ладно ", "no ", "actually "]
        .iter()
        .find_map(|prefix| normalized.strip_prefix(prefix))
        .unwrap_or(&normalized);
    let intent = [" спасибо", " thanks", " thank you"]
        .iter()
        .find_map(|suffix| tail.strip_suffix(suffix))
        .unwrap_or(tail);
    matches!(
        intent,
        "снимаю вопрос"
            | "вопрос снимаю"
            | "вопрос снят"
            | "этот вопрос уже разобрали"
            | "мы это уже разобрали"
            | "не надо отвечать"
            | "не отвечайте"
            | "не отвечай"
            | "ответ не нужен"
            | "never mind"
            | "nevermind"
            | "scratch that"
            | "ignore that question"
            | "forget that question"
    )
}

fn replaces_question(lower: &str) -> bool {
    // At a capture boundary GigaAM can lose a consonant or repeat
    // sounds in the Russian word for "stop". Only accept observed spellings in this command.
    // Fuzzy matching could also cancel the Russian words for table or a hundred.
    let uncertain = |word: &str| matches!(word, "топ" | "ттоп" | "стооп" | "ттооп" | "соп");
    // Only the stop command may lose its comma. Keep "no new question"
    // and similar statements distinct from "no, new question".
    let Some((lead, rest)) = lower
        .split_once(' ')
        .filter(|(word, _)| *word == "стоп" || uncertain(word))
        .or_else(|| lower.split_once([',', '.', '!', ':']))
    else {
        return false;
    };
    let rest = rest.trim_start();
    // Require both the entire replacement cue and a new, explicit question.
    if uncertain(lead) {
        return rest
            .strip_prefix("другой вопрос")
            .and_then(|tail| tail.strip_prefix(['.', '!', ':']))
            .and_then(|question| question.trim().strip_suffix('?'))
            .is_some_and(|question| question.starts_with(char::is_alphabetic));
    }
    if !matches!(lead, "стоп" | "нет" | "stop" | "no") {
        return false;
    }
    [
        "другой вопрос",
        "новый вопрос",
        "different question",
        "new question",
    ]
    .iter()
    .any(|marker| {
        rest.strip_prefix(marker)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(['.', ',', '!', ':']))
    })
}

/// A completed question is valid until a subsequent confirmed utterance
/// explicitly revises it. A mere "no", a mic interjection or a second
/// independent question is not a correction.
fn corrects_previous(text: &str) -> bool {
    let lower = text.trim_start().to_lowercase();
    // A replacement may include the new question in this very utterance.
    // Keep an unqualified "another question" additive, and don't treat
    // ordinary negative conditions or a quotation as a cancellation.
    if let Some((lead, rest)) = lower.split_once(['.', '!']) {
        if !lead.contains(['?', '«', '»', '"', '“', '”', '\''])
            && !rest.trim().is_empty()
            && withdrawn(lead)
        {
            return true;
        }
    }
    if replaces_question(&lower) {
        return true;
    }
    // A pause may put the corrected value on a separate line. Require the
    // whole cue and its replacement to distinguish a request for precision.
    if lower
        .strip_prefix("ой, точнее,")
        .or_else(|| lower.strip_prefix("ой точнее,"))
        .is_some_and(|tail| tail.trim_start().starts_with(char::is_alphanumeric))
    {
        return true;
    }
    let mut statement = lower.as_str();
    for word in ["нет,", "нет.", "извините,", "no,", "sorry,"] {
        if let Some(rest) = statement.strip_prefix(word) {
            statement = rest.trim_start();
            break;
        }
    }
    [
        "я оговорился",
        "я оговорилась",
        "я ошибся",
        "я ошиблась",
        "i misspoke",
    ]
    .iter()
    .any(|marker| {
        statement
            .strip_prefix(marker)
            .is_some_and(|tail| tail.starts_with(['.', ',', '!', ':']))
    }) || statement.starts_with("я имел в виду ")
        || statement.starts_with("я имела в виду ")
        || statement.starts_with("i meant ")
}

/// Do this in transcript order, even when the new line just cancels and
/// therefore won't request an answer. Only trial answers own this sender.
pub(super) fn revise_pending(state: &mut SlintRuntime, line: &TranscriptLine) {
    if state.live_answers.is_some()
        && line.source == AudioSource::System
        && (corrects_previous(&line.text) || (!line.text.contains('?') && withdrawn(&line.text)))
    {
        state.live_answers = None;
    }
}

pub(super) type Turn = tokio::sync::watch::Receiver<()>;

fn answers(state: &mut SlintRuntime) -> &crate::runtime_state::LiveAnswers {
    state
        .live_answers
        .get_or_insert_with(|| crate::runtime_state::LiveAnswers {
            admitted: tokio::sync::watch::channel(()).0,
            revision: tokio::sync::watch::channel(()).0,
        })
}

/// Take this in transcript order, before journal I/O and tokio::spawn.
/// A UI-busy or CPU-starved task must never join a later revision.
pub(super) fn revision(state: &mut SlintRuntime) -> Turn {
    answers(state).revision.subscribe()
}

/// Normal change: finish the current line. Closed: discard the old answer
/// even if its model already produced text or has no tokens ready yet.
pub(super) fn begin_turn(state: &mut SlintRuntime) -> Turn {
    let sender = &answers(state).admitted;
    sender.send_replace(());
    sender.subscribe()
}

pub(super) fn retracted(turn: Option<&Turn>) -> bool {
    turn.is_some_and(|rx| rx.has_changed().is_err())
}

pub(super) async fn until_retracted<T>(
    turn: Option<&Turn>,
    stream: impl std::future::Future<Output = T>,
) -> Option<T> {
    let Some(mut updates) = turn.cloned() else {
        return Some(stream.await);
    };
    tokio::select! {
        biased;
        _ = async { while updates.changed().await.is_ok() {} } => None,
        result = stream => Some(result),
    }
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
            if !allowed(&c) || withdrawn(&preview.text) {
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
                format(&c),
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
        let (system, user) = backend_runtime::build_fast_auto_tile_prompts_with_format(
            rule, &trigger, &recent, &context, &language, coaching,
        );
        let commit = preview.commit;
        let Some(prepared) = ai::try_preview(
            endpoint,
            auto_messages(system, user),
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
    fn only_a_complete_withdrawal_can_suppress_the_answer() {
        for text in [
            "Сколько секунд в пяти минутах? Нет, этот вопрос уже разобрали. Спасибо.",
            "Как запустить быстрее? Нет, вопрос снимаю.",
            "Вопрос снят.",
            "What is the capital of Italy? Actually, never mind. Thanks!",
        ] {
            assert!(withdrawn(text), "{text}");
        }
        for text in [
            "Как запустить быстрее, если нельзя держать в памяти?",
            "Мы это уже разобрали?",
            "Я сказал «не отвечайте».",
            "Нет, этот вопрос уже разобрали. Сколько в семи минутах?",
            "Столица Германии? Нет, лучше назови столицу Италии.",
            "What does 'never mind' mean?",
            "How about tomorrow? Never mind. What about Monday?",
        ] {
            assert!(!withdrawn(text), "{text}");
        }
    }

    #[test]
    fn a_standalone_withdrawal_can_retract_only_a_pending_system_answer() {
        let mut state = SlintRuntime::default();
        let pending = begin_turn(&mut state);
        let line = |source, text: &str| TranscriptLine {
            source,
            text: text.into(),
            timestamp_ms: 0,
        };
        revise_pending(&mut state, &line(AudioSource::Mic, "Вопрос снят."));
        revise_pending(
            &mut state,
            &line(AudioSource::System, "Ещё вопрос? Нет, вопрос снят."),
        );
        assert!(!retracted(Some(&pending)));
        revise_pending(&mut state, &line(AudioSource::System, "Нет, вопрос снят."));
        assert!(retracted(Some(&pending)));
    }

    #[test]
    fn only_a_clear_correction_at_the_start_retracts_a_previous_answer() {
        for text in [
            "Ой, точнее, в семи минутах.",
            "Ой точнее, 7 минут.",
            "Нет, я оговорился. Сколько секунд в семи минутах?",
            "Я ошиблась, речь о другом числе.",
            "Sorry, I meant the second example.",
            "I misspoke. How about seven?",
            "Стоп, другой вопрос. Какая столица Италии?",
            "Стоп другой вопрос. Какая столица Италии?",
            "Топ, другой вопрос. какая столица Италии?",
            "Топ другой вопрос. Какая столица Италии?",
            "Стоп! Новый вопрос: что такое индекс?",
            "Нет, другой вопрос. Сколько минут в часе?",
            "Этот вопрос уже разобрали. Где ответ?",
            "Stop, different question. What was the capital?",
            "Never mind. How about Tuesday?",
        ] {
            assert!(corrects_previous(text), "{text}");
        }
        for text in [
            "Ой, точнее можно?",
            "Ой, точнее, ...",
            "«Ой, точнее, в семи минутах». Что значит эта фраза?",
            "Сколько секунд в пяти минутах? Нет, я оговорился. А в семи?",
            "Я ошибся с выбором индекса. Как исправить?",
            "Нет, какая столица Германии?",
            "What does I meant mean?",
            "I meantimes",
            "Другой вопрос. Какая столица Германии?",
            "Нет, нельзя оставлять в памяти. Что тогда?",
            "Стоп, другой вопрос был про время?",
            "Топ, другой вопрос стоит первым в рейтинге?",
            "Топ, другой вопрос.",
            "Топ, другой вопрос. Это название списка.",
            "Ттоп, другой вопрос стоит первым в рейтинге?",
            "Соп, другой вопрос был про время?",
            "Ттооп, другой вопрос. Список столиц.",
            "Сто, другой вопрос. Какая столица Италии?",
            "Стол, другой вопрос. Какая столица Италии?",
            "«Стооп, другой вопрос. Какая столица Италии?»",
            "Топ, другой вопрос. ?",
            "Топ, другой вопрос?",
            "Что такое топ?",
            "Почему написано «Топ, другой вопрос. Какая столица Италии?»",
            "Нет другой вопрос. Какая столица Германии?",
            "No new question. Can you finish the last one?",
            "«Стоп, другой вопрос». Что значит эта фраза?",
            "Не отвечайте, пока не посчитаете. Сколько?",
            "Another question. What about Tuesday?",
            "\"Never mind\". What does it mean?",
        ] {
            assert!(!corrects_previous(text), "{text}");
        }
    }

    #[test]
    fn a_replacement_invalidates_a_delayed_task_and_queued_frame_but_a_followup_does_not() {
        for replacement in [
            "Ой, точнее, в семи минутах.",
            "Стоп, другой вопрос. Какая столица Италии?",
            "Топ, другой вопрос. какая столица Италии?",
            "Топ другой вопрос. Какая столица Италии?",
            "Ттоп, другой вопрос. какакая столица Италии?",
            "Стооп, другой вопрос. какая столица Италии?",
            "Ттооп, другой вопрос. какая столица Италии?",
            "Соп, другой вопрос. Какая столица Италии?",
        ] {
            check_replacement(replacement);
        }
    }

    fn check_replacement(replacement: &str) {
        let mut state = SlintRuntime::default();
        let delayed = revision(&mut state);
        let queued = overlay_backend::events::TileScope {
            session: delayed.clone(),
            fast: true,
        };
        let first = begin_turn(&mut state);
        let line = |text: &str| TranscriptLine {
            source: AudioSource::System,
            text: text.into(),
            timestamp_ms: 0,
        };
        revise_pending(&mut state, &line("Другой вопрос. Какая столица Германии?"));
        let second = begin_turn(&mut state);
        assert!(first.has_changed().unwrap_or_default());
        assert!(!retracted(Some(&delayed)) && queued.is_current());
        revise_pending(&mut state, &line(replacement));
        let current = revision(&mut state);
        let next = begin_turn(&mut state);
        assert!(retracted(Some(&second)) && retracted(Some(&delayed)));
        assert!(!queued.is_current());
        assert!(!retracted(Some(&current)) && !retracted(Some(&next)));
        state.cancel_session_requests();
        assert!(retracted(Some(&current)));
    }

    #[tokio::test]
    async fn a_correction_retracts_waiting_and_buffered_turns_without_closing_the_new_one() {
        let mut state = SlintRuntime::default();
        let first = begin_turn(&mut state);
        let second = begin_turn(&mut state);
        assert!(first.has_changed().unwrap_or_default());
        assert!(!retracted(Some(&first)));
        let cancel = until_retracted(Some(&second), std::future::pending::<()>());
        tokio::pin!(cancel);
        assert!(tokio::time::timeout(Duration::from_millis(5), &mut cancel)
            .await
            .is_err());
        revise_pending(
            &mut state,
            &TranscriptLine {
                source: AudioSource::System,
                text: "Я оговорился. Какая столица Франции?".into(),
                timestamp_ms: 0,
            },
        );
        let next = begin_turn(&mut state);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), cancel).await,
            Ok(None)
        ));
        assert_eq!(until_retracted(Some(&first), async { 300 }).await, None);
        assert_eq!(until_retracted(Some(&next), async { 420 }).await, Some(420));
        assert_eq!(until_retracted(None, async { 123 }).await, Some(123));
        state.cancel_session_requests();
        assert!(retracted(Some(&next)));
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
