//! A local preview has no tile, journal, cache entry, speech or output
//! channel. The normal transcript consumer is the only possible claimant.
use super::*;
use overlay_backend::{config::Config, local_ai};
use tokio::sync::watch;

pub(crate) struct Proposal {
    commit: watch::Receiver<Option<u64>>,
    prepared: ai::PreparedLiveRequest,
}

impl Proposal {
    fn revoked(&self) -> bool {
        self.prepared.expired()
            || self.commit.has_changed().is_err() && self.commit.borrow().is_none()
    }

    pub(super) fn take(
        state: &mut SlintRuntime,
        source: AudioSource,
        segment: u64,
    ) -> Option<ai::PreparedLiveRequest> {
        // Even an intervening mic transcript invalidates the context snapshot.
        let p = state.pending_preview.take()?;
        if source == AudioSource::System && *p.commit.borrow() == Some(segment) {
            Some(p.prepared)
        } else {
            None
        }
    }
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
        let (endpoint, trigger, context, language, coaching) = {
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
            )
        };
        let (mut history, revision, scope) = {
            let mut s = lock(&rt);
            if !s.accepts_request(generation) || !s.accepts_audio(source) {
                return;
            }
            s.pending_preview.take_if(|p| p.revoked());
            if s.pending_preview.is_some() || s.active_semantic().is_some() {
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
        let recent = recent_for_auto(&history);
        let context = overlay_backend::memory::context_for_meeting(&context, Some(&preview.text));
        let (system, user) = backend_runtime::build_fast_auto_tile_prompts(
            &trigger, &recent, &context, &language, coaching,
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
        let mut s = lock(&rt);
        if s.pending_preview.is_some()
            || s.transcript_revision != revision
            || !s.accepts_request(generation)
            || !s.accepts_audio(source)
            || !matches!(commit.has_changed(), Ok(false))
        {
            return;
        }
        s.pending_preview = Some(Proposal { commit, prepared });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
