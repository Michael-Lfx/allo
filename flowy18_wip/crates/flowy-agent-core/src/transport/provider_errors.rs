//! Mapping from `rpi_ai` assistant errors into Wave 0 [`ProviderError`] and
//! strict `Retry-After` header/text parsing.

use rpi_ai::types::{AssistantMessage, ErrorReason, StopReason};

use crate::invocation_telemetry::parse_provider_error_meta;
use crate::provider_contract::ProviderError;
use crate::retry_policy::{
    FailureClass, classify_failure, is_transient_tool_error,
};

/// Maps an `rpi_ai` terminal error message into structured Wave 0 [`ProviderError`].
#[must_use]
pub fn map_assistant_error_to_provider_error(
    error: &AssistantMessage,
    reason: ErrorReason,
    cancelled: bool,
) -> ProviderError {
    if cancelled
        || reason == ErrorReason::Aborted
        || error.stop_reason == StopReason::Aborted
    {
        return ProviderError::Cancelled;
    }
    let message = error
        .error_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("upstream provider error")
        .to_owned();
    let lower = message.to_ascii_lowercase();
    let (http_status, _) =
        parse_provider_error_meta(Some(message.as_str()), false);

    if matches!(http_status, Some(401 | 403))
        || lower.contains("unauthorized")
        || lower.contains("invalid_api_key")
        || lower.contains("authentication_error")
    {
        return ProviderError::AuthFailed { message };
    }
    if lower.contains("context_length_exceeded")
        || lower.contains("context_limit_exceeded")
        || lower.contains("maximum context length")
        || lower.contains("context window exceeded")
        || lower.contains("prompt is too long")
    {
        return ProviderError::ContextLimitExceeded {
            requested_tokens: None,
            limit_tokens: None,
            message,
        };
    }
    if classify_failure(&message) == FailureClass::Deterministic {
        return ProviderError::InvalidRequest { message };
    }
    if http_status == Some(429) || lower.contains("rate limit") {
        return ProviderError::RateLimited {
            retry_after_ms: parse_retry_after_ms(&lower),
            message,
        };
    }
    if lower.contains("connection refused")
        || lower.contains("endpoint offline")
        || lower.contains("dns")
    {
        return ProviderError::EndpointOffline { message };
    }
    if matches!(http_status, Some(408 | 500 | 502 | 503 | 504))
        || lower.contains("bad gateway")
        || lower.contains("service unavailable")
        || lower.contains("gateway timeout")
        || lower.contains("timed_out=true")
        || lower.contains("timeout")
        || lower.contains("ended without terminal event")
        || is_transient_tool_error(&message)
    {
        return ProviderError::TransientUpstream {
            status_code: http_status,
            message,
        };
    }
    ProviderError::InvalidRequest { message }
}

/// Extracts an optional `Retry-After` duration (in ms) from an error text.
///
/// Inspects the delimiter (`:` or `=`) immediately following the matched token
/// (preventing `=` from being skipped by a later `:`), trims optional quotes,
/// and handles `retry_after_ms` / `retry-after-ms` directly in milliseconds.
#[must_use]
pub fn parse_retry_after_ms(raw: &str) -> Option<u64> {
    let lower = raw.to_ascii_lowercase();
    const TOKENS: [(&str, bool); 4] = [
        ("retry-after-ms", true),
        ("retry_after_ms", true),
        ("retry-after", false),
        ("retry_after", false),
    ];
    for (token, is_ms) in TOKENS {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(token) {
            let after_token = search_from + rel + token.len();
            search_from = after_token;
            let mut tail = &lower[after_token..];
            if let Some(rest) = tail.strip_prefix('"') {
                tail = rest;
            } else if !is_ms {
                for suffix in
                    ["_seconds", "-seconds", "_secs", "-secs", "_s", "-s"]
                {
                    if let Some(rest) = tail.strip_prefix(suffix) {
                        tail = rest.strip_prefix('"').unwrap_or(rest);
                        break;
                    }
                }
            }
            let tail = tail.trim_start();
            let Some(first) = tail.as_bytes().first().copied() else {
                continue;
            };
            if !matches!(first, b':' | b'=') {
                continue;
            }
            let value = tail[1..]
                .trim_start()
                .trim_start_matches(['"', '\''])
                .trim_start();
            let digits: String =
                value.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() {
                continue;
            }
            if let Ok(amount) = digits.parse::<u64>() {
                return Some(if is_ms {
                    amount
                } else {
                    amount.saturating_mul(1_000)
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use rpi_ai::types::{Api, AssistantMessage, ErrorReason, StopReason};

    use super::map_assistant_error_to_provider_error;
    use crate::provider_contract::ProviderError;

    fn error_assistant(message: &str) -> AssistantMessage {
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            "gpt-test",
            0,
        );
        msg.stop_reason = StopReason::Error;
        msg.error_message = Some(message.to_owned());
        msg
    }

    #[test]
    fn maps_statusless_sse_eof_to_transient_upstream() {
        let err = map_assistant_error_to_provider_error(
            &error_assistant(
                "upstream SSE stream ended without terminal event",
            ),
            ErrorReason::Error,
            false,
        );
        assert!(
            matches!(
                err,
                ProviderError::TransientUpstream {
                    status_code: None,
                    ..
                }
            ),
            "expected TransientUpstream for statusless SSE EOF, got {err:?}"
        );

        let det = map_assistant_error_to_provider_error(
            &error_assistant("invalid_request_error: bad schema"),
            ErrorReason::Error,
            false,
        );
        assert!(matches!(det, ProviderError::InvalidRequest { .. }));
    }
}
