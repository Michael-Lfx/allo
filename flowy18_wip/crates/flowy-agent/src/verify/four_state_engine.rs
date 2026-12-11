//! 4 态确定性断言汇总引擎（fail > unknown > pass），仅当业务产物确有改动时触发。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use flowy_agent_store::{
    CheckOutcome, ContentDigest, NamedCheckOutcome, RunId, TaskId,
    VerifyReportRecord, WalSeq,
};

use super::VerifyReport;
use crate::local_path::{
    is_lexical_unsafe_path, is_link_or_unsafe_reparse, is_within_local_dir,
    strip_verbatim_prefix,
};

/// Canonical verification phase identifier for L1 structural checks.
pub const PHASE_L1_STRUCTURE: &str = "L1";
/// Canonical verification phase identifier for L2 deterministic content/math checks.
pub const PHASE_L2_DETERMINISTIC: &str = "L2";

/// Exemption reason when no business files were modified during a turn.
pub const EXEMPT_NO_BUSINESS_MUTATIONS: &str = "no_business_files_mutated";

/// Deterministic lattice verdict aggregated from four-state check outcomes
/// (`fail > unknown > pass`).
///
/// Only [`Self::Pass`] and [`Self::Exempt`] satisfy a verification gate;
/// [`Self::Unknown`] and [`Self::Fail`] always block implicit completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AggregateVerdict {
    /// Turn performed pure reads or managed-plan writes only; deterministic verification exempted.
    Exempt { reason: &'static str },
    /// Every deterministic check ran and returned [`CheckOutcome::Pass`].
    Pass,
    /// At least one deterministic check returned [`CheckOutcome::Fail`].
    Fail { failed_checks: Vec<String> },
    /// Zero checks failed, but at least one check returned [`CheckOutcome::Unknown`],
    /// [`CheckOutcome::Skipped`], or no checks ran (fail-closed).
    Unknown {
        unknown_checks: Vec<String>,
        skipped_checks: Vec<String>,
    },
}

impl AggregateVerdict {
    /// Returns `true` only for explicit allowlisted non-blocking outcomes
    /// (`Pass` or `Exempt`). Never degrades `Unknown` or `Skipped` into pass.
    #[must_use]
    pub const fn allows_delivery(&self) -> bool {
        matches!(self, Self::Pass | Self::Exempt { .. })
    }

    /// Machine-readable status label for telemetry and report serialization.
    #[must_use]
    pub const fn status_code(&self) -> &'static str {
        match self {
            Self::Exempt { .. } => "exempt",
            Self::Pass => "pass",
            Self::Fail { .. } => "fail",
            Self::Unknown { .. } => "unknown",
        }
    }
}

/// One read-only deterministic verification step scheduled by [`run_four_state_pipeline`].
///
/// P0 strictly enforces check-only execution: steps return a [`CheckOutcome`]
/// and never mutate target artifacts or trigger auto-repair.
pub struct DeterministicCheckStep<'a> {
    pub check_name: String,
    pub phase: String,
    pub depends_on: Vec<String>,
    pub execute: Box<dyn FnOnce() -> CheckOutcome + 'a>,
}

impl std::fmt::Debug for DeterministicCheckStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeterministicCheckStep")
            .field("check_name", &self.check_name)
            .field("phase", &self.phase)
            .field("depends_on", &self.depends_on)
            .finish_non_exhaustive()
    }
}

/// Complete result of executing the four-state deterministic verification engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FourStateRun {
    pub verdict: AggregateVerdict,
    pub outcomes: Vec<NamedCheckOutcome>,
    pub business_mutated_files: Vec<PathBuf>,
}

impl FourStateRun {
    /// Packages the recorded four-state outcomes into a digest- and WAL-bound
    /// [`VerifyReportRecord`] for persistence in `flowy-agent-store`.
    #[must_use]
    pub fn into_report_record(
        self,
        run_id: RunId,
        task_id: TaskId,
        artifact_sha256: ContentDigest,
        wal_seq: WalSeq,
    ) -> VerifyReportRecord {
        VerifyReportRecord {
            run_id,
            task_id,
            artifact_sha256,
            wal_seq,
            outcomes: self.outcomes,
            stale_reason: None,
        }
    }
}

/// Walks existing path components top-down and returns `true` when any
/// component is a symlink, Windows NTFS junction, or unreadable reparse point
/// (while allowing non-link cloud placeholders such as `OneDrive`).
pub(in crate::verify) fn has_unsafe_reparse_ancestor(path: &Path) -> bool {
    let mut cur = PathBuf::new();
    for component in path.components() {
        cur.push(component.as_os_str());
        if matches!(
            component,
            std::path::Component::Prefix(_) | std::path::Component::RootDir
        ) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        let os_cur = flowy_core::persistence::windows_extended_path(&cur);
        match std::fs::symlink_metadata(&os_cur) {
            Ok(meta) => {
                if is_link_or_unsafe_reparse(&os_cur, &meta) {
                    return true;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return true,
        }
    }
    false
}

fn normalize_for_scope_check(path: &Path) -> Option<PathBuf> {
    if is_lexical_unsafe_path(path) || has_unsafe_reparse_ancestor(path) {
        return None;
    }
    if let Ok(canon) = std::fs::canonicalize(
        flowy_core::persistence::windows_extended_path(path),
    ) {
        let stripped = strip_verbatim_prefix(&canon);
        if has_unsafe_reparse_ancestor(&stripped) {
            return None;
        }
        return Some(stripped);
    }
    // Fail closed when `canonicalize` fails: never lexically fold `..` over a
    // non-existent or unverified ancestor.
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => return None,
            other => clean.push(other.as_os_str()),
        }
    }
    Some(strip_verbatim_prefix(&clean))
}

/// Filters `mutated_files` down to business artifacts that require deterministic
/// verification, exempting files strictly inside `managed_plan_root`.
///
/// Any lexically unsafe, relative, or symlink/junction-ambiguous path is retained
/// (fail-closed, never exempted).
#[must_use]
pub fn business_mutated_files(
    mutated_files: &[PathBuf],
    managed_plan_root: Option<&Path>,
) -> Vec<PathBuf> {
    if mutated_files.is_empty() {
        return Vec::new();
    }
    let normalized_plan_root =
        managed_plan_root.and_then(normalize_for_scope_check);
    mutated_files
        .iter()
        .filter(|path| {
            let Some(plan_root) = normalized_plan_root.as_deref() else {
                return true;
            };
            let Some(norm_path) = normalize_for_scope_check(path) else {
                return true;
            };
            !is_within_local_dir(plan_root, &norm_path)
        })
        .cloned()
        .collect()
}

/// Aggregates four-state check outcomes using the strict precedence lattice
/// `fail > unknown > pass`, keeping `Unknown` and `Skipped` explicitly distinct.
///
/// An empty `outcomes` slice fails closed as [`AggregateVerdict::Unknown`].
#[must_use]
pub fn aggregate_outcomes(outcomes: &[NamedCheckOutcome]) -> AggregateVerdict {
    let mut failed_checks = Vec::new();
    let mut unknown_checks = Vec::new();
    let mut skipped_checks = Vec::new();

    for entry in outcomes {
        match &entry.outcome {
            CheckOutcome::Pass => {}
            CheckOutcome::Fail { .. } => {
                failed_checks.push(entry.check_name.clone());
            }
            CheckOutcome::Unknown { .. } => {
                unknown_checks.push(entry.check_name.clone());
            }
            CheckOutcome::Skipped { .. } => {
                skipped_checks.push(entry.check_name.clone());
            }
        }
    }

    if !failed_checks.is_empty() {
        AggregateVerdict::Fail { failed_checks }
    } else if !unknown_checks.is_empty()
        || !skipped_checks.is_empty()
        || outcomes.is_empty()
    {
        AggregateVerdict::Unknown {
            unknown_checks,
            skipped_checks,
        }
    } else {
        AggregateVerdict::Pass
    }
}

/// Executes deterministic verification steps strictly when business artifacts
/// were mutated (`!business_mutated_files.is_empty()`).
///
/// Downstream steps whose declared `depends_on` prerequisites did not return
/// [`CheckOutcome::Pass`] are NOT executed and are recorded as
/// [`CheckOutcome::Skipped`] carrying the blocking check name and phase.
#[must_use]
pub fn run_four_state_pipeline(
    mutated_files: &[PathBuf],
    managed_plan_root: Option<&Path>,
    steps: Vec<DeterministicCheckStep<'_>>,
) -> FourStateRun {
    let business_files =
        business_mutated_files(mutated_files, managed_plan_root);
    if business_files.is_empty() {
        return FourStateRun {
            verdict: AggregateVerdict::Exempt {
                reason: EXEMPT_NO_BUSINESS_MUTATIONS,
            },
            outcomes: Vec::new(),
            business_mutated_files: business_files,
        };
    }

    let mut outcomes: Vec<NamedCheckOutcome> = Vec::with_capacity(steps.len());
    let mut passed_by_name: HashMap<String, bool> =
        HashMap::with_capacity(steps.len());

    for step in steps {
        let blocker = step.depends_on.iter().find(|dep| {
            !passed_by_name.get(dep.as_str()).copied().unwrap_or(false)
        });
        let outcome = if let Some(blocked_by) = blocker {
            CheckOutcome::Skipped {
                blocked_by: blocked_by.clone(),
                phase: step.phase,
            }
        } else {
            (step.execute)()
        };
        passed_by_name.insert(step.check_name.clone(), outcome.is_pass());
        outcomes.push(NamedCheckOutcome {
            check_name: step.check_name,
            outcome,
        });
    }

    let verdict = aggregate_outcomes(&outcomes);
    FourStateRun {
        verdict,
        outcomes,
        business_mutated_files: business_files,
    }
}

/// Translates a legacy [`VerifyReport`] into four-state [`NamedCheckOutcome`] entries.
#[must_use]
pub fn outcomes_from_legacy_report(
    report: &VerifyReport,
) -> Vec<NamedCheckOutcome> {
    if report.ok && report.issues.is_empty() {
        return vec![NamedCheckOutcome {
            check_name: format!("ooxml_{}", report.anchor),
            outcome: CheckOutcome::Pass,
        }];
    }
    if report.issues.is_empty() {
        return vec![NamedCheckOutcome {
            check_name: format!("ooxml_{}", report.anchor),
            outcome: CheckOutcome::Unknown {
                reason: "verification failed without structured issue detail"
                    .to_owned(),
            },
        }];
    }
    report
        .issues
        .iter()
        .map(|issue| {
            let outcome = if let Some(rest) =
                issue.field.strip_prefix("UNKNOWN:")
            {
                CheckOutcome::Unknown {
                    reason: rest.to_owned(),
                }
            } else if let Some(rest) = issue.field.strip_prefix("SKIPPED:") {
                CheckOutcome::Unknown {
                    reason: format!("skipped:{rest}"),
                }
            } else {
                CheckOutcome::Fail {
                    code: issue.code.to_owned(),
                    detail: issue.field.clone(),
                }
            };
            NamedCheckOutcome {
                check_name: format!("{}:{}", issue.code, issue.field),
                outcome,
            }
        })
        .collect()
}
