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
    c.ai_provider == "local"
        && auto_tile_fast(c)
        && auto_allowed(c, AudioSource::System)
        && !c.semantic_uses_question_queue()
        && !hybrid_auto_enabled(c)
        && !c.auto_tile_every_line
        && !ai::tools::web_enabled()
        && local_ai::is_managed_llama_config(c)
}

// Content experiment for the QA build only.
pub(super) fn lead(c: &Config) -> Option<&'static str> {
    if !cfg!(feature = "ui-mcp")
        || !stt::overlap::enabled()
        || !allowed(c)
        || !matches!(c.stt_backend(), SttBackendCfg::Gigaam { .. })
    {
        return None;
    }
    match std::env::var("SUFLYOR_QA_LEAD").as_deref() {
        Ok("direct") => Some("- В первой строке **сразу дай ответ** в 3–8 словах. Начни с числа и единицы, названия, факта или конкретного действия. Не переписывай условие вопроса."),
        Ok("action") => Some("- В первой строке **жирным** дай ответ до 10 слов. Сначала результат, затем пояснение. На вопрос «как» начни с глагола действия. Когда спрашивают «сколько» — с числа и единицы."),
        Ok("speak") => Some("- В первой строке **жирным** дай готовую фразу до 10 слов, с которой можно начать ответ. Сразу назови результат с единицей измерения, факт или конкретное действие. Соблюдай ограничения и последнюю поправку."),
        Ok("plain") => Some("- Первая строка — **короткий ответ до 8 слов**. Сначала число с единицей измерения, название или конкретное действие, затем объяснение. Не повторяй вопрос. Соблюдай последнее условие."),
        Ok("limit") => Some("- Первая строка — **ответ до 10 слов**. Если спрашивают «как», предложи одно действие с учётом условия. Если «сколько», сразу назови число и единицу. Учитывай последнюю поправку. Не повторяй вопрос."),
        _ => None,
    }
}

pub(super) fn with_lead(system: String, lead: Option<&str>) -> String {
    if let (Some(lead), Some(rule)) = (lead, backend_runtime::FAST_ANSWER_FORMAT.lines().nth(1)) {
        system.replacen(rule, lead, 1)
    } else {
        system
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
            let c = cfg.read();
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
            let mut s = lock(&rt);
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
            auto_messages(with_lead(system, rule), user),
            AUTO_TILE_MAX_TOKENS_FAST,
            commit.clone(),
            scope,
        ) else {
            return;
        };
        let mut s = lock(&rt);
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
