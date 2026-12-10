//! Explicit V0 no-verifier exemption policy (`BLOCKED.md` §4) and revision checks.

use std::path::Path;

use super::AuditEvent;

/// Explicit V0 exemption code for known non-deck formats whose dedicated
/// structural verifiers have not been wired yet (`BLOCKED.md` §4).
pub const EXEMPT_NO_VERIFIER_V0: &str = "EXEMPT_NO_VERIFIER_V0";

/// Authoritative V0 extension allowlist exempted under [`EXEMPT_NO_VERIFIER_V0`].
///
/// `.pptx`, `.docx`, `.xlsx`, and unknown extensions are intentionally excluded
/// and fail closed unless verified.
pub const EXEMPT_NO_VERIFIER_V0_EXTENSIONS: &[&str] =
    &["csv", "pdf", "md", "txt", "json", "html"];

/// Known formats that explicitly pass under [`EXEMPT_NO_VERIFIER_V0`] when no
/// verification report exists yet. `.pptx`, `.docx`, `.xlsx`, and unknown
/// extensions return `None`.
#[must_use]
pub fn exemption_code_for_path(artifact: &Path) -> Option<&'static str> {
    let ext = artifact
        .extension()
        .and_then(|ext| ext.to_str())?
        .to_ascii_lowercase();
    EXEMPT_NO_VERIFIER_V0_EXTENSIONS
        .contains(&ext.as_str())
        .then_some(EXEMPT_NO_VERIFIER_V0)
}

/// Builds the durable audit event written to `delivery/events.jsonl` whenever
/// a delivery passes through the explicit V0 exemption table.
pub(super) fn build_exemption_audit_event(
    delivery_id: String,
    artifact_path: String,
    artifact_hash: String,
    exemption_code: &str,
    at_ms: u64,
) -> AuditEvent {
    AuditEvent::DeliverExempt {
        delivery_id,
        artifact_path,
        artifact_hash,
        exemption_code: exemption_code.to_owned(),
        at_ms,
    }
}

/// Checks whether a persisted report's `contract_revision` is stale relative to
/// the turn's `expected_revision`.
///
/// Any explicitly tagged report whose revision differs from `expected` is
/// blocked. Legacy/untagged reports (`None`) remain compatible with initial
/// `rev = 1` turns, but are blocked as soon as the contract evolves (`>= 2`).
pub(super) const fn contract_revision_mismatched(
    report_revision: Option<u32>,
    expected_revision: Option<u32>,
) -> bool {
    let Some(expected) = expected_revision else {
        return false;
    };
    match report_revision {
        Some(actual) => actual != expected,
        None => expected > 1,
    }
}
