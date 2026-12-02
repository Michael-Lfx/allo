//! `robots.txt` lookup, interpretation and cache.
//!
//! * Rules are matched for the product token `FlowyBot`.
//! * `/robots.txt` is fetched through the same safe single-hop client as pages,
//!   following at most [`MAX_ROBOTS_HOPS`] redirects. Each hop gets the URL and
//!   IP checks, but a redirect does not trigger another robots lookup.
//! * `2xx` is parsed. `4xx` (including `401`, `403`, `404`, `410`) means no
//!   usable file and allows. `5xx`, timeouts, oversized files and transport
//!   failures deny conservatively for a short time.
//! * A request that the transport refuses outright (private address and the
//!   like) is reported as blocked, not as a robots decision, and is not cached.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::CancelToken;
use flowy_net::safe_http::{
    BlockReason, HopOutcome, ROBOTS_PRODUCT_TOKEN, SafeHttpClient,
    SafeHttpError, Url,
};
use texting_robots::Robot;

use super::cache::TtlCache;

/// Redirects followed while fetching `/robots.txt`.
pub const MAX_ROBOTS_HOPS: usize = 5;

const CACHE_CAPACITY: usize = 512;
const USABLE_TTL: Duration = Duration::from_mins(15);
const FAILURE_TTL: Duration = Duration::from_secs(60);

/// `(scheme, host, port)`.
type OriginKey = (String, String, u16);

#[derive(Clone)]
enum Rules {
    AllowAll,
    DenyAll,
    Parsed(Arc<Robot>),
}

/// Answer for one URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RobotsVerdict {
    Allowed,
    Disallowed,
    /// The transport refused the `robots.txt` request itself.
    Blocked(BlockReason),
    Cancelled,
}

enum Loaded {
    Rules(Rules, Duration),
    Blocked(BlockReason),
    Cancelled,
}

/// Fetches and caches `robots.txt` per origin.
pub struct RobotsChecker {
    client: SafeHttpClient,
    cache: TtlCache<OriginKey, Rules>,
}

impl fmt::Debug for RobotsChecker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RobotsChecker").finish_non_exhaustive()
    }
}

impl RobotsChecker {
    #[must_use]
    pub fn new(client: SafeHttpClient) -> Self {
        Self {
            client,
            cache: TtlCache::new(CACHE_CAPACITY, USABLE_TTL),
        }
    }

    /// May `url` be fetched?
    pub async fn check(
        &self,
        url: &Url,
        cancel: &CancelToken,
    ) -> RobotsVerdict {
        let Some(key) = origin_key(url) else {
            return RobotsVerdict::Disallowed;
        };
        let rules = if let Some(rules) = self.cache.get(&key) {
            rules
        } else {
            match self.load(url, cancel).await {
                Loaded::Rules(rules, ttl) => {
                    self.cache.insert_for(key, rules.clone(), ttl);
                    rules
                }
                Loaded::Blocked(reason) => {
                    return RobotsVerdict::Blocked(reason);
                }
                Loaded::Cancelled => return RobotsVerdict::Cancelled,
            }
        };
        match rules {
            Rules::AllowAll => RobotsVerdict::Allowed,
            Rules::DenyAll => RobotsVerdict::Disallowed,
            Rules::Parsed(robot) => {
                if robot.allowed(url.as_str()) {
                    RobotsVerdict::Allowed
                } else {
                    RobotsVerdict::Disallowed
                }
            }
        }
    }

    async fn load(&self, page: &Url, cancel: &CancelToken) -> Loaded {
        let deny = || Loaded::Rules(Rules::DenyAll, FAILURE_TTL);
        let Ok(mut current) = page.join("/robots.txt") else {
            return deny();
        };
        let options = self.client.policy().robots_options();
        let token = cancel.inner();
        for _ in 0..=MAX_ROBOTS_HOPS {
            match self.client.precheck_url(&current) {
                Ok(()) => {}
                Err(SafeHttpError::Blocked(reason)) => {
                    return Loaded::Blocked(reason);
                }
                Err(_) => return deny(),
            }
            match self.client.fetch_once(&current, &options, &token).await {
                Ok(HopOutcome::Redirect { location, .. }) => {
                    current = location;
                }
                Ok(HopOutcome::Response(response)) => {
                    let (rules, ttl) =
                        interpret(response.status, &response.body);
                    return Loaded::Rules(rules, ttl);
                }
                Err(SafeHttpError::Cancelled) => return Loaded::Cancelled,
                Err(SafeHttpError::Blocked(reason)) => {
                    return Loaded::Blocked(reason);
                }
                Err(_) => return deny(),
            }
        }
        deny()
    }
}

fn interpret(status: u16, body: &[u8]) -> (Rules, Duration) {
    match status {
        200..=299 => match Robot::new(ROBOTS_PRODUCT_TOKEN, body) {
            Ok(robot) => (Rules::Parsed(Arc::new(robot)), USABLE_TTL),
            Err(_) => (Rules::DenyAll, FAILURE_TTL),
        },
        500..=599 => (Rules::DenyAll, FAILURE_TTL),
        _ => (Rules::AllowAll, USABLE_TTL),
    }
}

fn origin_key(url: &Url) -> Option<OriginKey> {
    Some((
        url.scheme().to_owned(),
        url.host_str()?.to_ascii_lowercase(),
        url.port_or_known_default()?,
    ))
}
