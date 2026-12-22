//! Force both bounded indexes to evict a real plan dispatch. The other
//! receipts are journal traffic and do not stand for additional model calls.
use super::*;
use flowy_agent_core::{DispatchOrigin, DispatchRecord};

#[test]
fn assignment_proof_survives_dispatch_and_journal_eviction() {
    eviction(false);
}

#[test]
fn assignment_recovers_failed_settlement_after_eviction_and_restart() {
    eviction(true);
}

fn eviction(interrupt: bool) {
    let p = Plan::new();
    let first = p.dispatch().unwrap();
    let db = interrupt.then(|| interrupt_settlement(&p));
    p.host.set_autonomous_drain(true);
    wait_until(
        TIMEOUT,
        || {
            let receipt = p.receipt();
            receipt.completed_at_ms.is_some()
                && (interrupt || receipt.assignment_acknowledged)
                && !p.host.has_active_claim()
        },
        "durable first result",
    );
    p.host.set_autonomous_drain(false);
    let submitted = p.read();
    assert_eq!(submitted.outcome.is_none(), interrupt);
    assert_eq!(p.receipt().assignment_acknowledged, !interrupt);
    let history = p
        .host
        .router_assignment_history(&p.root, &first.assignment_id)
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(
        Some(&history[0].submission_id),
        submitted.submission_id.as_ref()
    );
    assert_eq!(Some(&history[0].attempt_id), submitted.attempt_id.as_ref());
    assert!(history[0].has_terminal_outcome);
    let last = p.receipt();
    let worker = first.work_id.as_deref().unwrap();
    let queue = AcceptanceQueue::new(p.dir.to_path_buf());
    let engine = lock(&p.host.inner.engine).clone().unwrap();
    let time = last.completed_at_ms.unwrap();
    assert!(
        engine
            .session(&p.root)
            .unwrap()
            .dispatch_requests
            .contains_key(first.assignment_id.as_str())
    );
    for i in 1..=201u64 {
        let at = time + i * 10;
        let request = format!("background-{i}");
        let identity = format!("req:{request}");
        let fp = format!("payload-{i}");
        let origin = DispatchOrigin {
            router_session_id: Some(p.root.clone()),
            origin_message_id: Some(p.grant.clone()),
            dispatch_identity: Some(identity.clone()),
            dispatch_fingerprint: Some(fp.clone()),
            ..Default::default()
        };
        let receipt = queue
            .accept_strict_with_origin(
                worker,
                "ordinary traffic",
                Some(&request),
                origin,
                at,
            )
            .unwrap();
        if i <= 128 {
            engine
                .record_dispatch_request(
                    &p.root,
                    DispatchRecord {
                        request_id: request,
                        fingerprint: fp,
                        worker_id: worker.to_owned(),
                        receipt_id: receipt.id.clone(),
                        origin_message_id: Some(p.grant.clone()),
                        dispatch_identity: Some(identity),
                        created_at_ms: at,
                    },
                )
                .unwrap();
        }
        let attempt = format!("ordinary-attempt-{i}");
        assert!(
            queue
                .take(&receipt.id, &attempt, at + 1, 1000)
                .unwrap()
                .is_some()
        );
        assert!(
            queue
                .bind(
                    &receipt.id,
                    &attempt,
                    worker,
                    &format!("ordinary-submit-{i}"),
                    at + 2
                )
                .unwrap()
        );
        assert!(queue.complete(&receipt.id, &attempt, at + 3).unwrap());
        if i == 128 {
            let root = engine.session(&p.root).unwrap();
            assert_eq!(root.dispatch_requests.len(), 128);
            assert!(
                !root
                    .dispatch_requests
                    .contains_key(first.assignment_id.as_str())
            );
            assert!(queue.get(&last.id).unwrap().is_some());
        }
    }
    let _ = queue.compact_with_thresholds(1, 1).unwrap();
    assert_eq!(queue.get(&last.id).unwrap().is_some(), interrupt);
    if let Some(db) = &db {
        db.execute_batch("DROP TRIGGER cut_settlement").unwrap();
    }
    drop(db);
    drop(engine);
    let p = p.restart();
    if interrupt {
        p.host.set_autonomous_drain(true);
        wait_until(
            TIMEOUT,
            || p.read().outcome.is_some(),
            "recover settlement",
        );
        p.host.set_autonomous_drain(false);
        assert_eq!(
            p.read().outcome,
            Some(flowy_agent_store::AssignmentOutcome::Verified)
        );
        assert_eq!(p.read().attempt_id, submitted.attempt_id);
        assert_eq!(p.read().submission_id, submitted.submission_id);
        assert_eq!(p.dispatch().unwrap(), p.read());
        assert_eq!(posts(&p.server), 1);
        return;
    }
    assert!(queue.get(&last.id).unwrap().is_none());
    assert_eq!(
        p.host
            .router_assignment_history(&p.root, &first.assignment_id)
            .unwrap(),
        history
    );
    assert_eq!(p.dispatch().unwrap(), submitted);
    assert_eq!(p.read(), submitted);
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(posts(&p.server), 1);
}
