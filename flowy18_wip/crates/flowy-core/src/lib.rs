//! Atomic file persistence, long-path-safe filesystem operations, lexical file
//! classification, and wall/monotonic clocks for Flowy.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub mod file_kind;
pub mod fs;
pub mod monotonic_clock;
pub mod persistence;

/// Returns the current wall-clock time in milliseconds since [`UNIX_EPOCH`].
///
/// Clamps pre-epoch system clocks to `0` and overflowing durations to [`i64::MAX`].
#[must_use]
pub fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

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

    #[test]
    fn current_epoch_ms_matches_wall_clock_millis() {
        let before = current_epoch_ms();
        let expected = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        let after = current_epoch_ms();
        assert!(before >= 0 && after >= 0);
        assert!(
            before.abs_diff(expected) <= 5_000
                && after.abs_diff(expected) <= 5_000,
            "current_epoch_ms drifted too far from SystemTime: before={before} expected={expected} after={after}"
        );
    }
}
