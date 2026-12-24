//! Parent settlement at interleaved provider and journal boundaries.
use super::{
    ChildWorkState, Fixture, MockReply, WAIT, ask_once, child_reply, is_child,
    task, verified, wait_until,
};
use flowy_agent_core::{AcceptanceQueue, InvocationTelemetryKind};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn failed_sibling_cannot_finish_or_contaminate_a_live_worker() {
    let run = Fixture::start(2, 1024, |req, gate| {
        if !is_child(req) {
            return ask_once(req, json!([task(1), task(2)]));
        }
        if let Some(section) = &req.last_tool_result {
            if section.contains("red-1-2") {
                gate.enter_and_wait("failed");
                return MockReply::HttpStatus(503, "private-failure".into());
            }
            gate.enter_and_wait("verified");
        }
        child_reply(req)
    });
    let router = run.submit(1, 1, 2);
    run.gate.wait_for_arrivals(2, WAIT);
    let worker = run.worker(&router);
    run.gate.release("failed");
    wait_until(
        WAIT,
        || run.handle.work_read_delegation_stats().0 == 1,
        "failed sibling released independently",
    );
    assert!(run.handle.active_claimed_session_ids().contains(&worker));
    assert_eq!(run.handle.work_pool().active_slot_count(), 1);
    run.gate.release("verified");
    run.settled(&router, ChildWorkState::Completed);
    let results = run.results(&router);
    verified(&results[0], 1);
    assert_eq!(results[1]["source"], 2);
    assert_eq!(results[1]["status"], "unavailable");
    assert!(results[1]["evidence"].is_null());
    assert_eq!(run.child_posts().len(), 4);
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 4, 4));
    wait_until(
        WAIT,
        || {
            run.handle.active_claim_count() == 0
                && run.handle.work_pool().active_slot_count() == 0
        },
        "worker released",
    );
}

fn metered_delegate() -> MockReply {
    MockReply::MeteredToolCalls(
        vec![(
            "op".into(),
            "delegate_read".into(),
            json!({"tasks":[task(1)]}),
        )],
        37,
        11,
    )
}

fn assert_single_usage(handle: &crate::AgentHandle, worker: &str) {
    let usage: Vec<_> = handle
        .session_telemetry_records(worker)
        .into_iter()
        .filter(|r| r.kind == InvocationTelemetryKind::LlmCall && !r.is_sidecar)
        .filter(|r| r.input_tokens.is_some() || r.output_tokens.is_some())
        .map(|r| (r.input_tokens, r.output_tokens))
        .collect();
    assert_eq!(usage, [(Some(37), Some(11))]);
}

#[test]
fn cancel_after_worker_retry_preserves_one_reported_usage() {
    cancel_retry(false);
    cancel_retry(true);
}

fn cancel_retry(usage_received: bool) {
    let attempts = AtomicUsize::new(0);
    let run = Fixture::start(1, 1024, move |req, gate| {
        if !is_child(req) && req.last_tool_result.is_some() {
            gate.enter_and_wait("worker-followup");
            return MockReply::HttpStatus(503, "late".into());
        }
        if req.last_user.contains("worker-check-1")
            && req.last_tool_result.is_none()
        {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return MockReply::HttpStatus(
                    503,
                    "service unavailable".into(),
                );
            }
            if !usage_received {
                gate.enter_and_wait("retry-pending");
            }
            return MockReply::MeteredToolCalls(
                vec![(
                    "op".into(),
                    "read_file".into(),
                    json!({"path":"source-1-1.txt"}),
                )],
                37,
                11,
            );
        }
        MockReply::Text("已核对。".into())
    });
    run.handle.set_accepted_release_base_ms_for_test(50);
    let router = run.submit(1, 1, 1);
    let pending = if usage_received {
        "worker-followup"
    } else {
        "retry-pending"
    };
    run.gate.wait_for_key(pending, WAIT);
    let worker = run.worker(&router);
    run.handle.cancel_work(&router, &worker).unwrap();
    run.settled(&router, ChildWorkState::Stopped);
    run.gate.release(pending);
    wait_until(
        WAIT,
        || {
            run.handle.active_claim_count() == 0
                && run.handle.work_pool().active_slot_count() == 0
        },
        "retry released",
    );
    let requests = run.server.recorded();
    let starts: Vec<_> = requests
        .iter()
        .filter(|req| {
            !super::is_router_req(req)
                && !is_child(req)
                && req.last_user.contains("worker-check-1")
                && req.last_tool_result.is_none()
        })
        .collect();
    assert_eq!(starts.len(), 2);
    assert!(super::has_tool(starts[0], "delegate_read"));
    assert!(!super::has_tool(starts[1], "delegate_read"));
    assert!(super::has_tool(starts[1], "read_file"));
    assert!(run.child_posts().is_empty());
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 0, 0));
    let queue = AcceptanceQueue::new(run.root.to_path_buf());
    let receipts = queue.all().unwrap();
    let work = receipts
        .iter()
        .find(|r| r.target_session_id.as_deref() == Some(worker.as_str()))
        .unwrap();
    assert_eq!(work.attempts, 2);
    assert!(work.cancelled);
    if usage_received {
        assert_single_usage(&run.handle, &worker);
    } else {
        assert!(
            run.handle
                .session_telemetry_records(&worker)
                .iter()
                .filter(|r| !r.is_sidecar)
                .all(|r| r.input_tokens.is_none() && r.output_tokens.is_none())
        );
    }
}

fn seed_renewal(queue: &AcceptanceQueue, marker: &str) {
    let id = queue.accept(None, marker, 100).unwrap().id;
    assert!(queue.take(&id, "lease", 101, 100).unwrap().is_some());
    assert!(queue.renew_lease(&id, "lease", 102, 100).unwrap());
    assert!(queue.complete(&id, "lease", 103).unwrap());
}

#[test]
fn compact_reopen_and_replay_completed_worker_has_zero_usage_delta() {
    let run = Fixture::start(1, 1024, |req, _| {
        if is_child(req) {
            return child_reply(req);
        }
        if req.last_user.contains("worker-check-1")
            && req.last_tool_result.is_none()
        {
            return metered_delegate();
        }
        MockReply::Text("已核对。".into())
    });
    let router = run.submit(1, 1, 1);
    run.settled(&router, ChildWorkState::Completed);
    let worker = run.worker(&router);
    verified(&run.results(&router)[0], 1);
    assert_single_usage(&run.handle, &worker);
    let config = run.handle.current_config();
    drop(run.handle);
    let queue = AcceptanceQueue::new(run.root.to_path_buf());
    let receipt = queue
        .all()
        .unwrap()
        .into_iter()
        .find(|r| {
            r.target_session_id.as_deref() == Some(worker.as_str())
                && r.completed_at_ms.is_some()
        })
        .unwrap();
    let attempt = receipt.last_attempt_id.unwrap();
    seed_renewal(&queue, "compact-me");
    let db = crate::handle::open_existing_test_runtime_db(&run.root);
    db.execute_batch("VACUUM").unwrap();
    drop(db);
    drop(queue);
    let reopened =
        crate::AgentHandle::with_config(run.root.to_path_buf(), config);
    reopened.select_session(&router).unwrap();
    let queue = AcceptanceQueue::new(run.root.to_path_buf());
    let db = crate::handle::open_existing_test_runtime_db(&run.root);
    let before = queue.all().unwrap();
    let version = || {
        db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let original_version = version();
    let at = receipt.completed_at_ms.unwrap() + 1;
    assert_eq!(
        reopened.receipt_state(&receipt.id),
        Some(flowy_agent_core::ReceiptState::Completed)
    );
    assert!(
        !queue
            .complete_reconciled(&receipt.id, &attempt, at)
            .unwrap()
    );
    assert!(!queue.complete(&receipt.id, &attempt, at).unwrap());
    assert!(
        queue
            .take(&receipt.id, "duplicate", at, 100)
            .unwrap()
            .is_none()
    );
    assert_eq!(queue.all().unwrap(), before);
    assert_eq!(version(), original_version);
    assert_single_usage(&reopened, &worker);
    assert_eq!(run.wire.children.lock().unwrap().len(), 2);
}

fn read_marker(db: &rusqlite::Connection) -> String {
    db.query_row("SELECT body FROM receipt_snapshots", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn parallel_compaction_keeps_open_readers_and_roots_isolated() {
    let roots = [
        super::temp_dir("read-compact"),
        super::temp_dir("read-compact"),
    ];
    assert_ne!(roots[0].0, roots[1].0);
    let inputs: Vec<_> = roots
        .iter()
        .enumerate()
        .map(|(n, root)| {
            let queue = AcceptanceQueue::new(root.to_path_buf());
            let marker = format!("isolated-{n}");
            seed_renewal(&queue, &marker);
            let writer = crate::handle::open_existing_test_runtime_db(root);
            writer.execute_batch("CREATE TABLE compact_probe AS SELECT zeroblob(262144); DROP TABLE compact_probe;").unwrap();
            let reader = crate::handle::open_existing_test_runtime_db(root);
            reader.execute_batch("BEGIN").unwrap();
            let before=read_marker(&reader);
            (root, writer, marker, reader, before)
        })
        .collect();
    let ready = std::sync::Barrier::new(inputs.len());
    std::thread::scope(|scope| {
        for (root, writer, marker, reader, before) in inputs {
            let ready = &ready;
            scope.spawn(move || {
                ready.wait();
                let pages = || {
                    writer
                        .query_row("PRAGMA page_count", [], |row| {
                            row.get::<_, i64>(0)
                        })
                        .unwrap()
                };
                let original_pages = pages();
                writer.execute_batch("VACUUM").unwrap();
                assert_eq!(read_marker(&reader), before);
                assert!(pages() < original_pages);
                reader.execute_batch("COMMIT").unwrap();
                let recovered =
                    AcceptanceQueue::new(root.to_path_buf()).all().unwrap();
                assert_eq!(recovered.len(), 1);
                assert_eq!(recovered[0].text, marker);
                assert_eq!(recovered[0].completed_at_ms, Some(103));
            });
        }
    });
}
