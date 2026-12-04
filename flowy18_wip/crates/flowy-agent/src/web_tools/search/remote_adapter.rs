//! Readiness TTL cache and reply classification shared by remote search adapters.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::web_tools::types::{ProviderError, ProviderOutcome};

/// How long a successful `tools/list` check stays valid.
pub const READY_TTL: Duration = Duration::from_secs(600);

/// TTL cache for "the remote tool still has the shape we hard-coded".
#[derive(Debug, Default)]
pub struct ReadyCache {
    until: Mutex<Option<Instant>>,
}

impl ReadyCache {
    pub fn is_ready(&self) -> bool {
        self.until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| until > Instant::now())
    }

    pub fn mark_ready(&self) {
        self.set(Some(Instant::now() + READY_TTL));
    }

    /// Force a fresh `tools/list` on the next call.
    pub fn invalidate(&self) {
        self.set(None);
    }

    fn set(&self, until: Option<Instant>) {
        *self.until.lock().unwrap_or_else(PoisonError::into_inner) = until;
    }
}

/// The reply had no usable results. Keep the raw text (it is limited and
/// wrapped later) or report a parse failure when there is none.
pub fn unparsed(text: &[String]) -> ProviderOutcome {
    if text.iter().all(|block| block.trim().is_empty()) {
        ProviderOutcome::TransportError(ProviderError::new("parse"))
    } else {
        ProviderOutcome::UnparsedText(text.join("\n"))
    }
}

/// Servers report quota problems as a tool error with prose, not as HTTP 429.
/// Only the category is kept; the prose is never shown or logged.
pub fn looks_rate_limited(text: &[String]) -> bool {
    text.iter().any(|block| {
        let lower = block.to_ascii_lowercase();
        lower.contains("rate limit") || lower.contains("too many requests")
    })
}
