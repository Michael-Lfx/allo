//! Zero-UI read model for four-state verification summaries (`Passed` /
//! `Failed` / `Unknown` / `Skipped`), freshness invalidation (`Fresh` /
//! `Stale`), transparent denominator counters, and user-side undo targets.

use flowy_agent::{CheckOutcome, ReportStaleReason, VerifyReportRecord};
use serde::{Deserialize, Serialize};

use crate::{basename, display_path_str, short_id};

/// Four-state deterministic verification outcome surfaced in Studio banners.
///
/// Only [`Self::Passed`] counts toward the passed numerator; [`Self::Unknown`]
/// and [`Self::Skipped`] are always surfaced explicitly and never degrade into
/// an implicit pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyCheckState {
    Passed,
    Failed,
    Unknown,
    Skipped,
}

/// Freshness state of a digest- and WAL-bound verification report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyReportFreshness {
    Fresh,
    Stale,
}

/// Single named deterministic check projected for user-visible inspection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyCheckSummary {
    pub check_name: String,
    pub phase: String,
    pub state: VerifyCheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// User-side rollback anchor displayed next to a verification banner.
///
/// Undo is strictly a human-triggered UI action backed by CAS/WAL checkpoints
/// and is never exposed as a model-callable tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoTargetSummary {
    pub task_id: String,
    pub display_path: String,
    pub target_wal_seq: u64,
}

impl UndoTargetSummary {
    /// Creates an undo target summary with normalized local display path.
    #[must_use]
    pub fn new(
        task_id: impl Into<String>,
        path: &str,
        target_wal_seq: u64,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            display_path: display_path_str(path),
            target_wal_seq,
        }
    }
}

/// Transparent-denominator verification projection rendered in the Studio feed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifySummaryProjection {
    pub run_id: String,
    pub task_id: String,
    pub artifact_name: String,
    pub artifact_path: String,
    pub artifact_sha256_short: String,
    pub freshness: VerifyReportFreshness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
    pub checks: Vec<VerifyCheckSummary>,
    #[serde(default)]
    pub undo_targets: Vec<UndoTargetSummary>,
}

impl VerifySummaryProjection {
    /// Projects a persisted digest-bound [`VerifyReportRecord`] into a pure UI
    /// read model without dropping `Unknown`, `Skipped`, or `Stale` states.
    #[must_use]
    pub fn from_report_record(
        record: &VerifyReportRecord,
        artifact_path: &str,
        undo_targets: Vec<UndoTargetSummary>,
    ) -> Self {
        let cleaned_path = display_path_str(artifact_path);
        let artifact_name = basename(&cleaned_path);
        let digest_hex = record.artifact_sha256.to_hex();
        let artifact_sha256_short = short_id(&digest_hex);
        let (freshness, stale_reason) = match &record.stale_reason {
            None => (VerifyReportFreshness::Fresh, None),
            Some(reason) => (
                VerifyReportFreshness::Stale,
                Some(format_stale_reason(reason)),
            ),
        };
        let checks = record
            .outcomes
            .iter()
            .map(|entry| match &entry.outcome {
                CheckOutcome::Pass => VerifyCheckSummary {
                    check_name: entry.check_name.clone(),
                    phase: String::new(),
                    state: VerifyCheckState::Passed,
                    code: None,
                    detail: None,
                },
                CheckOutcome::Fail { code, detail } => VerifyCheckSummary {
                    check_name: entry.check_name.clone(),
                    phase: String::new(),
                    state: VerifyCheckState::Failed,
                    code: Some(code.clone()),
                    detail: Some(detail.clone()),
                },
                CheckOutcome::Unknown { reason } => VerifyCheckSummary {
                    check_name: entry.check_name.clone(),
                    phase: String::new(),
                    state: VerifyCheckState::Unknown,
                    code: None,
                    detail: Some(reason.clone()),
                },
                CheckOutcome::Skipped { blocked_by, phase } => {
                    VerifyCheckSummary {
                        check_name: entry.check_name.clone(),
                        phase: phase.clone(),
                        state: VerifyCheckState::Skipped,
                        code: Some(blocked_by.clone()),
                        detail: None,
                    }
                }
            })
            .collect();
        Self {
            run_id: record.run_id.as_str().to_owned(),
            task_id: record.task_id.as_str().to_owned(),
            artifact_name,
            artifact_path: cleaned_path,
            artifact_sha256_short,
            freshness,
            stale_reason,
            checks,
            undo_targets,
        }
    }

    /// Number of deterministic checks that explicitly passed.
    #[must_use]
    pub fn passed_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.state == VerifyCheckState::Passed)
            .count()
    }

    /// Number of deterministic checks that failed.
    #[must_use]
    pub fn failed_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.state == VerifyCheckState::Failed)
            .count()
    }

    /// Number of checks that could not reach a deterministic verdict.
    #[must_use]
    pub fn unknown_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.state == VerifyCheckState::Unknown)
            .count()
    }

    /// Number of checks skipped behind a prerequisite gate.
    #[must_use]
    pub fn skipped_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.state == VerifyCheckState::Skipped)
            .count()
    }

    /// Transparent denominator across all four states (`Passed + Failed +
    /// Unknown + Skipped`).
    #[must_use]
    pub const fn total_count(&self) -> usize {
        self.checks.len()
    }

    /// Returns `true` strictly when the report is [`VerifyReportFreshness::Fresh`],
    /// has at least one check, and every check is [`VerifyCheckState::Passed`].
    #[must_use]
    pub fn is_fully_passed(&self) -> bool {
        !self.is_stale()
            && !self.checks.is_empty()
            && self.passed_count() == self.total_count()
    }

    /// Returns `true` when the verified artifact or WAL drifted after verification.
    #[must_use]
    pub const fn is_stale(&self) -> bool {
        matches!(self.freshness, VerifyReportFreshness::Stale)
    }

    /// Returns `true` when at least one user-side undo target is available.
    #[must_use]
    pub const fn has_undo_targets(&self) -> bool {
        !self.undo_targets.is_empty()
    }
}

fn format_stale_reason(reason: &ReportStaleReason) -> String {
    match reason {
        ReportStaleReason::ArtifactModifiedAfterVerify { .. } => {
            "artifact_modified_after_verify".to_owned()
        }
        ReportStaleReason::SubsequentWalWrite {
            verified_wal_seq,
            current_wal_seq,
        } => {
            format!("wal_advanced:{verified_wal_seq}->{current_wal_seq}")
        }
        ReportStaleReason::ScopeChanged => "scope_changed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_check(name: &str, state: VerifyCheckState) -> VerifyCheckSummary {
        VerifyCheckSummary {
            check_name: name.to_owned(),
            phase: "L2".to_owned(),
            state,
            code: None,
            detail: None,
        }
    }

    #[test]
    fn transparent_denominator_counts_all_four_states_without_hiding_unknown_or_skipped()
     {
        let projection = VerifySummaryProjection {
            run_id: "run-1".to_owned(),
            task_id: "task-1".to_owned(),
            artifact_name: "budget.xlsx".to_owned(),
            artifact_path: "/work/budget.xlsx".to_owned(),
            artifact_sha256_short: "abcdef12".to_owned(),
            freshness: VerifyReportFreshness::Fresh,
            stale_reason: None,
            checks: vec![
                sample_check("archive_structure", VerifyCheckState::Passed),
                sample_check("date_serials", VerifyCheckState::Failed),
                sample_check("vlookup_formula", VerifyCheckState::Unknown),
                sample_check("pivot_totals", VerifyCheckState::Skipped),
            ],
            undo_targets: vec![UndoTargetSummary::new(
                "task-1",
                r"\\?\C:\work\budget.xlsx",
                3,
            )],
        };

        assert_eq!(projection.passed_count(), 1);
        assert_eq!(projection.failed_count(), 1);
        assert_eq!(projection.unknown_count(), 1);
        assert_eq!(projection.skipped_count(), 1);
        assert_eq!(projection.total_count(), 4);
        assert!(!projection.is_fully_passed());
        assert!(!projection.is_stale());
        assert!(projection.has_undo_targets());
        assert_eq!(
            projection.undo_targets[0].display_path,
            r"C:\work\budget.xlsx"
        );
    }

    #[test]
    fn stale_freshness_and_empty_checks_never_report_fully_passed() {
        let stale = VerifySummaryProjection {
            run_id: "run-2".to_owned(),
            task_id: "task-2".to_owned(),
            artifact_name: "deck.pptx".to_owned(),
            artifact_path: "/work/deck.pptx".to_owned(),
            artifact_sha256_short: "12345678".to_owned(),
            freshness: VerifyReportFreshness::Stale,
            stale_reason: Some("artifact_modified_after_verify".to_owned()),
            checks: vec![sample_check("slides", VerifyCheckState::Passed)],
            undo_targets: Vec::new(),
        };
        assert!(stale.is_stale());
        assert!(!stale.is_fully_passed());
        assert!(!stale.has_undo_targets());

        let empty = VerifySummaryProjection {
            freshness: VerifyReportFreshness::Fresh,
            stale_reason: None,
            checks: Vec::new(),
            ..stale.clone()
        };
        assert!(!empty.is_fully_passed());

        let clean = VerifySummaryProjection {
            freshness: VerifyReportFreshness::Fresh,
            stale_reason: None,
            checks: vec![sample_check("slides", VerifyCheckState::Passed)],
            ..stale
        };
        assert!(clean.is_fully_passed());
    }

    #[test]
    fn projects_from_real_verify_report_record_preserving_four_states_and_stale()
     {
        let json = serde_json::json!({
            "run_id": "run-real-1",
            "task_id": "task-real-1",
            "artifact_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "wal_seq": 7,
            "outcomes": [
                { "check_name": "l1_zip", "outcome": { "state": "pass" } },
                { "check_name": "fake_date", "outcome": { "state": "fail", "code": "XLSX_TEXT_FAKE_DATE", "detail": "A2 text date" } },
                { "check_name": "formula_eval", "outcome": { "state": "unknown", "reason": "VLOOKUP unsupported" } },
                { "check_name": "l2_totals", "outcome": { "state": "skipped", "blocked_by": "l1_zip", "phase": "L2" } }
            ],
            "stale_reason": { "kind": "scope_changed" }
        });
        let record: VerifyReportRecord =
            serde_json::from_value(json).expect("valid report record");
        let projected = VerifySummaryProjection::from_report_record(
            &record,
            "/tmp/deliverables/q3.xlsx",
            vec![UndoTargetSummary::new(
                "task-real-1",
                "/tmp/deliverables/q3.xlsx",
                6,
            )],
        );

        assert_eq!(projected.run_id, "run-real-1");
        assert_eq!(projected.task_id, "task-real-1");
        assert_eq!(projected.artifact_name, "q3.xlsx");
        assert_eq!(projected.artifact_sha256_short, "89abcdef");
        assert_eq!(projected.freshness, VerifyReportFreshness::Stale);
        assert_eq!(projected.stale_reason.as_deref(), Some("scope_changed"));
        assert_eq!(projected.passed_count(), 1);
        assert_eq!(projected.failed_count(), 1);
        assert_eq!(projected.unknown_count(), 1);
        assert_eq!(projected.skipped_count(), 1);
        assert_eq!(projected.total_count(), 4);
        assert!(!projected.is_fully_passed());
    }
}
