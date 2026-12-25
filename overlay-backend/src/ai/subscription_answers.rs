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

    fn allow_unless_config_locked(cfg: &Config) -> Result<()> {
        check_switch_allowed(cfg, false, &|| true)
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
}
