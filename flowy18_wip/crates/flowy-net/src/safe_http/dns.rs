//! Name resolution that only ever yields addresses the policy accepts.
//!
//! The caller resolves a host once, keeps the validated addresses and pins the
//! connection to them, so there is no second lookup an attacker could answer
//! differently (DNS rebinding).

use std::fmt;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

use super::error::{BlockReason, SafeHttpError, TransportKind};
use super::ip_policy::IpPolicy;

/// Boxed future returned by [`HostLookup::lookup`].
pub type LookupFuture =
    Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;

/// Raw host-name lookup, replaceable in tests.
pub trait HostLookup: Send + Sync + fmt::Debug {
    fn lookup(&self, host: &str) -> LookupFuture;
}

/// Uses the OS resolver, so VPN and split-DNS setups keep working.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLookup;

impl HostLookup for SystemLookup {
    fn lookup(&self, host: &str) -> LookupFuture {
        let host = host.to_owned();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            Ok(addrs.map(|addr| addr.ip()).collect())
        })
    }
}

/// Scripted lookup: returns the answers in order and repeats the last one.
/// Lets tests simulate DNS rebinding.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub struct FakeDnsResolver {
    answers: std::sync::Mutex<std::collections::VecDeque<Vec<IpAddr>>>,
}

#[cfg(any(test, feature = "test-support"))]
impl FakeDnsResolver {
    #[must_use]
    pub fn new(answers: Vec<Vec<IpAddr>>) -> Self {
        Self {
            answers: std::sync::Mutex::new(answers.into()),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl HostLookup for FakeDnsResolver {
    fn lookup(&self, _host: &str) -> LookupFuture {
        let mut answers = self
            .answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let answer = if answers.len() > 1 {
            answers.pop_front().unwrap_or_default()
        } else {
            answers.front().cloned().unwrap_or_default()
        };
        Box::pin(async move { Ok(answer) })
    }
}

/// Resolves a host and drops every address the policy refuses.
#[derive(Debug, Clone)]
pub struct SafeDnsResolver {
    lookup: Arc<dyn HostLookup>,
    ip_policy: Arc<dyn IpPolicy>,
}

impl SafeDnsResolver {
    #[must_use]
    pub fn new(
        lookup: Arc<dyn HostLookup>,
        ip_policy: Arc<dyn IpPolicy>,
    ) -> Self {
        Self { lookup, ip_policy }
    }

    /// Resolve `host` and return only the addresses the policy accepts.
    ///
    /// # Errors
    ///
    /// `Transport(Dns)` when the lookup fails or is empty, and
    /// `Blocked(..)` when every answer is refused (`FakeIpDetected` if any
    /// refused answer was in the fake-ip range, `PrivateAddress` otherwise).
    pub async fn resolve_checked(
        &self,
        host: &str,
    ) -> Result<Vec<IpAddr>, SafeHttpError> {
        let ips = self
            .lookup
            .lookup(host)
            .await
            .map_err(|_| SafeHttpError::Transport(TransportKind::Dns))?;
        if ips.is_empty() {
            return Err(SafeHttpError::Transport(TransportKind::Dns));
        }
        let mut allowed = Vec::new();
        let mut saw_fake_ip = false;
        for ip in ips {
            match self.ip_policy.check(ip) {
                Ok(()) => allowed.push(ip),
                Err(BlockReason::FakeIpDetected) => saw_fake_ip = true,
                Err(_) => {}
            }
        }
        if allowed.is_empty() {
            let reason = if saw_fake_ip {
                BlockReason::FakeIpDetected
            } else {
                BlockReason::PrivateAddress
            };
            return Err(SafeHttpError::Blocked(reason));
        }
        Ok(allowed)
    }
}
