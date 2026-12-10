//! Submission commit detection and partial-work deliverable reconciliation across revisions.

use crate::artifact_store::PublicationState;
use crate::handle::{
    ArtifactStore, Engine, MessageSource, Role, SessionRecord,
    SubmissionOutcome, TurnState,
};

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
///
/// `extra_delivered` passes a single reused snapshot's `(display_name,
/// delivery_key)` without mutating a prior turn's `submission_revisions`.
pub(in crate::handle) fn reconcile_partial_work_after_override(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
    extra_delivered: Option<(&str, &str)>,
) {
    reconcile_partial_work_inner(
        engine,
        store,
        session_id,
        target_revision,
        extra_delivered,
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

fn missing_item_satisfied(
    missing_label: &str,
    delivered: &[(&str, &str)],
) -> bool {
    let label = missing_label.trim();
    if label.is_empty() {
        return false;
    }
    let lower = label.to_ascii_lowercase();
    delivered.iter().any(|(name, key)| {
        let name_lower = name.to_ascii_lowercase();
        let key_lower = key.to_ascii_lowercase();
        if let Some(ext) = lower.strip_prefix("*.") {
            let suffix = format!(".{ext}");
            name_lower.ends_with(&suffix) || key_lower.ends_with(&suffix)
        } else if lower.contains('.') {
            name_lower == lower || key_lower == lower
        } else {
            let suffix = format!(".{lower}");
            name_lower.ends_with(&suffix) || key_lower.ends_with(&suffix)
        }
    })
}

fn reconcile_partial_work_inner(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
    extra_delivered: Option<(&str, &str)>,
) {
    let Some(record) = engine.session(session_id) else {
        return;
    };
    let Some(contract) = record.work_contract.as_ref() else {
        return;
    };
    if contract.required_items.is_empty() {
        return;
    }
    let active_rev = target_revision.unwrap_or(contract.revision);
    let Ok(committed_ids) = store.committed_ids() else {
        return;
    };
    let mut delivered: Vec<(String, String)> = Vec::new();
    for commit in &record.delivery_commits {
        let commit_rev = record
            .submission_revisions
            .get(&commit.submission_id)
            .copied();
        if commit_rev != Some(active_rev) {
            continue;
        }
        for artifact_id in &commit.artifact_ids {
            if committed_ids.contains(artifact_id)
                && let Ok(Some(item)) = store.get(artifact_id)
                && !matches!(
                    item.manifest.publication_state,
                    PublicationState::Deleted | PublicationState::DeletePending
                )
            {
                delivered.push((
                    item.manifest.receipt.display_name,
                    item.manifest.receipt.delivery_key,
                ));
            }
        }
    }
    if let Some((name, key)) = extra_delivered {
        delivered.push((name.to_owned(), key.to_owned()));
    }
    let pairs: Vec<(&str, &str)> = delivered
        .iter()
        .map(|(n, k)| (n.as_str(), k.as_str()))
        .collect();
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
    let current_rev_missing = (active_rev == contract.revision)
        .then(|| contract.missing_deliverables(&pairs));
    for (sub_id, old_missing) in partial_subs {
        let missing = if let Some(computed) = &current_rev_missing {
            computed.clone()
        } else {
            // Older revision after `record.work_contract` evolved: narrow the
            // recorded `Partial { missing }` list against `active_rev`'s
            // delivered items rather than injecting newer-revision items.
            old_missing
                .into_iter()
                .filter(|item| !missing_item_satisfied(item, &pairs))
                .collect()
        };
        let next = if missing.is_empty() {
            SubmissionOutcome::Completed
        } else {
            SubmissionOutcome::Partial { missing }
        };
        let _ = engine.set_submission_outcome(session_id, &sub_id, next);
    }
}
