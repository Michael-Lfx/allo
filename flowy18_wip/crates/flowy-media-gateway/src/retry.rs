//! Video create retries.
//!
//! A content-safety rejection wrapped as HTTP 502 is not retried. Other 429
//! and 5xx responses retry at most four attempts, waiting 1, 2, then 4 seconds.

pub const VIDEO_CREATE_MAX_ATTEMPTS: u32 = 4;

const DELAYS_SECS: [u64; 3] = [1, 2, 4];

#[must_use]
pub fn is_insufficient_credits(status: u16, body: &str) -> bool {
    status == 402
        || body.to_ascii_lowercase().contains("insufficient_credits")
        || body.contains("积分不足")
}

#[must_use]
pub fn is_sensitive_content(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("sensitivecontent")
        || lower.contains("inputtextsensitive")
        || lower.contains("sensitive content")
        || lower.contains("inappropriate content")
        || lower.contains("datainspectionfailed")
        || lower.contains("内容安全")
        || lower.contains("敏感内容")
        || lower.contains("不当内容")
}

#[must_use]
pub fn is_retryable_video_status(status: u16, body: &str) -> bool {
    if is_sensitive_content(body) || is_insufficient_credits(status, body) {
        return false;
    }
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

/// Delay before the next attempt after `failed_attempt` (1-based) failed.
/// `None` means stop.
#[must_use]
pub fn retry_delay_secs(
    failed_attempt: u32,
    status: u16,
    body: &str,
) -> Option<u64> {
    if !is_retryable_video_status(status, body) {
        return None;
    }
    let index = usize::try_from(failed_attempt.checked_sub(1)?).ok()?;
    DELAYS_SECS.get(index).copied()
}
