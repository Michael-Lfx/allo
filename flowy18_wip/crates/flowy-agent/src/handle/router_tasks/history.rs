//! A scope-checked assignment points into one Worker session. The queue and
//! Router request indexes can both have forgotten its original dispatch.

use std::collections::{BTreeMap, HashSet};

use super::{PlannedDispatch, RouterTaskScope, UNAVAILABLE};
use crate::handle::work_events;
use flowy_agent_core::WorkContract;
use flowy_agent_core::{DeliveryCommit, SessionRecord, SubmissionOutcome};
use flowy_agent_store::{
    AssignmentOutcome, RouterAssignment, StoreError, StoreResult,
};

/// Internal evidence only. A commit locates the group to verify in the
/// artifact store. It does not prove that the marker or files are available.
pub(super) struct AssignmentSubmission<'a> {
    pub(super) attempt_id: &'a str,
    pub(super) submission_id: &'a str,
    pub(super) revision: u32,
    pub(super) outcome: Option<&'a SubmissionOutcome>,
    pub(super) delivery: Option<&'a DeliveryCommit>,
}

fn required(value: Option<&str>) -> StoreResult<&str> {
    value
        .filter(|v| !v.trim().is_empty())
        .ok_or(StoreError::RouterTaskConflict)
}

/// Call only after validating the original scope and loading the row in it.
/// Results are keyed by submission, not chronological. Only the exact current
/// pair on the row may settle it. Missing outcomes remain unresolved.
pub(super) fn assignment_history<'a>(
    scope: &RouterTaskScope,
    row: &RouterAssignment,
    worker: &'a SessionRecord,
) -> StoreResult<Vec<AssignmentSubmission<'a>>> {
    let root = scope.root_session_id.as_str();
    let receipt = required(row.receipt_id.as_deref())?;
    let current = required(row.submission_id.as_deref())?;
    let attempt = required(row.attempt_id.as_deref())?;
    let identity = format!("req:{}", row.assignment_id.as_str());
    if root.trim().is_empty()
        || row.origin_id.trim().is_empty()
        || !PlannedDispatch::worker_in_scope(scope, worker)
        || worker.id != required(row.work_id.as_deref())?
    {
        return Err(StoreError::RouterTaskConflict);
    }

    let mut submissions = BTreeMap::new();
    let mut attempts = HashSet::new();
    for (id, attr) in &worker.submission_attributions {
        let same_receipt = attr.receipt_id.as_deref() == Some(receipt);
        let same_dispatch =
            attr.dispatch_identity.as_deref() == Some(identity.as_str());
        if !same_receipt && !same_dispatch && id != current {
            continue;
        }
        let attempt_id = required(attr.attempt_id.as_deref())?;
        let revision = *worker
            .submission_revisions
            .get(id)
            .ok_or(StoreError::RouterTaskConflict)?;
        if !same_receipt
            || !same_dispatch
            || id.trim().is_empty()
            || attr.router_session_id.as_deref() != Some(root)
            || attr.origin_message_id.as_deref() != Some(row.origin_id.as_str())
            || revision == 0
            || Some(u64::from(revision)) != row.contract_rev
            || (id == current) != (attempt_id == attempt)
            || !attempts.insert(attempt_id)
        {
            return Err(StoreError::RouterTaskConflict);
        }
        submissions.insert(
            id.as_str(),
            AssignmentSubmission {
                attempt_id,
                submission_id: id,
                revision,
                outcome: worker.submission_outcomes.get(id),
                delivery: None,
            },
        );
    }
    if !submissions.contains_key(current)
        || worker.submission_attributions.iter().any(|(id, attr)| {
            !submissions.contains_key(id.as_str())
                && attr
                    .attempt_id
                    .as_deref()
                    .is_some_and(|a| attempts.contains(a))
        })
    {
        return Err(StoreError::RouterTaskConflict);
    }
    // A surviving message can expose a lost attribution. Never reconstruct
    // that attribution from message text or require display history to exist.
    for message in &worker.messages {
        if let Some(bound) = message.dispatch_receipt_id.as_deref()
            && (bound == receipt)
                != submissions.contains_key(message.id.as_str())
        {
            return Err(StoreError::RouterTaskConflict);
        }
    }
    for commit in &worker.delivery_commits {
        if let Some(entry) = submissions.get_mut(commit.submission_id.as_str())
        {
            let mut artifacts = HashSet::new();
            if entry.delivery.is_some()
                || !commit.completed_successfully
                || commit.session_id != worker.id
                || commit.artifact_ids.is_empty()
                || commit
                    .artifact_ids
                    .iter()
                    .any(|id| id.trim().is_empty() || !artifacts.insert(id))
            {
                return Err(StoreError::RouterTaskConflict);
            }
            entry.delivery = Some(commit);
        }
    }
    Ok(submissions.into_values().collect())
}

/// The caller supplies the original requirements when settling a submission.
/// Never select the worker's latest group: it may belong to a later role.
pub(super) fn matches_delivery(
    scope: &RouterTaskScope,
    row: &RouterAssignment,
    worker: &SessionRecord,
    result: &crate::QuestionResultRecord,
) -> bool {
    if result.artifact_ids.is_empty() || result.worker_id != worker.id {
        return false;
    }
    if result.receipt_id != row.receipt_id
        || result.attempt_id != row.attempt_id
        || result.submission_id != row.submission_id
        || result.origin_message_id.as_ref() != Some(&row.origin_id)
    {
        return false;
    }
    let Ok(items) = assignment_history(scope, row, worker) else {
        return false;
    };
    items.into_iter().any(|item| {
        Some(item.attempt_id) == result.attempt_id.as_deref()
            && Some(item.submission_id) == result.submission_id.as_deref()
            && item.revision == result.contract_revision
            && matches!(item.outcome, Some(SubmissionOutcome::Completed))
            && item.delivery.is_some_and(|delivery| {
                result
                    .artifact_ids
                    .iter()
                    .all(|id| delivery.artifact_ids.contains(id))
            })
    })
}

/// An already verified predecessor can be checked for withdrawn artifacts
/// without borrowing the Worker's current contract.
pub(super) fn evidence(
    artifacts: &crate::artifact_store::ArtifactStore,
    scope: &RouterTaskScope,
    row: &RouterAssignment,
    mut worker: SessionRecord,
    requirements: &[flowy_agent_core::RequiredDeliverable],
) -> Result<AssignmentOutcome, &'static str> {
    let sub = row.submission_id.as_deref().ok_or(UNAVAILABLE)?;
    let current = assignment_history(scope, row, &worker)
        .map_err(|_| UNAVAILABLE)?
        .into_iter()
        .find(|e| e.submission_id == sub)
        .ok_or(UNAVAILABLE)?;
    match current.outcome.ok_or(UNAVAILABLE)? {
        SubmissionOutcome::Completed => {}
        SubmissionOutcome::Failed { .. } => {
            return Ok(AssignmentOutcome::Failed);
        }
        SubmissionOutcome::Aborted => return Ok(AssignmentOutcome::Cancelled),
        SubmissionOutcome::Partial { .. } => {
            return Ok(AssignmentOutcome::Missing);
        }
    }
    let revision = current.revision;
    // Freeze only this submission's files. A later contract on a reused
    // Worker cannot add or remove requirements from an earlier settlement.
    worker.delivery_commits.retain(|c| c.submission_id == sub);
    worker.work_contract = Some(WorkContract {
        revision,
        required_items: requirements.to_vec(),
        ..WorkContract::default()
    });
    let verified = work_events::verify_submission_deliverables(
        &worker,
        Some(artifacts),
        Some(sub),
        Some(revision),
        false,
        true,
    );
    let unverified_commit = !worker.delivery_commits.is_empty()
        && verified.delivered_artifact_ids.is_empty();
    if !verified.missing_items.is_empty()
        || !verified.corrupt_or_unreadable_ids.is_empty()
        || unverified_commit
    {
        return Ok(AssignmentOutcome::Missing);
    }
    if verified.delivered_artifact_ids.is_empty()
        && work_events::extract_worker_submission_output(
            &worker,
            None,
            Some(sub),
        )
        .is_none_or(|(body, _)| body.trim().is_empty())
    {
        return Err(UNAVAILABLE);
    }
    Ok(AssignmentOutcome::Verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::{
        Message, MessageSource, Role, SessionOrigin, SessionRole,
        SubmissionAttribution,
    };
    use flowy_agent_store::{
        AssignmentDraft, AssignmentOutcome, BootId, ContentDigest,
        HostImmutableConfig, IntakeClaimOutcome, IntakeClaimRequest,
        IntakeSettleRequest, IntakeStatus, ReceiptId, RouterTaskDraft,
        RouterTaskScope, RuntimeStore, SessionId, TaskId, WorkQueueItem,
        WorkQueueStatus, WorkSlotId,
    };

    type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn home() -> RouterTaskScope {
        RouterTaskScope {
            root_session_id: "root".into(),
            scope_key: "home".into(),
        }
    }

    fn fixture() -> Test<(RouterAssignment, SessionRecord)> {
        let dir = tempfile::tempdir()?;
        let store = RuntimeStore::open(
            dir.path().join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )?;
        let scope = home();
        let jobs = store.save_router_tasks(
            &scope,
            "origin",
            None,
            &[RouterTaskDraft {
                item_key: "quote".into(),
                title: "Quote".into(),
                acceptance: "Review".into(),
                depends_on: Vec::new(),
            }],
        )?;
        let rows = store.prepare_assignments(
            &scope,
            &jobs[0].task_id,
            jobs[0].goal_rev,
            &[AssignmentDraft {
                slot_key: "review".into(),
                required: true,
                operation_key: "dispatch".into(),
                grant_id: "grant".into(),
                origin_id: "origin".into(),
                fingerprint: ContentDigest::from_bytes(b"review"),
            }],
        )?;
        let reserved =
            store.reserve_assignment(&scope, &rows[0], "worker", 7)?;
        let bound = store.bind_assignment(
            &scope,
            &reserved,
            &WorkQueueItem {
                task_id: TaskId::new("receipt")?,
                session_id: SessionId::new("worker")?,
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 0,
                assigned_slot: None,
                payload_json: "{}".into(),
                created_at_ms: 1,
                updated_at_ms: 1,
            },
            None,
            "[]",
        )?;
        let mut row = store.publish_assignment(&scope, &bound)?;
        let mut worker = SessionRecord {
            id: "worker".into(),
            root_session_id: Some("root".into()),
            role: SessionRole::Worker,
            origin: SessionOrigin::Home,
            active_task_version: Some(19),
            ..SessionRecord::default()
        };
        let (lease, _) = store.acquire_execution_authority()?;
        for id in ["z-old", "a-current"] {
            let IntakeClaimOutcome::Claimed(claim) = store
                .claim_work_assignment(
                    &lease,
                    &scope,
                    &row,
                    &IntakeClaimRequest {
                        receipt_id: ReceiptId::new("receipt")?,
                        submission_id: Some(id.into()),
                        session_id: Some(SessionId::new("worker")?),
                        slot: Some(WorkSlotId::new(0)?),
                        now_ms: 2,
                        lease_until_ms: i64::MAX,
                    },
                )?
            else {
                return Err("claim lost".into());
            };
            row = store.assignment(&scope, &row.assignment_id)?;
            let attempt = claim.attempt_id.as_ref().ok_or("no attempt")?;
            assert_eq!(row.attempt_id.as_deref(), Some(attempt.as_str()));
            worker.submission_revisions.insert(id.into(), 7);
            worker.submission_attributions.insert(
                id.into(),
                SubmissionAttribution {
                    router_session_id: Some("root".into()),
                    origin_message_id: Some("origin".into()),
                    receipt_id: Some("receipt".into()),
                    dispatch_identity: Some(format!(
                        "req:{}",
                        row.assignment_id.as_str()
                    )),
                    attempt_id: Some(attempt.to_string()),
                },
            );
            if id == "z-old" {
                store.settle_intake(
                    &lease,
                    &IntakeSettleRequest {
                        receipt_id: claim.receipt_id.clone(),
                        attempt_id: attempt.clone(),
                        goal_rev: claim.goal_rev,
                        auth_epoch: claim.auth_epoch,
                        stop_epoch: claim.stop_epoch,
                        terminal_status: IntakeStatus::Failed,
                        delivery_path: None,
                        delivery_sha256: None,
                        error_summary: None,
                        followup_key: None,
                        now_ms: 3,
                    },
                )?;
                row = store.settle_assignment(
                    &scope,
                    &row,
                    AssignmentOutcome::Failed,
                )?;
                worker.submission_outcomes.insert(
                    id.into(),
                    SubmissionOutcome::Failed {
                        message: "failed".into(),
                    },
                );
            }
        }
        Ok((row, worker))
    }

    fn commit(id: &str) -> DeliveryCommit {
        DeliveryCommit {
            session_id: "worker".into(),
            submission_id: id.into(),
            artifact_ids: vec![format!("artifact-{id}")],
            completed_successfully: true,
            committed_at_ms: 3,
            origin: SessionOrigin::Home,
            origin_title_snapshot: String::new(),
            dependency: None,
        }
    }

    #[test]
    fn exact_history_keeps_retries_and_excludes_another_assignment() -> Test {
        let (row, mut worker) = fixture()?;
        worker.submission_attributions.insert(
            "other".into(),
            SubmissionAttribution {
                receipt_id: Some("other-receipt".into()),
                dispatch_identity: Some("req:other".into()),
                attempt_id: Some("other-attempt".into()),
                ..worker.submission_attributions["a-current"].clone()
            },
        );
        worker.submission_revisions.insert("other".into(), 7);
        worker
            .submission_outcomes
            .insert("other".into(), SubmissionOutcome::Completed);
        worker.delivery_commits.push(commit("other"));
        let records = assignment_history(&home(), &row, &worker)?;
        assert_eq!(records.len(), 2);
        let current = records
            .iter()
            .find(|s| Some(s.attempt_id) == row.attempt_id.as_deref())
            .unwrap();
        assert_eq!(current.submission_id, "a-current");
        assert_eq!(current.revision, 7);
        assert!(current.outcome.is_none() && current.delivery.is_none());
        let old = records
            .iter()
            .find(|s| {
                Some(s.attempt_id)
                    == worker.submission_attributions["z-old"]
                        .attempt_id
                        .as_deref()
            })
            .unwrap();
        assert_eq!(old.submission_id, "z-old");
        assert!(matches!(
            old.outcome,
            Some(SubmissionOutcome::Failed { .. })
        ));
        assert!(old.delivery.is_none());

        worker.submission_outcomes.insert(
            "a-current".into(),
            SubmissionOutcome::Partial {
                missing: vec!["report.csv".into()],
            },
        );
        worker.delivery_commits.push(commit("a-current"));
        let records = assignment_history(&home(), &row, &worker)?;
        let current = records
            .iter()
            .find(|s| Some(s.attempt_id) == row.attempt_id.as_deref())
            .unwrap();
        assert_eq!(
            current.outcome,
            Some(&worker.submission_outcomes["a-current"])
        );
        assert_eq!(current.delivery, Some(&worker.delivery_commits[1]));
        Ok(())
    }

    #[test]
    fn historical_evidence_cannot_borrow_the_next_contract_or_its_text() -> Test
    {
        use flowy_agent_core::{ContentBlock, RequiredDeliverable};
        let (row, mut worker) = fixture()?;
        let dir = tempfile::tempdir()?;
        let artifacts = crate::artifact_store::ArtifactStore::open(dir.path())?;
        let required = [RequiredDeliverable {
            filename: Some("report.csv".into()),
            extension: "csv".into(),
        }];
        worker
            .submission_outcomes
            .insert("a-current".into(), SubmissionOutcome::Completed);
        let message = |id: &str, role: Role, text: &str| Message {
            id: id.to_owned(),
            role,
            content: vec![ContentBlock::text(text)],
            source: MessageSource::User,
            dispatch_receipt_id: None,
            display_text: None,
            turn_id: None,
            submission: None,
        };
        worker.messages = vec![
            message("a-current", Role::User, "review"),
            message("result", Role::Assistant, "report.csv"),
            message("submission-later", Role::User, "review"),
            message("later", Role::Assistant, "report.csv"),
        ];
        worker.work_contract = Some(WorkContract {
            revision: 19,
            ..WorkContract::default()
        });
        let judge = |rec: SessionRecord, items: &[RequiredDeliverable]| {
            evidence(&artifacts, &home(), &row, rec, items)
        };
        assert_eq!(
            judge(worker.clone(), &required),
            Ok(AssignmentOutcome::Missing)
        );
        worker.work_contract.as_mut().unwrap().required_items =
            required.to_vec();
        assert_eq!(judge(worker.clone(), &[]), Ok(AssignmentOutcome::Verified));
        let mut lost = worker.clone();
        lost.delivery_commits.push(commit("a-current"));
        assert_eq!(judge(lost, &[]), Ok(AssignmentOutcome::Missing));
        let source = dir.path().join("source");
        std::fs::create_dir(&source)?;
        std::fs::write(source.join("report.csv"), b"item,value\nX,1\n")?;
        let staged =
            artifacts.prepare(crate::artifact_store::PrepareArtifact {
                session_id: worker.id.clone(),
                submission_id: "a-current".into(),
                source_root: source,
                relative_path: "report.csv".into(),
                source_relative_path: "report.csv".into(),
                conversation_import: false,
                tool_call_id: "write-report".into(),
                delivery_key: "report".into(),
                display_name: None,
                origin: SessionOrigin::Home,
            })?;
        let aid = staged.artifact_id;
        let mut published = worker.clone();
        let mut c = commit("a-current");
        c.artifact_ids = vec![aid.clone()];
        published.delivery_commits.push(c.clone());
        let result = crate::QuestionResultRecord {
            worker_id: worker.id.clone(),
            receipt_id: row.receipt_id.clone(),
            attempt_id: row.attempt_id.clone(),
            submission_id: row.submission_id.clone(),
            origin_message_id: Some(row.origin_id.clone()),
            contract_revision: u32::try_from(row.contract_rev.unwrap())
                .unwrap(),
            artifact_ids: vec![aid.clone()],
            ..Default::default()
        };
        assert!(matches_delivery(&home(), &row, &published, &result));
        let mut wrong = result.clone();
        wrong.artifact_ids.push("another-submission".into());
        assert!(!matches_delivery(&home(), &row, &published, &wrong));
        wrong = result;
        wrong.attempt_id = Some("older".into());
        assert!(!matches_delivery(&home(), &row, &published, &wrong));
        assert_eq!(
            judge(published.clone(), &required),
            Ok(AssignmentOutcome::Missing)
        );
        artifacts.commit_prepared(&c)?;
        assert_eq!(
            judge(published.clone(), &required),
            Ok(AssignmentOutcome::Verified)
        );
        artifacts.trash(&aid)?;
        assert_eq!(
            judge(published.clone(), &required),
            Ok(AssignmentOutcome::Missing)
        );
        artifacts.restore_from_trash(&aid)?;
        assert_eq!(
            judge(published.clone(), &required),
            Ok(AssignmentOutcome::Verified)
        );
        artifacts.trash(&aid)?;
        artifacts.permanently_delete(&aid)?;
        assert_eq!(judge(published, &required), Ok(AssignmentOutcome::Missing));
        worker.messages.remove(1);
        assert!(judge(worker, &[]).is_err());
        assert_eq!(row.contract_rev, Some(7));
        Ok(())
    }

    #[test]
    fn reject_conflicting_or_incomplete_assignment_proof() -> Test {
        let (row, worker) = fixture()?;
        for scope in [
            RouterTaskScope {
                root_session_id: "different".into(),
                ..home()
            },
            RouterTaskScope {
                scope_key: "different".into(),
                ..home()
            },
        ] {
            assert!(assignment_history(&scope, &row, &worker).is_err());
        }
        let corrupt: &[fn(&mut SessionRecord)] = &[
            |w| w.id = "different".into(),
            |w| w.role = SessionRole::Router,
            |w| w.archived = true,
            |w| w.root_session_id = None,
            |w| {
                w.submission_attributions.remove("a-current");
            },
            |w| {
                w.submission_revisions.remove("z-old");
            },
            |w| {
                w.submission_revisions.insert("z-old".into(), 8);
            },
            |w| {
                w.delivery_commits.push(DeliveryCommit {
                    session_id: "different".into(),
                    ..commit("a-current")
                });
            },
            |w| {
                w.delivery_commits
                    .extend([commit("a-current"), commit("a-current")]);
            },
            |w| {
                w.messages.push(Message {
                    id: "no-attribution".into(),
                    role: Role::User,
                    content: Vec::new(),
                    source: MessageSource::User,
                    dispatch_receipt_id: Some("receipt".into()),
                    display_text: None,
                    turn_id: None,
                    submission: None,
                });
            },
        ];
        for (i, change) in corrupt.iter().enumerate() {
            let mut broken = worker.clone();
            change(&mut broken);
            assert!(
                assignment_history(&home(), &row, &broken).is_err(),
                "mutation {i}"
            );
        }
        let mut duplicate = worker.clone();
        duplicate
            .submission_attributions
            .get_mut("z-old")
            .unwrap()
            .attempt_id = row.attempt_id.clone();
        assert!(assignment_history(&home(), &row, &duplicate).is_err());
        let corrupt: &[fn(&mut SubmissionAttribution)] = &[
            |a| a.router_session_id = Some("other".into()),
            |a| a.origin_message_id = Some("other".into()),
            |a| a.dispatch_identity = None,
            |a| a.receipt_id = Some("other".into()),
            |a| a.attempt_id = None,
            |a| a.attempt_id = Some(" ".into()),
        ];
        for (i, change) in corrupt.iter().enumerate() {
            let mut broken = worker.clone();
            change(broken.submission_attributions.get_mut("z-old").unwrap());
            assert!(
                assignment_history(&home(), &row, &broken).is_err(),
                "attribution {i}"
            );
        }
        Ok(())
    }
}
