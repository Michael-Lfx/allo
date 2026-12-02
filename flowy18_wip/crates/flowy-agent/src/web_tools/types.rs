//! Shared types for the built-in web tools.

use std::fmt;
use std::time::Instant;

use async_trait::async_trait;
use flowy_agent_core::CancelToken;
use flowy_mcp::RemoteError;

/// Results returned when the model does not ask for a number.
pub const DEFAULT_MAX_RESULTS: usize = 5;
/// Upper bound regardless of what the model asks for.
pub const HARD_MAX_RESULTS: usize = 10;
/// Longest accepted query, in characters.
pub const MAX_QUERY_CHARS: usize = 400;

/// A validated `web_search` request.
///
/// `Debug` deliberately omits the query text so that `{:?}` can never put a
/// user's search terms into a log line.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchRequest {
    query: String,
    max_results: usize,
}

impl SearchRequest {
    /// Normalise whitespace and validate. The error text is static and safe
    /// to show to the model.
    pub fn new(
        query: &str,
        max_results: Option<u64>,
    ) -> Result<Self, &'static str> {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() {
            return Err("query must not be empty");
        }
        if query.chars().count() > MAX_QUERY_CHARS {
            return Err("query is too long");
        }
        let max_results = max_results.map_or(DEFAULT_MAX_RESULTS, |count| {
            usize::try_from(count)
                .unwrap_or(HARD_MAX_RESULTS)
                .clamp(1, HARD_MAX_RESULTS)
        });
        Ok(Self { query, max_results })
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[must_use]
    pub const fn max_results(&self) -> usize {
        self.max_results
    }
}

impl fmt::Debug for SearchRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchRequest")
            .field("query_chars", &self.query.chars().count())
            .field("max_results", &self.max_results)
            .finish()
    }
}

/// One normalised search hit, before cleaning and limiting.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published_at: Option<String>,
}

impl fmt::Debug for SearchResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Content is untrusted and may be sensitive; keep it out of logs.
        f.debug_struct("SearchResult").finish_non_exhaustive()
    }
}

/// A provider failure reduced to what is safe to log and show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderError {
    /// Low-cardinality label such as `timeout` or `rate_limited`.
    pub category: &'static str,
    pub retry_after_secs: Option<u64>,
}

impl ProviderError {
    #[must_use]
    pub const fn new(category: &'static str) -> Self {
        Self {
            category,
            retry_after_secs: None,
        }
    }
}

impl From<&RemoteError> for ProviderError {
    fn from(error: &RemoteError) -> Self {
        let retry_after_secs = match error {
            RemoteError::RateLimited { retry_after_secs } => *retry_after_secs,
            _ => None,
        };
        Self {
            category: error.category(),
            retry_after_secs,
        }
    }
}

/// What one provider made of one query.
///
/// `Empty` is a legitimate answer and ends the fallback chain, so adapters
/// must not use it for "I could not understand the reply"; that is
/// `UnparsedText` (or `TransportError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderOutcome {
    /// The provider answered and found nothing.
    Empty,
    /// Structured results were extracted.
    Parsed(Vec<SearchResult>),
    /// The provider answered but the reply could not be parsed. Carries the
    /// raw text; it is length-limited and kept inside the untrusted wrapper.
    UnparsedText(String),
    /// The provider could not be reached or refused (timeout, 429, 5xx, ...).
    TransportError(ProviderError),
}

impl ProviderOutcome {
    /// Stable status label used in the tool output and in metrics.
    #[must_use]
    pub const fn status(&self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Parsed(_) => "parsed",
            Self::UnparsedText(_) => "unparsed_text",
            Self::TransportError(_) => "transport_error",
        }
    }
}

/// One search backend. Adapters hard-code the tool name and argument shape
/// they expect and validate them in [`SearchProvider::ensure_ready`].
#[async_trait]
pub trait SearchProvider: Send + Sync {
    /// Stable identifier reported in results and metrics (`parallel`, ...).
    fn id(&self) -> &'static str;

    /// Connect and check that the expected tool and schema exist. The result
    /// is cached by the adapter and refreshed on a TTL.
    async fn ensure_ready(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError>;

    /// Run one search. `deadline` is the remaining budget handed down by the
    /// router, not a fixed per-provider timeout.
    async fn search(
        &self,
        request: &SearchRequest,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> ProviderOutcome;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_normalises_whitespace_and_clamps_count() {
        let request =
            SearchRequest::new("  rust \n  async   book ", Some(500)).unwrap();
        assert_eq!(request.query(), "rust async book");
        assert_eq!(request.max_results(), HARD_MAX_RESULTS);
        let request = SearchRequest::new("x", Some(0)).unwrap();
        assert_eq!(request.max_results(), 1);
        let request = SearchRequest::new("x", None).unwrap();
        assert_eq!(request.max_results(), DEFAULT_MAX_RESULTS);
    }

    #[test]
    fn request_rejects_empty_and_oversized_queries() {
        assert!(SearchRequest::new(" \t\n", None).is_err());
        let long = "a".repeat(MAX_QUERY_CHARS + 1);
        assert!(SearchRequest::new(&long, None).is_err());
        let ok = "你".repeat(MAX_QUERY_CHARS);
        assert!(SearchRequest::new(&ok, None).is_ok());
    }

    #[test]
    fn debug_output_never_contains_the_query_or_result_text() {
        let request = SearchRequest::new("SECRET-MARKER", None).unwrap();
        assert!(!format!("{request:?}").contains("SECRET-MARKER"));
        let result = SearchResult {
            title: "SECRET-MARKER".into(),
            url: "https://SECRET-MARKER.example".into(),
            snippet: "SECRET-MARKER".into(),
            published_at: Some("SECRET-MARKER".into()),
        };
        let outcome = ProviderOutcome::Parsed(vec![result]);
        assert!(!format!("{outcome:?}").contains("SECRET-MARKER"));
    }

    #[test]
    fn remote_errors_keep_only_category_and_retry_after() {
        let error = ProviderError::from(&RemoteError::RateLimited {
            retry_after_secs: Some(7),
        });
        assert_eq!(error.category, "rate_limited");
        assert_eq!(error.retry_after_secs, Some(7));
        let error = ProviderError::from(&RemoteError::Timeout);
        assert_eq!(error, ProviderError::new("timeout"));
    }

    #[test]
    fn statuses_are_stable_labels() {
        assert_eq!(ProviderOutcome::Empty.status(), "empty");
        assert_eq!(ProviderOutcome::Parsed(Vec::new()).status(), "parsed");
        assert_eq!(
            ProviderOutcome::UnparsedText(String::new()).status(),
            "unparsed_text"
        );
        assert_eq!(
            ProviderOutcome::TransportError(ProviderError::new("timeout"))
                .status(),
            "transport_error"
        );
    }
}
