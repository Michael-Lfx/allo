//! Monotonic clock abstraction and deterministic test double for TTLs and deadlines.
//!
//! Runtime timeouts, approval ticket expirations, backoff windows, and cache
//! hot-retention timers must depend on [`MonotonicClock`] rather than
//! [`std::time::SystemTime`] so NTP adjustments or laptop sleep/wake wall-clock
//! jumps never invalidate live leases or stretch deadlines unexpectedly.

use std::fmt::Debug;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static PROCESS_MONOTONIC_ORIGIN: OnceLock<Instant> = OnceLock::new();

fn process_monotonic_origin() -> Instant {
    *PROCESS_MONOTONIC_ORIGIN.get_or_init(Instant::now)
}

/// Milliseconds elapsed since a process-local or fake monotonic origin.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MonotonicInstant(u64);

impl MonotonicInstant {
    /// Constructs a monotonic reading from elapsed milliseconds.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// Returns the raw millisecond offset from the clock origin.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    /// Advances this instant by `delta`, saturating at [`u64::MAX`].
    #[must_use]
    pub fn saturating_add(self, delta: Duration) -> Self {
        let delta_ms = u64::try_from(delta.as_millis()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(delta_ms))
    }

    /// Returns the non-negative elapsed duration from `earlier` to `self`.
    #[must_use]
    pub const fn saturating_duration_since(self, earlier: Self) -> Duration {
        Duration::from_millis(self.0.saturating_sub(earlier.0))
    }
}

/// Monotonic deadline immune to wall-clock adjustments.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MonotonicDeadline {
    expires_at: MonotonicInstant,
}

impl MonotonicDeadline {
    /// Creates a deadline that expires `ttl` after `issued_at`.
    #[must_use]
    pub fn after(issued_at: MonotonicInstant, ttl: Duration) -> Self {
        Self {
            expires_at: issued_at.saturating_add(ttl),
        }
    }

    /// Returns the monotonic expiration instant.
    #[must_use]
    pub const fn expires_at(self) -> MonotonicInstant {
        self.expires_at
    }

    /// Returns `true` when `now` has reached or passed the deadline.
    #[must_use]
    pub const fn is_expired(self, now: MonotonicInstant) -> bool {
        now.0 >= self.expires_at.0
    }

    /// Returns remaining time until expiration, or [`Duration::ZERO`] if expired.
    #[must_use]
    pub const fn remaining(self, now: MonotonicInstant) -> Duration {
        self.expires_at.saturating_duration_since(now)
    }
}

/// Process-local monotonic clock source.
pub trait MonotonicClock: Send + Sync + Debug {
    /// Returns the current monotonic reading.
    fn now(&self) -> MonotonicInstant;
}

/// Production monotonic clock backed by one process-wide [`std::time::Instant`] origin.
///
/// Every instance created within the same process boot epoch shares the exact
/// same monotonic zero point so persisted monotonic deadlines stay comparable
/// across subsystems.
#[derive(Clone, Copy, Debug)]
pub struct SystemMonotonicClock {
    origin: Instant,
}

impl SystemMonotonicClock {
    /// Creates a clock anchored at the process-wide monotonic boot origin.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: process_monotonic_origin(),
        }
    }
}

impl Default for SystemMonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MonotonicClock for SystemMonotonicClock {
    fn now(&self) -> MonotonicInstant {
        let elapsed_ms = u64::try_from(self.origin.elapsed().as_millis())
            .unwrap_or(u64::MAX);
        MonotonicInstant(elapsed_ms)
    }
}

/// Deterministic monotonic clock for unit and integration tests.
#[derive(Debug)]
pub struct FakeMonotonicClock {
    now_ms: AtomicU64,
}

impl FakeMonotonicClock {
    /// Creates a fake clock starting at `initial_ms`.
    #[must_use]
    pub const fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_ms),
        }
    }

    /// Advances the clock forward by `delta`, saturating at [`u64::MAX`].
    pub fn advance(&self, delta: Duration) -> MonotonicInstant {
        let delta_ms = u64::try_from(delta.as_millis()).unwrap_or(u64::MAX);
        let next = self
            .now_ms
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                Some(current.saturating_add(delta_ms))
            })
            .map_or(u64::MAX, |prev| prev.saturating_add(delta_ms));
        MonotonicInstant(next)
    }
}

impl MonotonicClock for FakeMonotonicClock {
    fn now(&self) -> MonotonicInstant {
        MonotonicInstant(self.now_ms.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_respects_monotonic_progression_and_saturation() {
        let clock = FakeMonotonicClock::new(1_000);
        let deadline =
            MonotonicDeadline::after(clock.now(), Duration::from_secs(30));

        assert!(!deadline.is_expired(clock.now()));
        assert_eq!(deadline.remaining(clock.now()), Duration::from_secs(30));

        clock.advance(Duration::from_secs(29));
        assert!(!deadline.is_expired(clock.now()));
        assert_eq!(deadline.remaining(clock.now()), Duration::from_secs(1));

        clock.advance(Duration::from_secs(1));
        assert!(deadline.is_expired(clock.now()));
        assert_eq!(deadline.remaining(clock.now()), Duration::ZERO);

        let near_max = MonotonicInstant::from_millis(u64::MAX - 5);
        assert_eq!(
            near_max.saturating_add(Duration::from_secs(10)),
            MonotonicInstant::from_millis(u64::MAX)
        );
    }

    #[test]
    fn system_clock_is_non_decreasing() {
        let clock_a = SystemMonotonicClock::new();
        std::thread::sleep(Duration::from_millis(5));
        let first = clock_a.now();
        let clock_b = SystemMonotonicClock::new();
        let second = clock_b.now();
        assert!(
            first.as_millis() > 0 && second >= first,
            "separate SystemMonotonicClock instances must share one non-zero process origin"
        );
    }
}
