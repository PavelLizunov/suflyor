use serde::{Deserialize, Serialize};

/// Wire protocol used by a resolved AI endpoint. Existing bridge, local and
/// Hermes routes stay on OpenAI Chat Completions compatibility; direct cloud
/// providers use their native, documented APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiProtocol {
    OpenAiCompatible,
    OpenAiResponses,
    AnthropicMessages,
    /// Official Codex app-server account integration using the experimental,
    /// fail-closed no-tools permission contract.
    CodexSubscription,
    SubscriptionAnswers,
}

impl AiProtocol {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai-compatible",
            Self::OpenAiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
            Self::CodexSubscription => "codex-subscription",
            Self::SubscriptionAnswers => "subscription-answers",
        }
    }

    #[must_use]
    pub const fn supports_model_listing(self) -> bool {
        matches!(
            self,
            Self::OpenAiCompatible | Self::OpenAiResponses | Self::CodexSubscription
        )
    }

    #[must_use]
    pub const fn supports_prompt_cache_control(self) -> bool {
        matches!(self, Self::OpenAiCompatible | Self::AnthropicMessages)
    }
}

/// Fully resolved target for one request. The credential is held only in
/// memory; direct-provider keys are loaded from Windows Credential Manager.
#[derive(Clone, PartialEq, Eq)]
pub struct AiEndpoint {
    pub protocol: AiProtocol,
    pub base_url: String,
    pub bearer: String,
    pub model: String,
    /// Optional reasoning effort for the official Codex app-server. Other
    /// protocols ignore it.
    pub reasoning_effort: Option<String>,
    pub is_local: bool,
    /// Snapshot of local catalog reasoning policy. Always `None` for cloud,
    /// P100, and non-local routes so local recipe settings never bleed over.
    pub local_policy: Option<crate::local_ai::catalog::LocalRequestPolicy>,
}

impl AiEndpoint {
    #[must_use]
    pub const fn requires_bearer(&self) -> bool {
        !self.is_local
            && !matches!(
                self.protocol,
                AiProtocol::CodexSubscription | AiProtocol::SubscriptionAnswers
            )
    }

    /// Local inference and account subscriptions do not add per-token cost.
    /// This predates the P100 route; use [`Self::is_cost_free`] for billing
    /// decisions so the remote-but-unmetered P100 gateway is included too.
    #[must_use]
    pub const fn is_unmetered(&self) -> bool {
        self.is_local
            || matches!(
                self.protocol,
                AiProtocol::CodexSubscription | AiProtocol::SubscriptionAnswers
            )
    }

    /// The owner's P100 subscription gateway is REMOTE and still requires a
    /// bearer (`is_local = false`), but it does not bill per token. It is
    /// recognized by its exact fixed origin and OpenAI-compatible protocol,
    /// never by a provider label alone.
    #[must_use]
    pub fn is_unmetered_remote(&self) -> bool {
        self.protocol == AiProtocol::OpenAiCompatible
            && !self.is_local
            && crate::config::p100_origin_allowed(&self.base_url)
    }

    /// True when a request to this endpoint must not add a per-token cost:
    /// local inference, account subscriptions, or the remote P100 gateway.
    /// Network limits and authentication are unaffected.
    #[must_use]
    pub fn is_cost_free(&self) -> bool {
        self.is_unmetered() || self.is_unmetered_remote()
    }

    /// Per-token cost for a completed request, or zero when this endpoint is
    /// cost-free. Cloud providers keep the existing pricing table unchanged.
    #[must_use]
    pub fn billed_microcents(&self, input_tokens: u64, output_tokens: u64) -> u64 {
        if self.is_cost_free() {
            0
        } else {
            super::pricing::cost_microcents(&self.model, input_tokens, output_tokens)
        }
    }

    #[must_use]
    pub const fn accepts_images(&self) -> bool {
        !matches!(self.protocol, AiProtocol::SubscriptionAnswers)
    }
}

impl std::fmt::Debug for AiEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AiEndpoint")
            .field("protocol", &self.protocol)
            .field("model", &self.model)
            .field("has_reasoning_effort", &self.reasoning_effort.is_some())
            .field("is_local", &self.is_local)
            .field("has_base_url", &!self.base_url.trim().is_empty())
            .field("has_credential", &!self.bearer.trim().is_empty())
            .finish()
    }
}

/// Frontend-visible event stream. `Tool` says the model called a tool
/// (`name`) with `detail` (its query or page host); it is status only and
/// does not change the answer text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiEvent {
    Start {
        id: String,
    },
    Delta {
        text: String,
    },
    Tool {
        name: String,
        detail: String,
    },
    Done {
        reason: String,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rate_limit: Option<crate::RateLimit>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: MessageContent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String, // "data:image/jpeg;base64,..."
}
