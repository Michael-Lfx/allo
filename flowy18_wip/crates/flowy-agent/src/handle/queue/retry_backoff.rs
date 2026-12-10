//! Monotonic clock jump detection and exponential retry backoff calculations.

use crate::handle::{
    ACCEPTED_RELEASE_BASE_MS, ACCEPTED_RELEASE_MAX_MS, HostState, Ordering,
    lock, now_ms,
};

const CLOCK_JUMP_THRESHOLD_MS: i128 = 5_000;

static MONOTONIC_ORIGIN: std::sync::OnceLock<std::time::Instant> =
    std::sync::OnceLock::new();
static CLOCK_PROBE: std::sync::OnceLock<std::sync::Mutex<(u64, u64)>> =
    std::sync::OnceLock::new();

pub(super) fn monotonic_now_ms() -> u64 {
    let origin = MONOTONIC_ORIGIN.get_or_init(std::time::Instant::now);
    let elapsed_ms =
        u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX);
    elapsed_ms.max(1)
}

pub(super) const fn detect_clock_jump_ms(
    prev_mono_ms: u64,
    now_mono_ms: u64,
    prev_wall_ms: u64,
    now_wall_ms: u64,
) -> Option<i64> {
    let mono_delta = (now_mono_ms as i128) - (prev_mono_ms as i128);
    let wall_delta = (now_wall_ms as i128) - (prev_wall_ms as i128);
    let skew = wall_delta - mono_delta;
    if skew.abs() >= CLOCK_JUMP_THRESHOLD_MS {
        let clamped = if skew > i64::MAX as i128 {
            i64::MAX
        } else if skew < i64::MIN as i128 {
            i64::MIN
        } else {
            skew as i64
        };
        Some(clamped)
    } else {
        None
    }
}

pub(super) fn check_clock_jump_with_probe(
    probe: &mut (u64, u64),
    now_mono: u64,
    now_wall: u64,
    drain_sleep_until_ms: &std::sync::atomic::AtomicU64,
) -> Option<i64> {
    let (prev_mono, prev_wall) = *probe;
    *probe = (now_mono, now_wall);
    let jump_ms =
        detect_clock_jump_ms(prev_mono, now_mono, prev_wall, now_wall)?;
    drain_sleep_until_ms.store(0, Ordering::Release);
    tracing::warn!(
        target: "flowy.acceptance",
        event = "clock_jump_detected",
        jump_ms,
        prev_mono_ms = prev_mono,
        now_mono_ms = now_mono,
        prev_wall_ms = prev_wall,
        now_wall_ms = now_wall,
        "system clock jump detected; reset autonomous drain deadline"
    );
    Some(jump_ms)
}

pub(super) fn probe_clock_jump(
    drain_sleep_until_ms: &std::sync::atomic::AtomicU64,
) -> Option<i64> {
    let now_mono = monotonic_now_ms();
    let now_wall = now_ms();
    let probe =
        CLOCK_PROBE.get_or_init(|| std::sync::Mutex::new((now_mono, now_wall)));
    let mut guard = lock(probe);
    let jump = check_clock_jump_with_probe(
        &mut guard,
        now_mono,
        now_wall,
        drain_sleep_until_ms,
    );
    drop(guard);
    jump
}

pub(super) const fn retry_class_label(
    decision: &flowy_agent_core::RetrySafetyDecision,
) -> &'static str {
    match decision {
        flowy_agent_core::RetrySafetyDecision::SafeRetry => "safe_retry",
        flowy_agent_core::RetrySafetyDecision::UseDeliveryRetry { .. } => {
            "delivery_retry"
        }
        flowy_agent_core::RetrySafetyDecision::AlreadyAppliedSettled {
            ..
        } => "already_settled",
        flowy_agent_core::RetrySafetyDecision::NeedsVerification { .. } => {
            "needs_verification"
        }
        flowy_agent_core::RetrySafetyDecision::DeterministicBlocked {
            ..
        } => "deterministic_blocked",
    }
}

fn release_backoff_with_base(base_ms: u64, attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(6);
    base_ms
        .saturating_mul(1 << shift)
        .min(ACCEPTED_RELEASE_MAX_MS)
}

pub(super) fn release_backoff(attempts: u32) -> u64 {
    release_backoff_with_base(ACCEPTED_RELEASE_BASE_MS, attempts)
}

pub(super) fn release_backoff_for_state(
    state: &HostState,
    attempts: u32,
) -> u64 {
    #[cfg(test)]
    let base_ms = state.accepted_release_base_ms.load(Ordering::Acquire);
    #[cfg(not(test))]
    let base_ms = {
        let _ = state;
        ACCEPTED_RELEASE_BASE_MS
    };
    release_backoff_with_base(base_ms, attempts)
}
