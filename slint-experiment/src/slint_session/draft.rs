//! One revocable local proposal per session. No reference to tile dispatch,
//! history or speech is passed to the inference task.
use super::*;
use tokio::sync::{mpsc, watch};

pub(crate) struct Proposal {
    commit: watch::Receiver<Option<u64>>,
    endpoint: ai::AiEndpoint,
    system: String,
    user: String,
    rx: mpsc::Receiver<ai::AiEvent>,
}

impl Proposal {
    pub(super) fn confirms(&self, source: AudioSource, segment: u64) -> bool {
        source == AudioSource::System && *self.commit.borrow() == Some(segment)
    }

    fn revoked(&self) -> bool {
        self.commit.has_changed().is_err() && self.commit.borrow().is_none()
    }

    pub(super) fn promote(
        self,
        endpoint: &ai::AiEndpoint,
        system: &str,
        user: &str,
        fast: bool,
    ) -> Option<mpsc::Receiver<ai::AiEvent>> {
        if self.commit.borrow().is_some()
            && fast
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
        if preview.commit.has_changed().is_err() {
            return;
        }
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
            // A late callback cannot evict a newer turn or a result that is
            // already awaiting dispatch to the normal transcript consumer.
            s.pending_preview.take_if(|p| p.revoked());
            if s.pending_preview.is_some() || preview.commit.has_changed().is_err() {
                return;
            }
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
        if s.pending_preview.is_some()
            || s.transcript_revision != revision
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn sample() -> (
        Proposal,
        watch::Sender<Option<u64>>,
        mpsc::Sender<ai::AiEvent>,
    ) {
        let (decision, commit) = watch::channel(None);
        let (writer, rx) = mpsc::channel(8);
        let draft = Proposal {
            commit,
            endpoint: ai::AiEndpoint {
                protocol: ai::AiProtocol::OpenAiCompatible,
                base_url: "http://127.0.0.1:19211/v1".into(),
                bearer: String::new(),
                model: "test-local".into(),
                reasoning_effort: None,
                is_local: true,
                local_policy: None,
            },
            system: "language A".into(),
            user: "Can I keep it open?".into(),
            rx,
        };
        (draft, decision, writer)
    }

    fn write_delta(writer: &mpsc::Sender<ai::AiEvent>) {
        writer
            .try_send(ai::AiEvent::Delta {
                text: "private draft".into(),
            })
            .unwrap();
    }

    #[test]
    fn buffered_text_does_not_confirm_itself() {
        for revoke in [false, true] {
            let (proposal, decision, tx) = sample();
            let ep = proposal.endpoint.clone();
            write_delta(&tx);
            if revoke {
                drop(decision);
            }
            assert_eq!(proposal.revoked(), revoke);
            assert!(!proposal.confirms(AudioSource::System, 0));
            assert!(proposal
                .promote(&ep, "language A", "Can I keep it open?", true)
                .is_none());
            assert!(tx.is_closed());
        }
    }

    #[test]
    fn only_matching_segment_can_consume_a_proposal() {
        let (proposal, decision, tx) = sample();
        write_delta(&tx);
        decision.send_replace(Some(37));
        drop(decision);
        assert!(!proposal.revoked());
        assert!(proposal.confirms(AudioSource::System, 37));
        assert!(!proposal.confirms(AudioSource::Mic, 37));
        assert!(!proposal.confirms(AudioSource::System, 38));
    }

    #[test]
    fn reject_changed_input_even_after_recognition() {
        for (system, question, model, fast) in [
            ("language B", "Can I keep it open?", "test-local", true),
            ("language A", "I cannot keep it open.", "test-local", true),
            ("language A", "Can I keep it open?", "other", true),
            ("language A", "Can I keep it open?", "test-local", false),
        ] {
            let (proposal, decision, tx) = sample();
            let mut ep = proposal.endpoint.clone();
            ep.model = model.into();
            decision.send_replace(Some(1));
            write_delta(&tx);
            assert!(proposal.promote(&ep, system, question, fast).is_none());
            assert!(tx
                .try_send(ai::AiEvent::Delta {
                    text: "late".into()
                })
                .is_err());
        }
    }

    #[test]
    fn cancel_scope_discards_late_results_and_never_updates_history() {
        let (proposal, _decision, tx) = sample();
        let mut state = SlintRuntime::default();
        state.pending_preview = Some(proposal);
        write_delta(&tx);
        state.begin_stop();
        assert!(state.pending_preview.is_none());
        assert!(tx.is_closed());
        assert!(state.transcript.is_empty());
        assert!(state.qa_cache.is_empty());
        assert!(state.last_answer.is_none());
    }
}
