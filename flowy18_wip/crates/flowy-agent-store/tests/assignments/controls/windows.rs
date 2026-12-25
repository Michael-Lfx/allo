//! Failure windows between journalling, binding, publishing and actual activation.
use super::*;
use flowy_agent_store::{TaskResourceKind, TaskScopeId, TaskScopeRecord};

fn item(receipt: &str) -> Test<WorkQueueItem> {
    Ok(WorkQueueItem {
        task_id: TaskId::new(receipt)?,
        session_id: SessionId::new("w")?,
        task_scope_id: None,
        status: WorkQueueStatus::Queued,
        priority: 0,
        assigned_slot: None,
        payload_json: "{}".into(),
        created_at_ms: 1,
        updated_at_ms: 1,
    })
}

#[test]
fn a_binding_failure_rolls_back_both_queue_and_workspace() -> Test {
    let db = Fixture::new()?;
    let store = db.open()?;
    let scope = home();
    let task = &plan(&store, &scope, 1)?[0];
    let a = prepare(&store, task, "draft")?;
    let saved = store.reserve_assignment(&scope, &a, "w", 1)?;
    drop(store);
    let store = db.open()?;
    assert_eq!(store.assignment(&scope, &a.assignment_id)?, saved);
    let mut q = item("receipt")?;
    let record = TaskScopeRecord {
        scope_id: TaskScopeId::generate(),
        task_id: q.task_id.clone(),
        resource_kind: TaskResourceKind::Fs,
        root_locator: "isolated".into(),
        members_json: "[]".into(),
        created_at_ms: 1,
    };
    q.task_scope_id = Some(record.scope_id.clone());
    let raw = inspect(&db)?;
    raw.execute_batch("CREATE TRIGGER cut BEFORE UPDATE OF receipt_id ON task_assignments
        WHEN NEW.receipt_id IS NOT NULL BEGIN SELECT RAISE(ABORT,'binding interrupted'); END;")?;
    let error = store
        .bind_assignment(&scope, &saved, &q, Some(&record), "[]")
        .unwrap_err();
    assert!(error.to_string().contains("binding interrupted"), "{error}");
    assert_eq!(store.pending_work_count()?, 0);
    assert_eq!(
        raw.query_row("SELECT count(*) FROM task_scopes", [], |r| r
            .get::<_, u64>(0))?,
        0
    );
    assert_eq!(store.assignment(&scope, &a.assignment_id)?, saved);
    raw.execute_batch("DROP TRIGGER cut")?;
    let bound =
        store.bind_assignment(&scope, &saved, &q, Some(&record), "[]")?;
    drop(store);
    let store = db.open()?;
    let read = store.assignment(&scope, &a.assignment_id)?;
    assert_eq!(read, bound);
    assert!(!store.assignment_eligible(&scope, &read)?);
    assert!(
        store
            .take_for_test(&scope, &read, &attempt("premature", 0)?)
            .is_err()
    );
    assert!(!read.ready && read.attempt_id.is_none());
    let published = store.publish_assignment(&scope, &read)?;
    assert!(store.assignment_eligible(&scope, &published)?);
    assert!(
        store
            .bind_assignment(&scope, &saved, &q, Some(&record), "[]")
            .is_err()
    );
    assert_eq!(
        raw.query_row("SELECT count(*) FROM task_scopes", [], |r| r
            .get::<_, u64>(0))?,
        1
    );
    assert_eq!(store.pending_work_count()?, 1);
    Ok(())
}

#[test]
fn occupied_slot_or_already_running_does_not_confer_an_attempt() -> Test {
    let db = Fixture::new()?;
    let store = db.open()?;
    let scope = home();
    let tasks = plan(&store, &scope, 2)?;
    let a = ready(&store, &prepare(&store, &tasks[0], "left")?, "w", "left")?;
    let b = ready(&store, &prepare(&store, &tasks[1], "right")?, "v", "right")?;
    let ordinary = item("ordinary")?;
    let slot = WorkSlotId::new(0)?;
    let first = store
        .with_short_write_tx(|tx| {
            tx.enqueue_work(&ordinary)?;
            tx.claim_next_queued_work(slot, 10)
        })?
        .unwrap();
    assert_eq!(first.task_id, ordinary.task_id);
    assert!(
        store
            .take_for_test(&scope, &a, &attempt("full", 0)?)
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &a.assignment_id)?, a);
    let claimed = store.take_for_test(&scope, &a, &attempt("left", 1)?)?;
    assert!(
        store
            .take_for_test(&scope, &a, &attempt("lost", 2)?)
            .is_err()
    );
    assert!(
        store
            .take_for_test(&scope, &claimed, &attempt("lost", 2)?)
            .is_err()
    );
    assert!(
        store
            .take_for_test(&scope, &b, &attempt("occupied", 1)?)
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &b.assignment_id)?, b);
    assert_eq!(store.pending_work_count()?, 1);
    assert_eq!(store.list_running_work_items()?.len(), 2);
    assert_eq!(
        store
            .get_work_item(&TaskId::new("left")?)?
            .unwrap()
            .assigned_slot,
        Some(WorkSlotId::new(1)?)
    );
    Ok(())
}

#[test]
fn rejected_start_rolls_back_only_the_owning_attempt() -> Test {
    let db = Fixture::new()?;
    let store = db.open()?;
    let scope = home();
    let task = &plan(&store, &scope, 1)?[0];
    let row = ready(&store, &prepare(&store, task, "one")?, "w", "one")?;
    let first = attempt("first", 0)?;
    let claimed = store.take_for_test(&scope, &row, &first)?;
    let (lease, _) = store.acquire_execution_authority()?;
    let receipt = ReceiptId::new("one")?;
    let issued = AttemptId::new(claimed.attempt_id.as_deref().unwrap())?;
    assert!(
        store
            .rollback_unstarted_intake(
                &lease,
                &receipt,
                &AttemptId::new("wrong")?
            )
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &row.assignment_id)?, claimed);
    store.rollback_unstarted_intake(&lease, &receipt, &issued)?;
    lease.mark_clean_exit(&store)?;
    let unstarted = store.assignment(&scope, &row.assignment_id)?;
    assert!(
        unstarted.attempt_id.is_none() && unstarted.submission_id.is_none()
    );
    let second =
        store.take_for_test(&scope, &unstarted, &attempt("second", 0)?)?;
    let (lease, _) = store.acquire_execution_authority()?;
    assert!(
        store
            .rollback_unstarted_intake(&lease, &receipt, &issued)
            .is_err()
    );
    assert_eq!(store.assignment(&scope, &row.assignment_id)?, second);
    Ok(())
}

#[test]
fn changed_goal_is_blocked_until_old_effects_are_accounted_for() -> Test {
    let db = Fixture::new()?;
    let store = db.open()?;
    let scope = home();
    let task = &plan(&store, &scope, 1)?[0];
    let row = ready(&store, &prepare(&store, task, "old")?, "w", "original")?;
    let original = store.take_for_test(&scope, &row, &attempt("old", 0)?)?;
    let changed = store.change_router_task(
        &scope,
        &task.task_id,
        task.row_rev,
        RouterTaskChange::Edit {
            title: task.title.clone(),
            acceptance: "V2".into(),
            position: task.position,
            depends_on: Vec::new(),
        },
    )?;
    assert!(
        store
            .finish_for_test(&scope, &original, AssignmentOutcome::Verified)
            .is_err()
    );
    let replacement = prepare(&store, &changed, "new")?;
    assert!(
        store
            .reserve_assignment(&scope, &replacement, "w", 2)
            .is_err()
    );
    let old = store.assignment(&scope, &original.assignment_id)?;
    assert_eq!(old.phase, AssignmentPhase::Cancelled);
    let mut forged = old.clone();
    forged.attempt_id = Some("other".into());
    assert!(store.account_superseded_attempt(&scope, &forged).is_err());
    store.account_superseded_attempt(&scope, &old)?;
    assert!(
        !store
            .assignment_progress(&scope, &changed)?
            .required_verified
    );
    let next = store.reserve_assignment(&scope, &replacement, "w", 2)?;
    assert_eq!(next.contract_rev, Some(2));
    Ok(())
}
