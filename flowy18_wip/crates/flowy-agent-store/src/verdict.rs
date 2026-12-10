//! Four-state deterministic verification outcomes and digest-bound report records.

use serde::{Deserialize, Serialize};

use crate::ids::{ContentDigest, RunId, TaskId, WalSeq};

/// Four-state deterministic verification outcome for a single check.
///
/// Only [`Self::Pass`] satisfies a verification gate; [`Self::Unknown`] and
/// [`Self::Skipped`] never degrade into an implicit pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CheckOutcome {
    /// Deterministic check succeeded on the exact verified artifact digest.
    Pass,
    /// Deterministic check found a concrete defect.
    Fail { code: String, detail: String },
    /// Verification could not reach a deterministic conclusion (blocks delivery).
    Unknown { reason: String },
    /// Check was skipped due to an unmet prerequisite or phase gate (blocks pass).
    Skipped { blocked_by: String, phase: String },
}

impl CheckOutcome {
    /// Returns `true` strictly when this outcome is [`Self::Pass`].
    pub const fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    /// Returns `true` when this outcome is [`Self::Fail`].
    pub const fn is_fail(&self) -> bool {
        matches!(self, Self::Fail { .. })
    }
}

/// Named check entry stored inside a [`VerifyReportRecord`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedCheckOutcome {
    pub check_name: String,
    pub outcome: CheckOutcome,
}

/// Reason why a previously persisted verification report is no longer fresh.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReportStaleReason {
    /// The target artifact bytes changed after the report was produced.
    ArtifactModifiedAfterVerify {
        expected: ContentDigest,
        observed: ContentDigest,
    },
    /// A newer mutation WAL entry landed for the task after verification.
    SubsequentWalWrite {
        verified_wal_seq: WalSeq,
        current_wal_seq: WalSeq,
    },
    /// The bound task scope changed after verification.
    ScopeChanged,
}

/// Persisted deterministic verification report tightly bound to artifact digest and `WalSeq`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReportRecord {
    pub run_id: RunId,
    pub task_id: TaskId,
    pub artifact_sha256: ContentDigest,
    pub wal_seq: WalSeq,
    pub outcomes: Vec<NamedCheckOutcome>,
    pub stale_reason: Option<ReportStaleReason>,
}

impl VerifyReportRecord {
    /// Returns `true` if this report has been invalidated.
    pub const fn is_stale(&self) -> bool {
        self.stale_reason.is_some()
    }

    /// Returns `true` only when fresh, non-empty, and every check is [`CheckOutcome::Pass`].
    pub fn is_fully_passed(&self) -> bool {
        !self.is_stale()
            && !self.outcomes.is_empty()
            && self.outcomes.iter().all(|entry| entry.outcome.is_pass())
    }

    /// Returns `true` when at least one check recorded [`CheckOutcome::Fail`].
    pub fn has_failure(&self) -> bool {
        self.outcomes.iter().any(|entry| entry.outcome.is_fail())
    }

    /// Marks the report stale if the observed digest or WAL sequence drifted.
    ///
    /// Returns `true` when the report is stale after evaluation.
    pub fn invalidate_if_mutated(
        &mut self,
        observed_digest: &ContentDigest,
        current_wal_seq: WalSeq,
    ) -> bool {
        if self.stale_reason.is_some() {
            return true;
        }
        if *observed_digest != self.artifact_sha256 {
            self.stale_reason =
                Some(ReportStaleReason::ArtifactModifiedAfterVerify {
                    expected: self.artifact_sha256,
                    observed: *observed_digest,
                });
            return true;
        }
        if current_wal_seq > self.wal_seq {
            self.stale_reason = Some(ReportStaleReason::SubsequentWalWrite {
                verified_wal_seq: self.wal_seq,
                current_wal_seq,
            });
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CheckOutcome, NamedCheckOutcome, ReportStaleReason, VerifyReportRecord,
    };
    use crate::ids::{ContentDigest, RunId, TaskId, WalSeq};

    fn sample_report(outcomes: Vec<NamedCheckOutcome>) -> VerifyReportRecord {
        VerifyReportRecord {
            run_id: RunId::new("run-1").expect("valid"),
            task_id: TaskId::new("task-1").expect("valid"),
            artifact_sha256: ContentDigest::from_bytes(b"v1"),
            wal_seq: WalSeq::new(3),
            outcomes,
            stale_reason: None,
        }
    }

    #[test]
    fn four_state_pass_requires_non_empty_all_pass_and_fresh() {
        let empty = sample_report(Vec::new());
        assert!(!empty.is_fully_passed());

        let unknown = sample_report(vec![NamedCheckOutcome {
            check_name: "formula".to_owned(),
            outcome: CheckOutcome::Unknown {
                reason: "excel engine unavailable".to_owned(),
            },
        }]);
        assert!(!unknown.is_fully_passed());

        let skipped = sample_report(vec![NamedCheckOutcome {
            check_name: "visual".to_owned(),
            outcome: CheckOutcome::Skipped {
                blocked_by: "schema".to_owned(),
                phase: "L2".to_owned(),
            },
        }]);
        assert!(!skipped.is_fully_passed());

        let mut passed = sample_report(vec![NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: CheckOutcome::Pass,
        }]);
        assert!(passed.is_fully_passed());

        // Changing a single byte invalidates the report immediately.
        let modified = ContentDigest::from_bytes(b"v2");
        assert!(passed.invalidate_if_mutated(&modified, WalSeq::new(3)));
        assert!(matches!(
            passed.stale_reason,
            Some(ReportStaleReason::ArtifactModifiedAfterVerify { .. })
        ));
        assert!(!passed.is_fully_passed());
    }
}
