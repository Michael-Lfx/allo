//! Submission commit detection and partial-work deliverable reconciliation across revisions.

use crate::handle::work_events::{
    available_delivery, extract_result_evidence, formal_delivery_pair,
};
use crate::handle::{
    ArtifactStore, Engine, MessageSource, Role, SessionRecord,
    SubmissionOutcome, TurnState,
};
use flowy_agent_core::WorkContract;

// Preflight disambiguation completes the original claim before a Worker
// runs. Confirmation starts a new submission, without a new queue attempt.
// Only the exact consumed card can connect its answer to the parked question.
pub(in crate::handle) fn confirmed_card_resume(
    worker: &SessionRecord,
    sub: &str,
    receipt: &flowy_agent_core::AcceptedMessage,
) -> bool {
    let (Some(parked), Some(origin), Some(attr)) = (
        receipt.submission_id.as_deref(),
        receipt.origin_message_id.as_ref(),
        worker.submission_attributions.get(sub),
    ) else {
        return false;
    };
    let Some(card) = attr
        .dispatch_identity
        .as_deref()
        .and_then(|id| id.strip_prefix("resume:"))
    else {
        return false;
    };
    receipt.last_attempt_id.is_some()
        && parked != sub
        && card.strip_prefix("disambig-") == Some(parked)
        && worker.consumed_card_resolutions.contains(card)
        && worker.card_origins.get(card).is_none_or(|id| id == origin)
        && receipt.completed_at_ms.is_some()
        && !receipt.cancelled
        && !receipt.dead
        && !receipt.quarantined
        && !receipt.needs_verification
        && receipt.target_session_id.as_ref() == Some(&worker.id)
        && receipt.router_session_id == worker.root_session_id
        && attr.router_session_id == receipt.router_session_id
        && attr.origin_message_id.as_ref() == Some(origin)
        && attr.receipt_id.as_ref() == Some(&receipt.id)
        && attr.attempt_id.is_none()
        && worker.submission_revisions.get(sub)
            == Some(&worker.current_task_version())
        && latest_session_submission_id(worker).as_deref() == Some(sub)
        && !worker.submission_attributions.iter().any(|(other, a)| {
            other != sub && a.dispatch_identity == attr.dispatch_identity
        })
}

pub(in crate::handle) fn latest_session_submission_id(
    record: &SessionRecord,
) -> Option<String> {
    record
        .messages
        .iter()
        .rev()
        .find(|msg| {
            msg.role == Role::User
                && !matches!(
                    msg.source,
                    MessageSource::SystemEvent { .. }
                        | MessageSource::AutomationResult(..)
                        | MessageSource::Reminder { .. }
                )
                && (msg.id.starts_with("submission-")
                    || record.submission_outcomes.contains_key(&msg.id)
                    || record.submission_revisions.contains_key(&msg.id))
        })
        .map(|msg| msg.id.clone())
        .or_else(|| {
            record
                .delivery_commits
                .iter()
                .rev()
                .find(|commit| {
                    !commit.submission_id.starts_with("submission-override-")
                })
                .or_else(|| record.delivery_commits.last())
                .map(|commit| commit.submission_id.clone())
        })
        .or_else(|| {
            record
                .submission_revisions
                .iter()
                .max_by_key(|(_, rev)| **rev)
                .map(|(sub, _)| sub.clone())
        })
        .or_else(|| record.submission_outcomes.keys().next_back().cloned())
}

/// Returns `true` when `submission_id` has crossed its durable LLM commit point.
///
/// Matches `SubmissionOutcome::Completed | Partial` or a successful
/// `DeliveryCommit` in `history.json`. Even if the Library marker still needs
/// `retry_delivery`, the LLM turn must never be re-executed on restart. Never
/// mistakes an `Error`, `Aborted`, or pre-run `User`-only prompt for committed.
pub(in crate::handle) fn submission_committed_in_session(
    record: &SessionRecord,
    submission_id: &str,
) -> bool {
    if let Some(outcome) = record.submission_outcomes.get(submission_id) {
        return matches!(
            outcome,
            SubmissionOutcome::Completed | SubmissionOutcome::Partial { .. }
        );
    }
    if let Some(commit) = record
        .delivery_commits
        .iter()
        .find(|commit| commit.submission_id == submission_id)
    {
        return commit.completed_successfully;
    }
    // Legacy fallback for sessions written before `submission_outcomes`
    // existed: only an explicitly Completed session with post-prompt output
    // qualifies; Error / Stopped / Running never reconcile as Completed.
    if record.status != TurnState::Completed {
        return false;
    }
    let Some(user_idx) = record
        .messages
        .iter()
        .position(|msg| msg.id == submission_id && msg.role == Role::User)
    else {
        return false;
    };
    record.messages[user_idx + 1..]
        .iter()
        .take_while(|msg| {
            !matches!(
                msg.source,
                MessageSource::User | MessageSource::CardResume
            )
        })
        .any(|msg| {
            msg.role == Role::Assistant
                || matches!(msg.source, MessageSource::Tool { .. })
        })
}

/// Re-evaluate `Partial` submissions for `target_revision` after an override.
pub(in crate::handle) fn reconcile_partial_work_after_override(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
    required_committed_pair: Option<(&str, &str)>,
) {
    reconcile_partial_work_inner(
        engine,
        store,
        session_id,
        target_revision,
        required_committed_pair,
    );
}

pub(in crate::handle) fn reconcile_partial_work_for_revision(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
) {
    reconcile_partial_work_inner(
        engine,
        store,
        session_id,
        target_revision,
        None,
    );
}

fn contract_from_uncredited_result(
    router: &SessionRecord,
    worker: &str,
    submission: &str,
    revision: u32,
    outstanding: &[String],
) -> Option<WorkContract> {
    let result = router.question_results.iter().find(|result| {
        result.worker_id == worker
            && result.submission_id.as_deref() == Some(submission)
            && result.contract_revision == revision
            && !result.is_error
            && !result.legacy_fallback
            && result.artifact_ids.is_empty()
    })?;
    // Settlement prepends missing data from prose and merges duplicate
    // labels. A filename there makes the original contract ambiguous.
    let (_, _, prose) = extract_result_evidence(&result.body);
    if prose
        .iter()
        .any(|label| std::path::Path::new(label).extension().is_some())
    {
        return None;
    }
    let original = result.missing_items.strip_prefix(prose.as_slice())?;
    if outstanding.is_empty()
        || !outstanding.iter().all(|label| original.contains(label))
    {
        return None;
    }
    let specs = original
        .iter()
        .map(|label| {
            label
                .strip_prefix("*.")
                .map_or_else(|| label.clone(), |ext| format!(".{ext}"))
        })
        .collect::<Vec<_>>();
    let required_items = crate::verify::parse_deliverable_specs(&specs);
    let contract = WorkContract {
        revision,
        required_items,
        ..WorkContract::default()
    };
    (contract.missing_deliverables(&[]) == original).then_some(contract)
}

fn reconcile_partial_work_inner(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
    required_committed_pair: Option<(&str, &str)>,
) {
    let Some(record) = engine.session(session_id) else {
        return;
    };
    let Some(contract) = record.work_contract.as_ref() else {
        return;
    };
    let active_rev = target_revision.unwrap_or(contract.revision);
    if active_rev == contract.revision && contract.required_items.is_empty() {
        return;
    }
    let legacy_untagged = record.submission_revisions.is_empty()
        && active_rev == contract.revision;
    let partial_subs: Vec<(String, Vec<String>)> = record
        .submission_outcomes
        .iter()
        .filter_map(|(sub_id, outcome)| {
            let SubmissionOutcome::Partial { missing } = outcome else {
                return None;
            };
            let matches_rev = match record.submission_revisions.get(sub_id) {
                Some(&rev) => rev == active_rev,
                None => legacy_untagged,
            };
            matches_rev.then(|| (sub_id.clone(), missing.clone()))
        })
        .collect();
    if partial_subs.is_empty() {
        return;
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut delivered = Vec::new();
    for commit in &record.delivery_commits {
        if !commit.completed_successfully
            || commit.session_id != session_id
            || !(record.submission_revisions.get(&commit.submission_id)
                == Some(&active_rev)
                || (legacy_untagged && active_rev == 1))
        {
            continue;
        }
        for id in &commit.artifact_ids {
            if seen.insert(id)
                && let Ok(Some(item)) = store.get(id)
                && item.manifest.receipt.session_id == session_id
                && item.manifest.receipt.submission_id == commit.submission_id
                && available_delivery(&item)
                && let Some((name, key)) = formal_delivery_pair(&item)
                && store.read_payload(id).is_ok()
            {
                delivered.push((name.to_owned(), key.to_owned()));
            }
        }
    }
    let pairs: Vec<_> = delivered
        .iter()
        .map(|(n, k)| (n.as_str(), k.as_str()))
        .collect();
    if required_committed_pair.is_some_and(|pair| !pairs.contains(&pair)) {
        return;
    }
    let current_rev_missing = (active_rev == contract.revision)
        .then(|| contract.missing_deliverables(&pairs));
    let router = record
        .root_session_id
        .as_deref()
        .filter(|_| current_rev_missing.is_none())
        .and_then(|id| engine.session(id));
    for (sub_id, old_missing) in partial_subs {
        let missing = if let Some(computed) = &current_rev_missing {
            computed.clone()
        } else if let Some(previous) = router.as_ref().and_then(|parent| {
            contract_from_uncredited_result(
                parent,
                session_id,
                &sub_id,
                active_rev,
                &old_missing,
            )
        }) {
            previous.missing_deliverables(&pairs)
        } else {
            continue;
        };
        if missing == old_missing {
            continue;
        }
        let next = if missing.is_empty() {
            SubmissionOutcome::Completed
        } else {
            SubmissionOutcome::Partial { missing }
        };
        let _ = engine.set_submission_outcome(session_id, &sub_id, next);
    }
}
