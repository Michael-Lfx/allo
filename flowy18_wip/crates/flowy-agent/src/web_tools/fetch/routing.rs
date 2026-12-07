//! Bounded provider fallback, with public-destination checks before disclosure.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use flowy_agent_core::CancelToken;
use flowy_net::safe_http::{
    IpPolicy, SafeDnsResolver, SafeHttpError, StrictPublicIpPolicy,
    SystemLookup,
};
use url::{Host, Url};

use super::providers::FetchProvider;
use super::service::{FetchFailure, FetchOutcome};
use super::types::FetchStatus;

pub(super) struct FetchRouter {
    providers: Vec<Arc<dyn FetchProvider>>,
    resolver: SafeDnsResolver,
}

impl fmt::Debug for FetchRouter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FetchRouter")
            .field("providers", &self.providers.len())
            .finish_non_exhaustive()
    }
}

impl FetchRouter {
    pub(super) fn new(providers: Vec<Arc<dyn FetchProvider>>) -> Self {
        Self {
            providers,
            resolver: SafeDnsResolver::new(
                Arc::new(SystemLookup),
                Arc::new(StrictPublicIpPolicy),
            ),
        }
    }

    /// Some means a page or a terminal policy/cancellation outcome. None
    /// means the local fetcher should use the remaining overall budget.
    pub(super) async fn fetch(
        &self,
        url: &Url,
        overall: Instant,
        cancel: &CancelToken,
    ) -> Option<FetchOutcome> {
        if self.providers.is_empty() {
            return None;
        }
        let allowed = tokio::select! {
            biased;
            () = cancel.cancelled() => return Some(cancelled()),
            result = self.check_destination(url) => result,
        };
        if let Err(error) = allowed {
            return Some(FetchOutcome::Failed(match error {
                SafeHttpError::Blocked(reason) => {
                    FetchFailure::blocked(reason.into())
                }
                _ => FetchFailure::transport("dns"),
            }));
        }
        for (index, provider) in self.providers.iter().enumerate() {
            if cancel.is_cancelled() {
                return Some(cancelled());
            }
            let now = Instant::now();
            let remaining = overall.checked_duration_since(now)?;
            // Allocate equal shares to the untried providers and the local
            // fallback. A slow first provider cannot consume all 15 seconds.
            let slots = u32::try_from(self.providers.len() - index + 1)
                .unwrap_or(u32::MAX);
            let deadline = now + remaining / slots;
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => return Some(cancelled()),
                result = tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    provider.fetch(url, deadline, cancel),
                ) => result.unwrap_or_else(|_| Err(crate::web_tools::types::ProviderError::new("timeout"))),
            };
            match result {
                Ok(page) => return Some(FetchOutcome::Page(Arc::new(page))),
                Err(error) => {
                    tracing::info!(
                        target: "flowy.web_tools",
                        provider = provider.id(),
                        category = error.category,
                        "fetch provider failed; trying next source"
                    );
                    if error.category == "cancelled" {
                        return Some(cancelled());
                    }
                }
            }
        }
        None
    }

    async fn check_destination(&self, url: &Url) -> Result<(), SafeHttpError> {
        match url.host() {
            Some(Host::Ipv4(ip)) => StrictPublicIpPolicy
                .check(IpAddr::V4(ip))
                .map_err(SafeHttpError::Blocked),
            Some(Host::Ipv6(ip)) => StrictPublicIpPolicy
                .check(IpAddr::V6(ip))
                .map_err(SafeHttpError::Blocked),
            Some(Host::Domain(host)) => {
                self.resolver.resolve_checked(host).await.map(|_| ())
            }
            None => Err(SafeHttpError::Blocked(
                flowy_net::safe_http::BlockReason::HostNotAllowed,
            )),
        }
    }
}

const fn cancelled() -> FetchOutcome {
    FetchOutcome::Failed(FetchFailure::with_status(FetchStatus::Cancelled))
}
