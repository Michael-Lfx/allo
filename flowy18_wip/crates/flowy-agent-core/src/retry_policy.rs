//! Shared failure classification and replay-safety evaluation for retries.
//!
//! Both automatic acceptance-queue settlement and manual dead-receipt retries
//! consult [`classify_failure`] and [`evaluate_retry_safety`]. A deterministic
//! stop stays that stop. A tool result that came back is known and is not a
//! missing item. Only a mutation the host never observed asks for verification
//! before another attempt.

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

impl PendingExternalEffect {
    /// The host dispatched this call and never recorded a result.
    ///
    /// A returned success ([`EffectOutcome::Applied`]) and a returned miss
    /// ([`EffectOutcome::ConfirmedNotApplied`]) are both observed.
    #[must_use]
    pub const fn outcome_unobserved(&self) -> bool {
        self.call_id.is_empty()
            || matches!(self.outcome, EffectOutcome::Unknown)
    }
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
    // A known stop is the attempt's result. Listings, book writes, and files
    // that already returned must not reclassify it as an unknown side effect.
    // A `needs_verification` stop from the retry boundary is the opposite: it
    // asks the host to verify unobserved effects before settling or blocking.
    let deterministic_stop = error_text
        .filter(|err| classify_failure(err) == FailureClass::Deterministic);
    if let Some(err) = deterministic_stop
        && !err.to_ascii_lowercase().contains("needs_verification")
    {
        return RetrySafetyDecision::DeterministicBlocked {
            reason: err.to_owned(),
        };
    }
    // Older snapshots inferred "not applied" from tool error text. When the
    // host explicitly supplies an external effect verifier, also consult it for
    // already-observed `Applied` effects so verified single-action writes can
    // settle via `AlreadyAppliedSettled` instead of dead-blocking the receipt.
    for effect in effects.iter().filter(|effect| {
        effect.outcome_unobserved()
            || (verifier.is_some() && effect.outcome == EffectOutcome::Applied)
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
    // The call returned success. Replaying the receipt could repeat it, and
    // the result is not something the user has to go and check.
    if effects.iter().any(|effect| {
        effect.outcome == EffectOutcome::Applied && !effect.isolated_staging
    }) {
        return RetrySafetyDecision::DeterministicBlocked {
            reason: blocked_reason(error_text),
        };
    }
    if let Some(err) = deterministic_stop {
        return RetrySafetyDecision::DeterministicBlocked {
            reason: err.to_owned(),
        };
    }
    RetrySafetyDecision::SafeRetry
}

fn blocked_reason(error_text: Option<&str>) -> String {
    match error_text.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => text.to_owned(),
        None => "a completed action is already on record".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EffectOutcome, FailureClass, PendingExternalEffect,
        RetrySafetyDecision, classify_failure, evaluate_retry_safety,
    };

    fn effect(call_id: &str, outcome: EffectOutcome) -> PendingExternalEffect {
        PendingExternalEffect {
            attempt_id: "attempt".to_owned(),
            call_id: call_id.to_owned(),
            tool_name: "powershell".to_owned(),
            target_summary: "list the workspace".to_owned(),
            args_hash: String::new(),
            isolated_staging: false,
            outcome,
        }
    }

    #[test]
    fn unavailable_bound_workspace_classifies_as_deterministic() {
        assert_eq!(
            classify_failure("project.folder_unavailable"),
            FailureClass::Deterministic
        );
    }

    #[test]
    fn an_observed_listing_does_not_hide_a_stall() {
        let decision = evaluate_retry_safety(
            Some(
                "CYCLE_GUARD_TRIPPED: zero-commit stall watchdog tripped after 10/10 steps",
            ),
            None,
            &[effect("list", EffectOutcome::Applied)],
            None,
        );
        assert!(matches!(
            decision,
            RetrySafetyDecision::DeterministicBlocked { .. }
        ));
    }

    #[test]
    fn a_stall_beats_an_in_flight_listing() {
        let decision = evaluate_retry_safety(
            Some("CYCLE_GUARD_TRIPPED: zero-commit stall"),
            None,
            &[effect("list", EffectOutcome::Unknown)],
            None,
        );
        assert!(matches!(
            decision,
            RetrySafetyDecision::DeterministicBlocked { .. }
        ));
    }

    #[test]
    fn an_observed_write_is_not_an_unknown_outcome() {
        let decision = evaluate_retry_safety(
            Some("HTTP 503"),
            None,
            &[effect("write", EffectOutcome::Applied)],
            None,
        );
        assert!(matches!(
            decision,
            RetrySafetyDecision::DeterministicBlocked { reason } if reason == "HTTP 503"
        ));
    }

    #[test]
    fn an_unobserved_mutation_still_needs_verification() {
        let decision = evaluate_retry_safety(
            Some("HTTP 504"),
            None,
            &[effect("write", EffectOutcome::Unknown)],
            None,
        );
        assert!(matches!(
            decision,
            RetrySafetyDecision::NeedsVerification { effect, .. } if effect.call_id == "write"
        ));
    }

    #[test]
    fn a_transient_error_with_no_mutation_can_retry() {
        assert!(matches!(
            evaluate_retry_safety(Some("HTTP 503"), None, &[], None),
            RetrySafetyDecision::SafeRetry
        ));
    }

    #[test]
    fn a_staged_draft_can_be_retried() {
        let mut draft = effect("draft", EffectOutcome::Applied);
        draft.isolated_staging = true;
        assert!(matches!(
            evaluate_retry_safety(Some("HTTP 503"), None, &[draft], None),
            RetrySafetyDecision::SafeRetry
        ));
    }

    #[test]
    fn an_observed_write_with_confirming_verifier_settles_without_replay() {
        let verifier: super::ExternalEffectVerifier =
            std::sync::Arc::new(|_| {
                super::EffectVerification::ConfirmedApplied {
                    summary: Some("remote ok".to_owned()),
                }
            });
        let decision = evaluate_retry_safety(
            Some("HTTP 504"),
            None,
            &[effect("write", EffectOutcome::Applied)],
            Some(&verifier),
        );
        assert_eq!(
            decision,
            RetrySafetyDecision::AlreadyAppliedSettled {
                summary: Some("remote ok".to_owned()),
            }
        );
    }

    #[test]
    fn an_observed_write_with_conflicting_verifier_needs_verification() {
        let verifier: super::ExternalEffectVerifier =
            std::sync::Arc::new(|_| super::EffectVerification::NotApplied);
        let decision = evaluate_retry_safety(
            Some("HTTP 504"),
            None,
            &[effect("write", EffectOutcome::Applied)],
            Some(&verifier),
        );
        assert!(matches!(
            decision,
            RetrySafetyDecision::NeedsVerification { reason, .. }
                if reason.contains("conflicts with an observed successful action")
        ));
    }

    #[test]
    fn needs_verification_stop_checks_unobserved_effects_and_blocks_when_empty()
    {
        let err = Some(
            "needs_verification: operation timed out (http error 504); 0 auto-retries permitted",
        );
        let unknown = [effect("ext", EffectOutcome::Unknown)];
        let verifier: super::ExternalEffectVerifier =
            std::sync::Arc::new(|_| {
                super::EffectVerification::ConfirmedApplied {
                    summary: Some("confirmed".to_owned()),
                }
            });
        assert_eq!(
            evaluate_retry_safety(err, None, &unknown, Some(&verifier)),
            RetrySafetyDecision::AlreadyAppliedSettled {
                summary: Some("confirmed".to_owned()),
            }
        );
        assert!(matches!(
            evaluate_retry_safety(err, None, &unknown, None),
            RetrySafetyDecision::NeedsVerification { effect, .. }
                if effect.call_id == "ext"
        ));
        assert!(matches!(
            evaluate_retry_safety(err, None, &[], None),
            RetrySafetyDecision::DeterministicBlocked { .. }
        ));
    }
}
