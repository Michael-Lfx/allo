//! Reuse and replacement change the binding even when the brief is identical.
use super::*;
use flowy_agent_store::AssignmentOutcome;

fn finish(
    p: &Plan,
    assignment: &RouterAssignment,
    count: usize,
) -> RouterAssignment {
    let store = p.store();
    p.host.set_autonomous_drain(true);
    p.host.inner.kick_autonomous_drain();
    wait_until(
        TIMEOUT,
        || {
            store
                .assignment(&p.scope, &assignment.assignment_id)
                .is_ok_and(|row| {
                    row.outcome == Some(AssignmentOutcome::Verified)
                })
                && !p.host.has_active_claim()
        },
        "exact submission settled",
    );
    p.host.set_autonomous_drain(false);
    assert_eq!(posts(&p.server), count);
    let row = store
        .assignment(&p.scope, &assignment.assignment_id)
        .unwrap();
    assert!(row.attempt_id.is_some() && row.submission_id.is_some());
    let receipt = AcceptanceQueue::new(p.dir.to_path_buf())
        .find_assignment(row.assignment_id.as_str())
        .unwrap()
        .unwrap();
    assert!(receipt.completed_at_ms.is_some());
    assert_eq!(receipt.last_attempt_id, row.attempt_id);
    assert_eq!(receipt.submission_id, row.submission_id);
    row
}

#[test]
fn repeated_brief_reuses_then_replaces_worker_without_replaying_the_old_assignment()
 {
    let p = Plan::new();
    let first = finish(&p, &p.dispatch().unwrap(), 1);
    let first_history = p
        .host
        .router_assignment_history(&p.root, &first.assignment_id)
        .unwrap();
    assert_eq!(first_history.len(), 1);
    let mut previous = first.clone();
    for (key, reuse, count) in [("reuse", true, 2), ("replace", false, 3)] {
        let role = RouterTaskRole {
            operation_key: key.to_owned(),
            target_work_id: if reuse {
                previous.work_id.clone()
            } else {
                None
            },
            ..p.role.clone()
        };
        let declare = || {
            p.host
                .replace_router_assignment(&p.root, &p.grant, &previous, &role)
                .unwrap()
        };
        let next = declare();
        assert_eq!(declare(), next);
        assert_eq!(next.replaces_id.as_ref(), Some(&previous.assignment_id));
        let dispatch = || {
            p.host
                .dispatch_router_assignment(
                    &p.root,
                    &p.grant,
                    &next.assignment_id,
                    &role,
                )
                .unwrap()
        };
        let scheduled = dispatch();
        assert_eq!(scheduled, dispatch());
        assert_ne!(scheduled.receipt_id, previous.receipt_id);
        assert_eq!(scheduled.work_id == previous.work_id, reuse);
        if reuse {
            assert_eq!(
                scheduled.contract_rev,
                previous.contract_rev.map(|rev| rev + 1)
            );
        }
        let completed = finish(&p, &scheduled, count);
        assert_ne!(completed.submission_id, previous.submission_id);
        assert_ne!(completed.attempt_id, previous.attempt_id);
        assert_eq!(dispatch(), completed);
        assert_eq!(p.dispatch().unwrap().phase, AssignmentPhase::Superseded);
        assert_eq!(
            p.host
                .router_assignments(&p.root, std::slice::from_ref(&p.task))
                .unwrap()
                .as_slice(),
            std::slice::from_ref(&completed)
        );
        previous = completed;
    }
    let p = p.restart();
    assert_eq!(
        p.host
            .router_assignment_history(&p.root, &first.assignment_id)
            .unwrap(),
        first_history
    );
    let latest = p
        .host
        .router_assignment_history(&p.root, &previous.assignment_id)
        .unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(
        Some(&latest[0].submission_id),
        previous.submission_id.as_ref()
    );
    assert_ne!(latest, first_history);
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(posts(&p.server), 3);
}
