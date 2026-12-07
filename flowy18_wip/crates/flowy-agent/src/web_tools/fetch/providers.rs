//! Fixed remote extraction adapters; provider tools never reach the model.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use flowy_agent_core::CancelToken;
use flowy_mcp::RemoteError;
use flowy_mcp::remote::{
    DEFAULT_MAX_RESPONSE_BYTES, RemoteMcpClient, RemoteProfile, RemoteTool,
};
use serde_json::{Value, json};
use url::Url;

use super::provider_reply::parse_reply;
use super::service::FetchedPage;
use super::types::Extractor;
use crate::web_tools::search::remote_adapter::ReadyCache;
use crate::web_tools::search::{
    EXA_ENDPOINT, PARALLEL_ENDPOINT, RemoteToolHost, YOU_ENDPOINT,
};
use crate::web_tools::types::ProviderError;

/// Exa accepts characters, while the MCP transport caps decoded JSON at
/// [`DEFAULT_MAX_RESPONSE_BYTES`]. Eight bytes per character leaves room for
/// worst-case UTF-8 + JSON escaping and the surrounding response envelope.
pub(super) const EXA_MAX_CHARACTERS: usize = DEFAULT_MAX_RESPONSE_BYTES / 16;

/// One extraction backend, replaceable without reaching a live service.
#[async_trait]
pub(super) trait FetchProvider: Send + Sync {
    fn id(&self) -> &'static str;

    async fn fetch(
        &self,
        url: &Url,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<FetchedPage, ProviderError>;
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FetchSource {
    Parallel,
    Exa,
    You,
}

impl FetchSource {
    pub(super) const fn extractor(self) -> Extractor {
        match self {
            Self::Parallel => Extractor::Parallel,
            Self::Exa => Extractor::Exa,
            Self::You => Extractor::You,
        }
    }

    const fn tool(self) -> &'static str {
        match self {
            Self::Parallel => "web_fetch",
            Self::Exa => "web_fetch_exa",
            Self::You => "you-extract",
        }
    }

    const fn endpoint(self) -> &'static str {
        match self {
            Self::Parallel => PARALLEL_ENDPOINT,
            Self::Exa => EXA_ENDPOINT,
            Self::You => YOU_ENDPOINT,
        }
    }

    fn arguments(self, url: &Url) -> Value {
        match self {
            Self::Parallel => json!({
                "urls": [url.as_str()],
                "full_content": true,
                "allow_live_fetch": true,
            }),
            Self::Exa => json!({
                "urls": [url.as_str()],
                "maxCharacters": EXA_MAX_CHARACTERS,
            }),
            // The keyless endpoint accepts only url; other options are
            // ignored upstream, so do not promise a forced live crawl.
            Self::You => json!({"url": url.as_str()}),
        }
    }

    fn validate(self, tools: &[RemoteTool]) -> Result<(), ProviderError> {
        let tool = tools
            .iter()
            .find(|tool| tool.name == self.tool())
            .ok_or(ProviderError::new("tool_missing"))?;
        let schema = &tool.input_schema;
        let expected: &[(&str, &str)] = match self {
            Self::Parallel => &[
                ("urls", "array"),
                ("full_content", "boolean"),
                ("allow_live_fetch", "boolean"),
            ],
            Self::Exa => &[("urls", "array"), ("maxCharacters", "number")],
            Self::You => &[("url", "string")],
        };
        let matches = expected.iter().all(|(name, kind)| {
            schema
                .get("properties")
                .and_then(|properties| properties.get(name))
                .and_then(|property| property.get("type"))
                .and_then(Value::as_str)
                == Some(*kind)
        });
        let required_known = schema
            .get("required")
            .and_then(Value::as_array)
            .is_none_or(|required| {
                required.iter().all(|argument| {
                    expected
                        .iter()
                        .any(|(name, _)| argument.as_str() == Some(*name))
                })
            });
        if matches && required_known {
            Ok(())
        } else {
            Err(ProviderError::new("schema_mismatch"))
        }
    }
}

pub(super) struct RemoteFetchProvider {
    source: FetchSource,
    host: Arc<dyn RemoteToolHost>,
    ready: ReadyCache,
    cooldown_until: Mutex<Option<Instant>>,
}

impl fmt::Debug for RemoteFetchProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteFetchProvider")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl RemoteFetchProvider {
    pub(super) fn new(source: FetchSource) -> Result<Self, RemoteError> {
        let client =
            RemoteMcpClient::new(source.endpoint(), RemoteProfile::default())?;
        Ok(Self::with_host(source, Arc::new(client)))
    }

    pub(super) fn with_host(
        source: FetchSource,
        host: Arc<dyn RemoteToolHost>,
    ) -> Self {
        Self {
            source,
            host,
            ready: ReadyCache::default(),
            cooldown_until: Mutex::new(None),
        }
    }

    async fn ensure_ready(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        if !self.ready.is_ready() {
            let tools = self
                .host
                .list_tools(deadline, cancel)
                .await
                .map_err(|error| ProviderError::from(&error))?;
            self.source.validate(&tools)?;
            self.ready.mark_ready();
        }
        Ok(())
    }
}

#[async_trait]
impl FetchProvider for RemoteFetchProvider {
    fn id(&self) -> &'static str {
        self.source.extractor().provider()
    }

    async fn fetch(
        &self,
        url: &Url,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<FetchedPage, ProviderError> {
        if self
            .cooldown_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| until > Instant::now())
        {
            return Err(ProviderError::new("rate_limited"));
        }
        let result = self.fetch_ready(url, deadline, cancel).await;
        if let Err(error) = &result
            && error.category == "rate_limited"
        {
            *self
                .cooldown_until
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(
                Instant::now()
                    + Duration::from_secs(
                        error.retry_after_secs.unwrap_or(60).clamp(1, 300),
                    ),
            );
        }
        result
    }
}

impl RemoteFetchProvider {
    async fn fetch_ready(
        &self,
        url: &Url,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<FetchedPage, ProviderError> {
        self.ensure_ready(deadline, cancel).await?;
        match self
            .host
            .call_tool(
                self.source.tool(),
                self.source.arguments(url),
                deadline,
                cancel,
            )
            .await
        {
            Ok(output) => parse_reply(self.source, url, output),
            Err(error) => {
                if matches!(
                    error,
                    RemoteError::Protocol(_) | RemoteError::Rpc { .. }
                ) {
                    self.ready.invalidate();
                }
                Err(ProviderError::from(&error))
            }
        }
    }
}

pub(super) fn default_providers() -> Vec<Arc<dyn FetchProvider>> {
    [FetchSource::Parallel, FetchSource::Exa, FetchSource::You]
        .into_iter()
        .filter_map(|source| match RemoteFetchProvider::new(source) {
            Ok(provider) => {
                let provider: Arc<dyn FetchProvider> = Arc::new(provider);
                Some(provider)
            }
            Err(error) => {
                tracing::info!(
                    target: "flowy.web_tools",
                    provider = source.extractor().provider(),
                    category = error.category(),
                    "fetch provider unavailable"
                );
                None
            }
        })
        .collect()
}
