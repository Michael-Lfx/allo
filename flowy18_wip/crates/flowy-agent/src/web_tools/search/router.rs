//! Ordered fallback across search providers.
//!
//! * Providers are tried in the configured order. A provider that answers
//!   (results, a legitimate empty list, or unparsed text) ends the chain; only
//!   a transport-level failure moves on to the next one.
//! * The budget is one overall deadline. Each provider but the last gets two
//!   thirds of what is left, so a slow first provider cannot starve the rest.
//! * Cancellation ends the whole chain.
//! * Logs carry the provider id, status and category only, never the query.
//!
//! Circuit breaking, 429 cooldown, concurrency limits and caching belong to
//! M2 and are not part of this file yet.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flowy_agent_core::CancelToken;

use crate::web_tools::types::{
    ProviderError, ProviderOutcome, SearchProvider, SearchRequest,
};

/// Overall deadline for one `web_search` call, across all providers.
pub const DEFAULT_TOTAL_BUDGET: Duration = Duration::from_secs(12);

/// One provider that failed before the chain found an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchAttempt {
    pub provider: &'static str,
    pub category: &'static str,
}

/// The final answer of a chain plus the failures that preceded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedOutcome {
    /// Provider that produced `outcome` (`none` when no provider ran).
    pub provider: &'static str,
    pub outcome: ProviderOutcome,
    pub failed: Vec<SearchAttempt>,
}

pub struct SearchRouter {
    providers: Vec<Arc<dyn SearchProvider>>,
    total_budget: Duration,
}

impl fmt::Debug for SearchRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchRouter")
            .field("providers", &self.providers.len())
            .field("total_budget", &self.total_budget)
            .finish()
    }
}

impl SearchRouter {
    #[must_use]
    pub fn new(providers: Vec<Arc<dyn SearchProvider>>) -> Self {
        Self {
            providers,
            total_budget: DEFAULT_TOTAL_BUDGET,
        }
    }

    #[must_use]
    pub const fn with_total_budget(mut self, budget: Duration) -> Self {
        self.total_budget = budget;
        self
    }

    /// Run the chain. Never panics and never returns a bare error: a total
    /// failure is a `TransportError` outcome carrying the last category.
    pub async fn search(
        &self,
        request: &SearchRequest,
        cancel: &CancelToken,
    ) -> RoutedOutcome {
        let overall = Instant::now() + self.total_budget;
        let mut failed = Vec::new();
        let mut last: Option<(&'static str, ProviderError)> = None;
        for (index, provider) in self.providers.iter().enumerate() {
            if cancel.is_cancelled() {
                last = Some((provider.id(), ProviderError::new("cancelled")));
                break;
            }
            let now = Instant::now();
            let Some(remaining) = overall
                .checked_duration_since(now)
                .filter(|left| !left.is_zero())
            else {
                break;
            };
            let deadline = if index + 1 < self.providers.len() {
                now + remaining * 2 / 3
            } else {
                overall
            };
            match provider.search(request, deadline, cancel).await {
                ProviderOutcome::TransportError(error) => {
                    tracing::info!(
                        target: "flowy.web_tools",
                        provider = provider.id(),
                        category = error.category,
                        "search provider failed"
                    );
                    failed.push(SearchAttempt {
                        provider: provider.id(),
                        category: error.category,
                    });
                    let cancelled = error.category == "cancelled";
                    last = Some((provider.id(), error));
                    if cancelled {
                        break;
                    }
                }
                answer => {
                    return RoutedOutcome {
                        provider: provider.id(),
                        outcome: answer,
                        failed,
                    };
                }
            }
        }
        let (provider, error) = last.unwrap_or_else(|| {
            let category = if self.providers.is_empty() {
                "no_provider"
            } else {
                "timeout"
            };
            ("none", ProviderError::new(category))
        });
        RoutedOutcome {
            provider,
            outcome: ProviderOutcome::TransportError(error),
            failed,
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::*;
    use crate::web_tools::types::SearchResult;

    /// Provider that returns one scripted outcome and counts its calls.
    pub struct Fake {
        id: &'static str,
        outcome: ProviderOutcome,
        pub calls: AtomicUsize,
    }

    impl Fake {
        pub fn new(id: &'static str, outcome: ProviderOutcome) -> Arc<Self> {
            Arc::new(Self {
                id,
                outcome,
                calls: AtomicUsize::new(0),
            })
        }

        pub fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl SearchProvider for Fake {
        fn id(&self) -> &'static str {
            self.id
        }

        async fn ensure_ready(
            &self,
            _deadline: Instant,
            _cancel: &CancelToken,
        ) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn search(
            &self,
            _request: &SearchRequest,
            _deadline: Instant,
            _cancel: &CancelToken,
        ) -> ProviderOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.outcome.clone()
        }
    }

    pub fn failing(category: &'static str) -> ProviderOutcome {
        ProviderOutcome::TransportError(ProviderError::new(category))
    }

    pub fn one_hit() -> ProviderOutcome {
        ProviderOutcome::Parsed(vec![SearchResult {
            title: "Rust".into(),
            url: "https://www.rust-lang.org/".into(),
            snippet: "A language".into(),
            published_at: None,
        }])
    }

    pub fn request() -> SearchRequest {
        SearchRequest::new("rust", None).expect("valid request")
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Fake, failing, one_hit, request};
    use super::*;

    fn router(providers: &[&Arc<Fake>]) -> SearchRouter {
        SearchRouter::new(
            providers
                .iter()
                .map(|fake| {
                    let provider: Arc<dyn SearchProvider> =
                        Arc::<Fake>::clone(fake);
                    provider
                })
                .collect(),
        )
    }

    #[tokio::test]
    async fn falls_back_in_order_and_records_the_failure() {
        let first = Fake::new("a", failing("timeout"));
        let second = Fake::new("b", one_hit());
        let third = Fake::new("c", one_hit());
        let routed = router(&[&first, &second, &third])
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.provider, "b");
        assert!(matches!(routed.outcome, ProviderOutcome::Parsed(_)));
        assert_eq!(
            routed.failed,
            vec![SearchAttempt {
                provider: "a",
                category: "timeout"
            }]
        );
        assert_eq!(third.calls(), 0, "the chain stops at the first answer");
    }

    #[tokio::test]
    async fn a_legitimate_empty_answer_ends_the_chain() {
        let first = Fake::new("a", ProviderOutcome::Empty);
        let second = Fake::new("b", one_hit());
        let routed = router(&[&first, &second])
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.provider, "a");
        assert_eq!(routed.outcome, ProviderOutcome::Empty);
        assert_eq!(routed.failed, Vec::new());
        assert_eq!(second.calls(), 0, "empty must not burn other quotas");
    }

    #[tokio::test]
    async fn unparsed_text_is_an_answer_not_a_failure() {
        let first = Fake::new("a", ProviderOutcome::UnparsedText("raw".into()));
        let second = Fake::new("b", one_hit());
        let routed = router(&[&first, &second])
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.provider, "a");
        assert_eq!(second.calls(), 0);
    }

    #[tokio::test]
    async fn total_failure_reports_the_last_error_and_every_attempt() {
        let first = Fake::new("a", failing("rate_limited"));
        let second = Fake::new("b", failing("http_status"));
        let routed = router(&[&first, &second])
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.provider, "b");
        assert_eq!(routed.outcome, failing("http_status"));
        assert_eq!(routed.failed.len(), 2);
        assert_eq!(routed.failed[0].category, "rate_limited");
    }

    #[tokio::test]
    async fn cancellation_stops_before_any_provider_runs() {
        let first = Fake::new("a", one_hit());
        let cancel = CancelToken::new();
        cancel.cancel();
        let routed = router(&[&first]).search(&request(), &cancel).await;
        assert_eq!(routed.outcome, failing("cancelled"));
        assert_eq!(first.calls(), 0);
    }

    #[tokio::test]
    async fn a_cancelled_provider_ends_the_chain() {
        let first = Fake::new("a", failing("cancelled"));
        let second = Fake::new("b", one_hit());
        let routed = router(&[&first, &second])
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.outcome, failing("cancelled"));
        assert_eq!(second.calls(), 0);
    }

    #[tokio::test]
    async fn no_providers_is_a_clear_error() {
        let routed = SearchRouter::new(Vec::new())
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.provider, "none");
        assert_eq!(routed.outcome, failing("no_provider"));
    }

    #[tokio::test]
    async fn an_exhausted_budget_skips_the_remaining_providers() {
        let first = Fake::new("a", one_hit());
        let routed = router(&[&first])
            .with_total_budget(Duration::ZERO)
            .search(&request(), &CancelToken::new())
            .await;
        assert_eq!(routed.outcome, failing("timeout"));
        assert_eq!(first.calls(), 0);
    }
}
