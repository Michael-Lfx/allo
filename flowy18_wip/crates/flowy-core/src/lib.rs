//! Atomic file persistence, long-path-safe filesystem operations, lexical file
//! classification, and monotonic clock for Flowy.

use std::time::Duration;

pub mod file_kind;
pub mod fs;
pub mod monotonic_clock;
pub mod persistence;

const MIN_WINDOWS_OR_CI_TEST_WAIT: Duration = Duration::from_secs(20);

const fn test_wait_timeout_for(base: Duration, floor_active: bool) -> Duration {
    if floor_active && base.as_nanos() < MIN_WINDOWS_OR_CI_TEST_WAIT.as_nanos()
    {
        MIN_WINDOWS_OR_CI_TEST_WAIT
    } else {
        base
    }
}

/// Floors test polling and synchronization wait deadlines on Windows and CI.
///
/// Contended `-O0` runners can stall SQLite/FS `fsync` beyond a few seconds,
/// while genuine deadlocks still fail closed at 20 seconds.
#[must_use]
pub fn test_wait_timeout(base: Duration) -> Duration {
    test_wait_timeout_for(
        base,
        cfg!(windows) || std::env::var_os("CI").is_some(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wait_timeout_floors_short_waits_on_windows_or_ci() {
        assert_eq!(
            test_wait_timeout_for(Duration::from_secs(2), true),
            Duration::from_secs(20)
        );
        assert_eq!(
            test_wait_timeout_for(Duration::from_secs(30), true),
            Duration::from_secs(30)
        );
        assert_eq!(
            test_wait_timeout_for(Duration::from_secs(2), false),
            Duration::from_secs(2)
        );
        assert_eq!(
            test_wait_timeout_for(Duration::from_secs(30), false),
            Duration::from_secs(30)
        );

        let expected_short =
            if cfg!(windows) || std::env::var_os("CI").is_some() {
                Duration::from_secs(20)
            } else {
                Duration::from_secs(3)
            };
        assert_eq!(test_wait_timeout(Duration::from_secs(3)), expected_short);
        assert_eq!(
            test_wait_timeout(Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }
}
