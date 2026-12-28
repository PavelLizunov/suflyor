//! One revocable local proposal per session. No reference to tile dispatch,
//! history or speech is passed to the inference task.
use super::*;
use tokio::sync::{mpsc, watch};

pub(crate) struct Proposal {
    pub(super) commit: watch::Receiver<Option<u64>>,
    endpoint: ai::AiEndpoint,
    system: String,
    user: String,
    rx: mpsc::Receiver<ai::AiEvent>,
}

impl Proposal {
    pub(super) fn promote(
        self,
        endpoint: &ai::AiEndpoint,
        system: &str,
        user: &str,
        fast: bool,
    ) -> Option<mpsc::Receiver<ai::AiEvent>> {
        if fast
            && !ai::tools::web_enabled()
            && self.endpoint == *endpoint
            && self.system == system
            && self.user == user
            && (!self.rx.is_closed() || !self.rx.is_empty())
        {
            log::info!("live-bench exact draft promoted");
            Some(self.rx)
        } else {
            log::info!("live-bench draft prompt mismatch");
            None
        }
    }
}

#[cfg(all(feature = "ui-mcp", target_os = "linux"))]
pub(super) fn make_offer(
    rt: &SharedSlintRuntime,
    cfg: &SharedConfig,
) -> Option<stt::overlap::Offer> {
    if !matches!(
        std::env::var("SUFLYOR_LIVE_MODE").as_deref(),
        Ok("draft" | "late")
    ) {
        return None;
    }
    let generation = lock(rt).session_gen;
    let rt = Arc::downgrade(rt);
    let cfg = cfg.clone();
    Some(Arc::new(move |preview| {
        let Some(rt) = rt.upgrade() else { return };
        let source = AudioSource::System;
        let (endpoint, trigger, context, language, coaching) = {
            let c = cfg.read();
            if c.ai_provider != "local"
                || !auto_tile_fast(&c)
                || !auto_allowed(&c, source)
                || c.semantic_uses_question_queue()
                || hybrid_auto_enabled(&c)
                || c.auto_tile_every_line
                || ai::tools::web_enabled()
            {
                return;
            }
            let Some(trigger) = auto_tile_trigger(&preview.text, false, &c.trigger_keywords) else {
                log::info!("live-bench preview no trigger, partial={}", preview.prefix);
                return;
            };
            (
                c.ai_endpoint(false),
                trigger,
                c.meeting_context.clone(),
                c.response_language.clone(),
                c.live_coaching_tiles_enabled,
            )
        };
        let (mut history, revision, scope) = {
            let mut s = lock(&rt);
            if !s.accepts_request(generation) || !s.accepts_audio(source) {
                return;
            }
            s.pending_preview = None;
            (
                s.transcript.clone(),
                s.transcript_revision,
                s.session_request_scope(),
            )
        };
        history.push_back(TranscriptLine {
            source,
            text: preview.text.clone(),
            timestamp_ms: 0,
        });
        let recent = backend_runtime::select_conversation_lines(&history, 8)
            .into_iter()
            .map(|line| {
                let who = match line.source {
                    AudioSource::Mic => "ПОЛЬЗОВАТЕЛЬ",
                    AudioSource::System => "СОБЕСЕДНИК",
                };
                format!("[{who}] {}", line.text)
            })
            .collect::<Vec<_>>();
        let context = overlay_backend::memory::context_for_meeting(&context, Some(&preview.text));
        let (system, user) = backend_runtime::build_fast_auto_tile_prompts(
            &trigger, &recent, &context, &language, coaching,
        );
        let messages = vec![
            ai::ChatMessage {
                role: "system".into(),
                content: ai::MessageContent::Text(system.clone()),
            },
            ai::ChatMessage {
                role: "user".into(),
                content: ai::MessageContent::Text(user.clone()),
            },
        ];
        let commit = preview.commit;
        let Some(rx) = ai::try_preview(endpoint.clone(), messages, commit.clone(), scope) else {
            log::info!("live-bench draft skipped, partial={}", preview.prefix);
            return;
        };
        let mut s = lock(&rt);
        if s.transcript_revision != revision
            || !s.accepts_request(generation)
            || !s.accepts_audio(source)
            || commit.has_changed().is_err()
        {
            return;
        }
        log::info!("live-bench draft started partial={}", preview.prefix);
        s.pending_preview = Some(Proposal {
            commit,
            endpoint,
            system,
            user,
            rx,
        });
    }))
}

#[cfg(not(all(feature = "ui-mcp", target_os = "linux")))]
pub(super) fn make_offer(
    _rt: &SharedSlintRuntime,
    _cfg: &SharedConfig,
) -> Option<stt::overlap::Offer> {
    None
}
