//! Host interruption points with a real durable journal and a bounded SQL queue.
use super::*;
use flowy_agent_store::DEFAULT_MAX_QUEUED_WORK;

#[test]
fn assignment_cannot_reuse_idle_worker_from_another_project_on_same_router() {
    let p = Plan::new();
    let a = project(&p.dir.join("a/same"));
    let b = project(&p.dir.join("b/same"));
    let prepare = |n, space: &AgentWorkspace, role: &RouterTaskRole| {
        let grant = admit(&p.host, &p.root, n, Some(space));
        let task = p
            .host
            .save_router_tasks(&p.root, &grant, None, &[draft("review")])
            .unwrap()
            .remove(0);
        let row = p
            .host
            .prepare_router_assignments(
                &p.root,
                &grant,
                &task.task_id,
                task.goal_rev,
                std::slice::from_ref(role),
            )
            .unwrap()
            .remove(0);
        (grant, row)
    };
    let (grant, first) = prepare(401, &b, &p.role);
    let bound = p
        .host
        .dispatch_router_assignment(
            &p.root,
            &grant,
            &first.assignment_id,
            &p.role,
        )
        .unwrap();
    let queue = AcceptanceQueue::new(p.dir.to_path_buf());
    p.host.set_autonomous_drain(true);
    wait_until(
        TIMEOUT,
        || {
            queue
                .get(bound.receipt_id.as_deref().unwrap())
                .unwrap()
                .is_some_and(|receipt| receipt.completed_at_ms.is_some())
                && !p.host.has_active_claim()
        },
        "project B worker completed",
    );
    p.host.set_autonomous_drain(false);
    let role = RouterTaskRole {
        operation_key: "different-project".into(),
        target_work_id: Some(bound.work_id.unwrap()),
        ..p.role.clone()
    };
    let (grant, row) = prepare(402, &a, &role);
    let before = activity(&p.host, &p.root, &p.server);
    assert_eq!(
        p.host
            .dispatch_router_assignment(
                &p.root,
                &grant,
                &row.assignment_id,
                &role,
            )
            .unwrap_err(),
        "WORK_SCOPE_DENIED"
    );
    assert_eq!(activity(&p.host, &p.root, &p.server), before);
    assert!(
        queue
            .find_assignment(row.assignment_id.as_str())
            .unwrap()
            .is_none()
    );
    assert_eq!(posts(&p.server), 1);
}

#[test]
fn interrupted_reservation_never_guesses_a_missing_receipt() {
    let p = Plan::new();
    p.host
        .set_before_worker_strict_enqueue_hook(Some(Arc::new(|_, _| {
            Err("CUT_BEFORE_ACCEPT")
        })));
    assert_eq!(p.dispatch().unwrap_err(), "CUT_BEFORE_ACCEPT");
    p.host.set_before_worker_strict_enqueue_hook(None);
    let row = p.read();
    assert_eq!(row.phase, AssignmentPhase::Reserved);
    assert!(row.receipt_id.is_none());
    let p = p.restart();
    assert!(p.dispatch().is_err());
    assert_eq!(row, p.read());
    assert_eq!(posts(&p.server), 0);
    assert_eq!(p.store().pending_work_count().unwrap(), 0);
    assert_eq!(
        AcceptanceQueue::new(p.dir.to_path_buf())
            .all()
            .unwrap()
            .len(),
        0
    );
    let mut next = p.role.clone();
    next.operation_key = "explicit replacement".into();
    let replacement = p
        .host
        .replace_router_assignment(&p.root, &p.grant, &row, &next)
        .unwrap();
    assert_eq!(replacement.replaces_id.as_ref(), Some(&row.assignment_id));
    assert_eq!(
        p.host
            .replace_router_assignment(&p.root, &p.grant, &row, &next)
            .unwrap(),
        replacement
    );
    let active = p
        .host
        .dispatch_router_assignment(
            &p.root,
            &p.grant,
            &replacement.assignment_id,
            &next,
        )
        .unwrap();
    assert!(active.ready);
    assert_eq!(p.store().pending_work_count().unwrap(), 1);
    assert_ne!(active.work_id, row.work_id);
}

#[test]
fn accepted_without_binding_waits_for_exact_recovery_after_capacity_returns() {
    let p = Plan::new();
    let runtime = p.host.inner.clone();
    p.host.set_before_worker_strict_enqueue_hook(Some(Arc::new(
        move |_, _| {
            for i in 0..DEFAULT_MAX_QUEUED_WORK {
                runtime
                    .state
                    .work_pool
                    .enqueue_task(
                        &format!("occupant-{i}"),
                        "ordinary",
                        None,
                        "{}".into(),
                    )
                    .unwrap();
            }
            Ok(())
        },
    )));
    assert_eq!(p.dispatch().unwrap_err(), "WORK_QUEUE_FULL");
    p.host.set_before_worker_strict_enqueue_hook(None);
    let reserved = p.read();
    assert_eq!(reserved.phase, AssignmentPhase::Reserved);
    let receipt = p.receipt();
    let tid = TaskId::new(&receipt.id).unwrap();
    assert_eq!(reserved.work_id, receipt.session_hint);
    assert!(reserved.receipt_id.is_none());
    assert!(p.store().get_work_item(&tid).unwrap().is_none());
    p.host.set_autonomous_drain(true);
    for _ in 0..4 {
        p.host.inner.kick_autonomous_drain();
        assert!(p.host.run_accepted_once().unwrap().is_none());
    }
    p.host.set_autonomous_drain(false);
    assert_eq!(p.receipt(), receipt);
    assert_eq!(receipt.attempts, 0);
    assert_eq!(posts(&p.server), 0);
    let occupants: Vec<String> = (0..DEFAULT_MAX_QUEUED_WORK)
        .map(|i| format!("occupant-{i}"))
        .collect();
    p.host
        .inner
        .state
        .work_pool
        .cancel_tasks(occupants.iter().map(String::as_str))
        .unwrap();
    for id in &occupants {
        assert_eq!(
            p.host.inner.state.work_pool.task_status_for_test(id),
            Some(WorkQueueStatus::Cancelled)
        );
    }
    let p = p.restart();
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(p.read(), reserved);
    assert_eq!(p.receipt(), receipt);
    let active = p.dispatch().unwrap();
    assert_eq!(active.receipt_id.as_ref(), Some(&receipt.id));
    assert_eq!(active.work_id, reserved.work_id);
    assert_eq!(active.phase, AssignmentPhase::Bound);
    assert_eq!(p.dispatch().unwrap(), active);
    assert_eq!(p.store().pending_work_count().unwrap(), 1);
    assert_eq!(p.store().list_task_scopes_for_task(&tid).unwrap().len(), 1);
    assert_eq!(posts(&p.server), 0);
}

#[test]
fn edits_and_revocations_in_the_reserved_window_cannot_be_published() {
    for revoke in [false, true] {
        let p = Plan::new();
        let store = p.store();
        let scope = p.scope.clone();
        let task = p.task.clone();
        let id = p.row.assignment_id.clone();
        p.host.set_before_worker_strict_enqueue_hook(Some(Arc::new(
            move |_, _| {
                let reserved = store.assignment(&scope, &id).unwrap();
                assert_eq!(reserved.phase, AssignmentPhase::Reserved);
                if revoke {
                    store.cancel_assignment(&scope, &reserved).unwrap();
                } else {
                    store
                        .change_router_task(
                            &scope,
                            &task.task_id,
                            task.row_rev,
                            RouterTaskChange::Edit {
                                title: task.title.clone(),
                                acceptance: "new criteria".into(),
                                position: task.position,
                                depends_on: Vec::new(),
                            },
                        )
                        .unwrap();
                }
                Ok(())
            },
        )));
        assert!(p.dispatch().is_err());
        p.host.set_before_worker_strict_enqueue_hook(None);
        let p = p.restart();
        p.host.set_autonomous_drain(true);
        assert!(p.host.run_accepted_once().unwrap().is_none());
        let row = p.read();
        assert_eq!(row.phase, AssignmentPhase::Cancelled);
        assert!(
            !row.ready && row.receipt_id.is_none() && row.attempt_id.is_none()
        );
        assert_eq!(p.store().pending_work_count().unwrap(), 0);
        assert_eq!(posts(&p.server), 0);
        for receipt in AcceptanceQueue::new(p.dir.to_path_buf()).all().unwrap()
        {
            assert_eq!(receipt.attempts, 0);
        }
    }
}
