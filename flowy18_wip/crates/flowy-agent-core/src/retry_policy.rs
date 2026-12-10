//! Shared failure classification and replay-safety evaluation for retries.
//!
//! Both automatic acceptance-queue settlement and manual dead-receipt retries
//! consult [`classify_failure`] and [`evaluate_retry_safety`] so deterministic
//! errors settle once, committed deliverables reuse delivery retry, and
//! non-idempotent mutating effects verify before re-execution.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Classification separating transient outages from deterministic errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Transient,
    Deterministic,
}

/// Outcome of a dispatched non-readonly tool invocation inside an attempt.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EffectOutcome {
    #[default]
    Unknown,
    ConfirmedNotApplied,
    Applied,
}

/// Durable record of a mutating external tool execution within one attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingExternalEffect {
    pub attempt_id: String,
    pub call_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub target_summary: String,
    #[serde(default)]
    pub args_hash: String,
    /// The host confined this effect to this attempt's unpublished staging.
    #[serde(default)]
    pub isolated_staging: bool,
    #[serde(default)]
    pub outcome: EffectOutcome,
}

/// Read-only verification outcome for an uncertain mutating effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectVerification {
    ConfirmedApplied { summary: Option<String> },
    NotApplied,
    Unknown { reason: String },
}

/// Host hook invoked to verify whether a timed-out mutating external action
/// already took effect before retrying.
pub type ExternalEffectVerifier =
    Arc<dyn Fn(&PendingExternalEffect) -> EffectVerification + Send + Sync>;

/// Unified automatic + manual retry decision returned by [`evaluate_retry_safety`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetrySafetyDecision {
    SafeRetry,
    UseDeliveryRetry {
        session_id: String,
        submission_id: Option<String>,
    },
    DeterministicBlocked {
        reason: String,
    },
    NeedsVerification {
        effect: PendingExternalEffect,
        reason: String,
    },
    AlreadyAppliedSettled {
        summary: Option<String>,
    },
}

/// Match HTTP status `code` in structured error headers/prefixes without false-matching
/// arbitrary numbers such as line numbers or byte counts (`wrote 429 bytes`).
#[must_use]
pub fn contains_status_code(lower: &str, code: &str) -> bool {
    lower.contains(&format!("http {code}"))
        || lower.contains(&format!("http/{code}"))
        || lower.contains(&format!("http/1.1 {code}"))
        || lower.contains(&format!("http/2 {code}"))
        || lower.contains(&format!("status {code}"))
        || lower.contains(&format!("status: {code}"))
        || lower.contains(&format!("status={code}"))
        || lower.contains(&format!("status code {code}"))
        || lower.contains(&format!("error {code}"))
        || lower.contains(&format!("code {code}"))
        || lower.contains(&format!("code: {code}"))
        || lower.contains(&format!("code={code}"))
        || lower.contains(&format!("{code} bad request"))
        || lower.contains(&format!("{code} unauthorized"))
        || lower.contains(&format!("{code} payment required"))
        || lower.contains(&format!("{code} forbidden"))
        || lower.contains(&format!("{code} not found"))
        || lower.contains(&format!("{code} conflict"))
        || lower.contains(&format!("{code} gone"))
        || lower.contains(&format!("{code} payload too large"))
        || lower.contains(&format!("{code} unprocessable"))
        || lower.contains(&format!("{code} too many requests"))
        || lower.contains(&format!("{code} bad gateway"))
        || lower.contains(&format!("{code} service unavailable"))
        || lower.contains(&format!("{code} gateway timeout"))
}

/// Whether lowercased error text includes a transient HTTP status code (`429/502/503/504`).
#[must_use]
pub fn has_transient_http_status_lower(lower: &str) -> bool {
    const CODES: [&str; 4] = ["429", "502", "503", "504"];
    CODES.iter().any(|code| contains_status_code(lower, code))
}

/// Whether a tool execution error text describes a transient outage/timeout.
#[must_use]
pub fn is_transient_tool_error(raw_error: &str) -> bool {
    let lower = raw_error.to_ascii_lowercase();
    has_transient_http_status_lower(&lower)
        || [
            "timeout",
            "timed out",
            "deadline elapsed",
            "rate limit",
            "too many requests",
            "temporarily unavailable",
            "temporary",
            "service unavailable",
            "overloaded",
            "bad gateway",
            "gateway timeout",
            "connection reset",
            "connection refused",
            "connection aborted",
            "connection closed",
            "unexpected eof",
            "broken pipe",
            "sharing violation",
            "dns",
            "try again",
            "eagain",
            "ebusy",
            "resource busy",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Classify a failure message as [`FailureClass::Deterministic`] or [`FailureClass::Transient`].
///
/// Content inspection, auth, quota, billing, and parameter validation failures
/// always settle as deterministic even when wrapped inside an HTTP 500 envelope.
#[must_use]
pub fn classify_failure(raw_error: &str) -> FailureClass {
    let trimmed = raw_error.trim();
    if trimmed.is_empty() {
        return FailureClass::Transient;
    }
    let lower = trimmed.to_ascii_lowercase();
    const DETERMINISTIC_PHRASES: [&str; 28] = [
        "data_inspection_failed",
        "content_filter",
        "inappropriate content",
        "policy_violation",
        "unsafe content",
        "moderation",
        "unauthorized",
        "invalid_api_key",
        "invalid api key",
        "authentication_error",
        "permission_denied",
        "access denied",
        "forbidden",
        "insufficient_quota",
        "quota_exceeded",
        "exceeded your current quota",
        "account suspended",
        "billing",
        "invalid_args",
        "invalid_request_error",
        "bad request",
        "unsupported_parameter",
        "model_not_found",
        "context_length_exceeded",
        "context_limit_exceeded",
        "maximum context length",
        "context window exceeded",
        "prompt is too long",
    ];
    const DETERMINISTIC_INTERNAL: [&str; 9] = [
        "object_ownership_denied",
        "idempotency_conflict",
        "same_error_circuit_breaker",
        "cycle_guard_tripped",
        "truncated_tool_call_args",
        "needs_verification",
        "max_tool_turns_reached",
        "strict_target",
        "project.folder_unavailable",
    ];
    const DETERMINISTIC_STATUS_CODES: [&str; 9] = [
        "400", "401", "402", "403", "404", "409", "410", "413", "422",
    ];
    if DETERMINISTIC_PHRASES
        .iter()
        .chain(DETERMINISTIC_INTERNAL.iter())
        .any(|needle| lower.contains(needle))
        || DETERMINISTIC_STATUS_CODES
            .iter()
            .any(|code| contains_status_code(&lower, code))
    {
        return FailureClass::Deterministic;
    }
    FailureClass::Transient
}

/// Orchestration tools owned by the Router/host that carry their own idempotency ledgers.
#[must_use]
pub fn is_host_orchestration_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "dispatch_work"
            | "control_work"
            | "ask_user_choice"
            | "tool_search"
            | "verify_deck"
            | "verify_artifact"
            | "query_work_status"
    )
}

/// Shared replay-safety evaluator consulted by auto-retry and manual retry paths.
#[must_use]
pub fn evaluate_retry_safety(
    error_text: Option<&str>,
    delivery_target: Option<(String, Option<String>)>,
    effects: &[PendingExternalEffect],
    verifier: Option<&ExternalEffectVerifier>,
) -> RetrySafetyDecision {
    if let Some((session_id, submission_id)) = delivery_target {
        return RetrySafetyDecision::UseDeliveryRetry {
            session_id,
            submission_id,
        };
    }
    // Older snapshots inferred "not applied" from tool error text.
    for effect in effects.iter().filter(|effect| {
        effect.call_id.is_empty()
            || effect.outcome != EffectOutcome::ConfirmedNotApplied
    }) {
        let reason = match verifier.map(|check| check(effect)) {
            Some(EffectVerification::ConfirmedApplied { summary })
                if effects.len() == 1 =>
            {
                return RetrySafetyDecision::AlreadyAppliedSettled { summary };
            }
            Some(EffectVerification::ConfirmedApplied { .. }) => {
                "an action already took effect in a multi-action attempt"
                    .to_owned()
            }
            Some(EffectVerification::NotApplied)
                if effect.outcome != EffectOutcome::Applied =>
            {
                continue;
            }
            Some(EffectVerification::NotApplied) => {
                "verification conflicts with an observed successful action"
                    .to_owned()
            }
            Some(EffectVerification::Unknown { reason }) => reason,
            None => error_text
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("mutating external effect outcome unknown")
                .to_owned(),
        };
        return RetrySafetyDecision::NeedsVerification {
            effect: effect.clone(),
            reason,
        };
    }
    if let Some(err) = error_text
        && classify_failure(err) == FailureClass::Deterministic
    {
        return RetrySafetyDecision::DeterministicBlocked {
            reason: err.to_owned(),
        };
    }
    RetrySafetyDecision::SafeRetry
}

#[cfg(test)]
mod tests {
    use super::{FailureClass, classify_failure};

    #[test]
    fn unavailable_bound_workspace_classifies_as_deterministic() {
        assert_eq!(
            classify_failure("project.folder_unavailable"),
            FailureClass::Deterministic
        );
    }
}
