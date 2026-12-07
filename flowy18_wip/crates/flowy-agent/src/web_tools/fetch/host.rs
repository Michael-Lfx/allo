//! Process-wide state behind `web_fetch`.
//!
//! One [`FetchService`], built on first use so constructing the agent host
//! never builds HTTP clients.

use std::fmt;
use std::sync::{Arc, OnceLock};

use flowy_net::safe_http::{SafeHttpClient, SafeHttpPolicy};

use super::providers::default_providers;
use super::service::{FetchConfig, FetchService};

#[derive(Default)]
pub struct FetchHost {
    service: OnceLock<Arc<FetchService>>,
}

impl fmt::Debug for FetchHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchHost").finish_non_exhaustive()
    }
}

impl FetchHost {
    #[must_use]
    pub fn service(&self) -> Arc<FetchService> {
        Arc::clone(self.service.get_or_init(|| {
            Arc::new(
                FetchService::new(
                    SafeHttpClient::new(SafeHttpPolicy::default()),
                    FetchConfig::default(),
                )
                .with_providers(default_providers()),
            )
        }))
    }
}
