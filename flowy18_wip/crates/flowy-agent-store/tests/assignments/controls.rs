//! File-backed controls for competing writers, retries and stale evidence.

#[path = "controls/windows.rs"]
mod windows;

use std::sync::Barrier;

use super::*;
use flowy_agent_store::{
    AssignmentAttempt, AssignmentOutcome, RouterAssignment, RouterTaskChange,
    SessionId, TaskId, WorkQueueItem, WorkQueueStatus, WorkSlotId,
};
use flowy_core::persistence::windows_extended_path;
use rusqlite::Connection;

#[expect(
    clippy::disallowed_methods,
    reason = "fault injection and independent readback on a normalized fixture path"
)]
fn inspect(db: &Fixture) -> rusqlite::Result<Connection> {
    Connection::open(windows_extended_path(&db.0.join("runtime.sqlite")))
}

fn prepare(
    store: &RuntimeStore,
    task: &RouterTask,
    slot: &str,
) -> Test<RouterAssignment> {
    let mut rows = store.prepare_assignments(
        &home(),
        &task.task_id,
        task.goal_rev,
        &[role(slot)],
    )?;
    assert_eq!(rows.len(), 1);
    Ok(rows.remove(0))
}

fn ready(
    store: &RuntimeStore,
    row: &RouterAssignment,
    work: &str,
    receipt: &str,
) -> Test<RouterAssignment> {
    let scope = home();
    let reserved = store.reserve_assignment(&scope, row, work, 1)?;
    assert_eq!(reserved.phase, AssignmentPhase::Reserved);
    let item = WorkQueueItem {
        task_id: TaskId::new(receipt)?,
        session_id: SessionId::new(work)?,
        task_scope_id: None,
        status: WorkQueueStatus::Queued,
        priority: 0,
        assigned_slot: None,
        payload_json: "{}".into(),
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    let bound = store.bind_assignment(&scope, &reserved, &item, None, "[]")?;
    assert_eq!(bound.phase, AssignmentPhase::Bound);
    assert_eq!(bound.receipt_id.as_deref(), Some(receipt));
    assert!(!bound.ready);
    let published = store.publish_assignment(&scope, &bound)?;
    assert!(published.ready);
    Ok(published)
}

fn attempt(key: &str, slot: u8) -> Test<AssignmentAttempt> {
    Ok(AssignmentAttempt {
        attempt_id: format!("attempt-{key}"),
        submission_id: format!("submit-{key}"),
        slot: WorkSlotId::new(slot)?,
        now_ms: 2,
    })
}

fn replacement(slot: &str) -> AssignmentDraft {
    AssignmentDraft {
        operation_key: format!("replace-{slot}"),
        grant_id: "replace-turn".into(),
        fingerprint: ContentDigest::from_bytes(b"replacement dispatch"),
        ..role(slot)
    }
}

#[test]
fn competing_connections_commit_one_decision_for_the_same_slot() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let left = db.open()?;
    let right = db.open()?;
    let tasks = plan(&left, &scope, 1)?;
    let start = Barrier::new(2);
    let compete = |store: &RuntimeStore, key: &str| {
        let draft = AssignmentDraft {
            operation_key: key.to_owned(),
            ..role("review")
        };
        start.wait();
        store.prepare_assignments(&scope, &tasks[0].task_id, 1, &[draft])
    };
    let (a, b) = std::thread::scope(|threads| {
        let peer = threads.spawn(|| compete(&left, "left"));
        let local = compete(&right, "right");
        (peer.join().expect("peer writer"), local)
    });
    let (winner, loser) = if a.is_ok() { (a, b) } else { (b, a) };
    let committed = winner?;
    assert_eq!(committed.len(), 1);
    assert!(
        matches!(loser, Err(StoreError::RouterTaskConflict)),
        "{loser:?}"
    );
    drop((left, right));
    let reopened = db.open()?;
    assert_eq!(reopened.task_assignments(&scope, &tasks)?, committed);
    assert_eq!(reopened.pending_work_count()?, 0);
    Ok(())
}

#[test]
fn second_role_failure_rolls_back_the_whole_decision() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let tasks = plan(&store, &scope, 1)?;
    let roles = [role("produce"), role("review")];
    inspect(&db)?.execute_batch(
        "CREATE TRIGGER reject_second BEFORE INSERT ON task_assignments
         WHEN EXISTS (SELECT 1 FROM task_assignments WHERE task_id=NEW.task_id)
         BEGIN SELECT RAISE(ABORT,'second role rejected'); END;",
    )?;
    let failure = store
        .prepare_assignments(&scope, &tasks[0].task_id, 1, &roles)
        .expect_err("interrupt the batch after the first insert");
    assert!(
        failure.to_string().contains("second role rejected"),
        "{failure}"
    );
    drop(store);
    let store = db.open()?;
    assert_eq!(
        store.task_assignments(&scope, &tasks)?,
        Vec::<RouterAssignment>::new()
    );
    assert_eq!(store.pending_work_count()?, 0);
    assert_eq!(
        store.list_running_work_items()?,
        Vec::<WorkQueueItem>::new()
    );
    inspect(&db)?.execute_batch("DROP TRIGGER reject_second")?;
    let saved =
        store.prepare_assignments(&scope, &tasks[0].task_id, 1, &roles)?;
    assert_eq!(saved.len(), 2);
    assert!(
        saved
            .iter()
            .all(|row| row.phase == AssignmentPhase::Prepared
                && row.receipt_id.is_none()
                && !row.ready)
    );
    Ok(())
}

#[test]
fn retake_preserves_receipt_and_rejects_the_late_first_attempt() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let task = &plan(&store, &scope, 1)?[0];
    let row = prepare(&store, task, "review")?;
    let bound = ready(&store, &row, "worker", "receipt")?;
    let first = store.take_for_test(&scope, &bound, &attempt("first", 0)?)?;
    let failed =
        store.finish_for_test(&scope, &first, AssignmentOutcome::Failed)?;
    drop(store);

    let store = db.open()?;
    let second =
        store.take_for_test(&scope, &failed, &attempt("second", 0)?)?;
    assert_eq!(second.assignment_id, first.assignment_id);
    assert_eq!(second.receipt_id, first.receipt_id);
    assert_ne!(second.attempt_id, first.attempt_id);
    assert!(second.attempt_id.is_some());
    assert_eq!(second.submission_id.as_deref(), Some("submit-second"));
    assert!(second.row_rev > failed.row_rev);
    assert!(second.outcome.is_none());
    assert!(
        store
            .finish_for_test(&scope, &first, AssignmentOutcome::Verified)
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &row.assignment_id)?, second);
    let verified =
        store.finish_for_test(&scope, &second, AssignmentOutcome::Verified)?;
    assert!(
        store
            .finish_for_test(&scope, &first, AssignmentOutcome::Missing)
            .is_err()
    );
    drop(store);
    let store = db.open()?;
    assert_eq!(store.assignment(&scope, &row.assignment_id)?, verified);
    let progress = store.assignment_progress(&scope, task)?;
    assert!(progress.required_verified && progress.all_settled);
    assert_eq!(store.pending_work_count()?, 0);
    assert_eq!(
        store.list_running_work_items()?,
        Vec::<WorkQueueItem>::new()
    );
    Ok(())
}

#[test]
fn replacement_requires_a_resolved_predecessor_and_a_new_receipt() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let task = &plan(&store, &scope, 1)?[0];
    let row = prepare(&store, task, "review")?;
    let original = ready(&store, &row, "worker-one", "receipt-one")?;
    let first =
        store.take_for_test(&scope, &original, &attempt("first", 0)?)?;
    let change = replacement("review");
    assert!(store.replace_assignment(&scope, &first, &change).is_err());
    let failed =
        store.finish_for_test(&scope, &first, AssignmentOutcome::Failed)?;
    let optional = AssignmentDraft {
        required: false,
        ..replacement("review")
    };
    assert!(
        store
            .replace_assignment(&scope, &failed, &optional)
            .is_err()
    );
    let next = store.replace_assignment(&scope, &failed, &change)?;
    assert_ne!(next.assignment_id, row.assignment_id);
    assert_eq!(next.replaces_id.as_ref(), Some(&row.assignment_id));
    assert_eq!(
        store.assignment(&scope, &row.assignment_id)?.phase,
        AssignmentPhase::Superseded
    );
    assert_eq!(store.replace_assignment(&scope, &failed, &change)?, next);
    assert!(next.receipt_id.is_none());
    let second = ready(&store, &next, "worker-two", "receipt-two")?;
    let active = store.take_for_test(&scope, &second, &attempt("next", 0)?)?;
    assert_eq!(active.work_id.as_deref(), Some("worker-two"));
    assert_eq!(active.receipt_id.as_deref(), Some("receipt-two"));
    assert!(
        store
            .finish_for_test(&scope, &first, AssignmentOutcome::Verified)
            .is_err()
    );
    assert!(!store.assignment_progress(&scope, task)?.required_verified);
    let done =
        store.finish_for_test(&scope, &active, AssignmentOutcome::Verified)?;
    assert!(
        store
            .finish_for_test(&scope, &first, AssignmentOutcome::Missing)
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &next.assignment_id)?, done);
    assert!(store.assignment_progress(&scope, task)?.required_verified);
    Ok(())
}

#[test]
fn uncertain_effects_block_retake_and_replacement_after_reopen() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let task = &plan(&store, &scope, 1)?[0];
    let row = prepare(&store, task, "review")?;
    let bound = ready(&store, &row, "worker", "receipt")?;
    let active = store.take_for_test(&scope, &bound, &attempt("one", 0)?)?;
    let unknown =
        store.finish_for_test(&scope, &active, AssignmentOutcome::Uncertain)?;
    drop(store);

    let store = db.open()?;
    assert!(
        store
            .take_for_test(&scope, &unknown, &attempt("two", 0)?)
            .is_err()
    );
    assert!(
        store
            .replace_assignment(&scope, &unknown, &replacement("review"))
            .is_err()
    );
    assert!(store.cancel_assignment(&scope, &unknown).is_err());
    assert_eq!(store.assignment(&scope, &row.assignment_id)?, unknown);
    let progress = store.assignment_progress(&scope, task)?;
    assert!(!progress.required_verified && !progress.all_settled);
    Ok(())
}

#[test]
fn renaming_and_claiming_a_sibling_do_not_erase_a_required_vacancy() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let task = &plan(&store, &scope, 1)?[0];
    let roles = [
        role("draft"),
        role("review"),
        AssignmentDraft {
            required: false,
            ..role("survey")
        },
    ];
    let rows = store.prepare_assignments(&scope, &task.task_id, 1, &roles)?;
    let draft = ready(&store, &rows[0], "draft-worker", "draft-receipt")?;
    let first = store.take_for_test(&scope, &draft, &attempt("draft", 0)?)?;
    let renamed = store.change_router_task(
        &scope,
        &task.task_id,
        task.row_rev,
        RouterTaskChange::Edit {
            title: "Renamed".into(),
            acceptance: task.acceptance.clone(),
            depends_on: task.depends_on.clone(),
            position: task.position + 1,
        },
    )?;
    assert_eq!(renamed.goal_rev, task.goal_rev);
    assert!(renamed.row_rev > task.row_rev);
    let survey = ready(&store, &rows[2], "survey-worker", "survey-receipt")?;
    let optional =
        store.take_for_test(&scope, &survey, &attempt("survey", 1)?)?;
    let confirmed =
        store.finish_for_test(&scope, &first, AssignmentOutcome::Verified)?;
    assert_eq!(confirmed.outcome, Some(AssignmentOutcome::Verified));
    let withdrawn = store.cancel_assignment(&scope, &rows[1])?;
    assert_eq!(withdrawn.phase, AssignmentPhase::Cancelled);
    let progress = store.assignment_progress(&scope, &renamed)?;
    assert!(!progress.required_verified && !progress.all_settled);
    store.finish_for_test(&scope, &optional, AssignmentOutcome::Verified)?;
    drop(store);

    let reopened = db.open()?;
    assert!(
        !reopened
            .assignment_progress(&scope, &renamed)?
            .required_verified
    );
    assert_eq!(
        reopened.assignment(&scope, &first.assignment_id)?,
        confirmed
    );
    Ok(())
}

#[test]
fn both_inputs_must_be_current_at_claim_and_settlement() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let inputs = plan(&store, &scope, 2)?;
    let summary = &store.save_router_tasks(
        &scope,
        "append",
        Some("plan"),
        &[RouterTaskDraft {
            item_key: "summary".into(),
            title: "Summarize".into(),
            acceptance: "Use both quotes".into(),
            depends_on: inputs.iter().map(|t| t.item_key.clone()).collect(),
        }],
    )?[0];
    let roles = [role("combine"), role("validate")];
    let rows =
        store.prepare_assignments(&scope, &summary.task_id, 1, &roles)?;
    for (task, key) in inputs.iter().zip(["left", "right"]) {
        assert!(
            store
                .reserve_assignment(&scope, &rows[0], "editor", 1)
                .is_err()
        );
        let row = prepare(&store, task, key)?;
        let bound = ready(&store, &row, "same-worker", key)?;
        let active = store.take_for_test(&scope, &bound, &attempt(key, 0)?)?;
        store.finish_for_test(&scope, &active, AssignmentOutcome::Verified)?;
    }

    let combine = ready(&store, &rows[0], "editor", "summary")?;
    let mut receipts = store
        .assignment_predecessors(&scope, &combine)?
        .into_iter()
        .filter_map(|a| a.receipt_id)
        .collect::<Vec<_>>();
    receipts.sort_unstable();
    assert_eq!(receipts, ["left", "right"]);
    let running =
        store.take_for_test(&scope, &combine, &attempt("combine", 0)?)?;
    assert!(store.account_superseded_attempt(&scope, &running).is_err());
    let waiting = ready(&store, &rows[1], "checker", "validation")?;
    assert!(store.assignment_eligible(&scope, &waiting)?);
    let right = &inputs[1];
    let revised = db.open()?.change_router_task(
        &scope,
        &right.task_id,
        right.row_rev,
        RouterTaskChange::Edit {
            title: right.title.clone(),
            acceptance: "Use a new quote".into(),
            depends_on: Vec::new(),
            position: right.position,
        },
    )?;
    assert_eq!(revised.goal_rev, right.goal_rev + 1);
    assert!(store.assignment_predecessors(&scope, &running).is_err());

    // Both inputs are verified again, but the frozen second input was v1.
    let new_input = prepare(&store, &revised, "right-v2")?;
    let new_bound = ready(&store, &new_input, "same-worker", "right-v2")?;
    let new_claim =
        store.take_for_test(&scope, &new_bound, &attempt("right-v2", 1)?)?;
    store.finish_for_test(&scope, &new_claim, AssignmentOutcome::Verified)?;
    assert!(
        store
            .assignment_progress(&scope, &revised)?
            .required_verified
    );
    assert!(!store.assignment_eligible(&scope, &waiting)?);
    assert!(
        store
            .take_for_test(&scope, &waiting, &attempt("validate", 1)?)
            .is_err()
    );
    assert!(
        store
            .finish_for_test(&scope, &running, AssignmentOutcome::Verified)
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &waiting.assignment_id)?, waiting);
    assert_eq!(store.assignment(&scope, &running.assignment_id)?, running);
    drop(store);
    let store = db.open()?;
    assert!(
        store
            .replace_assignment(&scope, &running, &replacement("combine"))
            .is_err()
    );
    assert!(
        store
            .finish_for_test(&scope, &running, AssignmentOutcome::Verified)
            .is_err()
    );
    store.account_superseded_attempt(&scope, &running)?;
    assert_eq!(
        store.list_running_work_items()?,
        Vec::<WorkQueueItem>::new()
    );
    let retired = store.assignment(&scope, &running.assignment_id)?;
    assert_eq!(retired.phase, AssignmentPhase::Cancelled);
    assert_eq!(retired.outcome, Some(AssignmentOutcome::Cancelled));
    assert!(
        !store
            .assignment_progress(&scope, summary)?
            .required_verified
    );
    let fresh =
        store.replace_assignment(&scope, &retired, &replacement("combine"))?;
    let new = ready(&store, &fresh, "editor", "recheck")?;
    let next = store.take_for_test(&scope, &new, &attempt("recheck", 0)?)?;
    store.finish_for_test(&scope, &next, AssignmentOutcome::Verified)?;
    assert_eq!(
        store.list_running_work_items()?,
        Vec::<WorkQueueItem>::new()
    );
    assert!(
        !store
            .assignment_progress(&scope, summary)?
            .required_verified
    );
    assert!(
        !store
            .assignment_progress(&scope, summary)?
            .required_verified
    );
    assert!(
        store
            .assignment_progress(&scope, &inputs[0])?
            .required_verified
    );
    Ok(())
}

/// An assignment change does not invalidate the task cursor. Two equal-sized
/// snapshots with the same maximum revision can have different ownership.
#[test]
fn off_page_replacement_refreshes_bindings_without_resetting_the_cursor() -> Test
{
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let goals = plan(&store, &scope, 3)?;
    let page = store.router_task_page(&scope, None, 1)?;
    assert_eq!(page.tasks[0], goals[0]);
    let workers = ["shared".to_owned()];
    let first = prepare(&store, &goals[0], "primary")?;
    let first = ready(&store, &first, "shared", "first")?;
    let first = store.take_for_test(&scope, &first, &attempt("first", 0)?)?;
    let first =
        store.finish_for_test(&scope, &first, AssignmentOutcome::Verified)?;
    let second = prepare(&store, &goals[2], "second")?;
    let second = ready(&store, &second, "shared", "second")?;
    let before = store.page_assignments(&scope, &page, &workers)?;
    assert_eq!(before.len(), 2);
    assert!(before.contains(&first) && before.contains(&second));
    let writer = db.open()?;
    let next =
        writer.replace_assignment(&scope, &second, &replacement("second"))?;
    assert_eq!(
        store.page_assignments(&scope, &page, &workers)?.as_slice(),
        std::slice::from_ref(&first)
    );
    let next = ready(&writer, &next, "shared", "replace")?;
    let after = store.page_assignments(&scope, &page, &workers)?;
    assert_eq!(after.len(), before.len());
    assert_eq!(
        before.iter().map(|r| r.row_rev).max(),
        after.iter().map(|r| r.row_rev).max()
    );
    assert_ne!(before, after);
    assert!(after.contains(&first) && after.contains(&next));
    assert_eq!(store.page_assignments(&scope, &page, &[])?, [first]);
    assert_eq!(store.router_task_page(&scope, None, 1)?, page);
    let cursor = page.next.as_ref().ok_or("expected continuation")?;
    let following = store.router_task_page(&scope, Some(cursor), 1)?;
    assert_eq!(following.tasks.as_slice(), &goals[1..2]);
    let other = RouterTaskScope {
        root_session_id: "different-home".into(),
        ..scope.clone()
    };
    plan(&writer, &other, 3)?;
    assert!(store.page_assignments(&other, &page, &workers).is_err());
    writer.retire_router_tasks(&scope.root_session_id)?;
    assert!(store.page_assignments(&scope, &page, &workers).is_err());
    Ok(())
}

#[test]
fn busy_retirement_retries_scrub_only_the_deleted_root() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let other = RouterTaskScope {
        root_session_id: "other".into(),
        ..home()
    };
    let store = db.open()?;
    let tasks = plan(&store, &scope, 2)?;
    let active = prepare(&store, &tasks[0], "active")?;
    let deleted = prepare(&store, &tasks[1], "deleted")?;
    store.change_router_task(
        &scope,
        &tasks[1].task_id,
        tasks[1].row_rev,
        RouterTaskChange::Delete,
    )?;
    let peer = plan(&store, &other, 1)?;
    let intact = store.prepare_assignments(
        &other,
        &peer[0].task_id,
        1,
        &[role("peer")],
    )?;
    let blocker = inspect(&db)?;
    blocker.execute_batch("BEGIN IMMEDIATE")?;
    assert!(matches!(
        store.retire_router_tasks(&scope.root_session_id),
        Err(StoreError::BusyTimeout)
    ));
    assert_eq!(store.assignment(&scope, &active.assignment_id)?, active);
    blocker.execute_batch("ROLLBACK")?;
    drop((store, blocker));

    let reopened = db.open()?;
    reopened.retire_router_tasks(&scope.root_session_id)?;
    reopened.retire_router_tasks(&scope.root_session_id)?;
    drop(reopened);

    let store = db.open()?;
    for row in [active, deleted] {
        assert!(store.assignment(&scope, &row.assignment_id).is_err());
        assert!(store.reserve_assignment(&scope, &row, "old", 1).is_err());
    }
    assert!(
        store
            .prepare_assignments(
                &scope,
                &tasks[0].task_id,
                1,
                &[role("active")]
            )
            .is_err()
    );
    let remaining: u64 = inspect(&db)?.query_row(
        "SELECT count(*) FROM task_assignments",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(remaining, 1);
    assert_eq!(store.task_assignments(&other, &peer)?, intact);
    Ok(())
}

use flowy_agent_store::{
    AttemptId, IntakeClaimOutcome, IntakeClaimRequest, IntakeSettleRequest,
    IntakeStatus, ReceiptId,
};

fn request(
    a: &RouterAssignment,
    attempt: &AssignmentAttempt,
) -> Test<IntakeClaimRequest> {
    Ok(IntakeClaimRequest {
        receipt_id: ReceiptId::new(
            a.receipt_id.as_deref().ok_or("missing receipt")?,
        )?,
        session_id: Some(SessionId::new(
            a.work_id.as_deref().ok_or("missing session")?,
        )?),
        submission_id: Some(attempt.submission_id.clone()),
        slot: Some(attempt.slot),
        now_ms: attempt.now_ms,
        lease_until_ms: i64::MAX,
    })
}

trait ExecutionFixture {
    fn take_for_test(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        attempt: &AssignmentAttempt,
    ) -> Test<RouterAssignment>;
    fn finish_for_test(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        outcome: AssignmentOutcome,
    ) -> Test<RouterAssignment>;
}

impl ExecutionFixture for RuntimeStore {
    fn take_for_test(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        attempt: &AssignmentAttempt,
    ) -> Test<RouterAssignment> {
        let (lease, _) = self.acquire_execution_authority()?;
        let req = request(a, attempt)?;
        let IntakeClaimOutcome::Claimed(issued) =
            self.claim_work_assignment(&lease, scope, a, &req)?
        else {
            return Err("not claimable".into());
        };
        let read = self.assignment(scope, &a.assignment_id)?;
        assert_eq!(
            read.attempt_id.as_deref(),
            issued.attempt_id.as_ref().map(AttemptId::as_str)
        );
        lease.mark_clean_exit(self)?;
        Ok(read)
    }
    fn finish_for_test(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        outcome: AssignmentOutcome,
    ) -> Test<RouterAssignment> {
        let (lease, _) = self.acquire_execution_authority()?;
        let receipt_id =
            ReceiptId::new(a.receipt_id.as_deref().ok_or("no receipt")?)?;
        let row = self.get_intake(&receipt_id)?.ok_or("missing receipt")?;
        if !row.status.is_terminal() {
            let terminal_status = match outcome {
                AssignmentOutcome::Verified | AssignmentOutcome::Missing => {
                    IntakeStatus::Completed
                }
                AssignmentOutcome::Failed => IntakeStatus::Failed,
                AssignmentOutcome::Cancelled => IntakeStatus::Cancelled,
                AssignmentOutcome::Uncertain => IntakeStatus::NeedsVerification,
            };
            self.settle_intake(
                &lease,
                &IntakeSettleRequest {
                    receipt_id,
                    attempt_id: AttemptId::new(
                        a.attempt_id.as_deref().ok_or("no attempt")?,
                    )?,
                    goal_rev: a.goal_rev,
                    auth_epoch: row.auth_epoch,
                    stop_epoch: row.stop_epoch,
                    terminal_status,
                    delivery_path: None,
                    delivery_sha256: None,
                    error_summary: None,
                    followup_key: None,
                    now_ms: 3,
                },
            )?;
        }
        lease.mark_clean_exit(self)?;
        Ok(self.settle_assignment(scope, a, outcome)?)
    }
}

#[test]
fn r10_claim_one_assignment_wins_and_retirement_preserves_its_receipt() -> Test
{
    let db = Fixture::new()?;
    let store = db.open()?;
    let scope = home();
    let task = &plan(&store, &scope, 1)?[0];
    let a = ready(&store, &prepare(&store, task, "race")?, "worker", "one")?;
    let (lease, _) = store.acquire_execution_authority()?;
    let req = request(&a, &attempt("one", 0)?)?;
    let mut wrong = req.clone();
    wrong.session_id = Some(SessionId::new("other")?);
    assert!(
        store
            .claim_work_assignment(&lease, &scope, &a, &wrong)
            .is_err()
    );
    for other in [
        RouterTaskScope {
            root_session_id: "other".into(),
            ..home()
        },
        RouterTaskScope {
            scope_key: "other".into(),
            ..home()
        },
    ] {
        assert!(
            store
                .claim_work_assignment(&lease, &other, &a, &req)
                .is_err()
        );
    }
    assert!(matches!(
        store.claim_intake(&lease, &req)?,
        IntakeClaimOutcome::NotClaimable { .. }
    ));
    let barrier = Barrier::new(2);
    let won = std::thread::scope(|threads| {
        let take = || {
            barrier.wait();
            matches!(
                store.claim_work_assignment(&lease, &scope, &a, &req),
                Ok(IntakeClaimOutcome::Claimed(_))
            )
        };
        let one = threads.spawn(take);
        let two = take();
        (one.join().unwrap(), two)
    });
    assert_ne!(won.0, won.1);
    let row = store.get_intake(&req.receipt_id)?.unwrap();
    assert_eq!(row.attempts, 1);
    assert_eq!(
        store
            .assignment(&scope, &a.assignment_id)?
            .attempt_id
            .as_deref(),
        row.attempt_id.as_ref().map(AttemptId::as_str)
    );
    assert_eq!(
        inspect(&db)?.query_row(
            "SELECT count(*) FROM work_queue",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    store.retire_router_tasks(&scope.root_session_id)?;
    lease.mark_clean_exit(&store)?;
    drop(store);
    let reopened = db.open()?;
    assert_eq!(
        reopened.get_intake(&req.receipt_id)?.unwrap().status,
        IntakeStatus::Cancelled
    );
    assert!(reopened.assignment(&scope, &a.assignment_id).is_err());
    assert_eq!(
        reopened.list_running_work_items()?,
        [] as [WorkQueueItem; 0]
    );
    Ok(())
}
