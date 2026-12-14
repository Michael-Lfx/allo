//! Deterministic <=2-round verification auto-repair budget and directive engine.
//!
//! Reads the immutable round ceiling from [`flowy_agent_store::BudgetPolicyTable`]
//! (`max_verify_repair_rounds = 2`), halts unchanged-artifact busy loops via
//! `artifact_hash` tracking, keeps four-state `Unknown`/`Skipped`, structural,
//! provenance, and L3 semantic outcomes strictly outside automatic repair, and
//! emits concise actionable `repair_directives`.

use std::collections::HashSet;

use flowy_agent_store::{BudgetPolicyTable, CheckOutcome, NamedCheckOutcome};

use super::{
    ANCHOR_DUPLICATE, ANCHOR_INVALID, ANCHOR_MISSING, VALUE_MISMATCH,
    VerifyReport,
};

const NEXT_ACTION_PUBLISH: &str = "publish";
const NEXT_ACTION_RERENDER_ONCE: &str = "rerender_once";
const NEXT_ACTION_REPAIR_AND_REVERIFY: &str = "repair_and_reverify";
const NEXT_ACTION_CLARIFY_OR_REBUILD: &str = "clarify_or_rebuild";

const STOP_REASON_BUDGET_EXHAUSTED: &str = "budget_exhausted";
const STOP_REASON_UNCHANGED_ARTIFACT: &str = "unchanged_artifact_hash";
const STOP_REASON_UNKNOWN_OUTCOME: &str = "unknown_outcome";
const STOP_REASON_NON_REPAIRABLE: &str = "non_repairable_issue";

const MAX_REPAIR_DIRECTIVES: usize = 8;

/// Per-artifact repair budget state tracked within a single Worker turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifyArtifactRepairState {
    rounds_used: u8,
    last_failed_hash: Option<String>,
}

/// Deterministic host verdict governing whether a verified artifact may publish,
/// enter one bounded repair round, or halt for manual clarification/rebuild.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RepairDecision {
    pub(super) next_action: &'static str,
    pub(super) repair_round: u8,
    pub(super) max_repair_rounds: u8,
    pub(super) remaining_repair_rounds: u8,
    pub(super) budget_exhausted: bool,
    pub(super) stop_reason: Option<&'static str>,
    pub(super) directives: Vec<String>,
}

/// Evaluates the next deterministic verification action against the immutable
/// [`BudgetPolicyTable::max_verify_repair_rounds`] cap and prior per-artifact
/// repair state.
///
/// L3 semantic hints are intentionally absent from the inputs and can never
/// consume budget or trigger automatic repair.
pub(super) fn evaluate_repair_decision(
    report: &VerifyReport,
    four_state_outcomes: &[NamedCheckOutcome],
    artifact_hash: &str,
    state: &mut VerifyArtifactRepairState,
) -> RepairDecision {
    let max_rounds = BudgetPolicyTable::default().max_verify_repair_rounds();

    let has_unknown_or_skipped = four_state_outcomes.iter().any(|entry| {
        matches!(
            entry.outcome,
            CheckOutcome::Unknown { .. } | CheckOutcome::Skipped { .. }
        )
    });
    if has_unknown_or_skipped {
        // Non-repairable/Unknown outcomes never consume budget and never
        // overwrite `last_failed_hash` (preventing 0-round false lockouts or
        // clobbering a prior repairable failure's hash).
        return RepairDecision {
            next_action: NEXT_ACTION_CLARIFY_OR_REBUILD,
            repair_round: state.rounds_used,
            max_repair_rounds: max_rounds,
            remaining_repair_rounds: max_rounds
                .saturating_sub(state.rounds_used),
            budget_exhausted: false,
            stop_reason: Some(STOP_REASON_UNKNOWN_OUTCOME),
            directives: Vec::new(),
        };
    }

    let has_four_state_fail = four_state_outcomes
        .iter()
        .any(|entry| matches!(entry.outcome, CheckOutcome::Fail { .. }));
    if report.ok && !has_four_state_fail {
        // Clear last failed hash on pass while keeping `rounds_used` monotonic
        // within the turn to prevent pass -> break -> repair infinite oscillation.
        state.last_failed_hash = None;
        return RepairDecision {
            next_action: NEXT_ACTION_PUBLISH,
            repair_round: state.rounds_used,
            max_repair_rounds: max_rounds,
            remaining_repair_rounds: max_rounds
                .saturating_sub(state.rounds_used),
            budget_exhausted: false,
            stop_reason: None,
            directives: Vec::new(),
        };
    }

    if report.issues.is_empty() {
        return RepairDecision {
            next_action: NEXT_ACTION_CLARIFY_OR_REBUILD,
            repair_round: state.rounds_used,
            max_repair_rounds: max_rounds,
            remaining_repair_rounds: max_rounds
                .saturating_sub(state.rounds_used),
            budget_exhausted: false,
            stop_reason: Some(STOP_REASON_UNKNOWN_OUTCOME),
            directives: Vec::new(),
        };
    }

    let all_repairable = report.issues.iter().all(|issue| {
        matches!(
            issue.code,
            VALUE_MISMATCH | ANCHOR_MISSING | ANCHOR_DUPLICATE | ANCHOR_INVALID
        ) && !issue.field.starts_with("UNKNOWN:")
            && !issue.field.starts_with("SKIPPED:")
    });
    if !all_repairable {
        return RepairDecision {
            next_action: NEXT_ACTION_CLARIFY_OR_REBUILD,
            repair_round: state.rounds_used,
            max_repair_rounds: max_rounds,
            remaining_repair_rounds: max_rounds
                .saturating_sub(state.rounds_used),
            budget_exhausted: false,
            stop_reason: Some(STOP_REASON_NON_REPAIRABLE),
            directives: Vec::new(),
        };
    }

    if !artifact_hash.is_empty()
        && state.last_failed_hash.as_deref() == Some(artifact_hash)
    {
        return RepairDecision {
            next_action: NEXT_ACTION_CLARIFY_OR_REBUILD,
            repair_round: state.rounds_used,
            max_repair_rounds: max_rounds,
            remaining_repair_rounds: 0,
            budget_exhausted: true,
            stop_reason: Some(STOP_REASON_UNCHANGED_ARTIFACT),
            directives: Vec::new(),
        };
    }

    if state.rounds_used >= max_rounds {
        return RepairDecision {
            next_action: NEXT_ACTION_CLARIFY_OR_REBUILD,
            repair_round: state.rounds_used,
            max_repair_rounds: max_rounds,
            remaining_repair_rounds: 0,
            budget_exhausted: true,
            stop_reason: Some(STOP_REASON_BUDGET_EXHAUSTED),
            directives: Vec::new(),
        };
    }

    state.rounds_used = state.rounds_used.saturating_add(1);
    record_failed_hash(state, artifact_hash);

    let next_action = if report
        .issues
        .iter()
        .all(|issue| issue.code == VALUE_MISMATCH)
    {
        NEXT_ACTION_RERENDER_ONCE
    } else {
        NEXT_ACTION_REPAIR_AND_REVERIFY
    };

    RepairDecision {
        next_action,
        repair_round: state.rounds_used,
        max_repair_rounds: max_rounds,
        remaining_repair_rounds: max_rounds.saturating_sub(state.rounds_used),
        budget_exhausted: false,
        stop_reason: None,
        directives: build_repair_directives(report),
    }
}

fn record_failed_hash(
    state: &mut VerifyArtifactRepairState,
    artifact_hash: &str,
) {
    if !artifact_hash.is_empty() {
        state.last_failed_hash = Some(artifact_hash.to_owned());
    }
}

fn build_repair_directives(report: &VerifyReport) -> Vec<String> {
    let mut seen: HashSet<(&'static str, &str)> = HashSet::new();
    let mut directives = Vec::new();
    for issue in &report.issues {
        if directives.len() >= MAX_REPAIR_DIRECTIVES {
            break;
        }
        let field = issue.field.trim();
        let target = if field.is_empty() {
            report.anchor
        } else {
            field
        };
        if !seen.insert((issue.code, target)) {
            continue;
        }
        let directive = match issue.code {
            VALUE_MISMATCH => format!(
                "Update anchor `{target}` so its rendered content matches the required value."
            ),
            ANCHOR_MISSING => format!(
                "Add the missing required anchor `{target}` with the expected value."
            ),
            ANCHOR_DUPLICATE => format!(
                "Remove duplicate occurrences of anchor `{target}` so it appears exactly once."
            ),
            ANCHOR_INVALID => {
                format!("Fix invalid anchor or formula content at `{target}`.")
            }
            _ => continue,
        };
        directives.push(directive);
    }
    directives
}

#[cfg(test)]
mod tests {
    use flowy_agent_store::{CheckOutcome, NamedCheckOutcome};

    use super::*;
    use crate::verify::{PROVENANCE_INVALID, STRUCTURE, VerifyIssue};

    fn failed_report(issues: Vec<(&'static str, &str)>) -> VerifyReport {
        VerifyReport {
            artifact: "report.pptx".to_owned(),
            anchor: "shape_name",
            ok: false,
            issues: issues
                .into_iter()
                .map(|(code, field)| VerifyIssue {
                    code,
                    field: field.to_owned(),
                })
                .collect(),
        }
    }

    fn passed_report() -> VerifyReport {
        VerifyReport {
            artifact: "report.pptx".to_owned(),
            anchor: "shape_name",
            ok: true,
            issues: Vec::new(),
        }
    }

    #[test]
    fn budget_matches_immutable_host_table_and_allows_two_distinct_rounds() {
        assert_eq!(BudgetPolicyTable::default().max_verify_repair_rounds(), 2);
        let mut state = VerifyArtifactRepairState::default();
        let rep = failed_report(vec![(VALUE_MISMATCH, "S0-body")]);
        let outcomes = vec![NamedCheckOutcome {
            check_name: "VALUE_MISMATCH:S0-body".to_owned(),
            outcome: CheckOutcome::Fail {
                code: VALUE_MISMATCH.to_owned(),
                detail: "S0-body".to_owned(),
            },
        }];

        let d1 =
            evaluate_repair_decision(&rep, &outcomes, "hash-1", &mut state);
        assert_eq!(d1.next_action, NEXT_ACTION_RERENDER_ONCE);
        assert_eq!(d1.repair_round, 1);
        assert_eq!(d1.max_repair_rounds, 2);
        assert_eq!(d1.remaining_repair_rounds, 1);
        assert!(!d1.budget_exhausted);
        assert!(d1.stop_reason.is_none());
        assert_eq!(d1.directives.len(), 1);
        assert!(d1.directives[0].contains("S0-body"));

        let d2 =
            evaluate_repair_decision(&rep, &outcomes, "hash-2", &mut state);
        assert_eq!(d2.next_action, NEXT_ACTION_RERENDER_ONCE);
        assert_eq!(d2.repair_round, 2);
        assert_eq!(d2.remaining_repair_rounds, 0);
        assert!(!d2.budget_exhausted);

        let d3 =
            evaluate_repair_decision(&rep, &outcomes, "hash-3", &mut state);
        assert_eq!(d3.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d3.repair_round, 2);
        assert_eq!(d3.remaining_repair_rounds, 0);
        assert!(d3.budget_exhausted);
        assert_eq!(d3.stop_reason, Some(STOP_REASON_BUDGET_EXHAUSTED));
        assert_eq!(d3.directives, Vec::<String>::new());
    }

    #[test]
    fn unchanged_artifact_hash_stops_busy_loop_immediately() {
        let mut state = VerifyArtifactRepairState::default();
        let rep = failed_report(vec![(VALUE_MISMATCH, "S0-body")]);

        let d1 = evaluate_repair_decision(&rep, &[], "hash-same", &mut state);
        assert_eq!(d1.next_action, NEXT_ACTION_RERENDER_ONCE);
        assert_eq!(d1.repair_round, 1);

        let d2 = evaluate_repair_decision(&rep, &[], "hash-same", &mut state);
        assert_eq!(d2.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d2.repair_round, 1);
        assert_eq!(d2.remaining_repair_rounds, 0);
        assert!(d2.budget_exhausted);
        assert_eq!(d2.stop_reason, Some(STOP_REASON_UNCHANGED_ARTIFACT));
    }

    #[test]
    fn anchor_failures_emit_repair_and_reverify_with_bounded_directives() {
        let mut state = VerifyArtifactRepairState::default();
        let rep = failed_report(vec![
            (ANCHOR_MISSING, "S0-summary"),
            (ANCHOR_DUPLICATE, "S1-title"),
            (ANCHOR_INVALID, "Sheet1!B2"),
            (ANCHOR_MISSING, "S0-summary"), // duplicate deduplicated
        ]);
        let d = evaluate_repair_decision(&rep, &[], "hash-a", &mut state);
        assert_eq!(d.next_action, NEXT_ACTION_REPAIR_AND_REVERIFY);
        assert_eq!(d.repair_round, 1);
        assert_eq!(d.directives.len(), 3);
        assert!(d.directives[0].contains("S0-summary"));
        assert!(d.directives[1].contains("S1-title"));
        assert!(d.directives[2].contains("Sheet1!B2"));
    }

    #[test]
    fn unknown_skipped_structure_and_provenance_never_consume_repair_budget() {
        let mut state = VerifyArtifactRepairState::default();

        // 1) Four-state Unknown outcome
        let rep_missing = failed_report(vec![(ANCHOR_MISSING, "x")]);
        let unknown_outcomes = vec![NamedCheckOutcome {
            check_name: "formula_eval".to_owned(),
            outcome: CheckOutcome::Unknown {
                reason: "missing cached value".to_owned(),
            },
        }];
        let d_unk = evaluate_repair_decision(
            &rep_missing,
            &unknown_outcomes,
            "hash-u",
            &mut state,
        );
        assert_eq!(d_unk.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d_unk.stop_reason, Some(STOP_REASON_UNKNOWN_OUTCOME));
        assert_eq!(d_unk.repair_round, 0);
        assert!(!d_unk.budget_exhausted);

        // 2) STRUCTURE failure (e.g. brief_min_slides)
        let rep_struct = failed_report(vec![(STRUCTURE, "brief_min_slides")]);
        let d_struct =
            evaluate_repair_decision(&rep_struct, &[], "hash-s", &mut state);
        assert_eq!(d_struct.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d_struct.stop_reason, Some(STOP_REASON_NON_REPAIRABLE));
        assert_eq!(d_struct.repair_round, 0);

        // 3) PROVENANCE_INVALID
        let rep_prov = failed_report(vec![(PROVENANCE_INVALID, "S0-body")]);
        let d_prov =
            evaluate_repair_decision(&rep_prov, &[], "hash-p", &mut state);
        assert_eq!(d_prov.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d_prov.stop_reason, Some(STOP_REASON_NON_REPAIRABLE));
        assert_eq!(d_prov.repair_round, 0);
    }

    #[test]
    fn pass_clears_failed_hash_but_keeps_rounds_monotonic_within_turn() {
        let mut state = VerifyArtifactRepairState::default();
        let rep = failed_report(vec![(VALUE_MISMATCH, "S0-body")]);

        let d1 = evaluate_repair_decision(&rep, &[], "h1", &mut state);
        assert_eq!(d1.repair_round, 1);

        let d_ok =
            evaluate_repair_decision(&passed_report(), &[], "h2", &mut state);
        assert_eq!(d_ok.next_action, NEXT_ACTION_PUBLISH);
        assert_eq!(d_ok.repair_round, 1);
        assert_eq!(d_ok.remaining_repair_rounds, 1);

        // A later regression in the same turn consumes the 2nd (final) round.
        let d2 = evaluate_repair_decision(&rep, &[], "h1", &mut state);
        assert_eq!(d2.next_action, NEXT_ACTION_RERENDER_ONCE);
        assert_eq!(d2.repair_round, 2);
        assert_eq!(d2.remaining_repair_rounds, 0);

        let d3 = evaluate_repair_decision(&rep, &[], "h3", &mut state);
        assert_eq!(d3.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert!(d3.budget_exhausted);
    }

    #[test]
    fn non_repairable_or_unknown_never_poisons_last_failed_hash() {
        let mut state = VerifyArtifactRepairState::default();
        let rep_struct = failed_report(vec![(STRUCTURE, "anchors")]);
        let rep_val = failed_report(vec![(VALUE_MISMATCH, "S0-body")]);
        let unknown_outcomes = vec![NamedCheckOutcome {
            check_name: "cross_file".to_owned(),
            outcome: CheckOutcome::Unknown {
                reason: "missing cross anchors".to_owned(),
            },
        }];

        // (a) Non-repairable / Unknown on H1 must NOT poison H1 for a genuine
        // repairable failure once the caller fixes verify arguments.
        let d_bad =
            evaluate_repair_decision(&rep_struct, &[], "hash-1", &mut state);
        assert_eq!(d_bad.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        let d_unk = evaluate_repair_decision(
            &rep_val,
            &unknown_outcomes,
            "hash-1",
            &mut state,
        );
        assert_eq!(d_unk.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        let d_r1 =
            evaluate_repair_decision(&rep_val, &[], "hash-1", &mut state);
        assert_eq!(d_r1.next_action, NEXT_ACTION_RERENDER_ONCE);
        assert_eq!(d_r1.repair_round, 1);
        assert_eq!(d_r1.remaining_repair_rounds, 1);

        // (b) Intervening Unknown on H2 must NOT clobber H1's busy-loop hash.
        let d_unk2 = evaluate_repair_decision(
            &rep_val,
            &unknown_outcomes,
            "hash-2",
            &mut state,
        );
        assert_eq!(d_unk2.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        let d_repeat_h1 =
            evaluate_repair_decision(&rep_val, &[], "hash-1", &mut state);
        assert_eq!(d_repeat_h1.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert!(d_repeat_h1.budget_exhausted);
        assert_eq!(
            d_repeat_h1.stop_reason,
            Some(STOP_REASON_UNCHANGED_ARTIFACT)
        );
    }

    #[test]
    fn mixed_codes_directive_cap_skipped_empty_hash_and_isolated_artifacts() {
        // Mixed VALUE_MISMATCH + ANCHOR_MISSING -> repair_and_reverify + capped at 8 directives.
        let extra_fields: Vec<String> =
            (0..12).map(|i| format!("S{i}-missing")).collect();
        let mut rep_many = failed_report(vec![(VALUE_MISMATCH, "S0-body")]);
        for field in extra_fields {
            rep_many.issues.push(VerifyIssue {
                code: ANCHOR_MISSING,
                field,
            });
        }
        let mut state_a = VerifyArtifactRepairState::default();
        let d_many = evaluate_repair_decision(&rep_many, &[], "", &mut state_a);
        assert_eq!(d_many.next_action, NEXT_ACTION_REPAIR_AND_REVERIFY);
        assert_eq!(d_many.directives.len(), MAX_REPAIR_DIRECTIVES);
        assert_eq!(d_many.repair_round, 1);

        // Empty artifact_hash still caps strictly at max_rounds = 2.
        let d_empty2 =
            evaluate_repair_decision(&rep_many, &[], "", &mut state_a);
        assert_eq!(d_empty2.repair_round, 2);
        let d_empty3 =
            evaluate_repair_decision(&rep_many, &[], "", &mut state_a);
        assert_eq!(d_empty3.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d_empty3.stop_reason, Some(STOP_REASON_BUDGET_EXHAUSTED));

        // Distinct artifact B keeps an independent budget.
        let mut state_b = VerifyArtifactRepairState::default();
        let d_b = evaluate_repair_decision(
            &failed_report(vec![(VALUE_MISMATCH, "B0")]),
            &[],
            "hash-b",
            &mut state_b,
        );
        assert_eq!(d_b.repair_round, 1);
        assert_eq!(d_b.remaining_repair_rounds, 1);

        // Defense-in-depth: Skipped four-state outcome blocks publish even if legacy report.ok=true.
        let skipped = vec![NamedCheckOutcome {
            check_name: "L2:formula".to_owned(),
            outcome: CheckOutcome::Skipped {
                blocked_by: "L1:xml".to_owned(),
                phase: "L2".to_owned(),
            },
        }];
        let d_skip = evaluate_repair_decision(
            &passed_report(),
            &skipped,
            "hash-ok",
            &mut state_b,
        );
        assert_eq!(d_skip.next_action, NEXT_ACTION_CLARIFY_OR_REBUILD);
        assert_eq!(d_skip.stop_reason, Some(STOP_REASON_UNKNOWN_OUTCOME));
    }
}
