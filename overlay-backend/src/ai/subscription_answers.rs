use anyhow::{anyhow, Result};

use super::{ChatMessage, MessageContent};
use crate::config::{self, Config, SharedConfig};
use crate::deep_lock;
use crate::guided_setup::subscription::{Operation, ServiceCatalogue};

/// Test an explicitly selected alias against the saved/discoverable identity, then persist it.
/// `can_commit` is a non-blocking cancellation check and must not acquire `cfg`'s lock.
pub async fn probe_and_select_subscription_answer(
    cfg: &SharedConfig,
    alias: &str,
    can_commit: impl Fn() -> bool,
) -> Result<()> {
    let messages = [ChatMessage {
        role: "user".into(),
        content: MessageContent::Text("Reply with OK.".into()),
    }];
    let check = |snapshot: &Config| {
        check_switch_allowed(snapshot, deep_lock::deep_lock_active(), &can_commit)
    };
    select_after_probe(cfg, alias, check, answer(alias, &messages), config::save).await
}

async fn select_after_probe(
    cfg: &SharedConfig,
    alias: &str,
    check: impl Fn(&Config) -> Result<()>,
    probe: impl std::future::Future<Output = Result<String>>,
    save: impl FnOnce(&Config) -> Result<()>,
) -> Result<()> {
    let before = cfg.read().clone();
    check(&before)?;
    if probe.await?.trim().is_empty() {
        return Err(anyhow!("The subscription model returned no answer"));
    }
    let mut current = cfg.write();
    if !current.same_answer_and_vision_routes(&before) {
        return Err(anyhow!(
            "The AI route changed while testing the subscription answer"
        ));
    }
    let mut next = current.clone();
    next.set_subscription_answer_route(alias)?;
    check(&current)?;
    save(&next).map_err(|_| anyhow!("Could not save the subscription answer model"))?;
    *current = next;
    Ok(())
}

fn check_switch_allowed(
    cfg: &Config,
    deep_locked: bool,
    can_commit: &impl Fn() -> bool,
) -> Result<()> {
    if cfg.deep_lock || deep_locked {
        return Err(anyhow!(deep_lock::BLOCKED_ERROR));
    }
    if !can_commit() {
        return Err(anyhow!("Subscription answer selection cancelled"));
    }
    Ok(())
}

pub(super) async fn answer(alias: &str, messages: &[ChatMessage]) -> Result<String> {
    let (text, _) = answer_with_limit(alias, messages, 4096).await?;
    Ok(text)
}

pub(super) async fn answer_with_limit(
    alias: &str,
    messages: &[ChatMessage],
    max_tokens: u32,
) -> Result<(String, String)> {
    if alias.trim().is_empty() {
        return Err(anyhow!("Select a subscription answer model"));
    }
    let prompt = answer_prompt(messages)?;
    let catalogue = ServiceCatalogue::load("").await?;
    let access = catalogue.connect(Operation::Answers, alias).await?;
    let (text, finish_reason) = access.answer_with_limit(&prompt, max_tokens).await?;
    Ok((text, finish_reason.unwrap_or_else(|| "stop".into())))
}

fn answer_prompt(messages: &[ChatMessage]) -> Result<String> {
    let mut prompt = String::new();
    let mut has_question = false;
    for message in messages {
        let MessageContent::Text(text) = &message.content else {
            return Err(anyhow!("Subscription answers support plain text only"));
        };
        let label = match message.role.as_str() {
            "system" => "Instructions",
            "user" => {
                has_question |= !text.trim().is_empty();
                "User"
            }
            "assistant" => "Assistant",
            _ => {
                return Err(anyhow!(
                    "Subscription answers support plain text history only"
                ))
            }
        };
        if !prompt.is_empty() {
            prompt.push_str("\n\n");
        }
        prompt.push_str(label);
        prompt.push_str(":\n");
        prompt.push_str(text);
    }
    if !has_question {
        return Err(anyhow!("Subscription answers require a text question"));
    }
    Ok(prompt)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::ai::{self, AiProtocol};

    fn allow_unless_config_locked(cfg: &Config) -> Result<()> {
        check_switch_allowed(cfg, false, &|| true)
    }

    #[test]
    fn live_text_uses_the_existing_question_and_context() {
        let context = "Synthetic job context";
        let question = "What's a reverse proxy?";
        let transcript = [format!("[System] {question}")];
        for fast in [false, true] {
            for typed in [false, true] {
                let lines = if typed { &[][..] } else { &transcript[..] };
                let messages = ai::build_live_request(
                    context,
                    "en",
                    lines,
                    None,
                    typed.then_some(question),
                    fast,
                );
                let prompt = answer_prompt(&messages).unwrap();
                assert!(prompt.starts_with("Instructions:\n"));
                assert!(prompt.contains("\n\nUser:\n"));
                assert!(prompt.contains(question));
                assert!(prompt.contains(context));
            }
        }
    }

    #[tokio::test]
    async fn image_and_tool_history_fail_before_any_subscription_io() {
        let cfg = Config {
            ai_provider: "subscription".into(),
            subscription_answer_id: "answers/fixture".into(),
            ..Config::defaults()
        };
        let image = ai::build_live_request(
            "",
            "en",
            &[],
            Some("data:image/png;base64,fixture"),
            None,
            false,
        );
        let tool = vec![ChatMessage {
            role: "tool".into(),
            content: MessageContent::Text("Tool result".into()),
        }];
        for messages in [image, tool] {
            let (tx, mut rx) = tokio::sync::mpsc::channel(2);
            let error = ai::stream::stream_inner(
                cfg.ai_endpoint(false),
                messages,
                128,
                true,
                false,
                crate::local_ai::catalog::RequestMode::Deep,
                tx,
                0,
                std::time::Instant::now(),
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("plain text"));
            assert!(matches!(
                rx.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
            ));
        }
        assert!(answer("", &[]).await.is_err());
        assert!(answer_prompt(&[]).is_err());
    }

    #[test]
    fn subscription_has_no_bridge_and_preserves_vision() {
        let mut cfg = Config {
            ai_provider: "local".into(),
            ai_local_vision: true,
            ai_local_base_url: "https://local.invalid/v1".into(),
            ai_local_bearer: "synthetic-local-key".into(),
            ai_local_model: "synthetic-local-vision".into(),
            vision_provider: "same".into(),
            ai_base_url: "https://bridge.invalid/v1".into(),
            ai_bearer: "synthetic-bridge-key".into(),
            ..Config::defaults()
        };
        let vision_before = cfg.vision_endpoint().unwrap();
        cfg.set_subscription_answer_route("fixture/answer").unwrap();
        let answer_endpoint = cfg.ai_endpoint(false);
        assert_eq!(answer_endpoint.protocol, AiProtocol::SubscriptionAnswers);
        assert_eq!(answer_endpoint.model, "fixture/answer");
        assert!(answer_endpoint.base_url.is_empty());
        assert!(answer_endpoint.bearer.is_empty());
        assert!(cfg.endpoint_has_auth(&answer_endpoint));
        assert!(cfg.text_route_rejects_screenshots());
        assert!(!answer_endpoint.accepts_images());
        assert!(answer_endpoint.is_cost_free());
        for endpoint in [cfg.ai_endpoint(true), cfg.ai_endpoint_cloud()] {
            assert_eq!(endpoint.protocol, AiProtocol::SubscriptionAnswers);
            assert!(endpoint.base_url.is_empty());
            assert!(!cfg.endpoint_has_auth(&endpoint));
        }
        assert_eq!(cfg.vision_provider, "local");
        let vision_after = cfg.vision_endpoint().unwrap();
        assert_eq!(vision_after.protocol, vision_before.protocol);
        assert_eq!(vision_after.base_url, vision_before.base_url);
        assert_eq!(vision_after.model, vision_before.model);
        assert_eq!(vision_after.bearer, vision_before.bearer);
        assert_eq!(cfg.ai_base_url, "https://bridge.invalid/v1");
        assert_eq!(cfg.ai_bearer, "synthetic-bridge-key");
        assert!(ai::provider::endpoint_path(answer_endpoint.protocol).is_err());
        let _guard = crate::guided_setup::p100::live_state_test_lock();
        cfg.set_p100_route(
            config::P100_RELEASE_BASE_URL,
            "legacy-p100",
            "synthetic-scoped-key",
        );
        assert_eq!(
            cfg.ai_endpoint(false).protocol,
            AiProtocol::OpenAiCompatible
        );
        assert_eq!(cfg.ai_endpoint(false).model, "legacy-p100");
    }

    #[tokio::test]
    async fn refusal_empty_reply_cancellation_and_route_change_do_not_save() {
        use std::cell::Cell;
        use std::future::ready;

        let cfg = config::shared_from(Config::defaults());
        let before = cfg.read().ai_provider.clone();
        let permitted = Cell::new(true);
        let save = |_: &Config| -> Result<()> { panic!("a rejected model must not be saved") };
        for probe in [Err(anyhow!("Denied")), Ok("  ".into())] {
            assert!(select_after_probe(
                &cfg,
                "fixture/answer",
                allow_unless_config_locked,
                ready(probe),
                save
            )
            .await
            .is_err());
        }
        let cancel_during_probe = async {
            permitted.set(false);
            Ok("OK".into())
        };
        let check_cancel =
            |snapshot: &Config| check_switch_allowed(snapshot, false, &|| permitted.get());
        assert!(select_after_probe(
            &cfg,
            "fixture/answer",
            check_cancel,
            cancel_during_probe,
            save
        )
        .await
        .is_err());
        let edit_during_probe = async {
            cfg.write().ai_model = "new-bridge-model".into();
            Ok("OK".into())
        };
        assert!(select_after_probe(
            &cfg,
            "fixture/answer",
            allow_unless_config_locked,
            edit_during_probe,
            save
        )
        .await
        .is_err());
        cfg.write().deep_lock = true;
        let probed = Cell::new(false);
        let probe = async {
            probed.set(true);
            Ok("OK".into())
        };
        assert!(select_after_probe(
            &cfg,
            "fixture/answer",
            allow_unless_config_locked,
            probe,
            save
        )
        .await
        .is_err());
        assert!(!probed.get());
        assert_eq!(cfg.read().ai_provider, before);
        assert!(cfg.read().subscription_answer_id.is_empty());
    }

    #[tokio::test]
    async fn selection_is_published_only_after_successful_save() {
        let cfg = config::shared_from(Config::defaults());
        let before = cfg.read().clone();
        let alias = "fixture/answer";
        assert!(select_after_probe(
            &cfg,
            alias,
            allow_unless_config_locked,
            async { Ok("OK".into()) },
            |_| Err(anyhow!("Disk error"))
        )
        .await
        .is_err());
        assert_eq!(cfg.read().ai_provider, before.ai_provider);
        assert!(cfg.read().subscription_answer_id.is_empty());
        select_after_probe(
            &cfg,
            alias,
            allow_unless_config_locked,
            async { Ok("OK".into()) },
            |next| {
                assert_eq!(next.subscription_answer_id, alias);
                assert_eq!(next.ai_provider, "subscription");
                assert_eq!(next.vision_provider, before.vision_provider);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(cfg.read().subscription_answer_id, alias);
    }
}
