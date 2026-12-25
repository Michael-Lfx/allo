use super::*;
use crate::handle::router_tasks::{RouterTaskRole, settlement};
use flowy_agent_core::{AcceptedMessage, WorkAccessMode};
use flowy_agent_store::{RouterAssignment, RouterTaskScope};

impl Batch {
    fn refill(&self) {
        self.host.inner.refill_plans().unwrap();
    }

    fn receipt(&self, row: &RouterAssignment) -> AcceptedMessage {
        AcceptanceQueue::new(self.dir.to_path_buf())
            .find_assignment(row.assignment_id.as_str())
            .unwrap()
            .unwrap()
    }

    fn run_one(&self, expected: Result<bool, &str>) -> RouterAssignment {
        let run = self.host.run_accepted_once().unwrap().unwrap();
        wait_until(
            Duration::from_secs(20),
            || !self.host.session_status(&run.session_id).is_busy(),
            "single worker returned",
        );
        // With autonomous drain disabled the caller owns the terminal transition.
        assert_eq!(self.host.finish_accepted(true), expected);
        assert!(
            self.host
                .receipt_by_id(&run.receipt_id)
                .unwrap()
                .completed_at_ms
                .is_some()
        );
        assert!(!self.host.has_active_claim());
        self.rows()
            .into_iter()
            .find(|r| r.receipt_id.as_ref() == Some(&run.receipt_id))
            .unwrap()
    }

    fn assert_window(&self, completed: usize, waiting: usize) {
        let rows = self.rows();
        assert_eq!(
            rows.iter()
                .filter(|r| r.ready && r.outcome.is_none())
                .count(),
            16
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r.outcome == Some(AssignmentOutcome::Verified))
                .count(),
            completed
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r.phase == AssignmentPhase::Prepared)
                .count(),
            waiting
        );
        assert_eq!(
            self.host
                .inner
                .state
                .work_pool
                .runtime_store()
                .unwrap()
                .pending_work_count()
                .unwrap(),
            16
        );
    }
}

#[test]
fn s4_single_completion_admits_exactly_the_seventeenth() {
    let gate = PromptGate::new();
    let b = Batch::with_gate(17, false, false, Some(gate.clone()));
    b.host.set_max_concurrent_works_for_test(1);
    b.refill();
    b.assert_window(0, 1);
    let last = tasks(&b.host, &b.root)[16].task_id.clone();
    let first = b.host.run_accepted_once().unwrap().unwrap();
    gate.wait_for_key("0", Duration::from_secs(20));
    // The public setter itself wakes the scheduler. Arm settlement only, so the
    // sole wake after the initial fill must come from finishing this Worker.
    b.host
        .inner
        .state
        .autonomous_drain
        .store(true, std::sync::atomic::Ordering::Release);
    gate.release("0");
    gate.wait_for_key("1", Duration::from_secs(20));
    wait_until(
        Duration::from_secs(20),
        || b.rows().iter().any(|r| r.task_id == last && r.ready),
        "terminal wake admits the seventeenth task",
    );
    let rows = b.rows();
    assert_eq!(rows.iter().filter(|r| r.outcome.is_some()).count(), 1);
    assert!(
        rows.iter()
            .any(|r| r.receipt_id.as_ref() == Some(&first.receipt_id)
                && r.outcome == Some(AssignmentOutcome::Verified))
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r.ready && r.outcome.is_none())
            .count(),
        16
    );
    assert_eq!(b.host.active_claim_count(), 1);
    let admitted = b.rows().into_iter().find(|r| r.task_id == last).unwrap();
    assert_eq!(b.receipt(&admitted).attempts, 0);
    assert_eq!(b.host.max_concurrent_works(), 1);
    assert_eq!(activity(&b.host, &b.root, &b.server).workers, 17);
    gate.release_all();
    b.assert_finished(17);
}

#[test]
fn s4_duplicate_completion_does_not_release_another_slot() {
    let b = Batch::new(18);
    b.refill();
    let done = b.run_one(Ok(false));
    b.refill();
    b.assert_window(1, 1);
    let before = b.rows();
    let engine = lock(&b.host.inner.engine).clone().unwrap();
    let mut event = b.receipt(&done);
    event.assignment_acknowledged = false;
    for _ in 0..2 {
        settlement::settle(&b.host.inner.state, &engine, &event).unwrap();
        b.refill();
        assert_eq!(b.rows(), before);
        b.assert_window(1, 1);
    }
    assert_eq!(
        b.host
            .router_assignment_history(&b.root, &done.assignment_id)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn s4_orphan_requires_explicit_replacement_and_rejects_late_binding() {
    use flowy_agent_store::{
        SessionId, TaskId, WorkQueueItem, WorkQueueStatus,
    };
    let b = Batch::new(1);
    b.host
        .set_before_worker_strict_enqueue_hook(Some(Arc::new(|_, _| {
            Err("CUT_BEFORE_ACCEPT")
        })));
    b.refill();
    b.host.set_before_worker_strict_enqueue_hook(None);
    let old = b.rows().remove(0);
    assert_eq!(old.phase, AssignmentPhase::Reserved);
    assert!(old.receipt_id.is_none());
    for _ in 0..2 {
        b.refill();
        assert_eq!(b.rows().as_slice(), std::slice::from_ref(&old));
        assert!(b.host.run_accepted_once().unwrap().is_none());
    }
    let task = tasks(&b.host, &b.root).remove(0);
    let role = RouterTaskRole {
        slot_key: old.slot_key.clone(),
        required: true,
        operation_key: "explicit-replacement".into(),
        brief: format!("{}\n{}", task.title, task.acceptance),
        access_mode: WorkAccessMode::ReadOnly,
        target_work_id: None,
        expected_files: Vec::new(),
    };
    let replacement = b
        .host
        .replace_router_assignment(&b.root, &old.grant_id, &old, &role)
        .unwrap();
    assert_eq!(replacement.replaces_id.as_ref(), Some(&old.assignment_id));
    let active = b
        .host
        .dispatch_router_assignment(
            &b.root,
            &old.grant_id,
            &replacement.assignment_id,
            &role,
        )
        .unwrap();
    let db = b.host.inner.state.work_pool.runtime_store().unwrap();
    let scope = RouterTaskScope {
        root_session_id: b.root.clone(),
        scope_key: b.host.active_context_scope_key().unwrap(),
    };
    let late = WorkQueueItem {
        task_id: TaskId::new("assignment-accepted-late").unwrap(),
        session_id: SessionId::new(old.work_id.as_deref().unwrap()).unwrap(),
        task_scope_id: None,
        status: WorkQueueStatus::Queued,
        priority: 0,
        assigned_slot: None,
        payload_json: "{}".into(),
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    assert!(db.bind_assignment(&scope, &old, &late, None, "[]").is_err());
    assert!(db.get_work_item(&late.task_id).unwrap().is_none());
    assert_eq!(
        db.assignment(&scope, &old.assignment_id).unwrap().phase,
        AssignmentPhase::Superseded
    );
    assert_eq!(b.rows(), [active]);
    b.finish(1);
}

#[test]
fn s4_expired_bound_attempt_requires_failure_before_reclaim() {
    use flowy_agent_store::{
        IntakeClaimOutcome, IntakeClaimRequest, IntakeSettleRequest,
        IntakeStatus, ReceiptId, SessionId, WorkSlotId,
    };
    let gate = PromptGate::new();
    let b = Batch::with_gate(1, false, false, Some(gate.clone()));
    b.refill();
    let row = b.rows().remove(0);
    assert_eq!(row.phase, AssignmentPhase::Bound);
    let scope = RouterTaskScope {
        root_session_id: b.root.clone(),
        scope_key: b.host.active_context_scope_key().unwrap(),
    };
    let db = b.host.inner.state.work_pool.runtime_store().unwrap();
    let queue = AcceptanceQueue::new(b.dir.to_path_buf());
    let id = row.receipt_id.as_deref().unwrap();
    let worker = row.work_id.as_deref().unwrap();
    let req = IntakeClaimRequest {
        receipt_id: ReceiptId::new(id).unwrap(),
        submission_id: Some("submission-lost".into()),
        session_id: Some(SessionId::new(worker).unwrap()),
        slot: Some(WorkSlotId::new(0).unwrap()),
        now_ms: 101,
        lease_until_ms: i64::MAX,
    };
    let pool = &b.host.inner.state.work_pool;
    let IntakeClaimOutcome::Claimed(claim) = pool
        .with_execution_lease(|store, lease| {
            store.claim_work_assignment(lease, &scope, &row, &req)
        })
        .unwrap()
    else {
        panic!("claim lost")
    };
    let old_id = claim.attempt_id.as_ref().unwrap().as_str();
    queue
        .take_assignment(row.assignment_id.as_str(), id, old_id, 100, 40)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(
                id,
                old_id,
                worker,
                req.submission_id.as_deref().unwrap(),
                101
            )
            .unwrap()
    );
    let old = db.assignment(&scope, &row.assignment_id).unwrap();
    let expired = b.receipt(&old);
    assert_eq!(expired.lease.as_ref().unwrap().expires_at_ms, 140);
    assert_eq!(expired.last_attempt_id, old.attempt_id);
    assert_eq!(expired.submission_id, old.submission_id);
    assert!(b.host.run_accepted_once().unwrap().is_none());
    assert_eq!(b.receipt(&old), expired);
    assert_eq!(b.rows().as_slice(), std::slice::from_ref(&old));

    // Model a confirmed failure before the worker produced any effects.
    // Expiry alone above must never authorize a second execution.
    assert!(queue.release(id, old_id, 150, 0).unwrap());
    pool.with_execution_lease(|store, lease| {
        store.settle_intake(
            lease,
            &IntakeSettleRequest {
                receipt_id: claim.receipt_id.clone(),
                attempt_id: claim.attempt_id.clone().unwrap(),
                goal_rev: claim.goal_rev,
                auth_epoch: claim.auth_epoch,
                stop_epoch: claim.stop_epoch,
                terminal_status: IntakeStatus::Failed,
                delivery_path: None,
                delivery_sha256: None,
                error_summary: None,
                followup_key: None,
                now_ms: 150,
            },
        )
    })
    .unwrap();
    db.settle_assignment(&scope, &old, AssignmentOutcome::Failed)
        .unwrap();
    let run = b.host.run_accepted_once().unwrap().unwrap();
    gate.wait_for_key("0", Duration::from_secs(20));
    let current = b.rows().remove(0);
    let live = b.receipt(&current);
    assert_eq!(run.receipt_id, id);
    assert_eq!(current.assignment_id, old.assignment_id);
    assert_eq!(live.attempts, 2);
    assert_ne!(current.attempt_id, old.attempt_id);
    assert_ne!(current.submission_id, old.submission_id);
    assert_eq!(live.last_attempt_id, current.attempt_id);
    assert_eq!(live.submission_id, current.submission_id);
    assert!(current.outcome.is_none());
    assert!(!queue.complete(id, old_id, crate::handle::now_ms()).unwrap());
    assert!(
        db.settle_assignment(&scope, &old, AssignmentOutcome::Verified)
            .is_err()
    );
    assert_eq!(b.rows().as_slice(), std::slice::from_ref(&current));
    assert_eq!(b.receipt(&current).last_attempt_id, current.attempt_id);
    b.host.set_autonomous_drain(true);
    gate.release_all();
    b.assert_finished(1);
    let done = b.rows().remove(0);
    assert_eq!(done.attempt_id, current.attempt_id);
    assert_eq!(done.submission_id, current.submission_id);
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "inject SQLite interruption on a normalized fixture path"
)]
fn s4_restart_repairs_interrupted_settlement_without_replaying_workers() {
    let gate = PromptGate::new();
    gate.release("0");
    gate.release("1");
    let mut b = Batch::with_gate(18, false, false, Some(gate.clone()));
    let last = tasks(&b.host, &b.root)[17].task_id.clone();
    b.refill();
    b.assert_window(0, 2);
    let committed = b.run_one(Ok(false));
    b.refill();
    b.assert_window(1, 1);
    let db = rusqlite::Connection::open(
        flowy_core::persistence::windows_extended_path(
            &b.dir.join("runtime.sqlite"),
        ),
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER cut_settlement AFTER UPDATE OF outcome ON task_assignments
        WHEN NEW.outcome IS NOT NULL BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
    let interrupted =
        b.run_one(Err(crate::handle::router_tasks::STORAGE_FAILED));
    assert!(interrupted.outcome.is_none());
    assert!(b.rows().iter().any(|r| r.task_id == last
        && r.phase == AssignmentPhase::Prepared
        && !r.ready));
    let saved = b.receipt(&interrupted);
    assert!(!saved.assignment_acknowledged);
    assert_eq!(saved.last_attempt_id, interrupted.attempt_id);
    drop(b.host);
    db.execute_batch("DROP TRIGGER cut_settlement").unwrap();
    drop(db);
    b.host = AgentHandle::with_config(b.dir.to_path_buf(), b.server.config());
    assert_eq!(b.host.ensure_primary_router_session().unwrap(), b.root);
    b.host.set_max_concurrent_works_for_test(1);
    b.host.set_autonomous_drain(true);
    gate.wait_for_key("2", Duration::from_secs(20));
    wait_until(
        Duration::from_secs(20),
        || {
            let rows = b.rows();
            rows.iter().any(|r| r.task_id == last && r.ready)
                && rows
                    .iter()
                    .filter(|r| r.outcome == Some(AssignmentOutcome::Verified))
                    .count()
                    == 2
        },
        "reopen reconciles the interrupted attempt and admits the eighteenth task",
    );
    assert_eq!(
        b.rows()
            .iter()
            .filter(|r| r.ready && r.outcome.is_none())
            .count(),
        16
    );
    gate.release_all();
    b.assert_finished(18);
    let rows = b.rows();
    assert_eq!(rows.len(), 18);
    assert!(rows.contains(&committed));
    let repaired = rows
        .iter()
        .find(|r| r.assignment_id == interrupted.assignment_id)
        .unwrap();
    assert_eq!(repaired.attempt_id, interrupted.attempt_id);
    assert_eq!(repaired.submission_id, interrupted.submission_id);
    assert_eq!(repaired.receipt_id, interrupted.receipt_id);
    let mut ids = std::collections::HashSet::new();
    for row in rows {
        assert!(ids.insert(row.task_id));
        assert_eq!(
            b.host
                .router_assignment_history(&b.root, &row.assignment_id)
                .unwrap()
                .len(),
            1
        );
    }
}
