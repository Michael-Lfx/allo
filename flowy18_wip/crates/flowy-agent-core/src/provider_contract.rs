//! Async streaming `ModelProvider` contract, pinned model IDs, and structured errors.

use std::fmt;
use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Deserializer, Serialize};

use crate::types::{CancelToken, Message};

const FLOATING_ALIAS_TOKENS: &[&str] =
    &["latest", "auto", "default", "current"];

/// Immutable pinned model identifier that rejects floating aliases (e.g. `:latest`, `-latest`, `/auto`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct PinnedModelId(String);

impl PinnedModelId {
    /// Parses and validates a pinned model identifier.
    pub fn parse(raw: impl Into<String>) -> Result<Self, ProviderError> {
        let raw = raw.into();
        if raw.is_empty() || raw.chars().any(char::is_whitespace) {
            return Err(ProviderError::InvalidRequest {
                message: "model id must be non-empty and contain no whitespace"
                    .to_owned(),
            });
        }
        if raw.chars().any(char::is_control) {
            return Err(ProviderError::InvalidRequest {
                message: "model id must not contain control characters"
                    .to_owned(),
            });
        }
        if raw.contains(['?', '#']) || raw.ends_with(['/', ':', '@', '-', '_'])
        {
            return Err(ProviderError::InvalidRequest {
                message: format!(
                    "model id '{raw}' contains query/fragment chars or trailing delimiter"
                ),
            });
        }
        let lower = raw.to_ascii_lowercase();
        if let Some(last_segment) =
            lower.rsplit([':', '-', '/', '@', '_']).next()
            && FLOATING_ALIAS_TOKENS.contains(&last_segment)
        {
            return Err(ProviderError::InvalidRequest {
                message: format!(
                    "model id '{raw}' uses floating alias '{last_segment}'; pin an explicit versioned model id"
                ),
            });
        }
        Ok(Self(raw))
    }

    /// Returns the pinned model identifier string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for PinnedModelId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for PinnedModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Scheduling priority hint attached to each provider request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriorityHint {
    /// Interactive user-facing Router turn requiring lowest tail latency.
    ForegroundInteractive,
    /// Background homogeneous Work execution turn.
    BackgroundWork,
    /// Deferrable maintenance such as compaction or memory consolidation.
    Maintenance,
}

/// Structured, machine-actionable error taxonomy returned by [`ModelProvider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// Upstream rate limit hit; callers should respect `retry_after_ms` when present.
    RateLimited {
        retry_after_ms: Option<u64>,
        message: String,
    },
    /// Transient transport or upstream 5xx failure safe for bounded backoff retry.
    TransientUpstream {
        status_code: Option<u16>,
        message: String,
    },
    /// Credentials missing, revoked, or unauthorized (never auto-retry).
    AuthFailed { message: String },
    /// Prompt + history exceeded the model's context window (trigger compaction).
    ContextLimitExceeded {
        requested_tokens: Option<u64>,
        limit_tokens: Option<u64>,
        message: String,
    },
    /// Inference endpoint is currently saturated with concurrent work.
    EndpointBusy {
        retry_after_ms: Option<u64>,
        message: String,
    },
    /// Target endpoint is unreachable or shut down.
    EndpointOffline { message: String },
    /// Caller supplied malformed parameters or an unpinned model identifier.
    InvalidRequest { message: String },
    /// Request terminated cleanly via [`CancelToken`].
    Cancelled,
}

impl ProviderError {
    /// Returns `true` when bounded retry with backoff is safe and meaningful.
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::TransientUpstream { .. }
                | Self::EndpointBusy { .. }
        )
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited {
                retry_after_ms,
                message,
            } => write!(
                f,
                "provider rate limited (retry_after_ms={retry_after_ms:?}): {message}"
            ),
            Self::TransientUpstream {
                status_code,
                message,
            } => write!(
                f,
                "transient upstream provider error (status={status_code:?}): {message}"
            ),
            Self::AuthFailed { message } => {
                write!(f, "provider authentication failed: {message}")
            }
            Self::ContextLimitExceeded {
                requested_tokens,
                limit_tokens,
                message,
            } => write!(
                f,
                "context limit exceeded (requested={requested_tokens:?}, limit={limit_tokens:?}): {message}"
            ),
            Self::EndpointBusy {
                retry_after_ms,
                message,
            } => write!(
                f,
                "provider endpoint busy (retry_after_ms={retry_after_ms:?}): {message}"
            ),
            Self::EndpointOffline { message } => {
                write!(f, "provider endpoint offline: {message}")
            }
            Self::InvalidRequest { message } => {
                write!(f, "invalid provider request: {message}")
            }
            Self::Cancelled => f.write_str("provider request cancelled"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// Incremental event emitted by [`ModelProvider::stream_completion`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStreamEvent {
    /// Incremental assistant text chunk.
    TextDelta(String),
    /// Incremental tool call payload chunk.
    ToolCallDelta {
        call_id: String,
        name: String,
        arguments_delta: String,
    },
    /// Token accounting reported by the provider.
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        cached_input_tokens: u64,
    },
    /// Stream reached a terminal stop reason.
    Completed { stop_reason: String },
}

/// Minimal completion request accepted by [`ModelProvider`].
#[derive(Clone, Debug)]
pub struct ModelRequest {
    pub model: PinnedModelId,
    pub priority: PriorityHint,
    pub system_prompt: String,
    pub messages: Vec<Message>,
    pub cancel: CancelToken,
}

/// Boxed async stream of incremental completion events.
pub type ModelEventStream =
    Pin<Box<dyn Stream<Item = Result<ModelStreamEvent, ProviderError>> + Send>>;

/// Wraps an in-memory sequence of events into a [`ModelEventStream`].
pub fn model_event_stream<I>(events: I) -> ModelEventStream
where
    I: IntoIterator<Item = Result<ModelStreamEvent, ProviderError>>,
    I::IntoIter: Send + 'static,
{
    Box::pin(futures::stream::iter(events))
}

/// Host-owned async streaming model provider abstraction.
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// Stable provider identifier used for telemetry and error diagnostics.
    fn provider_name(&self) -> &str;

    /// Initiates a cancellable streaming completion request.
    async fn stream_completion(
        &self,
        request: ModelRequest,
    ) -> Result<ModelEventStream, ProviderError>;
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::{
        ModelEventStream, ModelProvider, ModelRequest, ModelStreamEvent,
        PinnedModelId, PriorityHint, ProviderError,
    };
    use crate::types::{
        CancelToken, ContentBlock, Message, MessageSource, Role,
    };

    struct StubProvider;

    #[async_trait::async_trait]
    impl ModelProvider for StubProvider {
        fn provider_name(&self) -> &'static str {
            "stub-cloud"
        }

        async fn stream_completion(
            &self,
            request: ModelRequest,
        ) -> Result<ModelEventStream, ProviderError> {
            if request.cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let events = vec![
                Ok(ModelStreamEvent::TextDelta(format!(
                    "model={};priority={:?};msgs={}",
                    request.model.as_str(),
                    request.priority,
                    request.messages.len()
                ))),
                Ok(ModelStreamEvent::ToolCallDelta {
                    call_id: "call-1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments_delta: r#"{"path":"a.txt"}"#.to_owned(),
                }),
                Ok(ModelStreamEvent::Usage {
                    input_tokens: 120,
                    output_tokens: 24,
                    cached_input_tokens: 80,
                }),
                Ok(ModelStreamEvent::Completed {
                    stop_reason: "stop".to_owned(),
                }),
            ];
            Ok(super::model_event_stream(events))
        }
    }

    #[test]
    fn pinned_model_id_rejects_floating_aliases_and_accepts_pinned_versions() {
        for bad in [
            "",
            "  ",
            "gpt-4o-latest",
            "claude-3-5-sonnet:latest",
            "qwen3:LATEST",
            "model/latest",
            "router:auto",
            "openrouter/auto",
            "provider/default",
            "provider/current",
            "claude-sonnet-default",
            "claude-sonnet-current",
            "model@latest",
            "model_latest",
            "gpt-4o-latest/",
            "gpt-4o-latest-",
            "gpt-4o:latest?x=1",
            "gpt-4.1 latest",
            "latest",
            "auto",
            "default",
            "bad\nmodel",
        ] {
            assert!(
                matches!(
                    PinnedModelId::parse(bad),
                    Err(ProviderError::InvalidRequest { .. })
                ),
                "floating or malformed model id '{bad}' must be rejected"
            );
            let encoded = serde_json::to_string(bad).expect("encode string");
            assert!(
                serde_json::from_str::<PinnedModelId>(&encoded).is_err(),
                "serde Deserialize must reject floating or malformed model id '{bad}'"
            );
        }

        for good in [
            "claude-sonnet-4-20250514",
            "gpt-4.1-2025-04-14",
            "deepseek-chat-v3-0324",
            "gemini-2.5-pro-05-06",
        ] {
            let parsed =
                PinnedModelId::parse(good).expect("pinned model id accepted");
            assert_eq!(parsed.as_str(), good);
            assert_eq!(parsed.to_string(), good);
        }
    }

    #[test]
    fn provider_error_retry_classification_and_display() {
        let retryable = [
            ProviderError::RateLimited {
                retry_after_ms: Some(500),
                message: "429".to_owned(),
            },
            ProviderError::TransientUpstream {
                status_code: Some(503),
                message: "unavailable".to_owned(),
            },
            ProviderError::EndpointBusy {
                retry_after_ms: None,
                message: "queue full".to_owned(),
            },
        ];
        for err in &retryable {
            assert!(err.is_retryable());
            assert_ne!(err.to_string(), "");
        }

        let terminal = [
            ProviderError::AuthFailed {
                message: "401".to_owned(),
            },
            ProviderError::ContextLimitExceeded {
                requested_tokens: Some(200_000),
                limit_tokens: Some(128_000),
                message: "too long".to_owned(),
            },
            ProviderError::EndpointOffline {
                message: "conn refused".to_owned(),
            },
            ProviderError::InvalidRequest {
                message: "bad arg".to_owned(),
            },
            ProviderError::Cancelled,
        ];
        for err in &terminal {
            assert!(!err.is_retryable());
            assert_ne!(err.to_string(), "");
        }
    }

    #[tokio::test]
    async fn model_provider_streams_and_honors_cancel_token() {
        let provider = StubProvider;
        assert_eq!(provider.provider_name(), "stub-cloud");

        let cancel = CancelToken::new();
        let req = ModelRequest {
            model: PinnedModelId::parse("gpt-4.1-2025-04-14").expect("valid"),
            priority: PriorityHint::ForegroundInteractive,
            system_prompt: "system".to_owned(),
            messages: vec![Message {
                id: "msg-1".to_owned(),
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "hello".to_owned(),
                }],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            }],
            cancel: cancel.clone(),
        };
        let mut stream = provider.stream_completion(req).await.expect("stream");
        let mut collected = Vec::new();
        while let Some(item) = stream.next().await {
            collected.push(item.expect("event ok"));
        }
        assert_eq!(collected.len(), 4);
        assert!(matches!(
            &collected[3],
            ModelStreamEvent::Completed { stop_reason } if stop_reason == "stop"
        ));

        cancel.cancel();
        let cancelled_req = ModelRequest {
            model: PinnedModelId::parse("gpt-4.1-2025-04-14").expect("valid"),
            priority: PriorityHint::Maintenance,
            system_prompt: String::new(),
            messages: Vec::new(),
            cancel,
        };
        assert_eq!(
            provider.stream_completion(cancelled_req).await.err(),
            Some(ProviderError::Cancelled)
        );
    }
}
