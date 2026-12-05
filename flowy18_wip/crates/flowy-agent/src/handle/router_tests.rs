//! White-box Router / Worker unit tests that exercise crate-internal state
//! or `#[cfg(test)]` fault-injection hooks (`handle.inner`, `super::router::*`,
//! `super::work_events::*`, `crate::index::*`).
//!
//! Pure public-API black-box integration tests live in `crates/flowy-agent/tests/router_*.rs`.

#[path = "../../tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{
    FactEntry, FactStatus, MessageSource, ObjectVerifyState, PendingCard,
    RequiredDeliverable, SessionRole, TrackedObject, TrackedObjectKind,
    WorkAccessMode, WorkContract,
};
use serde_json::{Value, json};

use super::*;

// =========================================================================
// Test 2: P1-1 Router excluded from `in_flight_work_count()` across all 3 sources.
// =========================================================================
#[test]
fn max_slots_1_worker_starts_before_router_finishes_first_reply() {
    let root = temp_dir("slot1-router-excl");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, g| {
            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "slot1-worker", "request_id": "req-s1"}),
                    )]);
                }
                // Hold Router's post-tool reply open so Router stays busy in live + engine!
                g.enter_and_wait("router-still-replying");
                return MockReply::Text("router-finished".into());
            }
            if req.last_user.contains("slot1-worker") {
                g.record_arrival("worker-started-while-router-busy");
                return MockReply::Text("worker-done".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_max_concurrent_works_for_test(1);
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 2001, "start slot1 task")
        .unwrap();
    gate.wait_for_key("router-still-replying", Duration::from_secs(5));
    // Worker MUST start while Router is STILL running (max_concurrent_works = 1)!
    gate.wait_for_key(
        "worker-started-while-router-busy",
        Duration::from_secs(5),
    );
    assert!(
        handle.session_status(&router_id).is_busy(),
        "router must still be busy when worker starts"
    );

    gate.release_all();
    wait_idle(&handle, &router_id, "router settled");
}

#[test]
fn review_attention_blocks_existing_worker_continuation_and_revision() {
    let root = temp_dir("attention-continuation");
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text("finished".into())),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    let dispatch = super::router::DispatchWorkRequest {
        brief: "first task".into(),
        requested_mode: Some(WorkAccessMode::ReadOnly),
        target_work_id: None,
        target_object_ids: Vec::new(),
        expected_files: Vec::new(),
        request_id: None,
        call_id: None,
        caller_submission_id: None,
        completes_request: true,
        dependency: None,
        ..Default::default()
    };
    let first = handle
        .inner
        .dispatch_work_from_router(&router_id, dispatch.clone())
        .unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let now = now_ms();
    queue
        .take(&first.receipt_id, "first-attempt", now, 60_000)
        .unwrap()
        .unwrap();
    let already_waiting = queue
        .accept_strict(&first.work_id, "already accepted follow-up", None, now)
        .unwrap();
    queue
        .bury_needs_verification(&first.receipt_id, "outcome unknown", now)
        .unwrap();
    let mut followup = dispatch;
    followup.brief = "continue task".into();
    followup.target_work_id = Some(first.work_id.clone());
    assert_eq!(
        handle
            .inner
            .dispatch_work_from_router(&router_id, followup)
            .err(),
        Some("notice.retry_needs_verification")
    );
    assert_eq!(
        handle
            .revise_work(&router_id, &first.work_id, "change task", "revision")
            .err(),
        Some("notice.retry_needs_verification")
    );
    assert_eq!(queue.all().unwrap().len(), 2);
    assert!(handle.can_run_turns());
    assert!(handle.run_accepted_once().unwrap().is_none());
    assert_eq!(queue.get(&already_waiting.id).unwrap().unwrap().attempts, 0);
    let journal = AcceptanceQueue::path(&root);
    std::fs::rename(&journal, journal.with_extension("backup")).unwrap();
    std::fs::create_dir(&journal).unwrap();
    assert_eq!(
        handle
            .revise_work(
                &router_id,
                &first.work_id,
                "storage unavailable",
                "read-error"
            )
            .err(),
        Some("notice.session_storage_failed")
    );
}

#[test]
fn read_only_dispatch_with_deliverables_is_rejected_before_queueing() {
    let root = temp_dir("read-only-deliverable-conflict");
    let handle = AgentHandle::new(root.to_path_buf());
    let router_id = handle.create_router_session().unwrap();

    let new_worker = super::router::DispatchWorkRequest {
        brief: "write report.md".into(),
        requested_mode: Some(WorkAccessMode::ReadOnly),
        target_work_id: None,
        target_object_ids: Vec::new(),
        expected_files: vec!["report.md".into()],
        request_id: Some("ro-deliverable-new".into()),
        call_id: None,
        caller_submission_id: None,
        completes_request: true,
        dependency: None,
        ..Default::default()
    };
    let err = handle
        .inner
        .dispatch_work_from_router(&router_id, new_worker)
        .unwrap_err();
    assert!(err.contains("READ_ONLY_WORKER_CANNOT_DELIVER_FILES"));
    assert!(err.contains("read_write"));
    assert_eq!(handle.child_works(&router_id).len(), 0);

    let ro = handle
        .inner
        .dispatch_work_from_router(
            &router_id,
            super::router::DispatchWorkRequest {
                brief: "search only".into(),
                requested_mode: Some(WorkAccessMode::ReadOnly),
                target_work_id: None,
                target_object_ids: Vec::new(),
                expected_files: Vec::new(),
                request_id: Some("ro-search".into()),
                call_id: None,
                caller_submission_id: None,
                completes_request: true,
                dependency: None,
                ..Default::default()
            },
        )
        .unwrap();
    let err = handle
        .inner
        .dispatch_work_from_router(
            &router_id,
            super::router::DispatchWorkRequest {
                brief: "write report.md".into(),
                requested_mode: None,
                target_work_id: Some(ro.work_id),
                target_object_ids: Vec::new(),
                expected_files: Vec::new(),
                request_id: Some("ro-deliverable-reuse".into()),
                call_id: None,
                caller_submission_id: None,
                completes_request: true,
                dependency: None,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(err.contains("READ_ONLY_WORKER_CANNOT_DELIVER_FILES"));
    assert!(err.contains("new read_write task"));
}

#[test]
fn round2_review_dependency_rebind_stops_when_a_write_may_have_applied() {
    let root = temp_dir("dependency-rebind-effect");
    let handle = AgentHandle::new(root.to_path_buf());
    let worker = handle.create_home_session().unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let now = now_ms();
    let receipt = queue
        .accept_strict(&worker, "dependent write", None, now)
        .unwrap();
    let attempt = "dependency-attempt";
    let submission = "dependency-submission";
    queue
        .take(&receipt.id, attempt, now, 60_000)
        .unwrap()
        .unwrap();
    queue
        .bind(&receipt.id, attempt, &worker, submission, now)
        .unwrap();
    let hook =
        super::guards::build_pre_tool_hook(super::guards::PreToolHookSpec {
            session_id: worker.clone(),
            submission_id: Some(submission.into()),
            claim: Some((receipt.id.clone(), attempt.into())),
            expected_task_version: None,
            dependency_context: None,
            staging_output: None,
            cwd: root.to_path_buf(),
            origin: flowy_agent_core::SessionOrigin::Home,
            state: Arc::clone(&handle.inner.state),
            registry: flowy_agent_core::ToolRegistry::new(),
            providers: Vec::new(),
            mounted_provenance: std::collections::HashMap::new(),
            process_nonce: "test-nonce".into(),
            force_reconfirm_tools: std::collections::BTreeSet::new(),
        });
    assert_eq!(
        hook(
            "record-write",
            "write_file",
            &json!({"path": "a.txt", "content": "once"})
        ),
        flowy_agent_core::PreToolDecision::Allow,
    );
    std::fs::write(root.0.join("a.txt"), "once").unwrap();
    lock(&handle.inner.state.active_claims).insert(
        receipt.id.clone(),
        AcceptedClaim {
            receipt_id: receipt.id.clone(),
            attempt_id: attempt.into(),
            session_id: worker.clone(),
            submission_id: submission.into(),
            attempts: 1,
            expected_task_version: None,
            expected_deliverables: Vec::new(),
            dependency_context: None,
            attribution: SubmissionAttribution::default(),
            structured_submission: None,
            heartbeat_cancel: CancelToken::new(),
        },
    );
    handle
        .inner
        .finish_accepted_if_owned(
            &worker,
            Some(submission),
            false,
            Some("DEPENDENCY_SUPERSEDED"),
        )
        .unwrap();
    drop(handle);
    let saved = queue.get(&receipt.id).unwrap().unwrap();
    assert!(saved.dead && saved.needs_verification);
    assert_eq!(saved.attempts, 1);
    assert!(
        queue
            .take(&receipt.id, "next-attempt", now_ms(), 60_000)
            .unwrap()
            .is_none()
    );
    let reopened = AgentHandle::new(root.to_path_buf());
    assert!(
        reopened
            .apply_card_action(CardAction::RetryDeadReceipt {
                receipt_id: receipt.id,
            })
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(root.0.join("a.txt")).unwrap(),
        "once"
    );
}

#[test]
fn round2_review_correction_receipt_is_linked_on_reopen_and_runs_once() {
    let root = temp_dir("correction-existing-receipt");
    let executions = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&executions);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if req.last_user == "revised brief" {
                count.fetch_add(1, Ordering::SeqCst);
            }
            MockReply::Text("finished".into())
        }),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router = handle.create_router_session().unwrap();
    let worker = "w-review-existing-correction";
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .insert_session(flowy_agent_core::SessionRecord {
            id: worker.into(),
            title: "revised worker".into(),
            titled: true,
            origin: flowy_agent_core::SessionOrigin::Home,
            role: SessionRole::Worker,
            root_session_id: Some(router.clone()),
            ..Default::default()
        })
        .unwrap();
    let request = "corr-explicit-review";
    let version = engine
        .register_work_correction(
            worker,
            request,
            "revised brief",
            None,
            "test-fingerprint",
            now_ms(),
        )
        .unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue
        .accept_strict_with_origin(
            worker,
            "revised brief",
            Some(request),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(router),
                dispatch_fingerprint: Some("test-fingerprint".into()),
                expected_task_version: Some(version),
                ..Default::default()
            },
            now_ms(),
        )
        .unwrap();
    drop(engine);
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(
        lock(&reopened.inner.engine)
            .as_ref()
            .unwrap()
            .session(worker)
            .unwrap()
            .revision_ledger[0]
            .receipt_id
            .as_deref(),
        Some(receipt.id.as_str()),
    );
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            queue
                .get(&receipt.id)
                .unwrap()
                .unwrap()
                .completed_at_ms
                .is_some()
        },
        "recovered correction executed",
    );
    drop(reopened);
    let _reopened_again =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(
        queue
            .all()
            .unwrap()
            .iter()
            .filter(|r| { r.session_hint.as_deref() == Some(worker) })
            .count(),
        1
    );
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

#[test]
fn round2_review_disambiguation_preserves_other_results_in_the_batch() {
    let root = temp_dir("mixed-choice-and-result-batch");
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text(String::new())),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router = handle.create_router_session().unwrap();
    let a = "submission-00000000000000000000000000000001";
    let b = "submission-00000000000000000000000000000002";
    let scout = "w-review-scout";
    let worker = "w-review-done";
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let mut record = engine.session(&router).unwrap();
    for (id, text) in [(a, "把 report.md 的日期改为十月"), (b, "查深圳天气")]
    {
        record.messages.push(flowy_agent_core::Message {
            id: id.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text(text)],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
    }
    engine.insert_session(record).unwrap();
    for (id, access_mode) in [
        (scout, WorkAccessMode::ReadOnly),
        (worker, WorkAccessMode::ReadWrite),
    ] {
        engine
            .insert_session(flowy_agent_core::SessionRecord {
                id: id.into(),
                role: SessionRole::Worker,
                access_mode,
                root_session_id: Some(router.clone()),
                ..Default::default()
            })
            .unwrap();
    }
    engine
        .record_target_candidates(
            scout,
            ["docs/report.md", "archive/report.md"]
                .into_iter()
                .map(|path| flowy_agent_core::WorkspaceTargetCandidate {
                    candidate_id: format!("file:{path}"),
                    rel_path: path.into(),
                    sha256: "a".repeat(64),
                    byte_len: 20,
                    modified_ms: 1,
                    origin_message_id: Some(a.into()),
                })
                .collect(),
        )
        .unwrap();
    let result_key = "sub:review-b";
    engine
        .record_question_result(
            &router,
            flowy_agent_core::QuestionResultRecord {
                result_key: result_key.into(),
                origin_message_id: Some(b.into()),
                worker_id: worker.into(),
                contract_revision: 1,
                body: "深圳天气已核实，20°C。".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let events = [(scout, a, None), (worker, b, Some(result_key))].map(
        |(id, origin, key)| work_events::WorkEvent {
            worker_id: id.into(),
            submission_id: None,
            contract_revision: Some(1),
            origin_message_id: Some(origin.into()),
            result_key: key.map(str::to_owned),
            kind: work_events::WorkEventKind::Completed,
            observed_at_ms: now_ms(),
        },
    );
    lock(&handle.inner.state.router_inboxes)
        .entry(router.clone())
        .or_default()
        .events
        .extend(events);
    handle.set_autonomous_drain(true);
    work_events::schedule_router_inbox_flush(&handle.inner, &router);
    wait_until(
        Duration::from_secs(5),
        || {
            let record = engine.session(&router).unwrap();
            record.pending_cards.len() == 1
                && record
                    .question_results
                    .iter()
                    .any(|r| r.result_key == result_key && r.delivered_to_chat)
        },
        "A's choice and B's delivered result coexist",
    );
    let record = engine.session(&router).unwrap();
    assert_eq!(
        record
            .card_origins
            .get(record.pending_cards[0].card_id())
            .map(String::as_str),
        Some(a)
    );
    assert_eq!(
        record
            .question_results
            .iter()
            .filter(|r| r.result_key == result_key)
            .count(),
        1
    );
}

#[test]
fn round2_review_prepared_delivery_cannot_bypass_revision_on_reopen() {
    use flowy_agent_core::DeliveryCommitter;

    let root = temp_dir("stale-prepared-dependency-reopen");
    let handle = AgentHandle::new(root.to_path_buf());
    let predecessor = "w-review-predecessor";
    let worker = "w-review-dependent";
    let submission = "submission-00000000000000000000000000000001";
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let store = handle.artifact_store().unwrap();
    let scope = flowy_agent_core::WorkDependencySpec {
        depends_on_work_id: predecessor.into(),
        mode: flowy_agent_core::DependencyMode::CurrentValid,
        pinned_version: None,
    };
    engine
        .insert_session(flowy_agent_core::SessionRecord {
            id: predecessor.into(),
            role: SessionRole::Worker,
            status: flowy_agent_core::TurnState::Completed,
            active_task_version: Some(1),
            ..Default::default()
        })
        .unwrap();
    engine
        .insert_session(flowy_agent_core::SessionRecord {
            id: worker.into(),
            role: SessionRole::Worker,
            origin: flowy_agent_core::SessionOrigin::Home,
            dependency: Some(scope.clone()),
            ..Default::default()
        })
        .unwrap();
    let output = root.0.join("out");
    std::fs::create_dir(&output).unwrap();
    std::fs::write(output.join("b.md"), "prepared against v1").unwrap();
    let art = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: output,
            relative_path: "b.md".into(),
            source_relative_path: "b.md".into(),
            conversation_import: false,
            session_id: worker.into(),
            submission_id: submission.into(),
            tool_call_id: "publish-review".into(),
            delivery_key: "result".into(),
            display_name: None,
            origin: flowy_agent_core::SessionOrigin::Home,
        })
        .unwrap();
    let committer = super::work::DependencyValidatingCommitter::new(
        store.clone(),
        Arc::clone(&engine),
        Arc::clone(&handle.inner.state),
        &super::work::DependencyContext {
            spec: scope,
            bound_version: 1,
            deliverables: Vec::new(),
            summary_excerpt: None,
        },
    );
    let prepared = flowy_agent_core::DeliveryCommit {
        session_id: worker.into(),
        submission_id: submission.into(),
        artifact_ids: vec![art.artifact_id.clone()],
        completed_successfully: true,
        committed_at_ms: now_ms(),
        origin: flowy_agent_core::SessionOrigin::Home,
        origin_title_snapshot: "dependent".into(),
        dependency: committer.dependency(),
    };
    engine.record_delivery_commit(&prepared).unwrap();
    let dispatch = lock(&handle.inner.state.dispatch);
    let (started_tx, started_rx) = std::sync::mpsc::sync_channel(0);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let runtime = &handle.inner.runtime;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            started_tx.send(()).unwrap();
            done_tx
                .send(runtime.block_on(committer.commit(&prepared)))
                .unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(80)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        engine
            .register_work_correction(
                predecessor,
                "review-v2",
                "correct A",
                None,
                "fp-v2",
                now_ms(),
            )
            .unwrap();
        drop(dispatch);
        let error = done_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert!(error.starts_with("DEPENDENCY_SUPERSEDED:"), "{error}");
    });
    assert!(!store.has_delivery_marker(worker, submission).unwrap());
    drop(handle);
    let reopened = AgentHandle::new(root.to_path_buf());
    assert!(
        !reopened
            .artifact_store()
            .unwrap()
            .committed_ids()
            .unwrap()
            .contains(&art.artifact_id)
    );
}

// =========================================================================
// Test 5: P1-2 Fault injection between worker create & enqueue + strict_target
// missing target termination (never spawns orphan Home session).
// =========================================================================
#[test]
fn fault_injection_delete_parent_between_worker_create_and_enqueue_terminates_strict_receipt()
 {
    let root = temp_dir("fault-strict-target");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _| {
            if is_router_req(req) && req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "c-1".into(),
                    "dispatch_work".into(),
                    json!({"brief": "will fail enqueue", "request_id": "req-fail-1"}),
                )]);
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    // Part A: Inject failure right between worker creation and accept_strict ->
    // dispatch rolls back the newly created empty worker AND removes its
    // freshly created Home workspace directory cleanly.
    let rolled_back_worker = Arc::new(Mutex::new(None::<String>));
    let rolled_back_c = Arc::clone(&rolled_back_worker);
    handle.set_before_worker_strict_enqueue_hook(Some(Arc::new(
        move |_router, worker| {
            *rolled_back_c.lock().unwrap() = Some(worker.to_owned());
            Err("INJECTED_ENQUEUE_FAILURE")
        },
    )));
    handle
        .submit_router_message(&router_id, 5001, "trigger fault")
        .unwrap();
    wait_idle(
        &handle,
        &router_id,
        "router finished after injected enqueue error",
    );
    handle.set_before_worker_strict_enqueue_hook(None);
    assert!(
        handle.child_works(&router_id).is_empty(),
        "failed strict enqueue must roll back freshly created worker"
    );
    let aborted_wid = rolled_back_worker
        .lock()
        .unwrap()
        .clone()
        .expect("fault hook observed rolled-back worker id");
    assert!(
        !root
            .join("sessions")
            .join("workspaces")
            .join(&aborted_wid)
            .exists(),
        "rollback must delete empty Home workspace directory for `{aborted_wid}`"
    );

    // Part B: Simulate a stale strict_target receipt pointing to a deleted worker
    // (e.g. parent + worker deleted concurrently or after crash).
    let before_sessions = handle.list_sessions().len();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let orphan_strict = queue
        .accept_strict(
            "w-deleted-ghost",
            "must never spawn orphan home",
            Some("req-ghost"),
            now_ms(),
        )
        .unwrap();
    assert!(orphan_strict.strict_target);

    let claimed = handle.run_accepted_once().expect("pump queue");
    assert!(
        claimed.is_none(),
        "strict receipt for missing worker must not be claimed or fallback-forked"
    );
    assert_eq!(
        handle.receipt_state(&orphan_strict.id),
        Some(ReceiptState::Cancelled),
        "strict receipt for missing target must transition to Cancelled"
    );
    assert_eq!(
        handle.list_sessions().len(),
        before_sessions,
        "strict receipt termination must create ZERO orphan Home sessions"
    );

    // Part C: Simulate an empty unqueued Worker left on disk from a hard crash ->
    // boot() deterministically cleans it up without creating orphan sessions.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .create_session_with_role(
            "w-crashed-empty".into(),
            now_ms(),
            SessionOrigin::Home,
            None,
            SessionRole::Worker,
            Some(router_id.clone()),
            WorkAccessMode::ReadWrite,
        )
        .unwrap();
    drop(engine);
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        reopened.child_works(&router_id).is_empty(),
        "boot() must reconcile and prune empty unqueued crashed worker"
    );
}

// =========================================================================
// Test 7: P1-2 Crash after first child deleted -> boot() finishes cascade
// cleanup of remaining child, parent Router, queued receipts, and artifacts.
// =========================================================================
#[test]
fn fault_injection_crash_after_first_child_deleted_finishes_cascade_cleanup_on_boot()
 {
    let root = temp_dir("fault-cascade-del");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _| {
            if is_router_req(req) && req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![
                    (
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "child-1", "request_id": "del-c1"}),
                    ),
                    (
                        "c-2".into(),
                        "dispatch_work".into(),
                        json!({"brief": "child-2", "request_id": "del-c2"}),
                    ),
                ]);
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 7001, "spawn two children")
        .unwrap();
    wait_idle(&handle, &router_id, "router spawned 2 children");
    let children = handle.child_works(&router_id);
    assert_eq!(children.len(), 2);
    let child_2_id = children[1].work_id.clone();

    // Commit a durable Library artifact on child #2 so we prove cascade recovery
    // also cleans up child artifacts.
    let store = handle.artifact_store().unwrap();
    let src_dir = root.join("child2-src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("note.txt"), b"child 2 deliverable").unwrap();
    let prepared = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: src_dir,
            relative_path: "note.txt".into(),
            source_relative_path: "note.txt".into(),
            conversation_import: false,
            session_id: child_2_id.clone(),
            submission_id: "submission-00000000000000000000000000000077".into(),
            tool_call_id: "tc-77".into(),
            delivery_key: "note.txt".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    let commit = DeliveryCommit {
        session_id: child_2_id,
        submission_id: "submission-00000000000000000000000000000077".into(),
        artifact_ids: vec![prepared.artifact_id],
        completed_successfully: true,
        committed_at_ms: now_ms(),
        origin: SessionOrigin::Home,
        origin_title_snapshot: "child 2".into(),
        dependency: None,
    };
    lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .record_delivery_commit(&commit)
        .unwrap();
    store.commit_prepared(&commit).unwrap();
    assert_eq!(handle.artifacts().unwrap().len(), 1);

    // Inject crash right after child #1 is removed from history.json!
    handle.set_after_first_child_deleted_hook(Some(Arc::new(
        |_parent, _first_child| Err("INJECTED_CRASH_AFTER_CHILD_1"),
    )));
    assert_eq!(
        handle.delete_session(&router_id),
        Err("INJECTED_CRASH_AFTER_CHILD_1")
    );
    // Simulate process crash right at the half-deleted point.
    drop(handle);

    // Reopen fresh handle -> boot() MUST roll forward cascade deletion!
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        reopened.list_sessions().is_empty(),
        "parent router must be deleted on boot recovery"
    );
    assert!(
        reopened.child_works(&router_id).is_empty(),
        "remaining child worker must be deleted on boot recovery"
    );
    assert!(
        reopened.artifacts().unwrap().is_empty(),
        "child worker committed artifacts must be cleaned up on boot recovery"
    );
    assert!(
        reopened.pending_acceptances().is_empty(),
        "queued worker receipts must be cancelled on cascade recovery"
    );
}

// =========================================================================
// Test 8: Cross-root isolation across two Routers (query, dispatch, object
// targeting, control, ask_user_choice, and card routing).
// =========================================================================
#[test]
fn two_routers_cross_root_query_dispatch_control_and_card_routing_all_rejected()
{
    let root = temp_dir("cross-root");
    let gate = PromptGate::new();
    let foreign_work_slot = Arc::new(Mutex::new(String::new()));
    let foreign_c = Arc::clone(&foreign_work_slot);
    let results_b = Arc::new(Mutex::new(Vec::<String>::new()));
    let results_b_c = Arc::clone(&results_b);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if let Some(tr) = &req.last_tool_result
                    && req.last_user.starts_with("attack-")
                {
                    results_b_c.lock().unwrap().push(tr.clone());
                }
                if req.last_user == "spawn-a" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "ca-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "work a", "request_id": "ra-1"}),
                    )]);
                }
                let foreign_wid = foreign_c.lock().unwrap().clone();
                if req.last_user == "attack-query"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-1".into(),
                        "query_work_status".into(),
                        json!({"work_id": foreign_wid}),
                    )]);
                }
                if req.last_user == "attack-dispatch-work"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-2".into(),
                        "dispatch_work".into(),
                        json!({"brief": "hijack", "target_work_id": foreign_wid}),
                    )]);
                }
                if req.last_user == "attack-dispatch-object"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-3".into(),
                        "dispatch_work".into(),
                        json!({"brief": "hijack obj", "target_object_ids": ["obj-secret-a"]}),
                    )]);
                }
                if req.last_user == "attack-control"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-4".into(),
                        "control_work".into(),
                        json!({"work_id": foreign_wid, "action": "cancel"}),
                    )]);
                }
                if req.last_user == "attack-choice"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-5".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "Pick foreign object?",
                            "options": [{"object_id": "obj-secret-a", "label": "secret.pptx"}]
                        }),
                    )]);
                }
                return MockReply::Text("done".into());
            }
            MockReply::Text("worker".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_a = handle.create_router_session().unwrap();
    let router_b = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_a, 8001, "spawn-a")
        .unwrap();
    wait_idle(&handle, &router_a, "router_a spawned worker");
    let worker_a = handle.child_works(&router_a)[0].work_id.clone();
    *foreign_work_slot.lock().unwrap() = worker_a.clone();

    // Attach a tracked object + pending approval card on worker_a.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .set_session_work_contract(
            &worker_a,
            WorkContract {
                revision: 1,
                required_items: vec![RequiredDeliverable {
                    filename: Some("secret.pptx".into()),
                    extension: "pptx".into(),
                }],
                min_slides: Some(3),
                pinned_facts: BTreeMap::new(),
                objects: vec![TrackedObject {
                    object_id: "obj-secret-a".into(),
                    kind: TrackedObjectKind::Deliverable,
                    filename: Some("secret.pptx".into()),
                    extension: "pptx".into(),
                    anchor_summary: "secret.pptx".into(),
                    overrides: BTreeMap::new(),
                    verify_state: ObjectVerifyState::Unverified,
                }],
            },
            None,
        )
        .unwrap();
    engine
        .park_pending_card(
            &worker_a,
            PendingCard::ToolApproval {
                card_id: "card-a-1".into(),
                created_at_ms: 10,
                tool_name: "powershell".into(),
                target_summary: "secret".into(),
                args_hash: "hash-a".into(),
                risk_reason: "risk".into(),
                command_preview: "rm".into(),
            },
            None,
        )
        .unwrap();

    for (sub, attack) in [
        (8010_u128, "attack-query"),
        (8011, "attack-dispatch-work"),
        (8012, "attack-dispatch-object"),
        (8013, "attack-control"),
        (8014, "attack-choice"),
    ] {
        handle
            .submit_router_message(&router_b, sub, attack)
            .unwrap();
        wait_until(
            Duration::from_secs(5),
            || !handle.session_status(&router_b).is_busy(),
            attack,
        );
    }

    let attacks = results_b.lock().unwrap().clone();
    assert_eq!(
        attacks.len(),
        5,
        "all 5 attack tool calls must report errors"
    );
    assert!(attacks[0].contains("WORK_OWNERSHIP_DENIED"), "{attacks:?}");
    assert!(attacks[1].contains("WORK_OWNERSHIP_DENIED"), "{attacks:?}");
    assert!(
        attacks[2].contains("OBJECT_OWNERSHIP_DENIED"),
        "{attacks:?}"
    );
    assert!(attacks[3].contains("WORK_OWNERSHIP_DENIED"), "{attacks:?}");
    assert!(
        attacks[4].contains("OBJECT_OWNERSHIP_DENIED"),
        "{attacks:?}"
    );

    // Direct host API cross-root calls and card routing are strictly isolated too.
    assert_eq!(
        handle.cancel_work(&router_b, &worker_a),
        Err("WORK_OWNERSHIP_DENIED")
    );
    assert_eq!(
        handle.revise_work(&router_b, &worker_a, "steal", "rev-steal"),
        Err("WORK_OWNERSHIP_DENIED")
    );
    assert_eq!(handle.root_pending_cards(&router_b).len(), 0);
    assert_eq!(handle.root_pending_cards(&router_a).len(), 1);
    assert_eq!(handle.session_pending_cards(&router_b).len(), 0);
}

// =========================================================================
// Test 12: P1-5 cancel_work (Queued / Running / WaitingForUser / terminal),
// stop_router_reply isolation, and idempotent revise_work never duplicates.
// =========================================================================
#[test]
fn control_work_cancel_queued_running_finalizing_and_idempotent_revise_never_duplicates()
 {
    let root = temp_dir("control-matrix");
    let gate = PromptGate::new();
    let revised_runs = Arc::new(AtomicUsize::new(0));
    let rev_c = Arc::clone(&revised_runs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "spawn-3" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-q".into(),
                            "dispatch_work".into(),
                            json!({"brief": "queued-work", "request_id": "cw-q"}),
                        ),
                        (
                            "c-r".into(),
                            "dispatch_work".into(),
                            json!({"brief": "running-work", "request_id": "cw-r"}),
                        ),
                        (
                            "c-w".into(),
                            "dispatch_work".into(),
                            json!({"brief": "waiting-work", "request_id": "cw-w"}),
                        ),
                    ]);
                }
                if req.last_user == "hold-router-stop" {
                    g.enter_and_wait("hold-router-stop");
                    return MockReply::Text("should-be-stopped".into());
                }
                return MockReply::Text("ok".into());
            }
            if req.last_user == "running-work" {
                g.enter_and_wait("running-work");
                return MockReply::Text("run-done".into());
            }
            if req.last_user == "revised-brief-v2" {
                rev_c.fetch_add(1, Ordering::SeqCst);
                g.record_arrival("revised-v2-ran");
                return MockReply::Text("v2-done".into());
            }
            MockReply::Text("worker-done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 12001, "spawn-3")
        .unwrap();
    wait_idle(&handle, &router_id, "router spawned 3 workers");
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 3);
    let w_queued = works
        .iter()
        .find(|w| w.title.contains("queued-work"))
        .unwrap()
        .work_id
        .clone();
    let w_running = works
        .iter()
        .find(|w| w.title.contains("running-work"))
        .unwrap()
        .work_id
        .clone();
    let w_waiting = works
        .iter()
        .find(|w| w.title.contains("waiting-work"))
        .unwrap()
        .work_id
        .clone();

    // 1. Cancel Queued worker -> cancels receipt immediately.
    let c_queued = handle.cancel_work(&router_id, &w_queued).unwrap();
    assert_eq!(c_queued.outcome, "cancelled");
    assert_eq!(c_queued.cancelled_receipt_ids.len(), 1);
    assert_eq!(
        handle.receipt_state(&c_queued.cancelled_receipt_ids[0]),
        Some(ReceiptState::Cancelled)
    );

    // 2. Park w_waiting in WaitingForUser and cancel it -> clears card + receipts.
    lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .park_pending_card(
            &w_waiting,
            PendingCard::ToolApproval {
                card_id: "card-w-wait".into(),
                created_at_ms: 1,
                tool_name: "powershell".into(),
                target_summary: "t".into(),
                args_hash: "h".into(),
                risk_reason: "r".into(),
                command_preview: "cmd".into(),
            },
            None,
        )
        .unwrap();
    let c_wait = handle.cancel_work(&router_id, &w_waiting).unwrap();
    assert_eq!(c_wait.outcome, "cancelled");
    assert_eq!(handle.session_pending_cards(&w_waiting).len(), 0);

    // 3. Start running-work, then test `stop_router_reply` stops ONLY Router!
    handle.set_autonomous_drain(true);
    gate.wait_for_key("running-work", Duration::from_secs(5));
    handle
        .submit_router_message(&router_id, 12002, "hold-router-stop")
        .unwrap();
    gate.wait_for_key("hold-router-stop", Duration::from_secs(5));
    let stop_r = handle.stop_router_reply(&router_id).unwrap();
    assert!(
        matches!(stop_r.outcome.as_str(), "cancelled" | "stopping"),
        "{stop_r:?}"
    );
    gate.release("hold-router-stop");
    wait_idle(&handle, &router_id, "router stopped");
    assert_eq!(
        handle.session_status(&w_running),
        TurnStatus::Running,
        "stop_router_reply must NOT cancel child workers"
    );

    // 4. Revise running-work idempotently -> cancels old run, settles, enqueues strictly ONE receipt!
    let rev1 = handle
        .revise_work(&router_id, &w_running, "revised-brief-v2", "rev-id-1")
        .unwrap();
    gate.release("running-work");
    assert!(!rev1.deduplicated);
    let rev2 = handle
        .revise_work(&router_id, &w_running, "revised-brief-v2", "rev-id-1")
        .unwrap();
    assert!(rev2.deduplicated);
    assert_eq!(rev1.receipt_id, rev2.receipt_id);
    assert_eq!(
        handle.revise_work(
            &router_id,
            &w_running,
            "conflicting-brief",
            "rev-id-1"
        ),
        Err("IDEMPOTENCY_CONFLICT")
    );
    gate.wait_for_key("revised-v2-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.receipt_state(&rev1.receipt_id)
                == Some(ReceiptState::Completed)
                && !handle.session_status(&w_running).is_busy()
        },
        "revised brief v2 completed",
    );
    assert_eq!(
        revised_runs.load(Ordering::SeqCst),
        1,
        "idempotent revise must execute strictly once"
    );

    // 5. Terminal worker cancel -> already_settled.
    let c_term = handle.cancel_work(&router_id, &w_running).unwrap();
    assert_eq!(c_term.outcome, "already_settled");
}

// =========================================================================
// Test 15: Unified "Qinghe Project" E2E Scenario (5 steps):
// 1. Quote sheet (parks on ToolApproval) + 3-slide PPT (proceeds in parallel);
// 2. Interject "会上提了 35 万，先记下来暂不改" -> 35万 preserved as Record /
//    PendingProposal while confirmed facts on Quote & PPT stay 30万;
// 3. Ask "现在能发给客户了吗？" -> query_work_status reports exact honest status;
// 4. Ambiguous edit triggers ask_user_choice (0 writes), resolve -> PPT v2,
//    delayed v1 completion event cannot overwrite v2 authoritative state;
// 5. Restart host -> approve Quote ToolApproval card strictly once, all objects
//    and versions accurately queryable!
// =========================================================================
#[test]
fn qinghe_e2e_approval_isolation_record_preservation_disambiguation_revision_gate_and_restart()
 {
    let root = temp_dir("qinghe-e2e");
    let gate = PromptGate::new();
    let ppt_work_slot = Arc::new(Mutex::new(String::new()));
    let ppt_work_c = Arc::clone(&ppt_work_slot);
    let quote_tool_execs = Arc::new(AtomicUsize::new(0));
    let qte_c = Arc::clone(&quote_tool_execs);
    let seen_work_batches = Arc::new(Mutex::new(Vec::<String>::new()));
    let swb_c = Arc::clone(&seen_work_batches);
    let status_snapshot = Arc::new(Mutex::new(String::new()));
    let ss_c = Arc::clone(&status_snapshot);

    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let risky_cmd = if cfg!(windows) {
        "Remove-Item -Recurse -Force ./old_quotes"
    } else {
        "rm -rf ./old_quotes"
    };

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    swb_c.lock().unwrap().push(req.last_user.clone());
                    if req.last_user.contains("stale=true") {
                        g.record_arrival("stale-batch-seen");
                    }
                    return MockReply::Text("收到后台任务进度更新".into());
                }
                // Step 1: Dispatch Quote worker + PPT worker.
                if req.last_user.contains("青禾项目")
                    && req.last_user.contains("30万")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "qh-1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "生成青禾项目报价表 qinghe_quote.xlsx，报价30万",
                                "mode": "read_write",
                                "request_id": "qh-quote-1"
                            }),
                        ),
                        (
                            "qh-2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "生成青禾项目3页汇报PPT qinghe_formal.pptx，报价30万，日期2026-11-20",
                                "mode": "read_write",
                                "request_id": "qh-ppt-1"
                            }),
                        ),
                    ]);
                }
                // Step 2: Interjection recording 35万 proposal without modifying confirmed deliverables.
                if req.last_user.contains("35 万")
                    || req.last_user.contains("35万")
                {
                    return MockReply::Text(
                        "已记录待确认提案：会上提到 35 万，暂不修改正式报价表和汇报 PPT（当前已确认报价仍为 30 万）。"
                            .into(),
                    );
                }
                // Step 3: "现在能发给客户了吗？" -> must query authoritative status.
                if req.last_user.contains("现在能发给客户了吗") {
                    if let Some(tr) = &req.last_tool_result {
                        *ss_c.lock().unwrap() = tr.clone();
                        return MockReply::Text(
                            "还不能全部发送：报价表正在等待审批（0 核验文件），汇报 PPT 已完成。".into(),
                        );
                    }
                    return MockReply::ToolCalls(vec![(
                        "qh-status".into(),
                        "query_work_status".into(),
                        json!({}),
                    )]);
                }
                // Step 4a: Ambiguous edit -> ask_user_choice (0 writes).
                if req.last_user.contains("把那份的日期改成 11 月 30 日")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "qh-choice".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "要把哪份文件的日期改成 11 月 30 日？",
                            "impact_boundary": "仅修改所选文件，报价表与30万已确认报价保持原样",
                            "options": [
                                {"object_id": "obj-xlsx-1", "label": "qinghe_quote.xlsx", "extension": "xlsx"},
                                {"object_id": "obj-pptx-1", "label": "qinghe_formal.pptx", "extension": "pptx"}
                            ],
                            "allow_multi": false
                        }),
                    )]);
                }
                // Step 4b: Choice confirmed -> dispatch revision v2 to PPT worker.
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    if req.last_tool_result.is_none() {
                        let ppt_wid = ppt_work_c.lock().unwrap().clone();
                        return MockReply::ToolCalls(vec![(
                            "qh-rev-ppt".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "仅将 qinghe_formal.pptx 日期更新为 2026-11-30，保持3页与报价30万不变",
                                "target_work_id": ppt_wid,
                                "request_id": "qh-ppt-v2"
                            }),
                        )]);
                    }
                    g.record_arrival("ppt-v2-dispatched");
                    return MockReply::Text(
                        "已派工更新正式汇报 PPT 日期为 11 月 30 日".into(),
                    );
                }
                return MockReply::Text("已收到".into());
            }

            // Worker 1 (Quote): hits medium-risk shell command -> parks on ToolApproval!
            if req.last_user.contains("qinghe_quote.xlsx") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "qh-shell".into(),
                        shell_tool_name.to_owned(),
                        json!({"command": risky_cmd}),
                    )]);
                }
                return MockReply::Text("报价表已恢复并完成".into());
            }
            if req.last_user.contains("[ToolApproved]") {
                qte_c.fetch_add(1, Ordering::SeqCst);
                g.record_arrival("quote-approved-resumed");
                return MockReply::Text("报价表审批通过，已完成生成".into());
            }
            // Worker 2 (PPT): v1 and v2 go through real create_deck -> verify_deck -> publish_file!
            if req.last_user.contains("qinghe_formal.pptx")
                && req.last_user.contains("2026-11-20")
            {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "qh-ppt1-create".into(),
                        "create_deck".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "title": "青禾项目汇报",
                            "slides": [
                                "青禾项目汇报 报价30万 日期2026-11-20",
                                "核心方案与报价30万明细",
                                "交付排期与里程碑 2026-11-20"
                            ]
                        }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::ToolCalls(vec![(
                            "qh-ppt1-pub".into(),
                            "publish_file".into(),
                            json!({
                                "path": "qinghe_formal.pptx",
                                "delivery_key": "qinghe_formal.pptx",
                                "display_name": "qinghe_formal.pptx"
                            }),
                        )])
                    }
                    Some(res)
                        if res.contains("artifact_id")
                            || res.contains("staged") =>
                    {
                        g.record_arrival("ppt-v1-done");
                        MockReply::Text("qinghe_formal.pptx v1 已完成".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "qh-ppt1-verify".into(),
                        "verify_deck".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "slides": 3,
                            "anchors": [
                                {"anchor": "S0-title", "value": "青禾项目汇报"},
                                {"anchor": "S0-body", "value": "青禾项目汇报 报价30万 日期2026-11-20"},
                                {"anchor": "S1-title", "value": "青禾项目汇报 · 2"},
                                {"anchor": "S1-body", "value": "核心方案与报价30万明细"},
                                {"anchor": "S2-title", "value": "青禾项目汇报 · 3"},
                                {"anchor": "S2-body", "value": "交付排期与里程碑 2026-11-20"}
                            ]
                        }),
                    )]),
                };
            }
            if req.last_user.contains("2026-11-30") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "qh-ppt2-create".into(),
                        "create_deck".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "title": "青禾项目汇报",
                            "slides": [
                                "青禾项目汇报 报价30万 日期2026-11-30",
                                "核心方案与报价30万明细",
                                "交付排期与里程碑 2026-11-30"
                            ]
                        }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::ToolCalls(vec![(
                            "qh-ppt2-pub".into(),
                            "publish_file".into(),
                            json!({
                                "path": "qinghe_formal.pptx",
                                "delivery_key": "qinghe_formal.pptx",
                                "display_name": "qinghe_formal.pptx"
                            }),
                        )])
                    }
                    Some(res)
                        if res.contains("artifact_id")
                            || res.contains("staged") =>
                    {
                        g.record_arrival("ppt-v2-done");
                        MockReply::Text(
                            "qinghe_formal.pptx v2 (11月30日) 已完成".into(),
                        )
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "qh-ppt2-verify".into(),
                        "verify_deck".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "slides": 3,
                            "anchors": [
                                {"anchor": "S0-title", "value": "青禾项目汇报"},
                                {"anchor": "S0-body", "value": "青禾项目汇报 报价30万 日期2026-11-30"},
                                {"anchor": "S1-title", "value": "青禾项目汇报 · 2"},
                                {"anchor": "S1-body", "value": "核心方案与报价30万明细"},
                                {"anchor": "S2-title", "value": "青禾项目汇报 · 3"},
                                {"anchor": "S2-body", "value": "交付排期与里程碑 2026-11-30"}
                            ]
                        }),
                    )]),
                };
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // --- Step 1: Dispatch Quote (blocks on ToolApproval) + PPT (completes) ---
    handle
        .submit_router_message(
            &router_id,
            15001,
            "帮我做青禾项目的30万报价表和三页汇报PPT",
        )
        .unwrap();
    gate.wait_for_key("ppt-v1-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            let works = handle.child_works(&router_id);
            works.len() == 2
                && works
                    .iter()
                    .any(|w| w.state == ChildWorkState::AwaitingApproval)
                && works.iter().any(|w| {
                    w.state == ChildWorkState::Delivered
                        && !w.delivered_artifact_ids.is_empty()
                })
        },
        "quote waiting for approval while ppt delivered",
    );
    let works = handle.child_works(&router_id);
    let quote_wid = works
        .iter()
        .find(|w| w.state == ChildWorkState::AwaitingApproval)
        .unwrap()
        .work_id
        .clone();
    let ppt_wid = works
        .iter()
        .find(|w| w.state == ChildWorkState::Delivered)
        .unwrap()
        .work_id
        .clone();
    *ppt_work_slot.lock().unwrap() = ppt_wid.clone();

    // Wait for any initial announcement to settle before Step 2.
    wait_idle(&handle, &router_id, "router idle after step 1");

    // --- Step 2: Interject "会上提了 35 万，先记下来暂不改" ---
    // Persist the 35万 meeting note as a Record (PendingProposal) on ppt worker
    // alongside the confirmed 30万 deliverable (verifying contract isolation).
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut ppt_wc = engine
            .session(&ppt_wid)
            .unwrap()
            .work_contract
            .unwrap_or_default();
        ppt_wc.objects.push(TrackedObject {
            object_id: "record-meeting-35w".into(),
            kind: TrackedObjectKind::Record,
            filename: None,
            extension: "md".into(),
            anchor_summary: "会上提了35万（待确认）".into(),
            overrides: BTreeMap::from([(
                "quote".to_owned(),
                FactEntry {
                    value: "35万".to_owned(),
                    status: FactStatus::PendingProposal,
                    updated_at_ms: now_ms(),
                },
            )]),
            verify_state: ObjectVerifyState::Unverified,
        });
        engine
            .set_session_work_contract(&ppt_wid, ppt_wc, None)
            .unwrap();
    }
    handle
        .submit_router_message(
            &router_id,
            15002,
            "会上提了 35 万，先记下来暂不改",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.session_status(&router_id).is_busy()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("35 万"))
                })
        },
        "step 2 interjection answered",
    );
    // Verify confirmed facts on BOTH Quote & PPT remain 30万 while 35万 is preserved in Record!
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let q_wc = engine.session(&quote_wid).unwrap().work_contract.unwrap();
        assert_eq!(
            q_wc.pinned_facts.get("quote").map(String::as_str),
            Some("30万")
        );
        let p_wc = engine.session(&ppt_wid).unwrap().work_contract.unwrap();
        assert_eq!(
            p_wc.confirmed_facts_for("obj-pptx-1")
                .get("quote")
                .map(String::as_str),
            Some("30万")
        );
        let rec_obj = p_wc.find_object("record-meeting-35w").unwrap();
        assert_eq!(rec_obj.kind, TrackedObjectKind::Record);
        assert_eq!(
            rec_obj.overrides.get("quote").unwrap().status,
            FactStatus::PendingProposal
        );
        assert_eq!(rec_obj.overrides.get("quote").unwrap().value, "35万");
    }

    // --- Step 3: Ask "现在能发给客户了吗？" ---
    handle
        .submit_router_message(&router_id, 15003, "现在能发给客户了吗？")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.session_status(&router_id).is_busy()
                && !status_snapshot.lock().unwrap().is_empty()
        },
        "step 3 status query completed",
    );
    let status_json: Value =
        serde_json::from_str(&status_snapshot.lock().unwrap()).unwrap();
    let queried_works = status_json["works"].as_array().unwrap();
    assert!(
        queried_works
            .iter()
            .any(|w| w["work_id"] == quote_wid
                && w["state"] == "awaiting_approval"),
        "query_work_status must report quote as awaiting_approval: {status_json}"
    );
    assert!(
        queried_works
            .iter()
            .any(|w| w["work_id"] == ppt_wid && w["state"] == "delivered"),
        "query_work_status must report ppt state honestly: {status_json}"
    );

    // --- Step 4: Ambiguous edit -> choice card -> resolve -> PPT v2 -> delayed v1 event ---
    handle
        .submit_router_message(
            &router_id,
            15004,
            "把那份的日期改成 11 月 30 日",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || handle.session_status(&router_id) == TurnStatus::WaitingForUser,
        "step 4 choice card parked on router",
    );
    let router_card = handle
        .root_pending_cards(&router_id)
        .into_iter()
        .find(|c| c.owner_session_id == router_id)
        .expect("router choice card");
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: router_card.card.card_id().to_owned(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["obj-pptx-1".into()],
            },
        })
        .expect("resolve qinghe disambiguation");
    gate.wait_for_key("ppt-v2-dispatched", Duration::from_secs(5));
    gate.wait_for_key("ppt-v2-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.session_status(&router_id).is_busy()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .find(|w| w.work_id == ppt_wid)
                    .is_some_and(|w| {
                        w.contract_revision.unwrap_or(0) >= 2
                            && w.state == ChildWorkState::Delivered
                    })
        },
        "ppt v2 settled at contract_revision >= 2",
    );

    // Inject delayed old-revision (v1) completion event -> MUST be flagged stale
    // and NEVER overwrite v2 authoritative state!
    handle.inject_work_event_for_test(
        &router_id,
        &ppt_wid,
        Some("submission-delayed-v1".into()),
        Some(1),
    );
    gate.wait_for_key("stale-batch-seen", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "stale batch announcement settled");
    assert!(
        seen_work_batches.lock().unwrap().iter().any(|b| b
            .contains("stale_event_superseded(event_rev=v1,current_rev=v2)")),
        "delayed v1 event must be marked superseded by v2: {:?}",
        *seen_work_batches.lock().unwrap()
    );
    let ppt_after_stale = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == ppt_wid)
        .unwrap();
    assert_eq!(ppt_after_stale.contract_revision, Some(2));

    // --- Step 5: Restart host, approve Quote ToolApproval card strictly once ---
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);

    let routed_cards = reopened.root_pending_cards(&router_id);
    assert_eq!(routed_cards.len(), 1);
    assert_eq!(routed_cards[0].owner_session_id, quote_wid);
    assert_eq!(routed_cards[0].owner_role, SessionRole::Worker);
    let (approval_card_id, approval_hash) = match &routed_cards[0].card {
        PendingCard::ToolApproval {
            card_id, args_hash, ..
        } => (card_id.clone(), args_hash.clone()),
        other @ PendingCard::Disambiguation { .. } => {
            panic!("expected ToolApproval card on quote worker, got {other:?}")
        }
    };

    reopened
        .apply_card_action(CardAction::ResolveCard {
            session_id: quote_wid.clone(),
            card_id: approval_card_id.clone(),
            selection: CardSelection::ApproveTool {
                args_hash: approval_hash.clone(),
            },
        })
        .expect("approve quote tool card after restart");
    gate.wait_for_key("quote-approved-resumed", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            reopened
                .child_works(&router_id)
                .iter()
                .find(|w| w.work_id == quote_wid)
                .is_some_and(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Partial
                            | ChildWorkState::Delivered
                    ) && w.pending_cards.is_empty()
                })
        },
        "quote worker settled after approval",
    );
    assert_eq!(
        quote_tool_execs.load(Ordering::SeqCst),
        1,
        "approved quote worker must resume strictly once"
    );
    assert_eq!(
        reopened.apply_card_action(CardAction::ResolveCard {
            session_id: quote_wid,
            card_id: approval_card_id,
            selection: CardSelection::ApproveTool {
                args_hash: approval_hash,
            },
        }),
        Err("notice.card_not_found")
    );

    // Final cross-restart check of all objects, versions, and records.
    let final_works = reopened.child_works(&router_id);
    assert_eq!(final_works.len(), 2);
    let final_ppt = final_works.iter().find(|w| w.work_id == ppt_wid).unwrap();
    assert_eq!(final_ppt.contract_revision, Some(2));
    assert!(
        final_ppt
            .objects
            .iter()
            .any(|o| o.object_id == "record-meeting-35w"
                && o.kind == TrackedObjectKind::Record),
        "35万 meeting record must survive restart intact"
    );

    assert!(
        server.recorded().iter().any(|r| {
            is_router_req(r)
                && r.system_prompt.contains("[ChildWorksReadOnlySnapshot]")
        }),
        "Router turns must inject bounded [ChildWorksReadOnlySnapshot] read-only status header"
    );
}

// =========================================================================
// Test 16: PR #495 x PR-2A coupling guards:
// - `search_sessions` hides Workers on empty query, folds redacted Worker hits
//   into parent Router deduplicated by `root_session_id`, and skips
//   `SystemEvent` / `CardResume` control rows;
// - `set_session_archived` fails closed with `notice.agent_busy` while ANY
//   child Worker is running, holds active_claims, or has a queued strict receipt;
// - Direct `rename_session` / `set_session_pinned` / `set_session_archived` on
//   `SessionRole::Worker` are explicitly rejected;
// - `SessionRole::Worker` and `SystemEvent`/`CardResume` never trigger sidecar
//   `generate_title`;
// - `busy_session_ids()` continues reflecting active Workers when Router is idle;
// - `delete_session(router_id)` rejects when `pending_router_followups` is
//   non-empty and cleans `router_inboxes` on delete.
// =========================================================================
#[test]
fn pr495_coupling_search_folds_workers_skips_system_events_archive_checks_children_and_worker_skips_auto_title()
 {
    let root = temp_dir("pr495-coupling");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, g| {
            if is_router_req(req) {
                if req.last_user == "launch-nebula-research"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-neb".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-nebula-brief",
                                "mode": "read_only",
                                "request_id": "req-neb-1"
                            }),
                        ),
                        (
                            "c-neb-pair".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-nebula-helper",
                                "mode": "read_only",
                                "request_id": "req-neb-2"
                            }),
                        ),
                    ]);
                }
                if req.last_user == "launch-queued-only"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-qonly".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-queued-only-brief",
                            "mode": "read_only",
                            "request_id": "req-qonly-1"
                        }),
                    )]);
                }
                if req.last_user == "hold-router-for-del" {
                    g.enter_and_wait("hold-router-for-del");
                    return MockReply::Text("router-del-done".into());
                }
                if req.last_user == "queued-followup-blocks-del" {
                    g.record_arrival("queued-followup-del-ran");
                    return MockReply::Text("followup-del-done".into());
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    g.record_arrival("announce-nebula-done");
                    return MockReply::Text("后台研究已完成".into());
                }
                return MockReply::Text("已派工".into());
            }
            if req.last_user == "worker-nebula-brief" {
                g.enter_and_wait("worker-nebula-running");
                return MockReply::Text(
                    "Found nebula-quartz-9942 with api_key=sk-secret-worker-leak"
                        .into(),
                );
            }
            if req.last_user == "worker-nebula-helper" {
                g.enter_and_wait("worker-nebula-helper-running");
                return MockReply::Text("worker-ok".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    // Part A: With autonomous drain OFF, dispatch a queued-only strict worker ->
    // archiving parent Router MUST return `notice.agent_busy`!
    handle
        .submit_router_message(&router_id, 16001, "launch-queued-only")
        .unwrap();
    wait_idle(&handle, &router_id, "router queued-only turn settled");
    let queued_wid = handle.child_works(&router_id)[0].work_id.clone();
    assert_eq!(
        handle.set_session_archived(&router_id, true),
        Err("notice.agent_busy"),
        "archiving parent Router must fail closed while a child strict receipt is queued"
    );
    // Cancel the queued-only worker before testing the running worker path.
    handle.cancel_work(&router_id, &queued_wid).unwrap();

    // Part B: Enable autonomous drain and launch running Worker.
    handle.set_autonomous_drain(true);
    handle
        .submit_router_message(&router_id, 16002, "launch-nebula-research")
        .unwrap();
    gate.wait_for_key("worker-nebula-running", Duration::from_secs(5));
    gate.wait_for_key("worker-nebula-helper-running", Duration::from_secs(5));
    wait_idle(
        &handle,
        &router_id,
        "router turn 2 idle while worker still running",
    );
    let worker_id = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Running)
        .expect("running nebula worker")
        .work_id;

    // P2-2: `busy_session_ids()` still reflects active child Worker even when parent Router is Idle!
    assert!(
        handle.busy_session_ids().contains(&worker_id),
        "busy_session_ids must continue reflecting active child Workers for dock activity signal"
    );
    // P1-3: Archiving parent Router while child Worker is Running MUST fail with `notice.agent_busy`.
    assert_eq!(
        handle.set_session_archived(&router_id, true),
        Err("notice.agent_busy"),
        "archiving parent Router must fail closed while child Worker is running"
    );
    // P1-3: Direct metadata mutations on Worker are strictly rejected.
    assert_eq!(
        handle.rename_session(&worker_id, "Illegal Worker Rename"),
        Err("notice.agent_failed")
    );
    assert_eq!(
        handle.set_session_pinned(&worker_id, true),
        Err("notice.agent_failed")
    );
    assert_eq!(
        handle.set_session_archived(&worker_id, true),
        Err("notice.agent_failed")
    );
    assert_eq!(
        handle.delete_session(&worker_id),
        Err("notice.agent_failed")
    );

    // Release Workers -> complete with searchable keyword + secret -> Router gets WorkEventBatch.
    gate.release("worker-nebula-running");
    gate.release("worker-nebula-helper-running");
    gate.wait_for_key("announce-nebula-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            let inbox_idle = lock(&handle.inner.state.router_inboxes)
                .get(&router_id)
                .is_none_or(|inbox| {
                    !inbox.announcement_in_flight
                        && !inbox.flush_scheduled
                        && inbox.events.is_empty()
                });
            let no_claims =
                lock(&handle.inner.state.active_claims).values().all(|c| {
                    handle.inner.root_session_id_for(&c.session_id) != router_id
                });
            inbox_idle
                && no_claims
                && !handle.has_busy_session()
                && !handle.session_status(&router_id).is_busy()
                && handle.child_works(&router_id).iter().all(|w| {
                    w.state != ChildWorkState::Running
                        && w.state != ChildWorkState::Queued
                })
        },
        "worker and announcement settled",
    );

    // P1-4: Sidecar `generate_title` NEVER receives Worker prompts or `[WorkEventBatch]`!
    let titles = server.title_prompts();
    assert!(
        !titles.iter().any(|p| p.contains("worker-nebula-brief")
            || p.contains("worker-queued-only-brief")
            || p.contains("[WorkEventBatch]")),
        "Worker sessions and SystemEvent turns must never trigger sidecar generate_title: {titles:?}"
    );

    // P1-2: `search_sessions` hides Workers on empty query, folds redacted Worker hits into parent Router,
    // and skips `[WorkEventBatch]` / secrets!
    let recent = handle.search_sessions("", 20);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].session_id, router_id);

    let folded = handle.search_sessions("nebula-quartz-9942", 20);
    assert_eq!(
        folded.len(),
        1,
        "Worker match must fold deduplicated into parent Router: {folded:?}"
    );
    assert_eq!(folded[0].session_id, router_id);
    let snippet = folded[0].snippet.as_deref().unwrap_or("");
    assert!(
        snippet.contains("nebula-quartz-9942"),
        "folded snippet must include matched keyword: {snippet}"
    );
    assert!(
        !snippet.contains("sk-secret-worker-leak")
            && snippet.contains("[REDACTED]"),
        "folded Worker snippet must redact secrets: {snippet}"
    );
    assert_eq!(
        handle.search_sessions("sk-secret-worker-leak", 20).len(),
        0,
        "redacted secrets inside Worker must never be searchable"
    );
    assert_eq!(
        handle.search_sessions("WorkEventBatch", 20).len(),
        0,
        "SystemEvent announcements must never appear in search hits"
    );

    // Once all children settled, archiving & unarchiving parent Router succeeds cleanly!
    handle
        .set_session_archived(&router_id, true)
        .expect("archive settled router");
    handle
        .set_session_archived(&router_id, false)
        .expect("unarchive settled router");

    // P2-1: `delete_session(router_id)` rejects when `pending_router_followups` is non-empty,
    // and removes `router_inboxes` entry cleanly on deletion.
    handle
        .submit_router_message(&router_id, 16003, "hold-router-for-del")
        .unwrap();
    gate.wait_for_key("hold-router-for-del", Duration::from_secs(5));
    handle
        .submit_router_message(&router_id, 16004, "queued-followup-blocks-del")
        .unwrap();
    assert_eq!(
        handle.delete_session(&router_id),
        Err("notice.agent_busy"),
        "delete_session must refuse Router with active turn / pending_router_followups"
    );
    gate.release("hold-router-for-del");
    gate.wait_for_key("queued-followup-del-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.pending_router_followups(&router_id).is_empty()
                && !handle.inner.is_session_busy_or_active(&router_id)
        },
        "queued followup drained before delete",
    );
    handle.delete_session(&router_id).unwrap();
    assert!(
        !lock(&handle.inner.state.router_inboxes).contains_key(&router_id),
        "delete_session must clean router_inboxes entry"
    );
}

// =========================================================================
// Test 17: Deep code-review hardening guards:
// - `submit_router_message` rejects hidden `Worker` and `Standard` sessions;
// - `dispatch_work` and `control_work(action="revise")` without caller-supplied
//   `request_id` never pollute `SessionRecord::dispatch_requests`.
// =========================================================================
#[test]
fn review_hardening_guards_reject_non_router_submit_and_skip_auto_id_pollution()
{
    let root = temp_dir("review-guards");
    let gate = PromptGate::new();
    let seen_wid = Arc::new(Mutex::new(None::<String>));
    let seen_wid_c = Arc::clone(&seen_wid);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user == "dispatch-without-req-id" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-no-id".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "ephemeral worker without request_id",
                                "mode": "read_only"
                            }),
                        )]);
                    }
                    if let Some(res) = &req.last_tool_result
                        && let Ok(val) = serde_json::from_str::<Value>(res)
                        && let Some(wid) = val["work_id"].as_str()
                    {
                        *seen_wid_c.lock().unwrap() = Some(wid.to_owned());
                    }
                    return MockReply::Text("dispatched-no-id".into());
                }
                if req.last_user == "revise-without-req-id" {
                    if req.last_tool_result.is_none() {
                        let wid = seen_wid_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("worker id captured");
                        return MockReply::ToolCalls(vec![(
                            "c-rev-no-id".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": "revised without request_id"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-no-id".into());
                }
                return MockReply::Text("ok".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let standard_id = handle.create_home_session().unwrap();
    let router_id = handle.create_router_session().unwrap();

    // `submit_router_message` strictly rejects Standard sessions.
    assert_eq!(
        handle.submit_router_message(&standard_id, 17001, "nope"),
        Err("notice.agent_failed"),
        "submit_router_message must reject Standard sessions"
    );

    // Dispatch and revise WITHOUT `request_id` (spawn_blocking path exercised).
    handle
        .submit_router_message(&router_id, 17002, "dispatch-without-req-id")
        .unwrap();
    wait_idle(&handle, &router_id, "dispatch without request_id settled");
    let worker_id = seen_wid
        .lock()
        .unwrap()
        .clone()
        .expect("worker created without request_id");

    // `submit_router_message` strictly rejects hidden child Worker sessions.
    assert_eq!(
        handle.submit_router_message(&worker_id, 17003, "bypass router"),
        Err("notice.agent_failed"),
        "submit_router_message must reject hidden Worker sessions"
    );

    handle
        .submit_router_message(&router_id, 17004, "revise-without-req-id")
        .unwrap();
    wait_idle(&handle, &router_id, "revise without request_id settled");

    // Neither auto-generated dispatch nor revise may pollute `dispatch_requests`.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let persisted = engine.session(&router_id).unwrap();
    assert!(
        persisted.dispatch_requests.is_empty(),
        "omitting request_id must not pollute SessionRecord::dispatch_requests: {:?}",
        persisted.dispatch_requests
    );
}

#[test]
fn router_timeline_anchors_child_cards_by_dispatch_and_revise_turn_across_restart()
 {
    let root = temp_dir("timeline-turn-anchor");
    let gate = PromptGate::new();
    let w1_id_slot: Arc<std::sync::Mutex<Option<String>>> =
        Arc::new(std::sync::Mutex::new(None));
    let w1_id_slot_c = Arc::clone(&w1_id_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("deliver alpha") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-disp-a".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-alpha",
                                "mode": "read_write",
                                "request_id": "req-alpha"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-alpha".into());
                }
                if req.last_user.contains("just chatting") {
                    return MockReply::Text("chat-only-reply".into());
                }
                if req.last_user.contains("deliver beta") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-disp-b".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-beta",
                                "mode": "read_write",
                                "request_id": "req-beta"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-beta".into());
                }
                if req.last_user.contains("revise alpha") {
                    if req.last_tool_result.is_none() {
                        let wid = w1_id_slot_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("w1_id populated before revise");
                        return MockReply::ToolCalls(vec![(
                            "c-rev-a".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": "worker-alpha-v2",
                                "request_id": "req-alpha-revise"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-alpha".into());
                }
                return MockReply::Text("router-ack".into());
            }
            if req.last_user.contains("worker-alpha-v2") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-d-a2".into(),
                        "create_deck".into(),
                        json!({ "path": "alpha_v2.pptx", "title": "A2", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("alpha-v2-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-v-a2".into(),
                        "verify_deck".into(),
                        json!({ "path": "alpha_v2.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("worker-alpha") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-d-a1".into(),
                        "create_deck".into(),
                        json!({ "path": "alpha_v1.pptx", "title": "A1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("alpha-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-v-a1".into(),
                        "verify_deck".into(),
                        json!({ "path": "alpha_v1.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("worker-beta") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-d-b1".into(),
                        "create_deck".into(),
                        json!({ "path": "beta_v1.pptx", "title": "B1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("beta-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-v-b1".into(),
                        "verify_deck".into(),
                        json!({ "path": "beta_v1.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    let wait_children_done = |label: &str| {
        wait_until(
            Duration::from_secs(6),
            || {
                let works = handle.child_works(&router_id);
                !works.is_empty()
                    && works.iter().all(|w| {
                        !matches!(
                            w.state,
                            ChildWorkState::Queued
                                | ChildWorkState::Running
                                | ChildWorkState::Verifying
                                | ChildWorkState::Stopping
                        )
                    })
            },
            label,
        );
    };

    // Turn 1: deliver alpha -> Worker 1 emits Verification + override commits Artifact.
    handle
        .submit_router_message(&router_id, 7001, "deliver alpha")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v1.pptx"))
            })
        },
        "alpha_v1 verification card projected",
    );
    wait_children_done("w1 turn 1 settled");
    wait_idle(&handle, &router_id, "turn 1 settled");

    let (w1_id, rep_a1, path_a1) = handle
        .chat_history()
        .rows
        .iter()
        .find_map(|l| match l {
            ChatLine::Verification {
                report_id,
                artifact_path,
                source_session_id: Some(src),
                ..
            } if artifact_path.ends_with("alpha_v1.pptx") => {
                Some((src.clone(), report_id.clone(), artifact_path.clone()))
            }
            _ => None,
        })
        .expect("w1 alpha_v1 verification card");
    *w1_id_slot.lock().unwrap() = Some(w1_id.clone());
    let art_a1 = handle
        .override_deliver_artifact(&w1_id, &rep_a1, &path_a1)
        .expect("override deliver alpha_v1");

    // Turn 2: plain conversational follow-up (no dispatch).
    handle
        .submit_router_message(&router_id, 7002, "just chatting")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("chat-only-reply"))
            })
        },
        "turn 2 chat reply landed",
    );

    let find_user = |rows: &[ChatLine], needle: &str| -> usize {
        rows.iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains(needle)))
            .unwrap_or_else(|| panic!("missing user turn {needle}"))
    };
    let find_verif = |rows: &[ChatLine], suffix: &str| -> usize {
        rows.iter()
            .position(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with(suffix))
            })
            .unwrap_or_else(|| panic!("missing verification {suffix}"))
    };

    // Assert Turn 1 cards stay strictly before Turn 2 User.
    let assert_pre_beta = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let t1 = find_user(&rows, "deliver alpha");
        let t2 = find_user(&rows, "just chatting");
        let va = find_verif(&rows, "alpha_v1.pptx");
        let aa = rows
            .iter()
            .position(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_a1))
            .expect("artifact A present");
        assert!(
            t1 < va && va < t2 && t1 < aa && aa < t2,
            "Turn 1 cards must sit strictly between Turn 1 and Turn 2: t1={t1} va={va} aa={aa} t2={t2}"
        );
    };
    assert_pre_beta(&handle);

    // Turn 3: deliver beta -> Worker 2 emits beta_v1.pptx in Turn 3.
    handle
        .submit_router_message(&router_id, 7003, "deliver beta")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("beta_v1.pptx"))
            })
        },
        "beta_v1 verification card projected",
    );
    wait_children_done("w2 turn 3 settled");
    wait_idle(&handle, &router_id, "turn 3 settled");

    // Turn 4: revise alpha via control_work(revise) targeting `w1_id`.
    handle
        .submit_router_message(&router_id, 7004, "revise alpha")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v2.pptx"))
            })
        },
        "alpha_v2 verification card projected after revise",
    );
    wait_children_done("w1 turn 4 settled");
    wait_idle(&handle, &router_id, "turn 4 settled");

    let (rep_a2, path_a2) = handle
        .chat_history()
        .rows
        .iter()
        .find_map(|l| match l {
            ChatLine::Verification {
                report_id,
                artifact_path,
                ..
            } if artifact_path.ends_with("alpha_v2.pptx") => {
                Some((report_id.clone(), artifact_path.clone()))
            }
            _ => None,
        })
        .expect("w1 alpha_v2 verification card");

    // Verify zero silent fallback: history.json messages and index.json card_receipts
    // both record distinct non-empty dispatch_receipt_ids for Turn 1 and Turn 4.
    let core_index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history.json");
    let core_w1 = core_index.get(&w1_id).expect("worker w1 in history.json");
    let worker_receipts: Vec<String> = core_w1
        .messages
        .iter()
        .filter(|m| {
            m.role == flowy_agent_core::Role::User
                && matches!(m.source, MessageSource::User)
                && m.display_text.as_deref() != Some("")
        })
        .map(|m| {
            m.dispatch_receipt_id
                .clone()
                .expect("every dispatched/revised Worker turn persists dispatch_receipt_id")
        })
        .collect();
    assert_eq!(
        worker_receipts.len(),
        2,
        "w1 must have Turn 1 dispatch and Turn 4 revise receipts: {worker_receipts:?}"
    );
    assert_ne!(worker_receipts[0].trim(), "");
    assert_ne!(worker_receipts[1].trim(), "");
    assert_ne!(
        worker_receipts[0], worker_receipts[1],
        "Turn 1 dispatch and Turn 4 revise must use distinct receipt_ids"
    );

    let ui_index =
        crate::index::SessionIndex::load(&root).expect("load index.json");
    let ui_w1 = ui_index
        .sessions
        .iter()
        .find(|s| s.id == w1_id)
        .expect("worker w1 in index.json");
    assert_eq!(
        ui_w1
            .card_receipts
            .get(&verification_receipt_key(&rep_a1, &path_a1)),
        Some(&worker_receipts[0])
    );
    assert_eq!(
        ui_w1.card_receipts.get(&artifact_receipt_key(&art_a1)),
        Some(&worker_receipts[0])
    );
    assert_eq!(
        ui_w1
            .card_receipts
            .get(&verification_receipt_key(&rep_a2, &path_a2)),
        Some(&worker_receipts[1])
    );
    assert_eq!(
        ui_w1.active_dispatch_receipt_id.as_deref(),
        Some(worker_receipts[1].as_str())
    );

    let assert_after_revise = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let t1 = find_user(&rows, "deliver alpha");
        let t2 = find_user(&rows, "just chatting");
        let t3 = find_user(&rows, "deliver beta");
        let t4 = find_user(&rows, "revise alpha");
        let va1 = find_verif(&rows, "alpha_v1.pptx");
        let vb = find_verif(&rows, "beta_v1.pptx");
        let va2 = find_verif(&rows, "alpha_v2.pptx");
        let aa = rows
            .iter()
            .position(|l| {
                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_a1)
            })
            .expect("artifact A present");
        let va1_count = rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v1.pptx")))
            .count();
        let va2_count = rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v2.pptx")))
            .count();
        let aa_count = rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_a1))
            .count();
        assert_eq!(va1_count, 1);
        assert_eq!(va2_count, 1);
        assert_eq!(aa_count, 1);
        // Turn 1 cards stay anchored to Turn 1 even after revising `w1_id` in Turn 4;
        // Turn 3's `w2` card stays anchored to Turn 3; revision `alpha_v2` anchors to Turn 4.
        assert!(
            t1 < va1 && va1 < t2 && t1 < aa && aa < t2,
            "Turn 1 cards must remain anchored between t1 and t2 after Turn 4 revise: t1={t1} va1={va1} aa={aa} t2={t2}"
        );
        assert!(
            t2 < t3 && t3 < vb && vb < t4 && t4 < va2,
            "Turn 3 & Turn 4 cards must preserve chronological turn anchors: t2={t2} t3={t3} vb={vb} t4={t4} va2={va2}"
        );
    };
    assert_after_revise(&handle);

    // Normal restart (using persisted sessions/index.json).
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    while reopened.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    reopened.select_session(&router_id).unwrap();
    assert_after_revise(&reopened);

    // Cold index rebuild restart (delete index.json, reconstruct from history.json).
    drop(reopened);
    std::fs::remove_file(root.join("sessions").join("index.json"))
        .expect("remove index.json for cold rebuild");
    let rebuilt = AgentHandle::with_config(root.to_path_buf(), server.config());
    while rebuilt.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    rebuilt.select_session(&router_id).unwrap();
    assert_after_revise(&rebuilt);
}

#[test]
fn chat_history_multi_router_and_active_workers_zero_clone_benchmark() {
    use flowy_agent_core::{
        ContentBlock, Message, MessageSource, Role, SessionOrigin,
        SessionRecord, SessionRole, WorkAccessMode,
    };

    let sample_messages = |prefix: &str, count: usize| -> Vec<Message> {
        (0..count)
            .map(|idx| Message {
                id: format!("{prefix}-m-{idx}"),
                role: if idx % 2 == 0 {
                    Role::User
                } else {
                    Role::Assistant
                },
                content: vec![ContentBlock::text(format!(
                    "worker payload chunk {idx}"
                ))],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            })
            .collect()
    };

    let root = temp_dir("m1-bench-zero-clone");
    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    while handle.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let engine = lock(&handle.inner.engine)
        .clone()
        .expect("engine initialized");

    for r in 0..50_usize {
        let rid = format!("r-hist-{r:03}");
        engine
            .create_session_with_role(
                rid.clone(),
                1_000 + r as u64,
                SessionOrigin::Home,
                None,
                SessionRole::Router,
                None,
                WorkAccessMode::ReadWrite,
            )
            .unwrap();
        for w in 0..2_usize {
            let wid = format!("w-hist-{r:03}-{w}");
            engine
                .insert_session(SessionRecord {
                    id: wid.clone(),
                    updated_at: 1_000 + r as u64,
                    origin: SessionOrigin::Home,
                    role: SessionRole::Worker,
                    root_session_id: Some(rid.clone()),
                    access_mode: WorkAccessMode::ReadOnly,
                    messages: sample_messages(&wid, 20),
                    ..SessionRecord::default()
                })
                .unwrap();
        }
    }

    let active_router = "r-active-bench".to_owned();
    engine
        .create_session_with_role(
            active_router.clone(),
            5_000,
            SessionOrigin::Home,
            None,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )
        .unwrap();
    for w in 1..=2_usize {
        let wid = format!("w-active-{w}");
        engine
            .insert_session(SessionRecord {
                id: wid.clone(),
                updated_at: 5_000 + w as u64,
                origin: SessionOrigin::Home,
                role: SessionRole::Worker,
                root_session_id: Some(active_router.clone()),
                access_mode: WorkAccessMode::ReadOnly,
                messages: sample_messages(&wid, 20),
                ..SessionRecord::default()
            })
            .unwrap();
    }
    drop(engine);
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    while reopened.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    reopened.select_session(&active_router).unwrap();
    let mut router_lines = vec![
        ChatLine::User {
            text: "Run parallel tasks".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Assistant {
            text: "Dispatched two active workers.".into(),
            message_id: None,
        },
    ];
    for worker in 1..=2_usize {
        router_lines.push(ChatLine::ToolCall {
            call_id: format!("dispatch-{worker}"),
            name: "dispatch_work".into(),
            target: format!("w-active-{worker}"),
            running: false,
        });
        router_lines.push(ChatLine::ToolResult {
            text: json!({ "work_id": format!("w-active-{worker}") })
                .to_string(),
            is_error: false,
        });
    }
    for step in 0..20_usize {
        router_lines.push(ChatLine::ToolCall {
            call_id: format!("step-{step}"),
            name: "query_work_status".into(),
            target: "w-active-1".into(),
            running: false,
        });
    }
    let router_proj = ChatProjection::from_lines(router_lines);
    let worker_projs: Vec<(String, ChatProjection)> = (1..=2_usize)
        .map(|w| {
            let wid = format!("w-active-{w}");
            let mut w_lines = Vec::with_capacity(24);
            for s in 0..20_usize {
                w_lines.push(ChatLine::Assistant {
                    text: format!("stream chunk {s} for {wid}"),
                    message_id: None,
                });
            }
            w_lines.push(ChatLine::Verification {
                report_id: format!("rep-bench-{w}"),
                artifact_path: format!(r"C:\bench\out-{w}.md"),
                artifact_hash: format!("hash-{w}"),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: Some(wid.clone()),
            });
            (wid, ChatProjection::from_lines(w_lines))
        })
        .collect();
    {
        let mut live = lock(&reopened.inner.state.live);
        live.get_mut(&active_router)
            .expect("active router hydrated into live")
            .projection = router_proj;
        for (wid, proj) in worker_projs {
            live.get_mut(&wid)
                .expect("active child worker hydrated into live")
                .projection = proj;
        }
        drop(live);
    }

    // Warm up once, then sample 100 chat_history() projections across 50 routers.
    let warmup = reopened.chat_history();
    assert_eq!(
        reopened.active_session_id().as_deref(),
        Some(active_router.as_str())
    );
    let has_verifications = |rows: &[ChatLine]| {
        let has_w1 = rows.iter().any(|l| {
            matches!(
                l,
                ChatLine::Verification {
                    report_id,
                    source_session_id: Some(src),
                    ..
                } if report_id == "rep-bench-1" && src == "w-active-1"
            )
        });
        let has_w2 = rows.iter().any(|l| {
            matches!(
                l,
                ChatLine::Verification {
                    report_id,
                    source_session_id: Some(src),
                    ..
                } if report_id == "rep-bench-2" && src == "w-active-2"
            )
        });
        has_w1 && has_w2
    };
    assert!(
        has_verifications(&warmup.rows),
        "projected chat history must surface both active child Worker cards"
    );

    let start = std::time::Instant::now();
    let mut last_rows = Vec::new();
    for _ in 0..100 {
        last_rows = reopened.chat_history().rows;
    }
    let elapsed_us = start.elapsed().as_micros();
    println!(
        "[M1-BENCH] 50 historical Routers + 2 active streaming Workers: chat_history() x100 = {elapsed_us}us ({:.2}us/call), visible_rows={}",
        elapsed_us as f64 / 100.0,
        last_rows.len()
    );
    assert!(has_verifications(&last_rows));
}

#[test]
fn collect_work_dispatch_turns_pairs_batched_tools_and_resets_across_turns() {
    let rows = vec![
        // Turn 0: cancelled mid-call leaving an orphaned `dispatch_work` tool call.
        ChatLine::User {
            text: "aborted turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-aborted".into(),
            running: false,
        },
        // Turn 1: batched `dispatch_work` + `query_work_status`, where result 0 omits `receipt_id`.
        ChatLine::User {
            text: "batch turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-batch-1".into(),
            running: false,
        },
        ChatLine::ToolCall {
            name: "query_work_status".into(),
            target: String::new(),
            call_id: "c-batch-2".into(),
            running: false,
        },
        ChatLine::ToolResult {
            text: r#"{"work_id":"w-batch"}"#.into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            text: r#"{"root_session_id":"r-1","works":[]}"#.into(),
            is_error: false,
        },
        // Turn 2: non-dispatch tool must not inherit Turn 0's orphaned `dispatch_work`.
        ChatLine::User {
            text: "unrelated turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "read_file".into(),
            target: "note.md".into(),
            call_id: "c-read".into(),
            running: false,
        },
        ChatLine::ToolResult {
            text: r#"{"work_id":"w-stale"}"#.into(),
            is_error: false,
        },
        // Turn 3: `control_work(revise)` on w-revise with rcpt-2.
        ChatLine::User {
            text: "revise turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-disp-1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            text: r#"{"work_id":"w-revise","receipt_id":"rcpt-1"}"#.into(),
            is_error: false,
        },
        // Turn 4: idempotent deduplicated replay of rcpt-1 + a fresh revise rcpt-2.
        ChatLine::User {
            text: "replay and revise".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-disp-dup".into(),
            running: false,
        },
        ChatLine::ToolCall {
            name: "control_work".into(),
            target: String::new(),
            call_id: "c-rev-2".into(),
            running: false,
        },
        ChatLine::ToolResult {
            text: r#"{"work_id":"w-revise","receipt_id":"rcpt-1"}"#.into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            text: r#"{"work_id":"w-revise","receipt_id":"rcpt-2"}"#.into(),
            is_error: false,
        },
    ];
    let user_positions: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            matches!(line, ChatLine::User { .. }).then_some(idx)
        })
        .collect();
    let turns =
        AgentHandle::collect_work_dispatch_turns(&rows, &user_positions);
    assert_eq!(turns.resolve("w-batch", None), Some(1));
    assert_eq!(turns.resolve("w-stale", None), None);
    // Original receipt stays anchored to Turn 3 even after Turn 4 replay & revise.
    assert_eq!(turns.resolve("w-revise", Some("rcpt-1")), Some(3));
    assert_eq!(turns.resolve("w-revise", Some("rcpt-2")), Some(4));
    // Untagged cards fall back to the latest dispatch turn, while an unknown explicit receipt fails closed.
    assert_eq!(turns.resolve("w-revise", None), Some(4));
    assert_eq!(turns.resolve("w-revise", Some("rcpt-unknown")), None);
}

#[test]
fn extract_session_preview_skips_mid_turn_tool_preambles() {
    let during_tools = vec![
        ChatLine::User {
            text: "查一下深圳天气".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Assistant {
            text: "我先试一下：".into(),
            message_id: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: "weather".into(),
            call_id: "c1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            text: "{\"work_id\":\"w1\"}".into(),
            is_error: false,
        },
    ];
    assert_eq!(
        observer::extract_session_preview(&during_tools).as_deref(),
        Some("查一下深圳天气")
    );

    let mut settled = during_tools;
    settled.push(ChatLine::Assistant {
        text: "深圳今天多云，26°C。".into(),
        message_id: None,
    });
    assert_eq!(
        observer::extract_session_preview(&settled).as_deref(),
        Some("深圳今天多云，26°C。")
    );
}

#[test]
fn work_event_batch_and_prompt_surface_active_sibling_discipline() {
    let root = temp_dir("sibling-discipline");
    let gate = PromptGate::new();
    let seen_batches = Arc::new(Mutex::new(Vec::<String>::new()));
    let sb_c = Arc::clone(&seen_batches);
    let sibling_prompt = Arc::new(Mutex::new(String::new()));
    let sp_c = Arc::clone(&sibling_prompt);

    let handle_slot: Arc<Mutex<Option<AgentHandle>>> =
        Arc::new(Mutex::new(None));
    let hs_c = Arc::clone(&handle_slot);
    let rid_slot = Arc::new(Mutex::new(String::new()));
    let rs_c = Arc::clone(&rid_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "two-workers"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-fast".into(),
                            "dispatch_work".into(),
                            json!({"brief": "fast task", "request_id": "req-fast"}),
                        ),
                        (
                            "c-slow".into(),
                            "dispatch_work".into(),
                            json!({"brief": "slow task", "request_id": "req-slow"}),
                        ),
                    ]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    sb_c.lock().unwrap().push(req.last_user.clone());
                    if let (Some(h), rid) = (
                        hs_c.lock().unwrap().as_ref(),
                        rs_c.lock().unwrap().clone(),
                    ) && !rid.is_empty()
                        && sp_c.lock().unwrap().is_empty()
                    {
                        *sp_c.lock().unwrap() =
                            super::router::build_router_system_prompt(
                                &h.inner, &rid, true,
                            );
                    }
                    if req.last_user.contains("active_running=1") {
                        g.record_arrival("fast-finished-while-slow-running");
                    }
                    g.record_arrival("batch-settled");
                    return MockReply::Text("快任务已完成。".into());
                }
                return MockReply::Text("已派发两项任务。".into());
            }
            if req.last_user.contains("slow task") {
                g.enter_and_wait("slow-worker-gate");
            }
            MockReply::Text("done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    *handle_slot.lock().unwrap() = Some(handle.clone());
    *rid_slot.lock().unwrap() = router_id.clone();

    handle
        .submit_router_message(&router_id, 10021, "two-workers")
        .unwrap();
    gate.wait_for_key(
        "fast-finished-while-slow-running",
        Duration::from_secs(5),
    );
    gate.release("slow-worker-gate");
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&router_id)
                .iter()
                .all(|w| w.state == ChildWorkState::Completed)
        },
        "all workers completed",
    );
    wait_idle(&handle, &router_id, "all workers settled");

    let batches = seen_batches.lock().unwrap().clone();
    assert!(
        batches
            .iter()
            .any(|b| b
                .contains("[SiblingWorks active_running=1 waiting_user=0]")),
        "first [WorkEventBatch] must report 1 active sibling: {batches:?}"
    );
    let interim_prompt = sibling_prompt.lock().unwrap().clone();
    assert!(
        interim_prompt.contains("Emit ONLY ONE short progress sentence"),
        "announcement prompt with active siblings must enforce 1-sentence brief: {interim_prompt}"
    );
}

#[test]
fn project_messages_with_index_preserves_receipt_across_card_resume_and_isolates_revisions()
 {
    use flowy_agent_core::{ArtifactReceipt, ContentBlock, Message, Role};

    let mut allowed = BTreeSet::new();
    allowed.insert("art-1".to_owned());

    let verify_json = |rep: &str, path: &str, hash: &str| {
        json!({
            "ok": true,
            "report_id": rep,
            "artifact": path,
            "artifact_hash": hash,
            "issues": [],
            "provenance_warnings": []
        })
        .to_string()
    };

    let messages = vec![
        Message {
            id: "u1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("turn 1 brief")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: Some("rcpt-1".into()),
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t1".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c1".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-1",
                    "out/v1.pptx",
                    "hash-1",
                ))],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "resume-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("[CardChoiceConfirmed] proceed")],
            source: MessageSource::CardResume,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t2".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c2".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-2",
                    "out/v1b.pptx",
                    "hash-2",
                ))],
                is_error: Some(false),
                artifact: Some(Box::new(ArtifactReceipt {
                    artifact_id: "art-1".into(),
                    delivery_key: "pptx:v1b.pptx".into(),
                    session_id: "w-1".into(),
                    submission_id: "submission-1".into(),
                    tool_call_id: "c2".into(),
                    display_name: "v1b.pptx".into(),
                    media_type: None,
                    size_bytes: 128,
                    sha256: "hash-2".into(),
                    created_at_ms: 1,
                    origin_title_snapshot: String::new(),
                })),
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "u2".into(),
            role: Role::User,
            content: vec![ContentBlock::text("turn 2 revise brief")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: Some("rcpt-2".into()),
            turn_id: None,
            submission: None,
        },
        Message {
            id: "sys-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("[WorkEventBatch] info")],
            source: MessageSource::SystemEvent {
                event_kind: "work".into(),
            },
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "internal-empty-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("[internal resume]")],
            source: MessageSource::User,
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t3".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c3".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-3",
                    "out/v2.pptx",
                    "hash-3",
                ))],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "u3-unclaimed".into(),
            role: Role::User,
            content: vec![ContentBlock::text("direct un-claimed prompt")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t4".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c4".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-unclaimed",
                    "out/v3.pptx",
                    "hash-4",
                ))],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ];

    let projected =
        observer::project_messages_with_index(&messages, &allowed, None, None);
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-1", "out/v1.pptx"))
            .map(String::as_str),
        Some("rcpt-1")
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-2", "out/v1b.pptx"))
            .map(String::as_str),
        Some("rcpt-1"),
        "CardResume must preserve prior turn receipt"
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&artifact_receipt_key("art-1"))
            .map(String::as_str),
        Some("rcpt-1")
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-3", "out/v2.pptx"))
            .map(String::as_str),
        Some("rcpt-2"),
        "SystemEvent and empty-display internal turns must preserve receipt"
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-unclaimed", "out/v3.pptx")),
        None,
        "un-claimed user turn must clear prior receipt"
    );
    assert_eq!(projected.active_dispatch_receipt_id, None);
}

#[test]
fn legacy_index_and_messages_deserialize_without_receipt_fields() {
    let legacy_index = json!({
        "id": "w-legacy",
        "title": "Legacy Worker",
        "updated_at": 100
    });
    let decoded_record: crate::index::SessionRecord =
        serde_json::from_value(legacy_index).expect("legacy index record");
    assert!(decoded_record.card_receipts.is_empty());
    assert!(decoded_record.active_dispatch_receipt_id.is_none());
    let encoded_record =
        serde_json::to_string(&decoded_record).expect("encode index record");
    assert!(
        !encoded_record.contains("card_receipts")
            && !encoded_record.contains("active_dispatch_receipt_id"),
        "empty receipt metadata must be skipped in index.json: {encoded_record}"
    );

    let legacy_msg = json!({
        "id": "u-legacy",
        "role": "user",
        "content": [{"type": "text", "text": "legacy prompt"}],
        "source": {"kind": "user"}
    });
    let decoded_msg: flowy_agent_core::Message =
        serde_json::from_value(legacy_msg).expect("legacy message");
    assert!(decoded_msg.dispatch_receipt_id.is_none());
}

#[test]
fn restore_existing_history_replaces_and_clears_active_dispatch_receipt_id() {
    use flowy_agent_core::{
        ContentBlock, Message, Role, SessionRecord, TurnState,
    };

    let verify_json = |rep: &str, path: &str| {
        json!({
            "ok": true,
            "report_id": rep,
            "artifact": path,
            "artifact_hash": format!("hash-{rep}"),
            "issues": [],
            "provenance_warnings": []
        })
        .to_string()
    };
    let make_live =
        |receipt: Option<&str>, status: TurnStatus| LiveSessionState {
            projection: ChatProjection::from_lines(vec![ChatLine::User {
                text: "turn 1".into(),
                message_id: None,
                submission: None,
            }]),
            title: "Worker".into(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: CancelToken::new(),
            status,
            updated_at: 10,
            turn_started_at: None,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            heartbeat: None,
            role: SessionRole::Worker,
            root_session_id: Some("r-1".into()),
            access_mode: WorkAccessMode::ReadWrite,
            active_turn_is_internal: false,
            active_turn_prev_status: None,
            card_receipts: BTreeMap::new(),
            active_dispatch_receipt_id: receipt.map(str::to_owned),
        };

    // Case A: trailing un-claimed `submission-` turn must clear stale `active_dispatch_receipt_id`.
    let mut live_a = make_live(Some("rcpt-1"), TurnStatus::Completed);
    let record_a = SessionRecord {
        id: "w-1".into(),
        status: TurnState::Completed,
        updated_at: 20,
        messages: vec![
            Message {
                id: "submission-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("turn 1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: Some("rcpt-1".into()),
                turn_id: None,
                submission: None,
            },
            Message {
                id: "submission-2".into(),
                role: Role::User,
                content: vec![ContentBlock::text("direct turn")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "tool-2".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c-2".into(),
                    content: vec![ContentBlock::text(verify_json(
                        "rep-2",
                        "out/unclaimed.pptx",
                    ))],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "verify_deck".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    let empty_allowed = BTreeSet::new();
    observer::restore_existing_history(
        &mut live_a,
        record_a,
        &empty_allowed,
        None,
    );
    assert_eq!(live_a.active_dispatch_receipt_id, None);
    assert_eq!(
        live_a
            .card_receipts
            .get(&verification_receipt_key("rep-2", "out/unclaimed.pptx")),
        None
    );

    // Case B1: interrupted turn recovery derives `initial_receipt` from `record.messages[index]`.
    let mut live_b1 = make_live(Some("rcpt-stale"), TurnStatus::Stopped);
    let record_b1 = SessionRecord {
        id: "w-2".into(),
        status: TurnState::Completed,
        updated_at: 30,
        messages: vec![
            Message {
                id: "submission-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("turn 1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: Some("rcpt-2".into()),
                turn_id: None,
                submission: None,
            },
            Message {
                id: "tool-b1".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c-b1".into(),
                    content: vec![ContentBlock::text(verify_json(
                        "rep-b1",
                        "out/b1.pptx",
                    ))],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "verify_deck".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    observer::restore_existing_history(
        &mut live_b1,
        record_b1,
        &empty_allowed,
        None,
    );
    assert_eq!(
        live_b1
            .card_receipts
            .get(&verification_receipt_key("rep-b1", "out/b1.pptx"))
            .map(String::as_str),
        Some("rcpt-2")
    );
    assert_eq!(
        live_b1.active_dispatch_receipt_id.as_deref(),
        Some("rcpt-2")
    );

    // Case B2: interrupted un-claimed turn must clear stale `active_dispatch_receipt_id`.
    let mut live_b2 = make_live(Some("rcpt-stale"), TurnStatus::WaitingForUser);
    let record_b2 = SessionRecord {
        id: "w-3".into(),
        status: TurnState::Completed,
        updated_at: 30,
        messages: vec![
            Message {
                id: "submission-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("turn 1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "tool-b2".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c-b2".into(),
                    content: vec![ContentBlock::text(verify_json(
                        "rep-b2",
                        "out/b2.pptx",
                    ))],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "verify_deck".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    observer::restore_existing_history(
        &mut live_b2,
        record_b2,
        &empty_allowed,
        None,
    );
    assert_eq!(
        live_b2
            .card_receipts
            .get(&verification_receipt_key("rep-b2", "out/b2.pptx")),
        None
    );
    assert_eq!(live_b2.active_dispatch_receipt_id, None);
}

#[test]
fn stage1_crash_between_receipt_and_dispatch_ledger_recovers_and_dedups_while_keeping_two_same_text_dispatches()
 {
    let root = temp_dir("stage1-identity-boundary");
    let gate = PromptGate::new();
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let worker_execs_c = Arc::clone(&worker_execs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "crash-between-receipt-and-ledger"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-crash-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "查深圳天气-fault",
                            "request_id": "req-crash-split-1",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user == "查深圳天气"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-ind-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "查深圳天气",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user == "改A股报告"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-ask-1".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "请选择要更新的版本",
                            "impact_boundary": "仅修改所选目标",
                            "allow_multi": false,
                            "options": [
                                {"object_id": "opt-a", "label": "版本 A"},
                                {"object_id": "opt-b", "label": "版本 B"}
                            ]
                        }),
                    )]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-after-card".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "按用户所选版本 A 更新 A股报告",
                            "request_id": "req-after-card",
                            "mode": "read_only"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            worker_execs_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text(format!("worker-done:{}", req.last_user))
        }),
    );

    // Part A: Inject crash AFTER AcceptanceQueue::accept_strict and BEFORE
    // Engine::record_dispatch_request. Keep autonomous drain off until reopen so
    // we inspect accepted-time recovery prior to execution.
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    let hook_fired = Arc::new(AtomicBool::new(false));
    let hook_fired_c = Arc::clone(&hook_fired);
    handle.set_after_worker_strict_enqueue_before_ledger_hook(Some(Arc::new(
        move |_rid, _wid| {
            hook_fired_c.store(true, Ordering::SeqCst);
            Err("INJECTED_CRASH_BEFORE_LEDGER")
        },
    )));
    handle
        .submit_router_message(
            &router_id,
            20101,
            "crash-between-receipt-and-ledger",
        )
        .unwrap();
    wait_idle(&handle, &router_id, "part A fault injection turn settled");
    assert!(hook_fired.load(Ordering::SeqCst));
    handle.set_after_worker_strict_enqueue_before_ledger_hook(None);
    drop(handle);

    // Cold reopen BEFORE draining or replaying: boot() + AcceptanceQueue must
    // already recover origin_message_id, router_session_id, and DispatchRecord.
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    let q1_msg_id = format!("submission-{:032x}", 20101_u128);
    let works_after_boot = reopened.child_works(&router_id);
    assert_eq!(works_after_boot.len(), 1, "worker must survive boot");
    let wid_a = works_after_boot[0].work_id.clone();

    let queue = AcceptanceQueue::new(root.to_path_buf());
    let persisted_rcpts: Vec<_> = queue
        .all()
        .unwrap()
        .into_iter()
        .filter(|r| !r.cancelled)
        .collect();
    assert_eq!(persisted_rcpts.len(), 1);
    let rcpt_a = persisted_rcpts[0].clone();
    assert_eq!(
        rcpt_a.router_session_id.as_deref(),
        Some(router_id.as_str())
    );
    assert_eq!(
        rcpt_a.origin_message_id.as_deref(),
        Some(q1_msg_id.as_str())
    );
    assert_eq!(
        rcpt_a.dispatch_request_id.as_deref(),
        Some("req-crash-split-1")
    );

    let eng = lock(&reopened.inner.engine).clone().unwrap();
    let recovered_rec = eng
        .lookup_dispatch_request(&router_id, "req-crash-split-1")
        .expect("boot must reconcile interrupted dispatch ledger entry");
    assert_eq!(recovered_rec.worker_id, wid_a);
    assert_eq!(recovered_rec.receipt_id, rcpt_a.id);
    assert_eq!(
        recovered_rec.origin_message_id.as_deref(),
        Some(q1_msg_id.as_str())
    );

    // Replaying the exact same dispatch_work tool call must deduplicate to
    // (wid_a, rcpt_a.id) and NOT spawn a second worker or receipt.
    let tool = super::router::dispatch_work_tool(
        Arc::downgrade(&reopened.inner),
        router_id.clone(),
    );
    let replay_ctx = flowy_agent_core::ToolRunContext {
        signal: CancelToken::new(),
        agent_id: Some(router_id.clone()),
        cwd: None,
        todos: None,
        submission_id: Some(q1_msg_id),
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };
    let replay_res = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-crash-1".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "brief": "查深圳天气-fault",
                "request_id": "req-crash-split-1",
                "mode": "read_only"
            }),
        },
        replay_ctx.clone(),
    ));
    let replay_val = match replay_res {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected dedup success, got {other:?}")
        }
    };
    assert_eq!(replay_val["deduplicated"].as_bool(), Some(true));
    assert_eq!(replay_val["work_id"].as_str(), Some(wid_a.as_str()));
    assert_eq!(replay_val["receipt_id"].as_str(), Some(rcpt_a.id.as_str()));
    assert_eq!(reopened.child_works(&router_id).len(), 1);

    // Same request_id with changed payload still rejects with IDEMPOTENCY_CONFLICT.
    let conflict_res = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-crash-2".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "brief": "篡改后的不同任务",
                "request_id": "req-crash-split-1",
                "mode": "read_only"
            }),
        },
        replay_ctx,
    ));
    assert!(
        matches!(
            conflict_res,
            flowy_agent_core::ToolExecutionResult::Error { ref code, .. }
                if code == "IDEMPOTENCY_CONFLICT"
        ),
        "payload mismatch on recovered request_id must fail: {conflict_res:?}"
    );

    // Part B1: Replay of the same tool call WITHOUT `request_id` (same
    // (submission_id, call_id)) deduplicates to 1 worker without polluting
    // `SessionRecord::dispatch_requests`.
    let q_noreq_sub = format!("submission-{:032x}", 20102_u128);
    reopened
        .submit_router_message(&router_id, 20102, "no-req-anchor")
        .unwrap();
    wait_idle(&reopened, &router_id, "no-req anchor turn settled");
    let no_req_ctx = flowy_agent_core::ToolRunContext {
        signal: CancelToken::new(),
        agent_id: Some(router_id.clone()),
        cwd: None,
        todos: None,
        submission_id: Some(q_noreq_sub),
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };
    let first_no_req = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-same-call".into(),
            name: "dispatch_work".into(),
            arguments: json!({"brief": "无request_id重复调用", "mode": "read_only"}),
        },
        no_req_ctx.clone(),
    ));
    let second_no_req = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-same-call".into(),
            name: "dispatch_work".into(),
            arguments: json!({"brief": "无request_id重复调用", "mode": "read_only"}),
        },
        no_req_ctx,
    ));
    let v1 = match first_no_req {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("first no-req failed: {other:?}")
        }
    };
    let v2 = match second_no_req {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("second no-req failed: {other:?}")
        }
    };
    assert_eq!(v1["deduplicated"].as_bool(), Some(false));
    assert_eq!(v2["deduplicated"].as_bool(), Some(true));
    assert_eq!(v1["work_id"], v2["work_id"]);
    assert_eq!(v1["receipt_id"], v2["receipt_id"]);
    assert!(
        eng.session(&router_id)
            .unwrap()
            .dispatch_requests
            .keys()
            .all(|k| k == "req-crash-split-1"),
        "omitting request_id must not pollute SessionRecord::dispatch_requests"
    );

    // Part B2: Drain Part A/B1 receipts, then submit TWO independent turns with
    // identical text `"查深圳天气"` (20103 & 20104) -> BOTH must run cleanly
    // with distinct Worker sessions, distinct receipts/attempts/submissions,
    // and matching origin_message_id attribution in persisted SessionRecord.
    reopened.set_autonomous_drain(true);
    let before_same_text = reopened.child_works(&router_id).len();
    reopened
        .submit_router_message(&router_id, 20103, "查深圳天气")
        .unwrap();
    wait_idle(&reopened, &router_id, "first same-text dispatch");
    reopened
        .submit_router_message(&router_id, 20104, "查深圳天气")
        .unwrap();
    wait_idle(&reopened, &router_id, "second same-text dispatch");

    let q3_origin = format!("submission-{:032x}", 20103_u128);
    let q4_origin = format!("submission-{:032x}", 20104_u128);
    wait_until(
        Duration::from_secs(5),
        || {
            let eng = lock(&reopened.inner.engine).clone().unwrap();
            let children = eng.child_sessions(&router_id);
            let has_q3 = children.iter().any(|c| {
                c.submission_attributions.values().any(|a| {
                    a.origin_message_id.as_deref() == Some(q3_origin.as_str())
                        && a.attempt_id.is_some()
                        && a.receipt_id.is_some()
                })
            });
            let has_q4 = children.iter().any(|c| {
                c.submission_attributions.values().any(|a| {
                    a.origin_message_id.as_deref() == Some(q4_origin.as_str())
                        && a.attempt_id.is_some()
                        && a.receipt_id.is_some()
                })
            });
            has_q3 && has_q4 && !reopened.has_busy_session()
        },
        "both independent same-text workers completed with distinct origin attribution",
    );
    assert_eq!(reopened.child_works(&router_id).len(), before_same_text + 2);

    // Part C: CardResume preserves original question `origin_message_id`.
    let q5_origin = format!("submission-{:032x}", 20105_u128);
    reopened
        .submit_router_message(&router_id, 20105, "改A股报告")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !reopened.root_pending_cards(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "disambiguation card parked on Q5",
    );
    let router_rec_parked = eng.session(&router_id).unwrap();
    let card_id = router_rec_parked.pending_cards[0].card_id().to_owned();
    assert_eq!(
        router_rec_parked
            .card_origins
            .get(&card_id)
            .map(String::as_str),
        Some(q5_origin.as_str()),
        "parked card must preserve Q5 origin_message_id"
    );
    reopened
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id,
            selection: CardSelection::Disambiguate {
                object_ids: vec!["opt-a".into()],
            },
        })
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            eng.child_sessions(&router_id).iter().any(|c| {
                c.submission_attributions.values().any(|a| {
                    a.origin_message_id.as_deref() == Some(q5_origin.as_str())
                        && !c.submission_outcomes.is_empty()
                })
            })
        },
        "worker dispatched after CardResume retains original Q5 origin_message_id",
    );
}

#[test]
fn stage2_card_suspension_red_error_suppression_single_batch_dedup_and_crash_resume()
 {
    let root = temp_dir("stage2-card-resume");
    let gate = PromptGate::new();
    let dispatched_after_ask = Arc::new(AtomicUsize::new(0));
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let worker_execs_c = Arc::clone(&worker_execs);
    let ask_opening =
        "我先确认一下报告的侧重，然后再派 Worker 去抓取当日行情数据。";

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "帮我写一份今日A股报告"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::TextThenToolCalls(
                        ask_opening.to_owned(),
                        vec![
                            (
                                "c-ask-2".into(),
                                "ask_user_choice".into(),
                                json!({
                                    "prompt": "请选择报告侧重",
                                    "impact_boundary": "仅按所选方向生成",
                                    "allow_multi": false,
                                    "options": [
                                        {"object_id": "focus-idx", "label": "大盘指数与资金"},
                                        {"object_id": "focus-sec", "label": "板块轮动"}
                                    ]
                                }),
                            ),
                            (
                                "c-disp-blocked".into(),
                                "dispatch_work".into(),
                                json!({
                                    "brief": "挂起时同一批禁止派发",
                                    "mode": "read_only"
                                }),
                            ),
                        ],
                    );
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-after-card-ok".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "抓取当日行情并生成A股报告",
                            "request_id": "req-stage2-ashare",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user == "真实工具报错测试"
                    && req.last_tool_result.is_none()
                {
                    // Invalid args -> PreToolDecision::Deny -> genuine tool error
                    return MockReply::ToolCalls(vec![(
                        "c-bad-ask".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "",
                            "options": []
                        }),
                    )]);
                }
                if req.last_user == "同文独立回复测试-1"
                    || req.last_user == "同文独立回复测试-2"
                {
                    return MockReply::Text("好的，没问题".into());
                }
                return MockReply::Text("ok".into());
            }
            worker_execs_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("worker-ashare-done".into())
        }),
    );

    // Part A: Same-turn text + [ask_user_choice, dispatch_work] suspends:
    // - 0 child works dispatched in the suspended batch
    // - 0 red ToolResult(is_error: true) for USER_CHOICE_REQUIRED in live or rebuild
    // - streamed opening assistant text emitted strictly ONCE (not duplicated!)
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 20201, "帮我写一份今日A股报告")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.session_status(&router_id).is_busy()
        },
        "A-share clarification card parked cleanly",
    );
    assert_eq!(dispatched_after_ask.load(Ordering::SeqCst), 0);
    assert_eq!(
        handle.child_works(&router_id).len(),
        0,
        "suspended ask_user_choice batch must launch zero downstream dispatches"
    );
    let live_lines = handle.session_lines(&router_id);
    let red_ctrl_errors = live_lines
        .iter()
        .filter(|l| {
            matches!(
                l,
                ChatLine::ToolResult { text, is_error: true }
                    if text.contains("USER_CHOICE_REQUIRED")
                        || text.contains("TOOL_APPROVAL_REQUIRED")
            )
        })
        .count();
    assert_eq!(
        red_ctrl_errors, 0,
        "suspension control signal must not render as red error in main feed: {live_lines:?}"
    );
    let opening_count = live_lines
        .iter()
        .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text == ask_opening))
        .count();
    assert_eq!(
        opening_count, 1,
        "streamed assistant message before card suspend must not duplicate: {live_lines:?}"
    );

    // Part B: Double-click guard + crash between card removal & resume submit.
    let card_id = handle.root_pending_cards(&router_id)[0]
        .card
        .card_id()
        .to_owned();
    // Inject crash before resume submit (after card removal / resolution checkpoint).
    handle.set_before_card_resume_submit_hook(Some(Arc::new(|_s, _c| {
        Err("INJECTED_CRASH_BEFORE_CARD_RESUME")
    })));
    let crashed_res = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec!["focus-idx".into()],
        },
    });
    assert_eq!(crashed_res, Err("INJECTED_CRASH_BEFORE_CARD_RESUME"));
    // Second rapid click while removed/pending must NOT resume twice.
    let dup_click = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id,
        selection: CardSelection::Disambiguate {
            object_ids: vec!["focus-sec".into()],
        },
    });
    assert!(dup_click.is_err(), "duplicate click must be rejected");
    handle.set_before_card_resume_submit_hook(None);
    drop(handle);

    // First reopen WITHOUT key/turns enabled -> clickable card MUST be preserved!
    let offline_reopened =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    assert_eq!(
        offline_reopened.root_pending_cards(&router_id).len(),
        1,
        "crash before resume commit must restore clickable card when turns are unavailable"
    );
    drop(offline_reopened);

    // Simulate second crash with same selection, then reopen WITH server enabled ->
    // original selection recovers and runs Worker cleanly ONCE!
    let live_reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    live_reopened.set_autonomous_drain(true);
    let card_id2 = live_reopened.root_pending_cards(&router_id)[0]
        .card
        .card_id()
        .to_owned();
    live_reopened.set_before_card_resume_submit_hook(Some(Arc::new(
        |_s, _c| Err("INJECTED_CRASH_BEFORE_CARD_RESUME"),
    )));
    let _ = live_reopened.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: card_id2,
        selection: CardSelection::Disambiguate {
            object_ids: vec!["focus-idx".into()],
        },
    });
    drop(live_reopened);

    let recovered =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    recovered.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            !recovered.child_works(&router_id).is_empty()
                && worker_execs.load(Ordering::SeqCst) == 1
                && !recovered.has_busy_session()
        },
        "saved disambiguation choice auto-resumes and finishes Worker once after crash",
    );
    assert_eq!(
        worker_execs.load(Ordering::SeqCst),
        1,
        "recovered card selection must execute Worker strictly once"
    );

    // Cold UI index removal check: control signal must stay folded (`is_error == false`)
    // and opening assistant bubble must still appear once after history rebuild.
    drop(recovered);
    let _ = std::fs::remove_file(root.join("ui").join("index.json"));
    let recovered =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    let rebuilt_lines = recovered.session_lines(&router_id);
    assert_eq!(
        rebuilt_lines
            .iter()
            .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text == ask_opening))
            .count(),
        1
    );
    assert_eq!(
        rebuilt_lines
            .iter()
            .filter(|l| matches!(l, ChatLine::ToolResult { text, is_error: true } if text.contains("USER_CHOICE_REQUIRED")))
            .count(),
        0
    );

    // Part C: Genuine tool error (`INVALID_ARGS`) MUST still surface as `is_error: true`,
    // and two independent turns returning identical text must BOTH keep their bubbles!
    recovered
        .submit_router_message(&router_id, 20202, "真实工具报错测试")
        .unwrap();
    wait_idle(&recovered, &router_id, "real tool error settled");
    let after_err_lines = recovered.session_lines(&router_id);
    assert!(
        after_err_lines.iter().any(|l| matches!(
            l,
            ChatLine::ToolResult { text, is_error: true }
                if text.contains("INVALID_ARGS")
        )),
        "real tool errors must remain visible: {after_err_lines:?}"
    );

    recovered
        .submit_router_message(&router_id, 20203, "同文独立回复测试-1")
        .unwrap();
    wait_idle(&recovered, &router_id, "independent same-text 1");
    recovered
        .submit_router_message(&router_id, 20204, "同文独立回复测试-2")
        .unwrap();
    wait_idle(&recovered, &router_id, "independent same-text 2");
    let final_lines = recovered.session_lines(&router_id);
    let same_text_bubbles = final_lines
        .iter()
        .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text == "好的，没问题"))
        .count();
    assert_eq!(
        same_text_bubbles, 2,
        "two independent identical assistant messages must both be kept: {final_lines:?}"
    );
}

#[test]
fn stage2_tool_approval_crash_preserves_card_and_revalidates_auth() {
    let root = temp_dir("stage2-tool-approval-crash");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-auth",
            "sessions": [
                {
                    "id": "r-auth",
                    "title": "Auth Router",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "messages": [{
                        "id": "u-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "执行扩展工具"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-auth",
                    "title": "Auth Worker",
                    "titled": true,
                    "updated_at": 110,
                    "role": "worker",
                    "root_session_id": "r-auth",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-tool-1",
                        "created_at_ms": 110,
                        "tool_name": "custom_ext_write",
                        "target_summary": "remote endpoint",
                        "args_hash": "hash-ext-1",
                        "risk_reason": "mutating extension call",
                        "command_preview": "custom_ext_write()"
                    }],
                    "messages": [{
                        "id": "u-w1",
                        "role": "user",
                        "content": [{"type": "text", "text": "run extension"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompts_c = Arc::clone(&prompts);
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            prompts_c.lock().unwrap().push(req.last_user.clone());
            MockReply::Text("revalidated".into())
        }),
    );

    let h1 = AgentHandle::with_config(root.to_path_buf(), server.config());
    h1.set_before_card_resume_submit_hook(Some(Arc::new(|_, _| {
        Err("INJECTED_CRASH_BEFORE_TOOL_RESUME")
    })));
    let crash = h1.apply_card_action(CardAction::ResolveCard {
        session_id: "w-auth".into(),
        card_id: "card-tool-1".into(),
        selection: CardSelection::ApproveTool {
            args_hash: "hash-ext-1".into(),
        },
    });
    assert_eq!(crash, Err("INJECTED_CRASH_BEFORE_TOOL_RESUME"));
    drop(h1);

    // Offline reopen restores clickable ToolApproval card rather than losing or auto-running it.
    let offline =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    assert_eq!(offline.root_pending_cards("r-auth").len(), 1);
    drop(offline);

    // Simulate second crash with online config, then reopen WITH server enabled:
    // ToolApproval MUST NOT auto-execute without re-checking auth; it restores the card
    // and upon click enforces missing provider approval binding (`[ApprovalInvalidated]`).
    let h2 = AgentHandle::with_config(root.to_path_buf(), server.config());
    h2.set_before_card_resume_submit_hook(Some(Arc::new(|_, _| {
        Err("INJECTED_CRASH_BEFORE_TOOL_RESUME")
    })));
    let _ = h2.apply_card_action(CardAction::ResolveCard {
        session_id: "w-auth".into(),
        card_id: "card-tool-1".into(),
        selection: CardSelection::ApproveTool {
            args_hash: "hash-ext-1".into(),
        },
    });
    drop(h2);

    let online = AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(online.root_pending_cards("r-auth").len(), 1);
    assert!(
        prompts.lock().unwrap().is_empty(),
        "ToolApproval must never auto-resume bypassing auth check after crash"
    );
    online
        .apply_card_action(CardAction::ResolveCard {
            session_id: "w-auth".into(),
            card_id: "card-tool-1".into(),
            selection: CardSelection::ApproveTool {
                args_hash: "hash-ext-1".into(),
            },
        })
        .unwrap();
    wait_idle(&online, "w-auth", "tool approval revalidation finished");
    let seen = prompts.lock().unwrap().clone();
    assert!(
        seen.iter().any(|p| p.contains("[ApprovalInvalidated]")
            && p.contains("provider approval missing or runtime restarted")),
        "post-restart provider approval must fail-closed through original auth check: {seen:?}"
    );
}

#[test]
fn stage3_deterministic_failure_settles_dead_immediately_without_backoff_or_manual_retry()
 {
    use std::sync::atomic::AtomicUsize;

    let cases: [(&str, u16, &str); 4] = [
        (
            "500-moderation",
            500,
            "data_inspection_failed: inappropriate input",
        ),
        ("401-auth", 401, "invalid_api_key"),
        (
            "403-quota",
            403,
            "insufficient_quota: credit balance exhausted",
        ),
        (
            "invalid-args",
            400,
            "INVALID_ARGS: missing required field `city`",
        ),
    ];

    for (label, status, msg) in cases {
        let root = temp_dir(&format!("stage3-det-{label}"));
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let msg_owned = msg.to_owned();
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, _g| {
                if req.tool_names.iter().any(|n| n == "query_work_status") {
                    return MockReply::Text("ok".into());
                }
                calls_c.fetch_add(1, Ordering::SeqCst);
                MockReply::HttpStatus(status, msg_owned.clone())
            }),
        );
        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        let wid = handle.create_home_session().unwrap();
        let queue = AcceptanceQueue::new(root.to_path_buf());
        let receipt = queue
            .accept_strict(&wid, label, Some(label), now_ms())
            .unwrap();
        handle.set_autonomous_drain(true);

        wait_until(
            Duration::from_secs(5),
            || {
                handle.receipt_state(&receipt.id) == Some(ReceiptState::Dead)
                    && !handle.has_busy_session()
            },
            &format!("deterministic failure settled for {label}"),
        );

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{label}: deterministic failure must execute strictly once"
        );
        let final_rcpt = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            final_rcpt.attempts, 1,
            "{label}: deterministic failure must not burn retry budget"
        );
        assert_eq!(
            handle.receipt_state(&receipt.id),
            Some(ReceiptState::Dead),
            "{label}: deterministic failure must settle Dead immediately instead of Retrying"
        );
        assert!(
            handle
                .apply_card_action(CardAction::RetryDeadReceipt {
                    receipt_id: receipt.id,
                })
                .is_err(),
            "{label}: manual RetryDeadReceipt must refuse blind replay of deterministic failure"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{label}: blocked manual retry must not invoke provider again"
        );
    }
}

#[test]
fn stage3_mutating_timeout_verifies_first_blocks_blind_replay_and_reuses_delivery_retry()
 {
    use std::sync::atomic::AtomicUsize;

    // Part A (§6.4 #3): External mutating tool commits write_count == 1 and
    // times out -> response lost -> automatic retry, manual retry, and reopen
    // must keep actual write_count == 1 when remote outcome remains unknown.
    let root = temp_dir("stage3-ext-timeout-guard");
    let ext_writes = Arc::new(AtomicUsize::new(0));
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if req.tool_names.iter().any(|n| n == "query_work_status") {
                return MockReply::Text("ok".into());
            }
            if req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "call-ext-1".into(),
                    "ext_write_record".into(),
                    json!({"id": "rec-42"}),
                )]);
            }
            MockReply::HttpStatus(
                504,
                "gateway timeout after upstream call".into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.register_tool_provider(Arc::new(TimeoutWriteToolProvider {
        ext_writes: Arc::clone(&ext_writes),
    }));
    let wid = handle.create_home_session().unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue
        .accept_strict(&wid, "execute ext write", Some("req-ext-1"), now_ms())
        .unwrap();

    handle.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            matches!(
                handle.receipt_state(&receipt.id),
                Some(ReceiptState::Dead)
            ) && !handle.has_busy_session()
        },
        "mutating timeout receipt must stop retrying and settle Dead/needs_verification",
    );
    assert_eq!(
        ext_writes.load(Ordering::SeqCst),
        1,
        "timeout after mutating external write must NEVER auto-replay write_count -> 2"
    );

    let manual_retry = handle.apply_card_action(CardAction::RetryDeadReceipt {
        receipt_id: receipt.id.clone(),
    });
    assert!(
        manual_retry.is_err(),
        "manual RetryDeadReceipt must reject unverified mutating effect: {manual_retry:?}"
    );
    assert_eq!(ext_writes.load(Ordering::SeqCst), 1);
    drop(handle);

    // Restart with autonomous_drain enabled + re-registered provider: still
    // keeps needs_verification and refuses duplicate execution across restarts.
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.register_tool_provider(Arc::new(TimeoutWriteToolProvider {
        ext_writes: Arc::clone(&ext_writes),
    }));
    reopened.set_autonomous_drain(true);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(
        reopened.receipt_state(&receipt.id),
        Some(ReceiptState::Dead),
        "reopened handle must keep unverified mutating receipt Dead"
    );
    assert!(
        reopened
            .apply_card_action(CardAction::RetryDeadReceipt {
                receipt_id: receipt.id,
            })
            .is_err()
    );
    assert_eq!(
        ext_writes.load(Ordering::SeqCst),
        1,
        "post-restart manual retry must still keep actual write count at 1"
    );
    drop(reopened);

    // Part B: Dead receipt bound to an already-committed DeliveryCommit MUST
    // reuse retry_delivery instead of re-queueing an LLM turn!
    let root_deliv = temp_dir("stage3-reuse-delivery-retry");
    let llm_calls = Arc::new(AtomicUsize::new(0));
    let llm_calls_c = Arc::clone(&llm_calls);
    let server_deliv = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |_req, _g| {
            llm_calls_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("should not rerun LLM".into())
        }),
    );
    let h_deliv = AgentHandle::with_config(
        root_deliv.to_path_buf(),
        server_deliv.config(),
    );
    let sid = h_deliv.create_home_session().unwrap();
    let sub_id = format!("submission-{:032x}", 30301_u128);
    let store = h_deliv.artifact_store().unwrap();
    let out_dir = root_deliv.0.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("weather.md"), "# weather output\n").unwrap();
    let art_rec = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: out_dir,
            relative_path: "weather.md".into(),
            source_relative_path: "weather.md".into(),
            conversation_import: false,
            session_id: sid.clone(),
            submission_id: sub_id.clone(),
            tool_call_id: "call-deliv-1".into(),
            delivery_key: "weather".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    drop(h_deliv);

    let mut idx =
        flowy_agent_core::SessionIndex::load(root_deliv.0.as_path()).unwrap();
    {
        let rec = idx.get_mut(&sid).unwrap();
        rec.status = TurnState::Idle;
        rec.messages.push(flowy_agent_core::Message {
            id: sub_id.clone(),
            role: Role::User,
            content: vec![flowy_agent_core::ContentBlock::text("make report")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.delivery_commits.push(flowy_agent_core::DeliveryCommit {
            session_id: sid.clone(),
            submission_id: sub_id.clone(),
            artifact_ids: vec![art_rec.artifact_id],
            completed_successfully: true,
            committed_at_ms: 1,
            origin: SessionOrigin::Home,
            origin_title_snapshot: "Home".into(),
            dependency: None,
        });
    }
    idx.save(root_deliv.0.as_path()).unwrap();
    let q_deliv = AcceptanceQueue::new(root_deliv.to_path_buf());
    let dead_rcpt = q_deliv
        .accept_strict(&sid, "make report", Some("req-deliv"), now_ms())
        .unwrap();
    let claimed = q_deliv
        .take(&dead_rcpt.id, "att-d1", now_ms(), 5_000)
        .unwrap()
        .unwrap();
    q_deliv
        .bind(&dead_rcpt.id, "att-d1", &sid, &sub_id, now_ms())
        .unwrap();
    q_deliv.give_up(&dead_rcpt.id, "att-d1", now_ms()).unwrap();
    drop(claimed);

    let h_deliv2 = AgentHandle::with_config(
        root_deliv.to_path_buf(),
        server_deliv.config(),
    );
    // Put live status in DeliveryFailed so retry_delivery is active.
    {
        let mut live = lock(&h_deliv2.inner.state.live);
        if let Some(s) = live.get_mut(&sid) {
            s.status = TurnStatus::DeliveryFailed;
        }
    }
    let retry_outcome =
        h_deliv2.apply_card_action(CardAction::RetryDeadReceipt {
            receipt_id: dead_rcpt.id,
        });
    assert_eq!(
        retry_outcome,
        Ok(CardActionOutcome::DeliveryRetried),
        "existing DeliveryCommit must reuse DeliveryRetried instead of re-running LLM"
    );
    assert_eq!(
        llm_calls.load(Ordering::SeqCst),
        0,
        "delivery retry must never re-invoke LLM"
    );
}

#[test]
fn stage3_cancel_news_during_backoff_stops_reclaim_while_weather_completes() {
    use std::sync::atomic::AtomicUsize;

    let root = temp_dir("stage3-cancel-news-backoff");
    let gate = Arc::new(PromptGate::new());
    let news_calls = Arc::new(AtomicUsize::new(0));
    let news_calls_c = Arc::clone(&news_calls);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            if req.tool_names.iter().any(|n| n == "query_work_status") {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("深圳天气")
                {
                    return MockReply::ToolCalls(vec![(
                        "call-w".into(),
                        "dispatch_work".into(),
                        json!({"brief": "查询深圳天气", "mode": "read_only"}),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user.contains("今日新闻")
                {
                    return MockReply::ToolCalls(vec![(
                        "call-n".into(),
                        "dispatch_work".into(),
                        json!({"brief": "抓取今日新闻", "mode": "read_only"}),
                    )]);
                }
                return MockReply::Text("好的，已在后台处理。".into());
            }
            if req.last_user.contains("抓取今日新闻") {
                news_calls_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::HttpStatus(
                    503,
                    "temporarily unavailable: rate limit".into(),
                );
            }
            gate.enter_and_wait("weather-worker");
            MockReply::Text("深圳今天晴，24°C。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle.set_autonomous_drain(true);

    handle
        .submit_router_message(&router_id, 30401, "深圳天气")
        .unwrap();
    handle
        .submit_router_message(&router_id, 30402, "今日新闻")
        .unwrap();

    // Wait until weather starts running and news hits Retrying backoff on attempt 1.
    let queue = AcceptanceQueue::new(root.to_path_buf());
    wait_until(
        Duration::from_secs(5),
        || {
            let news_retrying =
                queue.all().unwrap_or_default().iter().any(|r| {
                    r.text.contains("抓取今日新闻")
                        && r.state_at(now_ms()) == ReceiptState::Retrying
                });
            let weather_started = gate
                .inner
                .lock()
                .unwrap()
                .arrived
                .iter()
                .any(|k| k == "weather-worker");
            news_retrying && weather_started
        },
        "news entered Retrying backoff while weather active",
    );

    let news_work = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.title.contains("今日新闻"))
        .expect("news child work present");
    let news_rcpt = queue
        .all()
        .unwrap()
        .into_iter()
        .find(|r| r.text.contains("抓取今日新闻"))
        .unwrap();

    // Cancel ONLY news while it is backing off; weather must finish normally!
    handle.cancel_work(&router_id, &news_work.work_id).unwrap();
    assert_eq!(
        handle.receipt_state(&news_rcpt.id),
        Some(ReceiptState::Cancelled)
    );

    gate.release("weather-worker");
    wait_until(
        Duration::from_secs(5),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.title.contains("深圳天气")
                    && matches!(
                        w.state,
                        ChildWorkState::Delivered | ChildWorkState::Completed
                    )
            }) && !handle.has_busy_session()
        },
        "weather worker completed after news cancelled",
    );

    // Wait past default backoff window to prove cancelled news is NEVER reclaimed.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        news_calls.load(Ordering::SeqCst),
        1,
        "cancelled news task during backoff must never be reclaimed"
    );
    let works = handle.child_works(&router_id);
    let news_after = works
        .iter()
        .find(|w| w.work_id == news_work.work_id)
        .unwrap();
    assert_eq!(news_after.state, ChildWorkState::Stopped);
    assert_ne!(news_after.state, ChildWorkState::Queued);
}

#[test]
fn stage3_external_write_verified_applied_completes_without_duplicate_write() {
    use std::sync::atomic::AtomicUsize;

    let root = temp_dir("stage3-ext-verified-applied");
    let ext_writes = Arc::new(AtomicUsize::new(0));
    let verifier_checks = Arc::new(AtomicUsize::new(0));
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if req.tool_names.iter().any(|n| n == "query_work_status") {
                return MockReply::Text("ok".into());
            }
            if req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "call-ext-verify".into(),
                    "ext_write_record".into(),
                    json!({"id": "rec-verified"}),
                )]);
            }
            MockReply::HttpStatus(
                504,
                "gateway timeout after upstream call".into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.register_tool_provider(Arc::new(TimeoutWriteToolProvider {
        ext_writes: Arc::clone(&ext_writes),
    }));
    let writes_probe = Arc::clone(&ext_writes);
    let checks_probe = Arc::clone(&verifier_checks);
    handle.set_external_effect_verifier(Some(Arc::new(move |_effect| {
        checks_probe.fetch_add(1, Ordering::SeqCst);
        if writes_probe.load(Ordering::SeqCst) == 1 {
            flowy_agent_core::EffectVerification::ConfirmedApplied {
                summary: Some("remote record confirmed".into()),
            }
        } else {
            flowy_agent_core::EffectVerification::NotApplied
        }
    })));
    let wid = handle.create_home_session().unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue
        .accept_strict(&wid, "execute and verify", Some("req-v1"), now_ms())
        .unwrap();

    handle.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            handle.receipt_state(&receipt.id) == Some(ReceiptState::Completed)
                && !handle.has_busy_session()
        },
        "verified applied external effect settles Completed without re-execution",
    );
    assert_eq!(verifier_checks.load(Ordering::SeqCst), 1);
    assert_eq!(ext_writes.load(Ordering::SeqCst), 1);
}

#[test]
fn stage4_out_of_order_and_revised_worker_anchor_results_strictly_once() {
    let root = temp_dir("stage4-ooo-revise");
    let gate = PromptGate::new();
    let weather_rev = Arc::new(AtomicUsize::new(0));
    let wr_c = Arc::clone(&weather_rev);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            if is_router_req(req) {
                if req.last_user.contains("查深圳天气")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-s4-weather".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "weather-query-v1",
                            "request_id": "req-s4-weather-v1",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user.contains("看今日科技新闻")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-s4-news".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "news-query-v1",
                            "request_id": "req-s4-news-v1",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("查深圳天气")
                {
                    return MockReply::Text("我已派工查询深圳天气。".into());
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("看今日科技新闻")
                {
                    return MockReply::Text(
                        "我已派工整理今日科技新闻。".into(),
                    );
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("26℃")
                        || req.last_user.contains("weather-query-v1")
                    {
                        return MockReply::Text(
                            "天气总结：深圳今日晴 26℃（来源：https://weather.example.com）"
                                .into(),
                        );
                    }
                    if req.last_user.contains("24℃")
                        || req.last_user.contains("weather-query-v2")
                    {
                        return MockReply::Text(
                            "修订天气总结：阵雨 24℃（来源：https://weather-v2.example.com）"
                                .into(),
                        );
                    }
                    return MockReply::Text(
                        "新闻结论：今日科技三条快讯。来源：https://news.example.com"
                            .into(),
                    );
                }
                return MockReply::Text("ok".into());
            }

            // Worker requests
            if req.last_user.contains("news-query-v1") {
                return MockReply::Text(
                    "新闻结论：今日科技三条快讯。来源：https://news.example.com"
                        .into(),
                );
            }
            if req.last_user.contains("weather-query-v2") {
                wr_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text(
                    "修订后深圳天气：阵雨 24℃（来源：https://weather-v2.example.com 截至：19:15 缺项：风速）"
                        .into(),
                );
            }
            if req.last_user.contains("weather-query-v1") {
                wr_c.fetch_add(1, Ordering::SeqCst);
                gate.enter_and_wait("stage4-weather-v1-hold");
                return MockReply::Text(
                    "深圳今日晴 26℃（来源：https://weather.example.com 截至：19:00 缺项：无）"
                        .into(),
                );
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // Q1: Shenzhen weather (zero files) held on gate
    handle
        .submit_router_message(&router_id, 4001, "查深圳天气")
        .unwrap();
    gate.wait_for_key("stage4-weather-v1-hold", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "Q1 router ack settled");

    // Q2: Today's tech news finishes FIRST while Q1 is still running!
    handle
        .submit_router_message(&router_id, 4002, "看今日科技新闻")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.session_lines(&router_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("新闻结论：今日科技三条快讯"))
            }) && !handle.session_status(&router_id).is_busy()
        },
        "Q2 news completed first",
    );

    // Release Q1 weather -> completes OUT OF ORDER AFTER Q2!
    gate.release("stage4-weather-v1-hold");
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("26℃"))
                })
        },
        "Q1 zero-file weather arrived in router chat",
    );

    let weather_wid = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| {
            let lines = handle.session_lines(&w.work_id);
            lines.iter().any(|l| {
                matches!(l, ChatLine::User { text, .. } | ChatLine::Assistant { text, .. } if text.contains("26℃") || text.contains("weather-query-v1"))
            })
        })
        .map(|w| w.work_id)
        .expect("weather worker id");

    let assert_weather_under_q1 =
        |lines: &[ChatLine], needle: &str, ctx: &str| {
            let q1 = lines
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "查深圳天气"))
            .expect("Q1 user line");
            let q2 = lines
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "看今日科技新闻"))
            .expect("Q2 user line");
            let weather_hits: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter_map(|(idx, l)| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains(needle))
                    .then_some(idx)
            })
            .collect();
            assert_eq!(
                weather_hits.len(),
                1,
                "{ctx}: expected '{needle}' strictly ONCE, got {weather_hits:?} in {lines:?}"
            );
            assert!(
                q1 < weather_hits[0] && weather_hits[0] < q2,
                "{ctx}: weather result ({}) must anchor under Q1 ({q1}) BEFORE Q2 ({q2}): {lines:?}",
                weather_hits[0]
            );
        };

    assert_weather_under_q1(
        &handle.session_lines(&router_id),
        "26℃",
        "out-of-order session_lines",
    );
    assert_weather_under_q1(
        &handle.lines(),
        "26℃",
        "out-of-order active lines",
    );

    // Revise the SAME Worker (`rev=2`) anchored to Q1 -> updates IN-PLACE (24℃ replaces 26℃).
    let v1_sub = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == weather_wid)
        .and_then(|_| {
            flowy_agent_core::SessionIndex::load(&root)
                .ok()
                .and_then(|idx| idx.get(&weather_wid).cloned())
                .and_then(|rec| {
                    rec.submission_attributions.keys().next().cloned()
                })
        });
    handle
        .revise_work(
            &router_id,
            &weather_wid,
            "weather-query-v2",
            "req-s4-weather-v2",
        )
        .expect("revise same weather worker");
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("24℃"))
                })
        },
        "revised weather v2 settled",
    );

    let after_rev = handle.session_lines(&router_id);
    assert_weather_under_q1(&after_rev, "24℃", "revised v2 session_lines");
    assert!(
        !after_rev
            .iter()
            .any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("26℃"))),
        "revised v2 must replace stale 26℃ in-place under Q1: {after_rev:?}"
    );

    // Duplicate and stale rev=1 events must never resurrect 26℃ or add duplicates.
    handle.inject_work_event_for_test(
        &router_id,
        &weather_wid,
        v1_sub,
        Some(1),
    );
    std::thread::sleep(Duration::from_millis(120));
    let after_stale = handle.session_lines(&router_id);
    assert_weather_under_q1(&after_stale, "24℃", "after stale rev=1 replay");
    assert!(
        !after_stale
            .iter()
            .any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("26℃"))),
        "stale rev=1 event must not overwrite v2: {after_stale:?}"
    );
    // Duplicate rev=2 replay must not duplicate the updated Q1 result either.
    handle.inject_work_event_for_test(&router_id, &weather_wid, None, Some(2));
    std::thread::sleep(Duration::from_millis(80));
    assert_weather_under_q1(
        &handle.lines(),
        "24℃",
        "duplicate rev=2 replay active lines",
    );

    // Durable SessionRecord preserves committed body, origin_message_id, sources,
    // timestamp, and missing items even when artifact_ids is empty.
    let saved_idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let router_rec = saved_idx.get(&router_id).unwrap();
    let weather_saved = router_rec
        .question_results
        .iter()
        .find(|r| r.worker_id == weather_wid)
        .expect("saved weather QuestionResultRecord");
    assert_eq!(weather_saved.contract_revision, 2);
    assert!(weather_saved.body.contains("24℃"));
    assert!(
        weather_saved
            .sources
            .iter()
            .any(|s| s == "https://weather-v2.example.com")
    );
    assert_eq!(weather_saved.data_timestamp.as_deref(), Some("19:15"));
    assert_eq!(weather_saved.missing_items, vec!["风速".to_owned()]);
    assert!(weather_saved.origin_message_id.is_some());
    assert_eq!(weather_saved.artifact_ids, Vec::<String>::new());
}

#[test]
fn stage4_crash_boundaries_compaction_index_rebuild_and_offline_router_recovery()
 {
    let root = temp_dir("stage4-crash-recover");
    let gate = PromptGate::new();
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let we_c = Arc::clone(&worker_execs);

    // Phase 1: run Q1 weather (zero-file) + Q2 news with failing Router announcement
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("查深圳天气")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-c-weather".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "crash-weather-brief",
                            "request_id": "req-crash-weather",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user.contains("看今日新闻")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-c-news".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "crash-news-brief",
                            "request_id": "req-crash-news",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::HttpStatus(
                        500,
                        "router offline during announce".into(),
                    );
                }
                return MockReply::Text("收到，已安排后台处理。".into());
            }
            if req.last_user.contains("crash-weather-brief") {
                we_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text(
                    "深圳离线恢复结论：多云 25℃（来源：https://offline.weather.example）"
                        .into(),
                );
            }
            MockReply::Text("新闻简报：两条重要公告。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 4101, "查深圳天气")
        .unwrap();
    wait_idle(&handle, &router_id, "Q1 queued");
    handle
        .submit_router_message(&router_id, 4102, "看今日新闻")
        .unwrap();
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 2
                && handle
                    .child_works(&router_id)
                    .iter()
                    .all(|w| w.state == ChildWorkState::Completed)
        },
        "both workers finished initially",
    );
    let works = handle.child_works(&router_id);
    let weather_wid = works
        .iter()
        .find(|w| {
            handle.session_lines(&w.work_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("25℃"))
            })
        })
        .expect("weather worker")
        .work_id
        .clone();
    drop(handle);
    drop(server);

    // Simulate Boundary 1 ("conclusion saved, queue not updated"): seed an uncommitted
    // Running lease with expired deadline for the same weather worker & submission.
    let core_idx =
        flowy_agent_core::SessionIndex::load(&root).expect("load history");
    let weather_sub = core_idx
        .get(&weather_wid)
        .and_then(|r| r.submission_attributions.keys().next().cloned())
        .expect("weather submission id");
    let weather_origin = core_idx
        .get(&weather_wid)
        .and_then(|r| r.submission_attributions.get(&weather_sub))
        .and_then(|a| a.origin_message_id.clone())
        .expect("weather origin_message_id");
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let past = now_ms().saturating_sub(120_000);
    let crash_rcpt = queue
        .accept_strict_with_origin(
            &weather_wid,
            "crash-weather-brief",
            Some("req-crash-boundary-1"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(router_id.clone()),
                origin_message_id: Some(weather_origin),
                ..Default::default()
            },
            past,
        )
        .unwrap();
    queue
        .take(&crash_rcpt.id, "att-crash-1", past, 10)
        .unwrap()
        .unwrap();
    queue
        .bind(
            &crash_rcpt.id,
            "att-crash-1",
            &weather_wid,
            &weather_sub,
            past,
        )
        .unwrap();
    // Protect an already-completed Worker while the result ledger cannot be saved.
    let recovery = AgentHandle::new(root.to_path_buf());
    let new_receipt = queue
        .accept_strict_with_origin(
            &weather_wid,
            "history write failure",
            None,
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(router_id.clone()),
                origin_message_id: core_idx
                    .get(&weather_wid)
                    .and_then(|r| r.submission_attributions.get(&weather_sub))
                    .and_then(|a| a.origin_message_id.clone()),
                ..Default::default()
            },
            past + 100,
        )
        .unwrap();
    queue
        .take(&new_receipt.id, "att-storage-fail", past + 100, 10)
        .unwrap()
        .unwrap();
    queue
        .bind(
            &new_receipt.id,
            "att-storage-fail",
            &weather_wid,
            &weather_sub,
            past + 100,
        )
        .unwrap();
    let history_path = flowy_agent_core::SessionIndex::path(&root);
    let backup = history_path.with_extension("saved");
    std::fs::rename(&history_path, &backup).unwrap();
    std::fs::create_dir(&history_path).unwrap();
    let engine = lock(&recovery.inner.engine).clone().unwrap();
    let mut blocked = std::collections::BTreeSet::new();
    super::queue::reconcile_committed_acceptances(
        &recovery.inner.state,
        &engine,
        &[],
        &mut blocked,
    );
    assert!(blocked.contains(&new_receipt.id));
    let retained = queue.get(&new_receipt.id).unwrap().unwrap();
    assert!(retained.completed_at_ms.is_none());
    assert_eq!(
        retained.submission_id.as_deref(),
        Some(weather_sub.as_str())
    );
    std::fs::remove_dir(&history_path).unwrap();
    std::fs::rename(backup, history_path).unwrap();
    drop(recovery);

    // Delete UI index to simulate "index not written before crash".
    let _ = std::fs::remove_file(crate::index::SessionIndex::path(&root));

    // Reopen with Router LLM permanently 500 AND worker counter reset to 0!
    worker_execs.store(0, Ordering::SeqCst);
    let offline_gate = PromptGate::new();
    let we_c2 = Arc::clone(&worker_execs);
    let offline_server = RouterMockServer::start(
        Arc::clone(&offline_gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                return MockReply::HttpStatus(500, "router unavailable".into());
            }
            we_c2.fetch_add(1, Ordering::SeqCst);
            MockReply::HttpStatus(
                500,
                "should not rerun saved conclusion".into(),
            )
        }),
    );
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), offline_server.config());
    reopened.set_autonomous_drain(true);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        worker_execs.load(Ordering::SeqCst),
        0,
        "Boundary 1: worker with saved conclusion must NOT rerun on crash recovery"
    );
    assert_eq!(
        reopened.receipt_state(&crash_rcpt.id),
        Some(ReceiptState::Completed),
        "Boundary 1: saved conclusion must reconcile uncommitted lease to Completed"
    );

    // Compact AcceptanceQueue past retention limit AND delete index.json, then reopen
    // completely disconnected (`LlmConfig::default()` — Router 100% unavailable).
    for ix in 0..205_u64 {
        let r = queue
            .accept(Some("filler-compact"), "filler", past + ix + 1)
            .unwrap();
        let att = format!("att-fill-{ix}");
        queue.take(&r.id, &att, past + ix + 1, 5_000).unwrap();
        queue.complete(&r.id, &att, past + ix + 2).unwrap();
    }
    let _ = queue.compact_with_thresholds(1, 0);
    drop(reopened);
    drop(offline_server);
    let _ = std::fs::remove_file(crate::index::SessionIndex::path(&root));

    let offline_handle = AgentHandle::new(root.to_path_buf());
    let lines = offline_handle.session_lines(&router_id);
    let q1 = lines
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text == "查深圳天气"),
        )
        .expect("Q1 survives index rebuild");
    let q2 = lines
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text == "看今日新闻"),
        )
        .expect("Q2 survives index rebuild");
    let weather_hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("25℃"))
                .then_some(idx)
        })
        .collect();
    assert_eq!(
        weather_hits.len(),
        1,
        "offline/compacted recovery must show Q1 zero-file weather result strictly ONCE: {lines:?}"
    );
    assert!(
        q1 < weather_hits[0] && weather_hits[0] < q2,
        "rebuilt weather answer ({}) must sit under Q1 ({q1}) before Q2 ({q2}): {lines:?}",
        weather_hits[0]
    );
    let _ = core_idx;
}

#[test]
fn stage5_tc01_and_tc06_prompt_copy_hygiene_and_event_gating() {
    let root = temp_dir("stage5-tc01-tc06");
    let gate = PromptGate::new();
    let announce_batches = Arc::new(Mutex::new(Vec::<String>::new()));
    let ab_c = Arc::clone(&announce_batches);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    ab_c.lock().unwrap().push(req.last_user.clone());
                    g.record_arrival("stage5-announce");
                    let evidence = req
                        .last_user
                        .lines()
                        .find_map(|line| line.strip_prefix("result_evidence="))
                        .and_then(|line| {
                            serde_json::from_str::<serde_json::Value>(line).ok()
                        });
                    return MockReply::Text(
                        evidence
                            .as_ref()
                            .and_then(|data| data["body"].as_str())
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
                if req.last_user.contains("17 乘以 23") {
                    g.record_arrival("simple-math-answered");
                    return MockReply::Text("17 乘以 23 等于 391。".into());
                }
                if req.last_user.contains("今日A股报告")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::TextThenToolCalls(
                        "好的，我来为你整理今天的A股市场速览。".into(),
                        vec![(
                            "c-ashare-1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "整理今日A股报告（使用默认今日收盘或最新盘中口径、主要指数/成交额/板块资金与缺项标注），保存并交付 Markdown 报告。",
                                "mode": "read_write",
                                "request_id": "req-stage5-ashare"
                            }),
                        )],
                    );
                }
                if req.last_user.contains("可取消任务")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::TextThenToolCalls(
                        "好，我开始准备这项分析。".into(),
                        vec![(
                            "c-cancel-target".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "hold-to-cancel-stage5",
                                "mode": "read_only",
                                "request_id": "req-stage5-cancel"
                            }),
                        )],
                    );
                }
                // After `dispatch_work` returns receipt, Router yields quietly
                // instead of emitting a duplicate `dispatched (work_id w-...)` bubble!
                return MockReply::Text(String::new());
            }

            if req.last_user.contains("hold-to-cancel-stage5") {
                g.enter_and_wait("stage5-cancel-worker");
                return MockReply::Text("never".into());
            }

            // A-share deliverable Worker writes into the turn output directory + publishes markdown report.
            match req.last_tool_result.as_deref() {
                None => {
                    let out_dir = req
                        .system_prompt
                        .split("current turn output directory: ")
                        .nth(1)
                        .and_then(|s| s.split(". Use write_file").next())
                        .expect(
                            "Worker must receive current turn output directory",
                        );
                    let report_path = std::path::Path::new(out_dir)
                        .join("a_share_report.md")
                        .display()
                        .to_string();
                    MockReply::ToolCalls(vec![(
                        "w-write-ashare".into(),
                        "write_file".into(),
                        json!({
                            "path": report_path,
                            "content": "# 今日A股市场速览\n\n来源：https://finance.example.com/a-share\n截至：2026-11-28 15:00\n缺项：北向资金盘中实时明细\n"
                        }),
                    )])
                }
                Some(res)
                    if res.contains("artifact_id")
                        || res.contains("staged") =>
                {
                    g.record_arrival("ashare-delivered");
                    MockReply::Text(
                        "今日A股报告已完成。来源：https://finance.example.com/a-share 截至：2026-11-28 15:00 缺项：北向资金盘中实时明细。"
                            .into(),
                    )
                }
                Some(_) => MockReply::ToolCalls(vec![(
                    "w-pub-ashare".into(),
                    "publish_file".into(),
                    json!({
                        "path": "a_share_report.md",
                        "delivery_key": "a_share_report.md",
                        "display_name": "a_share_report.md"
                    }),
                )]),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1) Prompt hygiene check: direct simple question rule, TC-01 reasonable
    // defaults rule, single-ack rule, and strict ban on jargon/IDs/control codes.
    let prompt_false = super::router::build_router_system_prompt(
        &handle.inner,
        &router_id,
        false,
    );
    assert!(
        prompt_false.contains("answer directly")
            && prompt_false.contains("without calling `dispatch_work`"),
        "Router prompt must instruct direct answering for simple questions: {prompt_false}"
    );
    assert!(
        prompt_false.contains("reasonable, reversible defaults")
            || prompt_false.contains("reasonable defaults"),
        "Router prompt must instruct sensible defaults for open-ended report tasks (TC-01): {prompt_false}"
    );
    assert!(
        prompt_false.contains("work_id")
            && prompt_false.contains("USER_CHOICE_REQUIRED")
            && prompt_false.contains("NEVER"),
        "Router prompt must explicitly forbid exposing Worker/work_id/w-.../control tokens to users: {prompt_false}"
    );

    // 2) Host sanitizer check (`render_question_result_text` / leaked jargon).
    let leaked_rec = flowy_agent_core::QuestionResultRecord {
        result_key: "r-leak".into(),
        origin_message_id: Some("u1".into()),
        worker_id: "w-1795768112373002".into(),
        worker_title: "w-1795768112373002".into(),
        receipt_id: Some("rcpt-1".into()),
        attempt_id: None,
        submission_id: Some("sub-1".into()),
        contract_revision: 1,
        body: "我派个后台 Worker (work_id w-1795768112373002) 查询结束：\n深圳晴，26°C。\nUSER_CHOICE_REQUIRED: awaiting".into(),
        sources: vec!["https://weather.example.com".into()],
        data_timestamp: Some("2026-11-28 15:00".into()),
        missing_items: Vec::new(),
        artifact_ids: Vec::new(),
        is_error: false,
        updated_at_ms: 1,
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        ..Default::default()
    };
    let clean_rendered =
        super::work_events::render_question_result_text(&leaked_rec);
    assert!(
        clean_rendered.contains("深圳晴，26°C"),
        "clean result must keep conclusion: {clean_rendered}"
    );
    assert!(
        !clean_rendered.contains("Worker")
            && !clean_rendered.contains("work_id")
            && !clean_rendered.contains("w-1795768112373002")
            && !clean_rendered.contains("USER_CHOICE_REQUIRED"),
        "rendered user bubble must strip Worker/work_id/w-.../control codes: {clean_rendered}"
    );

    // 3) Live Turn 1: simple math question answers directly (0 child works, 0 cards).
    handle
        .submit_router_message(&router_id, 20501, "17 乘以 23 等于多少？")
        .unwrap();
    gate.wait_for_key("simple-math-answered", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "simple math settled");
    assert_eq!(handle.child_works(&router_id).len(), 0);
    assert_eq!(handle.root_pending_cards(&router_id).len(), 0);

    // 4) Live Turn 2 (TC-01): A-share report proceeds with defaults, 0 clarification
    // cards, direct committed deliverable result + sources + missing_items, and
    // 0 unnecessary WorkEventBatch LLM calls on a single-worker result.
    handle
        .submit_router_message(
            &router_id,
            20502,
            "帮我写一份今日A股报告并保存为 Markdown 文件",
        )
        .unwrap();
    gate.wait_for_key("ashare-delivered", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(
                        l,
                        ChatLine::Assistant { text, .. }
                            if text.contains("https://finance.example.com/a-share")
                                && text.contains("北向资金盘中实时明细")
                    )
                })
        },
        "tc01 committed result & evidence visible immediately without WorkEventBatch",
    );

    assert_eq!(handle.root_pending_cards(&router_id).len(), 0);
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].state, ChildWorkState::Delivered);
    assert_eq!(works[0].delivered_artifact_ids.len(), 1);
    let batches = announce_batches.lock().unwrap().clone();
    assert!(
        batches.is_empty(),
        "single deliverable with body & missing items must not trigger extra WorkEventBatch synthesis: {batches:?}"
    );
    let router_lines = handle.session_lines(&router_id);
    let ashare_user_pos = router_lines
        .iter()
        .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("今日A股报告")))
        .expect("ashare user line");
    let ashare_assistant_bubbles: Vec<&str> = router_lines[ashare_user_pos..]
        .iter()
        .filter_map(|l| match l {
            ChatLine::Assistant { text, .. } if !text.trim().is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        ashare_assistant_bubbles.len(),
        2,
        "expected exactly 1 ack + 1 final synthesized answer for TC-01: {ashare_assistant_bubbles:?}"
    );
    for bubble in &ashare_assistant_bubbles {
        assert!(
            !bubble.contains("Worker")
                && !bubble.contains("work_id")
                && !bubble.contains("w-"),
            "default bubble leaked internal terms: {bubble}"
        );
    }

    // 5) Cancelled background task updates status cleanly without spurious WorkEventBatch chatter.
    let prior_batches = announce_batches.lock().unwrap().len();
    handle
        .submit_router_message(&router_id, 20503, "跑一个可取消任务")
        .unwrap();
    gate.wait_for_key("stage5-cancel-worker", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "cancel turn dispatched");
    let cancel_wid = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Running)
        .expect("running cancel target")
        .work_id;
    handle.cancel_work(&router_id, &cancel_wid).unwrap();
    gate.release("stage5-cancel-worker");
    wait_until(
        Duration::from_secs(5),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.work_id == cancel_wid && w.state == ChildWorkState::Stopped
            })
        },
        "cancelled worker settled stopped",
    );
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        announce_batches.lock().unwrap().len(),
        prior_batches,
        "explicit cancellation should update state in-place without triggering extra LLM WorkEventBatch chatter"
    );
}

#[test]
fn stage3_tool_admission_denies_when_effect_journal_cannot_be_written() {
    let root = temp_dir("effect-admission-failure");
    let handle = AgentHandle::new(root.to_path_buf());
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue.accept(Some("worker"), "write", 1_000).unwrap();
    queue
        .take(&receipt.id, "attempt-guard", 1_001, 30_000)
        .unwrap()
        .unwrap();
    let hook =
        super::guards::build_pre_tool_hook(super::guards::PreToolHookSpec {
            session_id: "worker".into(),
            submission_id: None,
            claim: Some((receipt.id.clone(), "attempt-guard".into())),
            expected_task_version: None,
            dependency_context: None,
            staging_output: None,
            cwd: root.to_path_buf(),
            origin: flowy_agent_core::SessionOrigin::Home,
            state: Arc::clone(&handle.inner.state),
            registry: flowy_agent_core::ToolRegistry::new(),
            providers: Vec::new(),
            mounted_provenance: std::collections::HashMap::new(),
            process_nonce: "test-nonce".into(),
            force_reconfirm_tools: std::collections::BTreeSet::new(),
        });
    let journal = AcceptanceQueue::path(&root);
    let backup = journal.with_extension("saved");
    std::fs::rename(&journal, &backup).unwrap();
    std::fs::create_dir(&journal).unwrap();
    let args = json!({"path": "a.txt", "content": "hello"});
    assert!(matches!(hook("call", "write_file", &args),
        flowy_agent_core::PreToolDecision::Deny { reason }
            if reason.starts_with("EFFECT_NOT_RECORDED:")));
    std::fs::remove_dir(&journal).unwrap();
    std::fs::rename(backup, journal).unwrap();
    let no_effects: [flowy_agent_core::PendingExternalEffect; 0] = [];
    assert_eq!(
        queue.get(&receipt.id).unwrap().unwrap().pending_effects,
        no_effects
    );
    assert_eq!(
        hook("call", "write_file", &args),
        flowy_agent_core::PreToolDecision::Allow
    );
    assert_eq!(
        queue.get(&receipt.id).unwrap().unwrap().pending_effects[0].call_id,
        "call"
    );
}

// =========================================================================
// Batch 2 Test 2: Router direct dispatch_work block + ask_user_choice check
// + crash recovery after selection + stale target notice + unique target ok
// =========================================================================
#[test]
fn batch2_dispatch_gate_stale_target_crash_recovery_and_unique_target_continues()
 {
    let root = temp_dir("batch2-gate-recover-unique");
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("old")).unwrap();
    let docs_spec = ws.join("docs/spec.md");
    let old_spec = ws.join("old/spec.md");
    let docs_plan = ws.join("docs/plan.md");
    let old_plan = ws.join("old/plan.md");
    let unique_note = ws.join("unique_note.md");
    std::fs::write(&docs_spec, "spec v1\n").unwrap();
    std::fs::write(&old_spec, "spec v1\n").unwrap();
    std::fs::write(&docs_plan, "plan p1\n").unwrap();
    std::fs::write(&old_plan, "plan p1\n").unwrap();
    std::fs::write(&unique_note, "status: pending\n").unwrap();

    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let gate = PromptGate::new();
    let spec_worker_execs = Arc::new(AtomicUsize::new(0));
    let spec_worker_execs_c = Arc::clone(&spec_worker_execs);
    let unique_had_shell = Arc::new(AtomicBool::new(false));
    let unique_had_shell_c = Arc::clone(&unique_had_shell);
    let forged_ask_rejected = Arc::new(AtomicBool::new(false));
    let forged_ask_rejected_c = Arc::clone(&forged_ask_rejected);
    let ask_forged_once = Arc::new(AtomicBool::new(false));
    let ask_forged_once_c = Arc::clone(&ask_forged_once);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "修改 spec.md 的版本"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-spec-direct".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "修改 spec.md 的版本",
                            "mode": "read_write",
                            "request_id": "req-spec-direct"
                        }),
                    )]);
                }
                if req.last_user == "修改 plan.md 的内容"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-plan-direct".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "修改 plan.md 的内容",
                            "mode": "read_write",
                            "request_id": "req-plan-direct"
                        }),
                    )]);
                }
                if req.last_user == "把 unique_note.md 里的 status 改成 done"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-unique".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 unique_note.md 里的 status 改成 done",
                            "mode": "read_write",
                            "request_id": "req-unique-note"
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
                {
                    if res.contains("docs/spec.md")
                        && !ask_forged_once_c.swap(true, Ordering::SeqCst)
                    {
                        return MockReply::ToolCalls(vec![(
                            "c-ask-forged".into(),
                            "ask_user_choice".into(),
                            json!({
                                "prompt": "请选择要修改的 spec.md",
                                "options": [
                                    { "object_id": "file:deadbeef00000000", "label": "forged/spec.md" }
                                ]
                            }),
                        )]);
                    }
                    let json_start = res
                        .find('{')
                        .expect("AMBIGUOUS_TARGET_REQUIRES_CHOICE includes JSON payload");
                    let payload: Value =
                        serde_json::from_str(&res[json_start..]).unwrap();
                    let opts: Vec<Value> = payload["candidates"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| {
                            json!({
                                "object_id": c["object_id"],
                                // Intentionally pass fake label; host must replace with verified rel_path.
                                "label": "untrusted-label",
                                "anchor_summary": c["anchor_summary"],
                                "extension": c["extension"],
                            })
                        })
                        .collect();
                    return MockReply::ToolCalls(vec![(
                        "c-ask-real".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "工作区存在多个同名文件，请点击确认：",
                            "options": opts
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("INVALID_TARGET_CANDIDATE")
                {
                    forged_ask_rejected_c.store(true, Ordering::SeqCst);
                    // Now request a fresh blocked dispatch to pull valid JSON candidates.
                    return MockReply::ToolCalls(vec![(
                        "c-spec-retry".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "修改 spec.md 的版本",
                            "mode": "read_write",
                            "request_id": "req-spec-direct-2"
                        }),
                    )]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    let chosen_id = req
                        .last_user
                        .split(|ch: char| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    '[' | ']'
                                        | '('
                                        | ')'
                                        | ','
                                        | '`'
                                        | '='
                                        | '"'
                                        | '\''
                                )
                        })
                        .find(|tok| tok.starts_with("file:"))
                        .expect("confirmed file candidate id")
                        .to_owned();
                    return MockReply::ToolCalls(vec![(
                        "c-spec-run".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "更新选定 spec.md 为 v2",
                            "mode": "read_write",
                            "request_id": "req-spec-run",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text("任务已完成。".into());
                }
                return MockReply::Text("处理完毕。".into());
            }

            // Workers
            if req.last_user.contains("unique_note.md") {
                if req.tool_names.iter().any(|t| t == shell_tool_name) {
                    unique_had_shell_c.store(true, Ordering::SeqCst);
                }
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "w-uniq".into(),
                        "edit_file".into(),
                        json!({
                            "path": "unique_note.md",
                            "old_string": "status: pending",
                            "new_string": "status: done"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "unique_note.md 已更新为 done。".into(),
                );
            }

            if req.last_tool_result.is_none() {
                spec_worker_execs_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::ToolCalls(vec![(
                    "w-spec-edit".into(),
                    "edit_file".into(),
                    json!({
                        "path": "docs/spec.md",
                        "old_string": "spec v1",
                        "new_string": "spec v2"
                    }),
                )]);
            }
            MockReply::Text("docs/spec.md 已更新为 spec v2。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-b2-2".into(),
            root: ws.clone(),
        })
        .unwrap();
    handle.set_autonomous_drain(true);

    // 1. Ambiguous spec.md -> dispatch blocked -> forged ask rejected -> canonical options parked.
    handle
        .submit_router_message(&router_id, 9201, "修改 spec.md 的版本")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.session_status(&router_id).is_busy()
        },
        "spec.md disambiguation card parked cleanly",
    );
    assert!(forged_ask_rejected.load(Ordering::SeqCst));
    assert_eq!(spec_worker_execs.load(Ordering::SeqCst), 0);
    let PendingCard::Disambiguation {
        card_id, options, ..
    } = &handle.root_pending_cards(&router_id)[0].card
    else {
        panic!("expected disambiguation card");
    };
    let docs_spec_opt = options
        .iter()
        .find(|o| o.label == "docs/spec.md")
        .expect("host enforces verified rel_path label docs/spec.md");
    assert!(options.iter().any(|o| o.label == "old/spec.md"));

    // 2. Crash right after clicking docs/spec.md -> reopen resumes and runs Worker ONCE.
    handle.set_before_card_resume_submit_hook(Some(Arc::new(|_s, _c| {
        Err("INJECTED_CRASH_AFTER_LOCK")
    })));
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![docs_spec_opt.object_id.clone()],
            },
        }),
        Err("INJECTED_CRASH_AFTER_LOCK")
    );
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![docs_spec_opt.object_id.clone()],
            },
        }),
        Err("notice.card_not_found")
    );
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            spec_worker_execs.load(Ordering::SeqCst) == 1
                && !reopened.has_busy_session()
                && std::fs::read_to_string(&docs_spec)
                    .is_ok_and(|s| s.contains("spec v2"))
        },
        "crash recovery executes selected docs/spec.md write strictly once",
    );
    assert_eq!(spec_worker_execs.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(&old_spec).unwrap(), "spec v1\n");

    // 3. Stale target on disk before click -> notice.target_changed_reselect, 0 writes.
    reopened
        .submit_router_message(&router_id, 9202, "修改 plan.md 的内容")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !reopened.root_pending_cards(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "plan.md card parked",
    );
    let PendingCard::Disambiguation {
        card_id: plan_card_id,
        options: plan_opts,
        ..
    } = &reopened.root_pending_cards(&router_id)[0].card
    else {
        panic!("expected plan.md disambiguation card");
    };
    let docs_plan_id = plan_opts
        .iter()
        .find(|o| o.label == "docs/plan.md")
        .unwrap()
        .object_id
        .clone();
    std::fs::write(&docs_plan, "plan p1 modified externally\n").unwrap();
    let stale_res = reopened.apply_card_action(CardAction::ResolveCard {
        session_id: router_id,
        card_id: plan_card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![docs_plan_id],
        },
    });
    assert_eq!(stale_res, Err("notice.target_changed_reselect"));
    assert_eq!(
        std::fs::read_to_string(&docs_plan).unwrap(),
        "plan p1 modified externally\n"
    );
    assert_eq!(std::fs::read_to_string(&old_plan).unwrap(), "plan p1\n");

    // 4. Unique single file in workspace continues directly with zero clarification card.
    let unique_router = reopened
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-b2-unique".into(),
            root: ws,
        })
        .unwrap();
    reopened
        .submit_router_message(
            &unique_router,
            9203,
            "把 unique_note.md 里的 status 改成 done",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !reopened.has_busy_session()
                && std::fs::read_to_string(&unique_note)
                    .is_ok_and(|s| s.contains("status: done"))
        },
        "unique target updates directly with zero ambiguity card",
    );
    assert_eq!(reopened.root_pending_cards(&unique_router).len(), 0);
    assert!(
        unique_had_shell.load(Ordering::SeqCst),
        "unique non-disambiguated Worker preserves full toolset"
    );
}

#[test]
fn sanitize_user_facing_text_preserves_fence_newlines() {
    let raw = "参考链接：https://docs.flowyaipc.com/guides/quickstart\n\n```bash\ncurl -sSL 'https://api.flowyaipc.com/v1/market/quotes?symbols=NVDA'\n```\n\n以上内容来自 Worker 会话 w-1795768112373002 的结果。";
    let sanitized = super::work_events::sanitize_user_facing_text(raw);
    assert!(
        sanitized.contains("quickstart\n\n```bash\n"),
        "expected double newline preserved before opening fence, got: {sanitized:?}"
    );
    assert!(
        sanitized.contains("\n```\n\n以上内容来自"),
        "expected double newline preserved after closing fence, got: {sanitized:?}"
    );
    assert!(!sanitized.contains("w-1795768112373002"));
    assert!(!sanitized.contains("Worker"));
}

#[test]
fn sanitize_user_facing_text_removes_target_scope_diagnostics_from_prose() {
    let raw = "请确认修改范围（`notice.target_scope_too_broad`）。\nTARGET_SCOPE_TOO_BROAD: This requires editing two files.";
    assert_eq!(
        super::work_events::sanitize_user_facing_text(raw),
        "请确认修改范围。\nThis requires editing two files."
    );
}

// =========================================================================
// Round 2 T01 Failing Baseline Fixtures (F1 / F2 / F3 / F0-live)
// =========================================================================

#[test]
fn round2_t01_f1_continuous_revision_crash_window_recovery_and_legacy_fallback()
{
    let root = temp_dir("round2-t01-f1");
    let report = root.join("report.md");
    std::fs::write(&report, "日期：初始\n").unwrap();

    let gate = PromptGate::new();
    let report_v1_writes = Arc::new(AtomicUsize::new(0));
    let report_v1_writes_c = Arc::clone(&report_v1_writes);
    let report_v2_writes = Arc::new(AtomicUsize::new(0));
    let report_v2_writes_c = Arc::clone(&report_v2_writes);
    let report_v3_writes = Arc::new(AtomicUsize::new(0));
    let report_v3_writes_c = Arc::clone(&report_v3_writes);
    let weather_execs = Arc::new(AtomicUsize::new(0));
    let weather_execs_c = Arc::clone(&weather_execs);
    let report_for_v1 = report.clone();
    let report_for_v2 = report.clone();
    let report_for_v3 = report.clone();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "把 report.md 的日期改为 8 月"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f1-a1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-a-8月",
                            "mode": "read_write",
                            "request_id": "req-f1-a-v1"
                        }),
                    )]);
                }
                if req.last_user == "查北京天气"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f1-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-b-weather",
                            "mode": "read_only",
                            "request_id": "req-f1-b"
                        }),
                    )]);
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("8 月")
                {
                    return MockReply::Text(
                        "已派发 report.md 日期修改。".into(),
                    );
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("北京天气")
                {
                    return MockReply::Text("已派发北京天气查询。".into());
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("11月")
                        || req.last_user.contains("worker-a-11月")
                    {
                        return MockReply::Text(
                            "已按要求将 report.md 日期更新为 11 月。".into(),
                        );
                    }
                    if req.last_user.contains("20℃") {
                        return MockReply::Text(
                            "北京今日晴 20℃（来源：https://weather.example.com）。"
                                .into(),
                        );
                    }
                    return MockReply::Text("后台任务已更新。".into());
                }
                return MockReply::Text("收到。".into());
            }

            if req.last_user.contains("worker-b-weather") {
                weather_execs_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text(
                    "北京今日晴 20℃（来源：https://weather.example.com 截至：10:00 缺项：无）"
                        .into(),
                );
            }
            if req.last_user.contains("worker-a-11月") {
                report_v3_writes_c.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&report_for_v3, "日期：11月\n").unwrap();
                g.record_arrival("f1-a-v3-ran");
                return MockReply::Text("已完成 11月 修改。".into());
            }
            if req.last_user.contains("worker-a-10月") {
                g.record_arrival("f1-a-v2-entered");
                g.enter_and_wait("f1-a-v2-hold");
                report_v2_writes_c.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&report_for_v2, "日期：10月\n").unwrap();
                return MockReply::Text("已完成 10月 修改。".into());
            }
            if req.last_user.contains("worker-a-8月") {
                g.record_arrival("f1-a-v1-entered");
                g.enter_and_wait("f1-a-v1-hold");
                report_v1_writes_c.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&report_for_v1, "日期：8月\n").unwrap();
                return MockReply::Text("已完成 8月 修改。".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1. Start A (v1: 8月) + independent B (weather).
    handle
        .submit_router_message(
            &router_id,
            50101,
            "把 report.md 的日期改为 8 月",
        )
        .unwrap();
    gate.wait_for_key("f1-a-v1-entered", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "A v1 router ack settled");

    let w_a = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id.starts_with("w-"))
        .map(|w| w.work_id)
        .expect("worker A id");

    handle
        .submit_router_message(&router_id, 50102, "查北京天气")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            weather_execs.load(Ordering::SeqCst) == 1
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("20℃"))
                })
        },
        "independent B completed once",
    );

    // 2. Revise A 8月 -> 10月 cleanly, let v1 exit and v2 enter running state.
    let gate_v1_rel = Arc::clone(&gate);
    let rel_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        gate_v1_rel.release("f1-a-v1-hold");
    });
    let rev_10 = handle
        .revise_work(&router_id, &w_a, "worker-a-10月", "corr-f1-10")
        .expect("first revision 8月->10月 registered");
    rel_thread.join().unwrap();
    gate.wait_for_key("f1-a-v2-entered", Duration::from_secs(5));

    // 3. Consecutive revision 10月 -> 11月 while v2 is active/held + deterministic
    //    crash injected AFTER cancelling v2 BEFORE writing new receipt to queue.
    //    Host MUST have already durably persisted `11月` (v3) in `revision_ledger`
    //    BEFORE cancelling v2 and MUST recover + execute `11月` cleanly on reopen.
    handle.set_before_revise_enqueue_hook(Some(Arc::new(|_, _| {
        Err("INJECTED_CRASH_AFTER_CANCEL")
    })));
    let rev_handle_result =
        handle.revise_work(&router_id, &w_a, "worker-a-11月", "corr-f1-11");
    assert_eq!(rev_handle_result, Err("INJECTED_CRASH_AFTER_CANCEL"));
    handle.set_before_revise_enqueue_hook(None);
    let pre_restart_child = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == w_a)
        .expect("w_a before restart");
    assert_eq!(pre_restart_child.contract_revision, Some(3));
    gate.release("f1-a-v2-hold");
    drop(handle);

    // Reopen host (normal restart + recovery of registered revision).
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(8),
        || {
            report_v3_writes.load(Ordering::SeqCst) >= 1
                && !reopened.has_busy_session()
                && reopened.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("11月") || text.contains("11 月"))
                })
        },
        "11月 revision recovered and settled after restart",
    );

    assert_ne!(rev_10.receipt_id, "");
    assert_eq!(
        reopened
            .child_works(&router_id)
            .iter()
            .find(|w| w.work_id == w_a)
            .and_then(|w| w.contract_revision),
        Some(3),
        "A must carry durable version revision 3 (8月=v1 -> 10月=v2 -> 11月=v3) after restart"
    );
    assert_eq!(report_v3_writes.load(Ordering::SeqCst), 1);
    assert_eq!(weather_execs.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(&report).unwrap(), "日期：11月\n");

    // 4. Late v1/v2 replay must never overwrite v3 (11月).
    reopened.inject_work_event_for_test(&router_id, &w_a, None, Some(1));
    reopened.inject_work_event_for_test(&router_id, &w_a, None, Some(2));
    thread::sleep(Duration::from_millis(80));
    let lines = reopened.session_lines(&router_id);
    assert!(
        lines.iter().any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("11月") || text.contains("11 月"))),
        "late v1/v2 must never replace 11月: {lines:?}"
    );

    // 5. Legacy compat: worker record missing `submission_attributions[sub]`
    //    (with optional WorkContract = None) still anchors to origin_message_id.
    drop(reopened);
    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let legacy_worker_id = "w-legacy-no-sub-attr";
    let origin_sub = format!("submission-{:032x}", 50101_u128);
    let legacy_sub = format!("submission-{:032x}", 99101_u128);
    let mut sessions = idx.sessions;
    sessions.push(flowy_agent_core::SessionRecord {
        id: legacy_worker_id.into(),
        title: "历史无归属映射任务".into(),
        titled: true,
        updated_at: now_ms(),
        role: SessionRole::Worker,
        root_session_id: Some(router_id.clone()),
        status: flowy_agent_core::TurnState::Completed,
        work_contract: None,
        messages: vec![
            flowy_agent_core::Message {
                id: legacy_sub,
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text("历史任务")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-legacy-ok".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "历史兼容结论-已回传",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        receipt_attributions: BTreeMap::from([(
            "rcpt-legacy-1".into(),
            flowy_agent_core::SubmissionAttribution {
                router_session_id: Some(router_id.clone()),
                origin_message_id: Some(origin_sub),
                dispatch_identity: None,
                receipt_id: Some("rcpt-legacy-1".into()),
                attempt_id: None,
            },
        )]),
        ..Default::default()
    });
    flowy_agent_core::SessionIndex {
        active: Some(router_id.clone()),
        sessions,
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();
    let legacy_reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        legacy_reopened
            .session_work_status(legacy_worker_id)
            .is_some(),
        "legacy worker with work_contract: None must remain inspectable"
    );
    assert!(
        legacy_reopened.session_lines(&router_id).iter().any(
            |l| matches!(l, ChatLine::User { text, .. } if text.contains("8 月"))
        ),
        "legacy compatibility recovery must keep original question intact"
    );
}

#[test]
fn round2_t01_f2_two_cards_out_of_order_duplicate_and_stale_restart() {
    let root = temp_dir("round2-t01-f2-cards");
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    let docs_report = ws.join("docs/report.md");
    let archive_report = ws.join("archive/report.md");
    let docs_budget = ws.join("docs/budget.md");
    let archive_budget = ws.join("archive/budget.md");
    std::fs::write(&docs_report, "report 9月\n").unwrap();
    std::fs::write(&archive_report, "report 9月\n").unwrap();
    std::fs::write(&docs_budget, "budget 9月\n").unwrap();
    std::fs::write(&archive_budget, "budget 9月\n").unwrap();

    let report_execs = Arc::new(AtomicUsize::new(0));
    let report_execs_c = Arc::clone(&report_execs);
    let budget_execs = Arc::new(AtomicUsize::new(0));
    let budget_execs_c = Arc::clone(&budget_execs);
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    let chosen_id = req
                        .last_user
                        .split(|ch: char| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    '[' | ']'
                                        | '('
                                        | ')'
                                        | ','
                                        | '`'
                                        | '='
                                        | '"'
                                        | '\''
                                )
                        })
                        .find(|tok| tok.starts_with("file:"))
                        .expect("file candidate in resume prompt")
                        .to_owned();
                    let is_budget = req.last_user.contains("budget.md");
                    return MockReply::ToolCalls(vec![(
                        if is_budget { "c-b2" } else { "c-r1" }.into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": if is_budget { "edit-budget" } else { "edit-report" },
                            "mode": "read_write",
                            "request_id": if is_budget { "req-budget" } else { "req-report" },
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                return MockReply::Text("已派发修改。".into());
            }
            if req.last_user.contains("edit-budget") {
                if req.last_tool_result.is_none() {
                    budget_execs_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w-edit-b".into(),
                        "edit_file".into(),
                        json!({
                            "path": "archive/budget.md",
                            "old_string": "budget 9月",
                            "new_string": "budget 10月"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "archive/budget.md 已改成 10月。".into(),
                );
            }
            if req.last_user.contains("edit-report") {
                report_execs_c.fetch_add(1, Ordering::SeqCst);
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    // Seed TWO disambiguation cards anchored to Q1 (report.md) and Q2 (budget.md).
    let handle0 = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle0
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-cards".into(),
            root: ws.clone(),
        })
        .unwrap();
    drop(handle0);

    let cand = |path: &str, origin: &str| {
        super::target_scope::verify_workspace_regular_file(
            &ws,
            path,
            Some(origin),
        )
        .unwrap()
    };
    let o1 = format!("submission-{:032x}", 50301_u128);
    let o2 = format!("submission-{:032x}", 50302_u128);
    let c_r_docs = cand("docs/report.md", &o1);
    let c_r_arch = cand("archive/report.md", &o1);
    let c_b_docs = cand("docs/budget.md", &o2);
    let c_b_arch = cand("archive/budget.md", &o2);

    let mut idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let r_rec = idx
        .sessions
        .iter_mut()
        .find(|s| s.id == router_id)
        .expect("router record");
    r_rec.status = flowy_agent_core::TurnState::WaitingForUser;
    r_rec.messages.push(flowy_agent_core::Message {
        id: o1.clone(),
        role: flowy_agent_core::Role::User,
        content: vec![flowy_agent_core::ContentBlock::text("改 report.md")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    r_rec.messages.push(flowy_agent_core::Message {
        id: o2.clone(),
        role: flowy_agent_core::Role::User,
        content: vec![flowy_agent_core::ContentBlock::text("改 budget.md")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    for c in [&c_r_docs, &c_r_arch, &c_b_docs, &c_b_arch] {
        r_rec
            .target_candidates
            .insert(c.candidate_id.clone(), c.clone());
    }
    r_rec.card_origins.insert("card-f2-1".into(), o1);
    r_rec.card_origins.insert("card-f2-2".into(), o2);
    r_rec.pending_cards = vec![
        PendingCard::Disambiguation {
            card_id: "card-f2-1".into(),
            created_at_ms: now_ms(),
            prompt: "改 report.md".into(),
            impact_boundary: "仅修改选中 report.md".into(),
            options: vec![
                flowy_agent_core::DisambiguationOption {
                    object_id: c_r_docs.candidate_id.clone(),
                    label: "docs/report.md".into(),
                    anchor_summary: "docs/report.md".into(),
                    extension: "md".into(),
                },
                flowy_agent_core::DisambiguationOption {
                    object_id: c_r_arch.candidate_id,
                    label: "archive/report.md".into(),
                    anchor_summary: "archive/report.md".into(),
                    extension: "md".into(),
                },
            ],
            allow_multi: false,
            dispatch_receipt_id: None,
            submission: None,
        },
        PendingCard::Disambiguation {
            card_id: "card-f2-2".into(),
            created_at_ms: now_ms() + 1,
            prompt: "改 budget.md".into(),
            impact_boundary: "仅修改选中 budget.md".into(),
            options: vec![
                flowy_agent_core::DisambiguationOption {
                    object_id: c_b_docs.candidate_id,
                    label: "docs/budget.md".into(),
                    anchor_summary: "docs/budget.md".into(),
                    extension: "md".into(),
                },
                flowy_agent_core::DisambiguationOption {
                    object_id: c_b_arch.candidate_id.clone(),
                    label: "archive/budget.md".into(),
                    anchor_summary: "archive/budget.md".into(),
                    extension: "md".into(),
                },
            ],
            allow_multi: false,
            dispatch_receipt_id: None,
            submission: None,
        },
    ];
    idx.save(&root).unwrap();

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    assert_eq!(handle.root_pending_cards(&router_id).len(), 2);

    // 1. Out-of-order click: resolve Card 2 (`archive/budget.md`) FIRST while Card 1 stays parked!
    let res_c2 = handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: "card-f2-2".into(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![c_b_arch.candidate_id.clone()],
            },
        })
        .expect("out-of-order resolution of card-f2-2 must succeed");
    assert_eq!(
        res_c2,
        CardActionOutcome::CardResolved {
            card_id: "card-f2-2".into(),
            resumed: true,
        },
        "out-of-order card-f2-2 must ACTUALLY resume & dispatch while card-f2-1 remains parked"
    );
    // Duplicate click on card-f2-2 is rejected once-only.
    let dup_c2 = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: "card-f2-2".into(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![c_b_arch.candidate_id],
        },
    });
    assert!(
        matches!(dup_c2, Err("notice.card_not_found" | "notice.agent_busy")),
        "duplicate click must be rejected: {dup_c2:?}"
    );
    wait_until(
        Duration::from_secs(5),
        || {
            budget_execs.load(Ordering::SeqCst) == 1
                && std::fs::read_to_string(&archive_budget)
                    .is_ok_and(|s| s.contains("budget 10月"))
        },
        "selected archive/budget.md modified cleanly",
    );
    assert_eq!(budget_execs.load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read_to_string(&docs_budget).unwrap(),
        "budget 9月\n"
    );

    // 2. Stale file drift + restart: modify docs/report.md externally, reopen handle,
    //    clicking Card 1 must reject without any write or execution!
    std::fs::write(&docs_report, "外部篡改 report\n").unwrap();
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    let stale_click = reopened.apply_card_action(CardAction::ResolveCard {
        session_id: router_id,
        card_id: "card-f2-1".into(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![c_r_docs.candidate_id],
        },
    });
    assert_eq!(stale_click, Err("notice.target_changed_reselect"));
    assert_eq!(report_execs.load(Ordering::SeqCst), 0);
}

#[test]
fn round2_t02_router_prompt_exposes_classification_and_revise_targets() {
    let root = temp_dir("round2-t02-classify");
    let handle = AgentHandle::new(root.to_path_buf());
    let router_id = handle.create_router_session().unwrap();
    let prompt = super::router::build_router_system_prompt(
        &handle.inner,
        &router_id,
        false,
    );
    assert!(
        prompt.contains(
            "(0c) Request classification against `[BackgroundWorks]`"
        ) && prompt.contains("control_work(action=\"revise\"")
            && prompt.contains("ask_user_choice"),
        "Router system prompt must instruct distinguishing revise / add / independent / ambiguous targets: {prompt}"
    );
}

#[test]
fn round2_t05_dependency_before_claim_after_deliver_and_failure_gates() {
    use flowy_agent_core::{DependencyMode, WorkDependencySpec};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = temp_dir("round2-t05-dep-cases");
    let gate = PromptGate::new();
    let w_a_slot = Arc::new(Mutex::new(String::new()));
    let w_f_slot = Arc::new(Mutex::new(String::new()));
    let b_before_claim_runs = Arc::new(AtomicUsize::new(0));
    let w_a_slot_c = Arc::clone(&w_a_slot);
    let w_f_slot_c = Arc::clone(&w_f_slot);
    let b_before_claim_runs_c = Arc::clone(&b_before_claim_runs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "Case1: 启动 A v1"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t05-a1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "t05-a-v1", "mode": "read_write", "request_id": "req-t05-a1"}),
                    )]);
                }
                if req.last_user == "Case1: B 在 A 修订期间排队"
                    && req.last_tool_result.is_none()
                {
                    let w_a = w_a_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-t05-b1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t05-b-before-claim",
                            "mode": "read_write",
                            "request_id": "req-t05-b1",
                            "depends_on_work_id": w_a,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                if req.last_user == "Case3: E 先交付 10月"
                    && req.last_tool_result.is_none()
                {
                    let w_a = w_a_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-t05-e1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t05-e-after-deliver",
                            "mode": "read_write",
                            "request_id": "req-t05-e1",
                            "depends_on_work_id": w_a,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                if req.last_user == "FailureCase: 启动会失败的前驱 F"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t05-f1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "t05-fail-pred", "mode": "read_write", "request_id": "req-t05-f1"}),
                    )]);
                }
                if req.last_user == "FailureCase: D 依赖失败的 F"
                    && req.last_tool_result.is_none()
                {
                    let w_f = w_f_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-t05-d1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t05-d-after-fail",
                            "mode": "read_write",
                            "request_id": "req-t05-d1",
                            "depends_on_work_id": w_f,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                return MockReply::Text("已收到并安排。".into());
            }

            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };

            if req.last_user.contains("t05-a-v1") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "ta1-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a1.md"), "content": "8月基线"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "ta1-p".into(),
                        "publish_file".into(),
                        json!({"path": "a1.md", "delivery_key": "t05-a-v1", "display_name": "A基线-8月.md"}),
                    )]);
                }
                return MockReply::Text("A v1 8月完成".into());
            }
            if req.last_user.contains("t05-a-v2-10月") {
                g.record_arrival("t05-a-v2-started");
                g.enter_and_wait("t05-a-v2-hold");
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "ta2-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a2.md"), "content": "10月修订"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "ta2-p".into(),
                        "publish_file".into(),
                        json!({"path": "a2.md", "delivery_key": "t05-a-v2", "display_name": "A修订-10月.md"}),
                    )]);
                }
                return MockReply::Text("A v2 10月完成".into());
            }
            if req.last_user.contains("t05-a-v3-11月") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "ta3-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a3.md"), "content": "11月修订"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "ta3-p".into(),
                        "publish_file".into(),
                        json!({"path": "a3.md", "delivery_key": "t05-a-v3", "display_name": "A修订-11月.md"}),
                    )]);
                }
                return MockReply::Text("A v3 11月完成".into());
            }
            if req.last_user.contains("t05-b-before-claim") {
                b_before_claim_runs_c.fetch_add(1, Ordering::SeqCst);
                let has_10m = req.system_prompt.contains("A修订-10月.md");
                assert!(
                    has_10m,
                    "revise before claim MUST wait for A v2 and bind directly to 10月 deliverables! prompt={}",
                    req.system_prompt
                );
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "tb-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("b.pdf"), "content": "%PDF-1.4\n10月"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "tb-p".into(),
                        "publish_file".into(),
                        json!({"path": "b.pdf", "delivery_key": "t05-b-10m", "display_name": "B首次即10月.pdf"}),
                    )]);
                }
                return MockReply::Text("B 首次即基于 10月 交付".into());
            }
            if req.last_user.contains("t05-e-after-deliver") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "te-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("e.pdf"), "content": "%PDF-1.4\nE-10月"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "te-p".into(),
                        "publish_file".into(),
                        json!({"path": "e.pdf", "delivery_key": "t05-e-10m", "display_name": "E已交付-10月.pdf"}),
                    )]);
                }
                return MockReply::Text("E 基于 10月 已交付".into());
            }
            if req.last_user.contains("t05-fail-pred") {
                return MockReply::HttpStatus(
                    400,
                    "{\"error\":{\"message\":\"fatal deterministic failure\"}}"
                        .into(),
                );
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    let other_router_id = handle.create_router_session().unwrap();

    // Case 1: Revise A (v1 -> v2) before B is claimed: A starts v2 and holds,
    // B is dispatched depending on CurrentValid A while A v2 is still running.
    // B MUST stay queued until A v2 finishes and run strictly once using 10月.
    handle
        .submit_router_message(&router_id, 50601, "Case1: 启动 A v1")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle
                .child_works(&router_id)
                .iter()
                .any(|w| w.state == ChildWorkState::Delivered)
        },
        "A v1 delivered",
    );
    let w_a = handle.child_works(&router_id)[0].work_id.clone();
    *w_a_slot.lock().unwrap() = w_a.clone();

    // Validation checks: reject cross-root, missing/zero pinned_version, self-dep
    let cross_root = handle.inner.dispatch_work_from_router(
        &other_router_id,
        super::router::DispatchWorkRequest {
            brief: "bad-cross".into(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            target_work_id: None,
            target_object_ids: Vec::new(),
            expected_files: Vec::new(),
            request_id: None,
            call_id: None,
            caller_submission_id: None,
            completes_request: true,
            dependency: Some(WorkDependencySpec {
                depends_on_work_id: w_a.clone(),
                mode: DependencyMode::CurrentValid,
                pinned_version: None,
            }),
            ..Default::default()
        },
    );
    assert!(
        cross_root.is_err(),
        "cross-root dependency must be rejected"
    );
    let zero_pin = handle.inner.dispatch_work_from_router(
        &router_id,
        super::router::DispatchWorkRequest {
            brief: "bad-pin-0".into(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            target_work_id: None,
            target_object_ids: Vec::new(),
            expected_files: Vec::new(),
            request_id: None,
            call_id: None,
            caller_submission_id: None,
            completes_request: true,
            dependency: Some(WorkDependencySpec {
                depends_on_work_id: w_a.clone(),
                mode: DependencyMode::PinnedVersion,
                pinned_version: Some(0),
            }),
            ..Default::default()
        },
    );
    assert!(zero_pin.is_err(), "pinned_version == 0 must be rejected");

    // Start revising A to 10月 and pause A v2 before it finishes; submit B now!
    handle
        .revise_work(&router_id, &w_a, "t05-a-v2-10月", "req-t05-a-v2")
        .unwrap();
    gate.wait_for_key("t05-a-v2-started", Duration::from_secs(5));
    handle
        .submit_router_message(&router_id, 50602, "Case1: B 在 A 修订期间排队")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.child_works(&router_id).len() == 2
                && !handle.session_status(&router_id).is_busy()
        },
        "B dispatched while A v2 runs",
    );
    assert_eq!(
        b_before_claim_runs.load(Ordering::SeqCst),
        0,
        "B must remain queued until A v2 finishes"
    );
    gate.release("t05-a-v2-hold");
    let store = crate::ArtifactStore::open(root.join("artifacts")).unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("B首次即10月.pdf")
                })
        },
        "B ran once directly against A v2",
    );
    assert!(
        b_before_claim_runs.load(Ordering::SeqCst) >= 1,
        "B must run against A v2"
    );

    // Case 3 (post-delivery A revision): E commits E已交付-10月.pdf; THEN A revises to v3 (11月).
    // Already-delivered E MUST retain its v2 artifact without stale overwrite.
    handle
        .submit_router_message(&router_id, 50603, "Case3: E 先交付 10月")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("E已交付-10月.pdf")
                })
        },
        "E delivered before A v3 revision",
    );
    handle
        .revise_work(&router_id, &w_a, "t05-a-v3-11月", "req-t05-a-v3")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("A修订-11月.md")
                })
        },
        "A v3 finished after E already delivered",
    );
    let e_count = store
        .list()
        .unwrap()
        .iter()
        .filter(|a| {
            a.manifest.receipt.display_name.contains("E已交付-10月.pdf")
        })
        .count();
    assert_eq!(
        e_count, 1,
        "delivered E artifact must remain preserved once"
    );

    // Failed predecessor F -> dependent D deterministically settles `failed` instead of hanging queued
    handle
        .submit_router_message(
            &router_id,
            50604,
            "FailureCase: 启动会失败的前驱 F",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .any(|w| w.state == ChildWorkState::Failed)
        },
        "predecessor F settled failed",
    );
    let w_f = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Failed)
        .unwrap()
        .work_id;
    *w_f_slot.lock().unwrap() = w_f.clone();
    handle
        .submit_router_message(&router_id, 50605, "FailureCase: D 依赖失败的 F")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|w| {
                    w.work_id != w_f && w.state == ChildWorkState::Failed
                })
        },
        "dependent D fails deterministically when predecessor F failed",
    );
}

#[test]
fn s2_t2_counterexamples_isolation_dedup_stale_version_and_identical_prompts() {
    let root = temp_dir("s2-t2-counterexamples");
    let gate = PromptGate::new();
    let announce_calls = Arc::new(AtomicUsize::new(0));
    let ac = Arc::clone(&announce_calls);
    let dup_seq = Arc::new(AtomicUsize::new(0));
    let dup_c = Arc::clone(&dup_seq);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "问题A并发子任务"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-a1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "subtask-a1", "mode": "read_only", "request_id": "req-t2-a1"}),
                        ),
                        (
                            "c-a2".into(),
                            "dispatch_work".into(),
                            json!({"brief": "subtask-a2", "mode": "read_only", "request_id": "req-t2-a2"}),
                        ),
                    ]);
                }
                if req.last_user == "问题B独立简单查询"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-b".into(),
                        "dispatch_work".into(),
                        json!({"brief": "subtask-b-simple", "mode": "read_only", "request_id": "req-t2-b"}),
                    )]);
                }
                if req.last_user == "请核对今天销量"
                    && req.last_tool_result.is_none()
                {
                    let count = dup_c.fetch_add(1, Ordering::SeqCst) + 1;
                    let req_id = format!("req-dup-{count}");
                    let brief = format!("dup-sales-{count}");
                    return MockReply::ToolCalls(vec![(
                        format!("c-dup-{count}"),
                        "dispatch_work".into(),
                        json!({"brief": brief, "mode": "read_only", "request_id": req_id}),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    ac.fetch_add(1, Ordering::SeqCst);
                    g.enter_and_wait("t2-summary-hold");
                    return MockReply::Text(
                        "汇总结论：A 的两路子任务（ALPHA-11 与 ALPHA-22）均已核对完成。".into(),
                    );
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("subtask-a1") {
                g.enter_and_wait("t2-a1-hold");
                return MockReply::Text(
                    "结果 ALPHA-11（来源：https://example.test/a1 截至：2026-11-30 10:00 缺项：分仓库存）".into(),
                );
            }
            if req.last_user.contains("subtask-a2") {
                g.enter_and_wait("t2-a2-hold");
                return MockReply::Text(
                    "结果 ALPHA-22（来源：https://example.test/a2）".into(),
                );
            }
            if req.last_user.contains("subtask-b-simple") {
                g.enter_and_wait("t2-b-hold");
                return MockReply::Text(
                    "结果 BETA-SIMPLE（来源：https://example.test/b 截至：2026-11-30 11:00）".into(),
                );
            }
            if req.last_user.contains("subtask-c-simple") {
                return MockReply::Text(
                    "结果 GAMMA-SIMPLE（来源：https://example.test/c）".into(),
                );
            }
            if req.last_user.contains("dup-sales-") {
                let n = if req.last_user.contains("dup-sales-1") {
                    "销量=100"
                } else {
                    "销量=200"
                };
                return MockReply::Text(n.into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1) Launch multi-worker A AND B while their Workers pause at gates,
    //    then settle A's workers first so A enters optional summary (hung on gate).
    handle
        .submit_router_message(&router_id, 63001, "问题A并发子任务")
        .unwrap();
    gate.wait_for_key("t2-a1-hold", Duration::from_secs(6));
    gate.wait_for_key("t2-a2-hold", Duration::from_secs(6));
    wait_idle(&handle, &router_id, "router dispatched A workers");

    handle
        .submit_router_message(&router_id, 63002, "问题B独立简单查询")
        .unwrap();
    gate.wait_for_key("t2-b-hold", Duration::from_secs(6));
    wait_idle(&handle, &router_id, "router dispatched B worker");

    gate.release("t2-a1-hold");
    gate.release("t2-a2-hold");
    gate.wait_for_key("t2-summary-hold", Duration::from_secs(6));
    wait_until(
        Duration::from_secs(6),
        || {
            let h = handle.chat_history();
            h.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("ALPHA-11"))
            }) && h.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("ALPHA-22"))
            })
        },
        "A raw results visible while optional summary is hung",
    );

    // Counterexample 1: While A's optional summary is STILL hung, B completes
    // its simple single-worker run and appears IMMEDIATELY under B with 0 extra WorkEventBatch calls!
    let calls_during_a_hold = announce_calls.load(Ordering::SeqCst);
    gate.release("t2-b-hold");
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-SIMPLE"))
            })
        },
        "B result immediately visible under B while A summary still hung",
    );
    let h_mid = handle.chat_history();
    let idx_user_b = h_mid
        .rows
        .iter()
        .position(|l| matches!(l, ChatLine::User { text, .. } if text == "问题B独立简单查询"))
        .expect("user B row");
    assert!(
        h_mid.rows[..idx_user_b].iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("ALPHA-11"))
        }),
        "A results must sit strictly before User B"
    );
    assert!(
        h_mid.rows[idx_user_b..].iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-SIMPLE") && text.contains("https://example.test/b"))
        }),
        "B result & source must sit under User B"
    );
    assert_eq!(
        announce_calls.load(Ordering::SeqCst),
        calls_during_a_hold,
        "simple single-worker B must incur 0 WorkEventBatch LLM calls"
    );

    // Release A's summary gate -> ONE cohesive synthesized summary replaces A's multiple lines while keeping sources/missing items!
    gate.release("t2-summary-hold");
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(
                    l,
                    ChatLine::Assistant { text, .. }
                        if text.contains("汇总结论：A 的两路子任务")
                            && text.contains("https://example.test/a1")
                            && text.contains("https://example.test/a2")
                            && text.contains("分仓库存")
                )
            })
        },
        "A summary settled preserving all underlying sources & missing items",
    );

    // Counterexample 2: Duplicate announcement notification produces 0 duplicate final bubbles.
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    let rec_now = engine.session(&router_id).unwrap();
    let origin_b = rec_now
        .question_results
        .iter()
        .find(|r| r.body.contains("BETA-SIMPLE"))
        .cloned()
        .expect("result B");
    let worker_b_id = origin_b.worker_id.clone();
    super::work_events::push_work_event(
        &handle.inner.state,
        &router_id,
        super::work_events::WorkEvent {
            worker_id: worker_b_id.clone(),
            submission_id: origin_b.submission_id.clone(),
            contract_revision: Some(origin_b.contract_revision),
            origin_message_id: origin_b.origin_message_id.clone(),
            result_key: Some(origin_b.result_key.clone()),
            kind: super::work_events::WorkEventKind::Completed,
            observed_at_ms: now_ms(),
        },
    );
    super::work_events::schedule_router_inbox_flush(&handle.inner, &router_id);
    std::thread::sleep(Duration::from_millis(120));
    let beta_count = handle
        .chat_history()
        .rows
        .iter()
        .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-SIMPLE")))
        .count();
    assert_eq!(
        beta_count, 1,
        "duplicate notification must render strictly 1 B bubble"
    );

    // Counterexample 3: Late stale v1 summary after v2 result commits is rejected & discarded.
    let origin_b_id = origin_b.origin_message_id.clone().expect("origin B id");
    let v2_record = flowy_agent_core::QuestionResultRecord {
        result_key: origin_b.result_key.clone(),
        origin_message_id: Some(origin_b_id.clone()),
        worker_id: worker_b_id,
        worker_title: origin_b.worker_title.clone(),
        receipt_id: origin_b.receipt_id.clone(),
        attempt_id: origin_b.attempt_id.clone(),
        submission_id: Some("submission-v2-override".into()),
        contract_revision: origin_b.contract_revision + 1,
        body: "v2最新结果：BETA-V2（来源：https://example.test/b-v2）".into(),
        sources: vec!["https://example.test/b-v2".into()],
        data_timestamp: None,
        missing_items: Vec::new(),
        artifact_ids: Vec::new(),
        is_error: false,
        updated_at_ms: now_ms(),
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    assert!(
        engine
            .record_question_result(&router_id, v2_record)
            .unwrap()
    );
    let stale_accepted = engine
        .record_question_summary(
            &router_id,
            &origin_b_id,
            &[(origin_b.result_key.clone(), origin_b.contract_revision)],
            "过期v1总结不应覆盖新版".into(),
        )
        .unwrap();
    assert!(
        !stale_accepted,
        "stale lower-revision summary must be discarded after v2 commits"
    );
    let h_v2 = handle.chat_history();
    assert!(h_v2.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-V2"))
    }));
    assert!(!h_v2.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("过期v1总结"))
    }));

    // Counterexample 4: Two identical-text sequential requests produce separate anchored results.
    handle
        .submit_router_message(&router_id, 63003, "请核对今天销量")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=100"))
            })
        },
        "first identical prompt settles",
    );
    handle
        .submit_router_message(&router_id, 63004, "请核对今天销量")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=200"))
            })
        },
        "second identical prompt settles independently",
    );
    let router_record = engine.session(&router_id).unwrap();
    let dup_results: Vec<_> = router_record
        .question_results
        .iter()
        .filter(|r| r.body.contains("销量=100") || r.body.contains("销量=200"))
        .collect();
    assert_eq!(dup_results.len(), 2);
    wait_until(
        Duration::from_secs(6),
        || {
            dup_results.iter().all(|r| {
                r.receipt_id
                    .as_deref()
                    .and_then(|id| handle.receipt_state(id))
                    == Some(ReceiptState::Completed)
            }) && !handle.has_busy_session()
                && lock(&handle.inner.state.router_inboxes)
                    .get(&router_id)
                    .is_none_or(|inbox| {
                        inbox.events.is_empty()
                            && !inbox.flush_scheduled
                            && !inbox.announcement_in_flight
                    })
        },
        "identical prompts and prior announcements settled",
    );
    // A can still have another announcement in flight while both results
    // arrive. Inspect the batch's Worker IDs to check the matching prompts.
    for request in server.recorded() {
        if request.last_user.starts_with("[WorkEventBatch]") {
            for result in &dup_results {
                let prefix = format!("- work_id={} ", result.worker_id);
                assert!(
                    !request
                        .last_user
                        .lines()
                        .any(|line| line.starts_with(&prefix)),
                    "identical simple sequential prompts need 0 WorkEventBatch calls"
                );
            }
        }
    }

    let h_final = handle.chat_history();
    let dup_turns: Vec<usize> = h_final
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            matches!(l, ChatLine::User { text, .. } if text == "请核对今天销量")
                .then_some(i)
        })
        .collect();
    assert_eq!(dup_turns.len(), 2);
    assert!(h_final.rows[dup_turns[0]..dup_turns[1]].iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=100"))
    }));
    assert!(h_final.rows[dup_turns[1]..].iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=200"))
    }));

    // Cold reopen preserves exact summary, v2 result, and both identical turns without re-execution!
    drop(engine);
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.select_session(&router_id).unwrap();
    let h_reopen = reopened.chat_history();
    assert_eq!(
        h_reopen
            .rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-V2")))
            .count(),
        1
    );
    assert!(!h_reopen.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("过期v1总结"))
    }));
    assert!(h_reopen.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=100"))
    }));
    assert!(h_reopen.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=200"))
    }));
}

#[test]
fn s2_t3_copy_hygiene_strips_internal_ids_and_sandbox_paths_preserving_code_and_urls_in_zh_and_en()
 {
    let zh_raw = concat!(
        "[WorkEventBatch] 后台 Worker 已在 C:\\Users\\alice\\AppData\\Local\\Temp\\flowy-test\\sessions\\workspaces\\w-1700000000123\\docs/report.md ",
        "保存结果 (work_id=w-1700000000123, rcpt-019a2b3c4d5e, submission-00000000000000000000000000000001)，来源：https://example.test/zh?ok=1\n\n",
        "```bash\n",
        "cargo test --locked -p flowy-studio\n",
        "```"
    );
    let zh_clean = super::work_events::sanitize_user_facing_text(zh_raw);
    assert!(!zh_clean.contains("Worker"));
    assert!(!zh_clean.contains("WorkEventBatch"));
    assert!(!zh_clean.contains("w-1700000000123"));
    assert!(!zh_clean.contains("rcpt-019a2b3c4d5e"));
    assert!(!zh_clean.contains("submission-0000"));
    assert!(!zh_clean.contains("AppData\\Local\\Temp"));
    assert!(zh_clean.contains("docs/report.md"), "zh clean={zh_clean}");
    assert!(zh_clean.contains("https://example.test/zh?ok=1"));
    assert!(zh_clean.contains("cargo test --locked -p flowy-studio"));

    let en_raw = concat!(
        "The background worker saved /tmp/flowy-qa/sessions/workspaces/w-1700000000999/reports/q4_summary.csv ",
        "(receipt_id: rcpt-9999aaaa8888, w-1700000000999) from https://example.test/en.\n\n",
        "```sh\n",
        "echo \"check docs/report.md\"\n",
        "```"
    );
    let en_clean = super::work_events::sanitize_user_facing_text(en_raw);
    assert!(!en_clean.contains("background worker"));
    assert!(!en_clean.contains("w-1700000000999"));
    assert!(!en_clean.contains("rcpt-9999aaaa8888"));
    assert!(!en_clean.contains("/tmp/flowy-qa"));
    assert!(
        en_clean.contains("reports/q4_summary.csv"),
        "en clean={en_clean}"
    );
    assert!(en_clean.contains("https://example.test/en"));
    assert!(en_clean.contains("echo \"check docs/report.md\""));
}

#[test]
fn s2_t2c_oversize_binary_missing_running_and_announcement_restrictions() {
    let root = temp_dir("s2-t2c-modes");
    let gate = PromptGate::new();
    let big_step = Arc::new(AtomicUsize::new(0));
    let big_step_srv = Arc::clone(&big_step);
    let bin_step = Arc::new(AtomicUsize::new(0));
    let bin_step_srv = Arc::clone(&bin_step);
    let huge_body =
        "# 超大简报\n".to_owned() + &"正文一行内容。\n".repeat(5_000);
    let huge_srv = huge_body;

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_user == "make-huge"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-huge".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write huge.md",
                            "expected_files": ["huge.md"],
                            "mode": "read_write",
                            "request_id": "req-t2c-huge"
                        }),
                    )]);
                }
                if req.last_user == "make-bin" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-bin".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write report.pdf",
                            "expected_files": ["report.pdf"],
                            "mode": "read_write",
                            "request_id": "req-t2c-bin"
                        }),
                    )]);
                }
                if req.last_user == "make-running"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-run".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "slow-running-task",
                            "mode": "read_only",
                            "request_id": "req-t2c-run"
                        }),
                    )]);
                }
                if req.last_user == "make-empty"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-empty".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "fail-empty",
                            "expected_files": ["none.md"],
                            "mode": "read_write",
                            "request_id": "req-t2c-empty"
                        }),
                    )]);
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("write huge.md") {
                let n = big_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "w-h1".into(),
                        "write_file".into(),
                        json!({ "path": worker_out("huge.md"), "content": huge_srv }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "w-h2".into(),
                        "publish_file".into(),
                        json!({
                            "path": "huge.md",
                            "delivery_key": "k-huge",
                            "display_name": "huge.md"
                        }),
                    )]);
                }
                return MockReply::Text("已生成超大简报 huge.md。".into());
            }
            if req.last_user.contains("slow-running-task") {
                g.enter_and_wait("t2c-running-gate");
                return MockReply::Text("finished after gate".into());
            }
            if req.last_user.contains("write report.pdf") {
                let n = bin_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "w-b1".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("report.pdf"),
                            "content": "%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n"
                        }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "w-b2".into(),
                        "publish_file".into(),
                        json!({
                            "path": "report.pdf",
                            "delivery_key": "k-pdf",
                            "display_name": "report.pdf"
                        }),
                    )]);
                }
                return MockReply::Text("已生成 PDF 文件 report.pdf。".into());
            }
            MockReply::Text(String::new())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let rt = tokio::runtime::Runtime::new().unwrap();

    let test_ctx = |router_id: &str| flowy_agent_core::ToolRunContext {
        signal: CancelToken::new(),
        agent_id: Some(router_id.to_owned()),
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };

    // 1. Check announcement & user-turn schemas + execution refusal for `query_work_status`
    let rid_ann = handle.create_router_session().unwrap();
    let ann_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_ann.clone(),
        true,
    );
    let q_tool_ann = ann_reg.get("query_work_status").unwrap();
    let ann_props = q_tool_ann.parameters["properties"].as_object().unwrap();
    assert!(
        !ann_props.contains_key("include_full_text")
            && !ann_props.contains_key("artifact_id")
            && !ann_props.contains_key("read_request_id"),
        "auto-announcement schema must not expose artifact read params: {ann_props:?}"
    );
    let user_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_ann.clone(),
        false,
    );
    let q_tool_user = user_reg.get("query_work_status").unwrap();
    let user_props = q_tool_user.parameters["properties"].as_object().unwrap();
    assert!(
        user_props.contains_key("work_id")
            && user_props.contains_key("artifact_id")
            && user_props.contains_key("include_full_text")
            && !user_props.contains_key("read_request_id"),
        "user-turn schema must omit deprecated read_request_id: {user_props:?}"
    );
    let ann_res = rt.block_on((q_tool_ann.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "ann-q".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true }),
        },
        test_ctx(&rid_ann),
    ));
    assert!(matches!(
        &ann_res,
        flowy_agent_core::ToolExecutionResult::Error { code, .. }
            if code == "ARTIFACT_READ_DISALLOWED"
    ));
    let ann_legacy_res = rt.block_on((q_tool_ann.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "ann-q-legacy".into(),
            name: "query_work_status".into(),
            arguments: json!({ "read_request_id": "req-legacy" }),
        },
        test_ctx(&rid_ann),
    ));
    assert!(matches!(
        &ann_legacy_res,
        flowy_agent_core::ToolExecutionResult::Error { code, .. }
            if code == "ARTIFACT_READ_DISALLOWED"
    ));

    // 2. Empty/missing deliverable -> "chat.no_full_text_available"
    let rid_empty = handle.create_router_session().unwrap();
    handle.select_session(&rid_empty).unwrap();
    handle
        .submit_router_message(&rid_empty, 66101, "make-empty")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&rid_empty)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Failed)
        },
        "empty worker settled",
    );
    let empty_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_empty.clone(),
        false,
    );
    let q_empty = empty_reg.get("query_work_status").unwrap();
    let empty_out = rt.block_on((q_empty.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-empty".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-none" }),
        },
        test_ctx(&rid_empty),
    ));
    let empty_json = match empty_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for empty check, got {other:?}")
        }
    };
    assert_eq!(empty_json["delivery_mode"], "none");
    assert_eq!(empty_json["localized_key"], "chat.no_full_text_available");
    assert!(handle.session_lines(&rid_empty).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text == "chat.no_full_text_available")
    }));

    // 3. Oversize >64 KiB .md -> "open_original_card" + ChatLine::Artifact card
    let rid_huge = handle.create_router_session().unwrap();
    handle.select_session(&rid_huge).unwrap();
    handle
        .submit_router_message(&rid_huge, 66102, "make-huge")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&rid_huge)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "huge.md delivered",
    );
    let huge_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_huge.clone(),
        false,
    );
    let q_huge = huge_reg.get("query_work_status").unwrap();
    let huge_out = rt.block_on((q_huge.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-huge".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-huge" }),
        },
        test_ctx(&rid_huge),
    ));
    let huge_json = match huge_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for huge check, got {other:?}")
        }
    };
    assert_eq!(huge_json["delivery_mode"], "open_original_card");
    assert_eq!(huge_json["artifact"]["display_name"], "huge.md");
    assert!(handle.chat_history().rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text == "chat.full_text_truncated_open_file:huge.md")
    }));

    // 4. Non-text PDF deliverable -> "open_original_card"
    let rid_bin = handle.create_router_session().unwrap();
    handle.select_session(&rid_bin).unwrap();
    handle
        .submit_router_message(&rid_bin, 66103, "make-bin")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&rid_bin)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "report.pdf delivered",
    );
    let bin_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_bin.clone(),
        false,
    );
    let q_bin = bin_reg.get("query_work_status").unwrap();
    let bin_out = rt.block_on((q_bin.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-bin".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-bin" }),
        },
        test_ctx(&rid_bin),
    ));
    let bin_json = match bin_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for pdf check, got {other:?}")
        }
    };
    assert_eq!(bin_json["delivery_mode"], "open_original_card");
    assert_eq!(bin_json["artifact"]["display_name"], "report.pdf");

    // 5. Running task -> "in_progress" (zero false empty-brief message)
    let rid_run = handle.create_router_session().unwrap();
    handle.select_session(&rid_run).unwrap();
    handle
        .submit_router_message(&rid_run, 66104, "make-running")
        .unwrap();
    gate.wait_for_key("t2c-running-gate", Duration::from_secs(5));
    let run_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_run.clone(),
        false,
    );
    let q_run = run_reg.get("query_work_status").unwrap();
    let run_out = rt.block_on((q_run.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-run".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-run" }),
        },
        test_ctx(&rid_run),
    ));
    let run_json = match run_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for in-progress check, got {other:?}")
        }
    };
    assert_eq!(run_json["delivery_mode"], "in_progress");
    assert_eq!(run_json["pasted_to_chat"], false);
    gate.release("t2c-running-gate");
    wait_idle(&handle, &rid_run, "running task settled after release");
}

#[test]
fn s2_t2c_counterexamples_cross_root_stale_revision_corrupt_trashed_never_guess()
 {
    let root = temp_dir("s2-t2c-security-counterexamples");
    let gate = PromptGate::new();
    let v1_step = Arc::new(AtomicUsize::new(0));
    let v1_step_srv = Arc::clone(&v1_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user == "root-a-task"
                {
                    return MockReply::ToolCalls(vec![(
                        "ca".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write secret_a.md",
                            "expected_files": ["secret_a.md"],
                            "mode": "read_write",
                            "request_id": "req-ra"
                        }),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user == "root-b-task"
                {
                    return MockReply::ToolCalls(vec![(
                        "cb".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write public_b.md",
                            "expected_files": ["public_b.md"],
                            "mode": "read_write",
                            "request_id": "req-rb"
                        }),
                    )]);
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("write secret_a.md") {
                let n = v1_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "wa-w".into(),
                        "write_file".into(),
                        json!({ "path": worker_out("secret_a.md"), "content": "ROOT A SECRET" }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "wa-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "secret_a.md",
                            "delivery_key": "k-ra",
                            "display_name": "secret_a.md"
                        }),
                    )]);
                }
                return MockReply::Text("done a".into());
            }
            MockReply::Text(String::new())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let root_a = handle.create_router_session().unwrap();
    let root_b = handle.create_router_session().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();

    handle
        .submit_router_message(&root_a, 66201, "root-a-task")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&root_a)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "root A delivered secret_a.md",
    );
    let art_a =
        handle.child_works(&root_a)[0].delivered_artifact_ids[0].clone();
    let wid_a = handle.child_works(&root_a)[0].work_id.clone();

    let test_ctx = |router_id: &str| flowy_agent_core::ToolRunContext {
        signal: CancelToken::new(),
        agent_id: Some(router_id.to_owned()),
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };

    // 1. Cross-root / arbitrary-path attempts from root_b MUST fail closed!
    let reg_b = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        root_b.clone(),
        false,
    );
    let q_b = reg_b.get("query_work_status").unwrap();
    for bad_args in [
        json!({ "include_full_text": true, "artifact_id": art_a }),
        json!({ "include_full_text": true, "work_id": wid_a }),
        json!({ "include_full_text": true, "artifact_id": "../artifacts/secret_a.md" }),
    ] {
        let out = rt.block_on((q_b.execute)(
            flowy_agent_core::ToolCallArgs {
                call_id: "cross-read".into(),
                name: "query_work_status".into(),
                arguments: bad_args,
            },
            test_ctx(&root_b),
        ));
        assert!(out.is_error(), "cross-root/path read must fail: {out:?}");
        let txt = format!("{out:?}");
        assert!(!txt.contains("ROOT A SECRET"));
    }

    // 2. Stale revision: revise root_a's worker to v2 (empty/failed) -> art_a (v1) rejected!
    let revision = handle
        .revise_work(&root_a, &wid_a, "v2 empty revision", "req-ra-v2")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            // The Worker projection can settle before the queue receipt does.
            matches!(
                handle.receipt_state(&revision.receipt_id),
                Some(ReceiptState::Completed | ReceiptState::Dead)
            ) && !handle.has_busy_session()
                && handle
                    .child_works(&root_a)
                    .iter()
                    .find(|w| w.work_id == wid_a)
                    .is_some_and(|w| {
                        w.contract_revision == Some(2)
                            && matches!(
                                w.state,
                                ChildWorkState::Completed
                                    | ChildWorkState::Partial
                                    | ChildWorkState::Failed
                                    | ChildWorkState::Delivered
                            )
                    })
        },
        "root A v2 settled",
    );
    let reg_a = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        root_a.clone(),
        false,
    );
    let q_a = reg_a.get("query_work_status").unwrap();
    let stale_explicit = rt.block_on((q_a.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "stale-read".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_a }),
        },
        test_ctx(&root_a),
    ));
    assert!(stale_explicit.is_error());
    let stale_auto = rt.block_on((q_a.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "stale-auto".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-stale" }),
        },
        test_ctx(&root_a),
    ));
    let stale_json = match stale_auto {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for stale auto check, got {other:?}")
        }
    };
    assert_eq!(stale_json["delivery_mode"], "none");

    // 3. Corrupt / Trashed check on a fresh Root C
    v1_step.store(0, Ordering::SeqCst);
    let root_c = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&root_c, 66202, "root-a-task")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&root_c)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "root C delivered",
    );
    let art_c =
        handle.child_works(&root_c)[0].delivered_artifact_ids[0].clone();
    let store = crate::ArtifactStore::open(root.join("artifacts")).unwrap();
    store.trash(&art_c).unwrap();
    let reg_c = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        root_c.clone(),
        false,
    );
    let q_c = reg_c.get("query_work_status").unwrap();
    let trashed_res = rt.block_on((q_c.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "trashed-read".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_c }),
        },
        test_ctx(&root_c),
    ));
    assert!(trashed_res.is_error());

    store.restore_from_trash(&art_c).unwrap();
    let rec_c = store.get(&art_c).unwrap().unwrap();
    let payload = root
        .join("artifacts")
        .join(&rec_c.manifest.payload_relative_path);
    let original = std::fs::read(&payload).unwrap();
    std::fs::write(&payload, vec![b'x'; original.len()]).unwrap();
    assert!(
        handle.child_works(&root_c)[0]
            .delivered_artifact_ids
            .contains(&art_c),
        "status must use delivery metadata rather than rereading every payload"
    );
    let corrupt_res = rt.block_on((q_c.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "corrupt-read".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_c }),
        },
        test_ctx(&root_c),
    ));
    assert!(corrupt_res.is_error());
    std::fs::write(&payload, original).unwrap();

    let history = root.join("sessions/history.json");
    let backup = root.join("history-before-read.json");
    std::fs::rename(&history, &backup).unwrap();
    std::fs::create_dir(&history).unwrap();
    let failed_save = rt.block_on((q_c.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "read-with-unwritable-history".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_c }),
        },
        test_ctx(&root_c),
    ));
    std::fs::remove_dir(&history).unwrap();
    std::fs::rename(&backup, &history).unwrap();
    assert!(failed_save.is_error());
    assert!(format!("{failed_save:?}").contains("ARTIFACT_RESULT_SAVE_FAILED"));
}

#[test]
fn pr3_case_a_unattributed_none_origin_never_tags_legacy_or_pollutes_turn2_across_restart()
 {
    let root = temp_dir("pr3-case-a-none-origin");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-case-a";
    let worker_ok = "w-pr3-none-ok";
    let worker_err = "w-pr3-none-err";
    let q1_id = "submission-00000000000000000000000000000a01";
    let q2_id = "submission-00000000000000000000000000000a02";
    let w_ok_sub = "submission-00000000000000000000000000000a11";
    let w_err_sub = "submission-00000000000000000000000000000a12";

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "PR3 Case A".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：查上海天气",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-a-q1-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已开始查询上海天气。",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: q2_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题二：17 乘以 23 等于多少？",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-a-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "17 乘以 23 等于 391。",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..Default::default()
    };

    let worker_ok_rec = flowy_agent_core::SessionRecord {
        id: worker_ok.into(),
        title: "上海天气查询".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        messages: vec![
            flowy_agent_core::Message {
                id: w_ok_sub.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "查上海天气",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-w-ok-ans".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "上海今日晴 29℃（未归因结论-不应污染问题二）",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..Default::default()
    };

    let worker_err_rec = flowy_agent_core::SessionRecord {
        id: worker_err.into(),
        title: "上海天气失败任务".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Error {
            message: "worker failed".into(),
        },
        active_task_version: Some(1),
        messages: vec![flowy_agent_core::Message {
            id: w_err_sub.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text("查上海风速")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, worker_ok_rec, worker_err_rec],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(router_id).unwrap();
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");

    // Commit both a successful and a failed post-S2 Worker result whose
    // `origin_message_id` cannot be resolved (`None`).
    let ok_outcome = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_ok,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(w_ok_sub),
            is_error: false,
            error_body: None,
        },
    )
    .unwrap()
    .expect("unattributed success must still persist");
    assert!(!ok_outcome.record.legacy_fallback);
    assert_eq!(ok_outcome.record.origin_message_id, None);
    assert!(!ok_outcome.record.delivered_to_chat);
    assert!(ok_outcome.record.body.contains("上海今日晴 29℃"));

    let err_outcome = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_err,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(w_err_sub),
            is_error: true,
            error_body: Some("chat.status_error"),
        },
    )
    .unwrap()
    .expect("unattributed error must still persist");
    assert!(!err_outcome.record.legacy_fallback);
    assert_eq!(err_outcome.record.origin_message_id, None);
    assert!(!err_outcome.record.delivered_to_chat);
    assert!(err_outcome.record.is_error);

    // Summary/announcement gates must refuse unattributed non-legacy commits.
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_ok,
        None,
        super::work_events::WorkEventKind::Completed,
        Some(&ok_outcome.record),
    ));
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_err,
        None,
        super::work_events::WorkEventKind::Failed,
        Some(&err_outcome.record),
    ));
    let batch_events = vec![
        super::work_events::WorkEvent {
            worker_id: worker_ok.into(),
            submission_id: Some(w_ok_sub.into()),
            contract_revision: Some(0),
            origin_message_id: None,
            result_key: Some(ok_outcome.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Completed,
            observed_at_ms: now,
        },
        super::work_events::WorkEvent {
            worker_id: worker_err.into(),
            submission_id: Some(w_err_sub.into()),
            contract_revision: Some(0),
            origin_message_id: None,
            result_key: Some(err_outcome.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Failed,
            observed_at_ms: now,
        },
    ];
    let router_snap = engine.session(router_id).unwrap();
    assert!(!super::work_events::batch_needs_stage_synthesis(
        &handle.child_works(router_id),
        Some(&router_snap),
        &batch_events,
    ));

    let assert_turn2_clean = |h: &AgentHandle, stage: &str| {
        let hist = h.chat_history();
        let q2_pos = hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("17 乘以 23")))
            .expect("Q2 user row");
        let turn2_rows = &hist.rows[q2_pos + 1..];
        assert!(
            turn2_rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("391")
            )),
            "{stage}: Turn 2 must keep its own reply: {turn2_rows:?}"
        );
        let turn2_public: Vec<&ChatLine> = turn2_rows
            .iter()
            .enumerate()
            .filter(|(rel, _)| {
                hist.roles.get(q2_pos + 1 + rel).copied()
                    == Some(crate::ChatLineRole::PublicReply)
            })
            .map(|(_, line)| line)
            .collect();
        assert_eq!(
            turn2_public.len(),
            1,
            "{stage}: Turn 2 must have strictly 1 PublicReply: {turn2_public:?}"
        );
        assert!(
            matches!(turn2_public[0], ChatLine::Assistant { text, .. } if text.contains("391")),
            "{stage}: Turn 2 PublicReply must be its own reply: {turn2_public:?}"
        );
        assert!(
            !hist.rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("上海今日晴 29℃")
                        || text.contains("恶意未归因总结")
            )),
            "{stage}: unattributed non-legacy body/summary must never project into chat: {:?}",
            hist.rows
        );
        assert!(
            !turn2_rows
                .iter()
                .any(|l| matches!(l, ChatLine::Status { .. })),
            "{stage}: unattributed error must never inject Status into Turn 2: {turn2_rows:?}"
        );
        assert!(
            !hist.question_statuses.iter().any(|s| s.turn_index == 1),
            "{stage}: Turn 2 QuestionTurnStatus must stay uncontaminated: {:?}",
            hist.question_statuses
        );
        let sess_lines = h.session_lines(router_id);
        assert!(
            !sess_lines.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("上海今日晴 29℃")
                        || text.contains("恶意未归因总结")
            )),
            "{stage}: session_lines must not project unattributed non-legacy results: {sess_lines:?}"
        );
        // Unattributed result must remain inspectable in worker details & disk ledger.
        assert!(
            h.session_lines(worker_ok).iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("上海今日晴 29℃")
            )),
            "{stage}: worker detail lines must still expose committed answer"
        );
        assert!(
            h.child_works(router_id)
                .iter()
                .any(|w| w.work_id == worker_ok),
            "{stage}: child_works must still list unattributed worker"
        );
    };

    // Before restart: clean projection & status.
    assert_turn2_clean(&handle, "before-restart");

    // Also persist a hostile non-legacy disk record that claims
    // `delivered_to_chat: true`, `summary_body: Some(...)`, and `is_error: true`
    // while carrying `origin_message_id: None`, then reload from disk (`boot.rs`).
    let hostile_none = flowy_agent_core::QuestionResultRecord {
        result_key: "hostile:none".into(),
        origin_message_id: None,
        worker_id: worker_ok.into(),
        worker_title: "上海天气查询".into(),
        contract_revision: 1,
        body: "上海今日晴 29℃（恶意直投）".into(),
        is_error: true,
        updated_at_ms: now + 5,
        legacy_fallback: false,
        delivered_to_chat: true,
        summary_body: Some("恶意未归因总结".into()),
        summary_contract_revision: Some(1),
        summary_result_keys: vec!["hostile:none".into()],
        ..Default::default()
    };
    assert!(
        engine
            .record_question_result(router_id, hostile_none)
            .unwrap()
    );
    assert_turn2_clean(&handle, "before-restart-with-hostile-record");

    drop(engine);
    drop(handle);

    let reopened = AgentHandle::new(root.to_path_buf());
    reopened.select_session(router_id).unwrap();
    assert_turn2_clean(&reopened, "after-restart");

    // Boot recovery must NOT flip `delivered_to_chat` on unattributed commits.
    let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let saved_router = disk.get(router_id).unwrap();
    let saved_ok = saved_router
        .question_results
        .iter()
        .find(|r| r.result_key == ok_outcome.record.result_key)
        .expect("persisted unattributed ok record");
    assert!(!saved_ok.legacy_fallback);
    assert_eq!(saved_ok.origin_message_id, None);
    assert!(!saved_ok.delivered_to_chat);
    assert!(saved_ok.body.contains("上海今日晴 29℃"));
    let saved_err = saved_router
        .question_results
        .iter()
        .find(|r| r.result_key == err_outcome.record.result_key)
        .expect("persisted unattributed err record");
    assert!(!saved_err.legacy_fallback);
    assert_eq!(saved_err.origin_message_id, None);
    assert!(!saved_err.delivered_to_chat);
}

#[test]
fn pr3_case_b_unknown_origin_message_id_never_pollutes_turn2_body_status_or_summary_across_restart()
 {
    let root = temp_dir("pr3-case-b-unknown-origin");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-case-b";
    let worker_1 = "w-pr3-ghost-1";
    let worker_2 = "w-pr3-ghost-2";
    let q1_id = "submission-00000000000000000000000000000b01";
    let q2_id = "submission-00000000000000000000000000000b02";
    let ghost_origin = "non-existent-msg-id";
    let sub_1 = "submission-00000000000000000000000000000b11";
    let sub_2 = "submission-00000000000000000000000000000b12";

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "PR3 Case B".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：整理本周纪要",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-b-q1-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已派发周报整理。",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: q2_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题二：今天星期几？",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-b-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "今天是星期三。",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..Default::default()
    };

    let ghost_attr = |sub: &str| {
        BTreeMap::from([(
            sub.to_owned(),
            flowy_agent_core::SubmissionAttribution {
                router_session_id: Some(router_id.into()),
                origin_message_id: Some(ghost_origin.into()),
                dispatch_identity: None,
                receipt_id: None,
                attempt_id: None,
            },
        )])
    };

    let worker_1_rec = flowy_agent_core::SessionRecord {
        id: worker_1.into(),
        title: "周报幽灵任务一".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        submission_attributions: ghost_attr(sub_1),
        messages: vec![
            flowy_agent_core::Message {
                id: sub_1.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text("整理纪要")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-b-w1-ans".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "周报幽灵结论-1（不可污染问题二）",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..Default::default()
    };

    let worker_2_rec = flowy_agent_core::SessionRecord {
        id: worker_2.into(),
        title: "周报幽灵任务二".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Error {
            message: "worker failed".into(),
        },
        active_task_version: Some(1),
        submission_attributions: ghost_attr(sub_2),
        messages: vec![flowy_agent_core::Message {
            id: sub_2.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text("校对纪要")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, worker_1_rec, worker_2_rec],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(router_id).unwrap();
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");

    let out_1 = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_1,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(sub_1),
            is_error: false,
            error_body: None,
        },
    )
    .unwrap()
    .expect("unknown-origin success must persist");
    assert!(!out_1.record.legacy_fallback);
    assert_eq!(
        out_1.record.origin_message_id.as_deref(),
        Some(ghost_origin)
    );
    assert!(!out_1.record.delivered_to_chat);

    let out_2 = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_2,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(sub_2),
            is_error: true,
            error_body: Some("chat.status_error"),
        },
    )
    .unwrap()
    .expect("unknown-origin error must persist");
    assert!(!out_2.record.legacy_fallback);
    assert_eq!(
        out_2.record.origin_message_id.as_deref(),
        Some(ghost_origin)
    );
    assert!(!out_2.record.delivered_to_chat);

    // Even when 2 workers share the same non-existent `origin_message_id`,
    // neither optional summary nor stage synthesis may trigger!
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_1,
        Some(ghost_origin),
        super::work_events::WorkEventKind::Completed,
        Some(&out_1.record),
    ));
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_2,
        Some(ghost_origin),
        super::work_events::WorkEventKind::Failed,
        Some(&out_2.record),
    ));
    let ghost_batch = vec![
        super::work_events::WorkEvent {
            worker_id: worker_1.into(),
            submission_id: Some(sub_1.into()),
            contract_revision: Some(0),
            origin_message_id: Some(ghost_origin.into()),
            result_key: Some(out_1.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Completed,
            observed_at_ms: now,
        },
        super::work_events::WorkEvent {
            worker_id: worker_2.into(),
            submission_id: Some(sub_2.into()),
            contract_revision: Some(0),
            origin_message_id: Some(ghost_origin.into()),
            result_key: Some(out_2.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Failed,
            observed_at_ms: now,
        },
    ];
    let router_snap = engine.session(router_id).unwrap();
    assert!(!super::work_events::batch_needs_stage_synthesis(
        &handle.child_works(router_id),
        Some(&router_snap),
        &ghost_batch,
    ));

    let assert_turn2_clean = |h: &AgentHandle, stage: &str| {
        let hist = h.chat_history();
        let q2_pos = hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("今天星期几")))
            .expect("Q2 user row");
        let turn2_rows = &hist.rows[q2_pos + 1..];
        let turn2_public: Vec<&ChatLine> = turn2_rows
            .iter()
            .enumerate()
            .filter(|(rel, _)| {
                hist.roles.get(q2_pos + 1 + rel).copied()
                    == Some(crate::ChatLineRole::PublicReply)
            })
            .map(|(_, line)| line)
            .collect();
        assert_eq!(
            turn2_public.len(),
            1,
            "{stage}: Turn 2 must have strictly 1 PublicReply: {turn2_public:?}"
        );
        assert!(
            matches!(turn2_public[0], ChatLine::Assistant { text, .. } if text.contains("星期三")),
            "{stage}: Turn 2 PublicReply must remain its own reply: {turn2_public:?}"
        );
        assert!(
            !hist.rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("周报幽灵结论")
                        || text.contains("不应投影的幽灵摘要")
            )),
            "{stage}: unknown-origin body/summary must never project into chat: {:?}",
            hist.rows
        );
        assert!(
            !turn2_rows
                .iter()
                .any(|l| matches!(l, ChatLine::Status { .. })),
            "{stage}: unknown-origin error must never pollute Turn 2 rows: {turn2_rows:?}"
        );
        assert!(
            !hist.question_statuses.iter().any(|s| s.turn_index == 1),
            "{stage}: Turn 2 QuestionTurnStatus must remain uncontaminated: {:?}",
            hist.question_statuses
        );
        let sess_lines = h.session_lines(router_id);
        assert!(
            !sess_lines.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("周报幽灵结论")
                        || text.contains("不应投影的幽灵摘要")
            )),
            "{stage}: session_lines must not project unknown-origin results: {sess_lines:?}"
        );
        assert!(
            h.session_lines(worker_1).iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("周报幽灵结论-1")
            )),
            "{stage}: worker details must remain inspectable"
        );
    };

    assert_turn2_clean(&handle, "before-restart");

    // Persist a hostile non-legacy record with unknown origin + `delivered_to_chat: true`
    // + `summary_body` + `is_error: true`, then verify before AND after restart.
    let hostile_ghost = flowy_agent_core::QuestionResultRecord {
        result_key: "hostile:ghost".into(),
        origin_message_id: Some(ghost_origin.into()),
        worker_id: "w-pr3-ghost-hostile".into(),
        worker_title: "恶意幽灵任务".into(),
        contract_revision: 1,
        body: "周报幽灵结论-恶意".into(),
        is_error: true,
        updated_at_ms: now + 5,
        legacy_fallback: false,
        delivered_to_chat: true,
        summary_body: Some("不应投影的幽灵摘要".into()),
        summary_contract_revision: Some(1),
        summary_result_keys: vec!["hostile:ghost".into()],
        ..Default::default()
    };
    assert!(
        engine
            .record_question_result(router_id, hostile_ghost)
            .unwrap()
    );
    assert_turn2_clean(&handle, "before-restart-with-hostile-ghost");

    drop(engine);
    drop(handle);

    let reopened = AgentHandle::new(root.to_path_buf());
    reopened.select_session(router_id).unwrap();
    assert_turn2_clean(&reopened, "after-restart");

    let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let saved_router = disk.get(router_id).unwrap();
    for expected_key in [&out_1.record.result_key, &out_2.record.result_key] {
        let saved = saved_router
            .question_results
            .iter()
            .find(|r| &r.result_key == expected_key)
            .expect("persisted unknown-origin record");
        assert!(!saved.legacy_fallback);
        assert_eq!(saved.origin_message_id.as_deref(), Some(ghost_origin));
        assert!(!saved.delivered_to_chat);
    }
}

#[test]
fn pr3_unattributed_worker_cards_disambig_dead_event_and_attentions_never_pollute_turn2()
 {
    let root = temp_dir("pr3-unattributed-surfaces");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-surfaces";
    let worker_id = "w-pr3-unattr-surfaces";
    let q1_id = "submission-00000000000000000000000000000e01";
    let q2_id = "submission-00000000000000000000000000000e02";
    let w_sub = "submission-00000000000000000000000000000e11";

    // Seed a real committed artifact owned by `worker_id` in ArtifactStore.
    let src_dir = root.join("worker-out");
    std::fs::create_dir_all(&src_dir).unwrap();
    let src_file = src_dir.join("brief.md");
    std::fs::write(&src_file, "# Secret Worker Brief\n").unwrap();
    let store = crate::ArtifactStore::open(root.join("artifacts")).unwrap();
    let prepared = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: src_dir,
            relative_path: "brief.md".into(),
            source_relative_path: "brief.md".into(),
            conversation_import: false,
            session_id: worker_id.into(),
            submission_id: w_sub.into(),
            tool_call_id: "tc-unattr-brief".into(),
            delivery_key: "k-unattr-brief".into(),
            display_name: Some("brief.md".into()),
            origin: flowy_agent_core::SessionOrigin::Home,
        })
        .unwrap();
    let committed_art_id = prepared.artifact_id;
    let delivery_commit = flowy_agent_core::DeliveryCommit {
        session_id: worker_id.into(),
        submission_id: w_sub.into(),
        artifact_ids: vec![committed_art_id.clone()],
        completed_successfully: true,
        committed_at_ms: now,
        origin: flowy_agent_core::SessionOrigin::Home,
        origin_title_snapshot: "Home".into(),
        dependency: None,
    };
    store.commit_prepared(&delivery_commit).unwrap();

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "Unattributed Surfaces Isolation".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：整理资料",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            // Turn 2 intentionally carries edit intent matching `report.md` to
            // prove ReadOnly disambiguation never falls back to latest user turn.
            flowy_agent_core::Message {
                id: q2_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "把 report.md 的日期改为 12 月",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-e-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题二独立直答",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        question_results: vec![flowy_agent_core::QuestionResultRecord {
            result_key: "sub:unattr-art-qr".into(),
            origin_message_id: None,
            worker_id: worker_id.into(),
            worker_title: "未归因带产物任务".into(),
            contract_revision: 1,
            body: "未归因产物结论".into(),
            artifact_ids: vec![committed_art_id.clone()],
            updated_at_ms: now,
            legacy_fallback: false,
            delivered_to_chat: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    let worker_rec = flowy_agent_core::SessionRecord {
        id: worker_id.into(),
        title: "未归因只读侦察任务".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        access_mode: WorkAccessMode::ReadOnly,
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        delivery_commits: vec![flowy_agent_core::DeliveryCommit {
            session_id: worker_id.into(),
            submission_id: w_sub.into(),
            artifact_ids: vec![committed_art_id.clone()],
            completed_successfully: true,
            committed_at_ms: now,
            origin: flowy_agent_core::SessionOrigin::Home,
            origin_title_snapshot: "Home".into(),
            dependency: None,
        }],
        target_candidates: BTreeMap::from([
            (
                "cand-1".into(),
                flowy_agent_core::WorkspaceTargetCandidate {
                    candidate_id: "cand-1".into(),
                    rel_path: "docs/report.md".into(),
                    sha256: "a".repeat(64),
                    byte_len: 32,
                    modified_ms: now,
                    origin_message_id: None,
                },
            ),
            (
                "cand-2".into(),
                flowy_agent_core::WorkspaceTargetCandidate {
                    candidate_id: "cand-2".into(),
                    rel_path: "archive/report.md".into(),
                    sha256: "b".repeat(64),
                    byte_len: 32,
                    modified_ms: now,
                    origin_message_id: None,
                },
            ),
        ]),
        messages: vec![flowy_agent_core::Message {
            id: w_sub.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text(
                "查找 report.md",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, worker_rec],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(router_id).unwrap();

    // Inject both Artifact and Verification cards into the unattributed
    // worker's live projection; neither may leak onto Turn 2.
    if let Some(child_live) = lock(&handle.inner.state.live).get_mut(worker_id)
    {
        child_live.projection.lines.push(ChatLine::Artifact {
            artifact_id: committed_art_id.clone(),
        });
        child_live.projection.lines.push(ChatLine::Verification {
            report_id: "rep-unattr-1".into(),
            artifact_path: "brief.md".into(),
            artifact_hash: "c".repeat(64),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: Some(worker_id.into()),
        });
    }

    // 1. Artifact / Verification child cards from unattributed worker must not
    //    appear in Router timeline or pollute Turn 2.
    let hist = handle.chat_history();
    assert!(
        !hist.rows.iter().any(|line| matches!(
            line,
            ChatLine::Artifact { artifact_id } if artifact_id == &committed_art_id
        )),
        "unattributed worker Artifact card must not project onto Router timeline: {:?}",
        hist.rows
    );
    assert!(
        !hist.rows.iter().any(|line| matches!(
            line,
            ChatLine::Verification { report_id, .. } if report_id == "rep-unattr-1"
        )),
        "unattributed worker Verification card must not project onto Router timeline: {:?}",
        hist.rows
    );

    // 2. ReadOnly disambiguation with `origin_message_id: None` must NOT fall
    //    back to Turn 2's edit-intent prompt or park any PendingCard.
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");
    let parked =
        super::work_events::try_park_readonly_disambiguation_for_worker(
            &engine,
            &handle.inner.state,
            router_id,
            worker_id,
            Some(w_sub),
            None,
        );
    assert!(
        !parked,
        "unattributed ReadOnly worker must never park a disambiguation card from latest user turn"
    );
    assert!(
        handle.root_pending_cards(router_id).is_empty(),
        "Router must have 0 pending cards after rejected unattributed disambiguation"
    );

    // 3. Dead failure event for unattributed receipt (`None` and unknown origin)
    //    must neither enqueue into Router inbox nor trigger stage synthesis.
    let queue = AcceptanceQueue::new(root.to_path_buf());
    for bad_origin in [None, Some("non-existent-origin".to_owned())] {
        let receipt = queue
            .accept_strict_with_origin(
                worker_id,
                "unattributed dead work",
                None,
                flowy_agent_core::DispatchOrigin {
                    router_session_id: Some(router_id.into()),
                    origin_message_id: bad_origin.clone(),
                    dispatch_identity: None,
                    dispatch_fingerprint: None,
                    expected_task_version: Some(1),
                    expected_deliverables: Vec::new(),
                    dependency: None,
                },
                now,
            )
            .unwrap();
        let claimed = queue
            .take(&receipt.id, "att-dead-1", now, 60_000)
            .unwrap()
            .expect("claimed receipt");
        handle.inner.fail_dependency_receipt_at_claim(
            &queue,
            &engine,
            &claimed,
            "att-dead-1",
            "DEPENDENCY_FAILED",
        );
        assert!(
            lock(&handle.inner.state.router_inboxes)
                .get(router_id)
                .is_none_or(|inbox| inbox.events.is_empty()),
            "dead receipt with origin {bad_origin:?} must not enqueue WorkEvent into Router inbox"
        );
        let router_snap = engine.session(router_id).unwrap();
        let dead_event = super::work_events::WorkEvent {
            worker_id: worker_id.into(),
            submission_id: None,
            contract_revision: Some(1),
            origin_message_id: bad_origin,
            result_key: None,
            kind: super::work_events::WorkEventKind::Failed,
            observed_at_ms: now,
        };
        assert!(!super::work_events::batch_needs_stage_synthesis(
            &handle.child_works(router_id),
            Some(&router_snap),
            &[dead_event],
        ));
    }

    // 4. `session_turn_attentions` must drop `None` and unknown-origin items
    //    instead of mapping them onto Turn 2 (`turn_idx == 1`).
    let mk_attn = |key: &str, origin: Option<&str>| super::AttentionItem {
        event_key: key.into(),
        kind: super::AttentionKind::Failed,
        severity: super::AttentionSeverity::Error,
        root_session_id: router_id.into(),
        owner_session_id: worker_id.into(),
        owner_role: SessionRole::Worker,
        title: "任务异常".into(),
        card_id: None,
        receipt_id: None,
        report_id: None,
        origin_message_id: origin.map(str::to_owned),
        submission_id: None,
        task_version: 1,
        reason: "failed".into(),
        known_results: Vec::new(),
        missing_items: Vec::new(),
        capabilities: super::AttentionCapabilities {
            can_resolve_card: false,
            can_inspect_reason: true,
            can_dismiss: true,
            can_retry_delivery: false,
            can_retry_receipt: false,
            can_revise: false,
            can_stop: false,
            retry_blocked_reason: None,
        },
        updated_at: now,
    };
    let mapped = handle.session_turn_attentions(
        router_id,
        &[
            mk_attn("attn-none", None),
            mk_attn("attn-ghost", Some("non-existent-origin")),
            mk_attn("attn-q1", Some(q1_id)),
        ],
    );
    assert_eq!(
        mapped.len(),
        1,
        "only resolvable Q1 attention item may map to a turn: {mapped:?}"
    );
    assert_eq!(mapped[0].0, 0);
    assert_eq!(mapped[0].1.event_key, "attn-q1");
    assert!(
        !mapped.iter().any(|(turn, _)| *turn == 1),
        "unattributed attention items must never attach to Turn 2: {mapped:?}"
    );

    // Cold restart check: Turn 2 stays clean with zero leaked cards/cards/status.
    drop(engine);
    drop(handle);
    let reopened = AgentHandle::new(root.to_path_buf());
    reopened.select_session(router_id).unwrap();
    let reopened_hist = reopened.chat_history();
    assert!(
        !reopened_hist.rows.iter().any(|line| matches!(
            line,
            ChatLine::Artifact { artifact_id } if artifact_id == &committed_art_id
        )),
        "after restart: unattributed worker Artifact must stay withheld"
    );
    assert_eq!(
        reopened.root_pending_cards(router_id).len(),
        0,
        "after restart: Router must have 0 pending cards"
    );
    let q2_pos = reopened_hist
        .rows
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text.contains("12 月")),
        )
        .expect("reopened Q2");
    assert!(
        reopened_hist.rows[q2_pos + 1..].iter().any(|l| matches!(
            l,
            ChatLine::Assistant { text, .. } if text == "问题二独立直答"
        )),
        "after restart: Turn 2 keeps its own reply intact"
    );
}

#[test]
fn pr4_r15_project_origin_without_workspace_never_creates_home_receipt_and_o12_role_guard()
 {
    let root = temp_dir("pr4-r15-missing-project-root");
    let handle = AgentHandle::new(root.to_path_buf());
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("incomplete-project".into()),
    });
    assert!(matches!(
        handle.accept_deferred("keep the project scope"),
        Err("project.folder_unavailable")
    ));
    assert!(handle.list_sessions().is_empty());

    // O-12: `accept_deferred_router` must reject non-Router sessions.
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let legacy_std = handle.create_home_session().unwrap();
    assert!(matches!(
        handle.accept_deferred_router(&legacy_std, "must reject standard"),
        Err("notice.agent_failed")
    ));
    assert_eq!(handle.pending_acceptances().len(), 0);
}

#[test]
fn pr4_r14_bound_workspace_rejects_unsafe_paths_and_leaf_link_while_allowing_safe_ancestor()
 {
    let base = temp_dir("pr4-r14-bound-paths");
    let real_root = base.join("real_root");
    let nested = real_root.join("nested");
    let regular_file = base.join("not_a_dir.txt");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(&regular_file, b"file").unwrap();

    for bad in [
        "relative",
        "C:",
        r"C:relative_dir",
        "https://example.invalid/path",
        "//server/share",
        r"\\server\share\dir",
        r"\\?\UNC\server\share\dir",
        r"\\.\PIPE\flowy",
        r"C:\tmp\CON",
        r"C:\tmp\NUL",
        r"C:\tmp\COM1",
    ] {
        assert_eq!(
            super::validate_bound_workspace_dir(std::path::Path::new(bad)),
            Err("project.folder_unavailable"),
            "must reject unsafe path {bad:?}"
        );
    }
    assert_eq!(
        super::validate_bound_workspace_dir(&regular_file),
        Err("project.folder_unavailable"),
        "regular file must not pass as workspace directory"
    );
    let expected_nested =
        crate::resolve_safe_local_dir(&nested).expect("resolve nested");
    assert_eq!(
        super::validate_bound_workspace_dir(&nested),
        Ok(expected_nested.clone())
    );

    #[cfg(windows)]
    {
        let junction = base.join("safe_junction");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&real_root)
            .output()
            .expect("invoke mklink /J");
        assert!(
            status.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        // Leaf NTFS junction (with or without trailing slash) fails closed.
        assert_eq!(
            super::validate_bound_workspace_dir(&junction),
            Err("project.folder_unavailable")
        );
        assert_eq!(
            super::validate_bound_workspace_dir(&PathBuf::from(format!(
                "{}\\",
                junction.display()
            ))),
            Err("project.folder_unavailable")
        );
        // Bounded safe local ancestor NTFS junction is allowed (unified with
        // flowy-studio `resolve_safe_local_dir`).
        let via_ancestor = junction.join("nested");
        assert_eq!(
            super::validate_bound_workspace_dir(&via_ancestor),
            Ok(expected_nested.clone())
        );

        let store = temp_dir("pr4-r14-junction-store");
        let handle = AgentHandle::new(store.to_path_buf());
        assert_eq!(
            handle.create_router_project_session(AgentWorkspace {
                project_id: "p-leaf-j".into(),
                root: junction.clone(),
            }),
            Err("project.folder_unavailable")
        );
        let anc_sid = handle
            .create_router_project_session(AgentWorkspace {
                project_id: "p-anc-j".into(),
                root: via_ancestor,
            })
            .expect("ancestor junction session should succeed");
        assert_eq!(
            handle.session_bound_workspace(&anc_sid),
            Some(expected_nested.clone()),
            "persisted session workspace must store the clean canonicalized directory"
        );
        assert_eq!(
            lock(&handle.inner.state.workspace_for_new_sessions)
                .as_ref()
                .map(|ws| ws.root.clone()),
            Some(expected_nested),
            "workspace_for_new_sessions must store the clean canonicalized directory"
        );
        let _ = std::fs::remove_dir(&junction);
    }

    #[cfg(unix)]
    {
        let link = base.join("safe_symlink");
        std::os::unix::fs::symlink(&real_root, &link).unwrap();
        assert_eq!(
            super::validate_bound_workspace_dir(&link),
            Err("project.folder_unavailable")
        );
        let via_ancestor = link.join("nested");
        assert_eq!(
            super::validate_bound_workspace_dir(&via_ancestor),
            Ok(expected_nested.clone())
        );
        let store = temp_dir("pr4-r14-symlink-store");
        let handle = AgentHandle::new(store.to_path_buf());
        let anc_sid = handle
            .create_router_project_session(AgentWorkspace {
                project_id: "p-anc-s".into(),
                root: via_ancestor,
            })
            .expect("ancestor symlink session should succeed");
        assert_eq!(
            handle.session_bound_workspace(&anc_sid),
            Some(expected_nested.clone())
        );
        assert_eq!(
            lock(&handle.inner.state.workspace_for_new_sessions)
                .as_ref()
                .map(|ws| ws.root.clone()),
            Some(expected_nested)
        );
    }
}

#[test]
fn pr4_r14_restored_project_unknown_bound_root_and_hydrate_engine_fail_closed()
{
    // 1. Restored Project session with missing workspace fails closed on every path.
    let root = temp_dir("pr4-r14-restored-missing");
    let id = "r-pr4-missing-directory";
    flowy_agent_core::SessionIndex {
        active: Some(id.into()),
        sessions: vec![flowy_agent_core::SessionRecord {
            id: id.into(),
            origin: SessionOrigin::Project { project_id: None },
            role: SessionRole::Router,
            ..Default::default()
        }],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();
    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(id).unwrap();
    assert_eq!(
        handle.submit_router_message(id, 104, "stay in project"),
        Err("project.folder_unavailable")
    );
    assert!(matches!(
        handle.accept_deferred_router(id, "stay in project"),
        Err("project.folder_unavailable")
    ));
    assert!(matches!(
        handle.accept_deferred("stay in project"),
        Err("project.folder_unavailable")
    ));
    assert_eq!(handle.session_lines(id), Vec::<ChatLine>::new());

    // 2. Legacy SessionOrigin::Unknown carrying an unavailable bound_root MUST
    //    NOT bypass workspace validation.
    let root_unknown = temp_dir("pr4-r14-unknown-bound");
    let missing_dir = root_unknown.join("deleted-project-dir");
    let unknown_id = "r-pr4-unknown-bound";
    flowy_agent_core::SessionIndex {
        active: Some(unknown_id.into()),
        sessions: vec![flowy_agent_core::SessionRecord {
            id: unknown_id.into(),
            origin: SessionOrigin::Unknown,
            workspace: Some(SessionWorkspace { root: missing_dir }),
            role: SessionRole::Router,
            ..Default::default()
        }],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root_unknown)
    .unwrap();
    let handle_unknown = AgentHandle::new(root_unknown.to_path_buf());
    handle_unknown.select_session(unknown_id).unwrap();
    assert_eq!(
        handle_unknown.submit_router_message(unknown_id, 105, "no bypass"),
        Err("project.folder_unavailable")
    );
    assert!(matches!(
        handle_unknown.accept_deferred_router(unknown_id, "no bypass"),
        Err("project.folder_unavailable")
    ));
    assert!(matches!(
        handle_unknown.accept_deferred("no bypass"),
        Err("project.folder_unavailable")
    ));

    // 3. `hydrate_engine` rebuild (sessions/index.json present, history.json absent)
    //    preserves Project origin & bound workspace and fails closed on deleted dir.
    let root_hydrate = temp_dir("pr4-r14-hydrate-engine");
    let deleted_dir = root_hydrate.join("gone-before-restart");
    let hydrated_id = "r-pr4-hydrated-project";
    crate::index::SessionIndex {
        active: Some(hydrated_id.into()),
        sessions: vec![crate::index::SessionRecord {
            id: hydrated_id.into(),
            title: "Hydrated Project Router".into(),
            updated_at: 1_760_000_000_900,
            lines: Vec::new(),
            status: TurnStatus::Idle,
            titled: true,
            workspace: Some(AgentWorkspace {
                project_id: "proj-hyd".into(),
                root: deleted_dir.clone(),
            }),
            origin: SessionOrigin::Project {
                project_id: Some("proj-hyd".into()),
            },
            session_workspace: Some(SessionWorkspace { root: deleted_dir }),
            pinned: false,
            archived: false,
            role: SessionRole::Router,
            root_session_id: None,
            access_mode: WorkAccessMode::ReadWrite,
            card_receipts: BTreeMap::new(),
            active_dispatch_receipt_id: None,
        }],
        ..crate::index::SessionIndex::default()
    }
    .save(&root_hydrate)
    .unwrap();
    // Ensure history.json does NOT exist so boot runs `hydrate_engine`.
    assert!(!flowy_agent_core::SessionIndex::path(&root_hydrate).exists());
    let handle_hydrated = AgentHandle::new(root_hydrate.to_path_buf());
    let engine = lock(&handle_hydrated.inner.engine).clone().unwrap();
    let hydrated_rec = engine.session(hydrated_id).expect("hydrated record");
    assert!(matches!(hydrated_rec.origin, SessionOrigin::Project { .. }));
    assert!(hydrated_rec.workspace.is_some());
    drop(engine);

    handle_hydrated.select_session(hydrated_id).unwrap();
    assert_eq!(
        handle_hydrated.submit_router_message(hydrated_id, 106, "blocked"),
        Err("project.folder_unavailable")
    );
    assert!(matches!(
        handle_hydrated.accept_deferred_router(hydrated_id, "blocked"),
        Err("project.folder_unavailable")
    ));
    assert!(matches!(
        handle_hydrated.accept_deferred("blocked"),
        Err("project.folder_unavailable")
    ));
}

#[test]
fn pr4_r14_revise_work_fails_closed_before_cancelling_running_worker() {
    let root = temp_dir("pr4-r14-revise-precancel");
    let proj_dir = root.join("live-project");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let gate = PromptGate::new();
    let revised_ran = Arc::new(AtomicUsize::new(0));
    let revised_c = Arc::clone(&revised_ran);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "spawn-project-worker"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-proj".into(),
                        "dispatch_work".into(),
                        json!({"brief": "proj-running-work", "request_id": "req-proj-1"}),
                    )]);
                }
                return MockReply::Text("dispatched".into());
            }
            if req.last_user == "proj-running-work" {
                g.enter_and_wait("proj-running-work");
                return MockReply::Text("proj-worker-done".into());
            }
            if req.last_user == "revise-after-delete" {
                revised_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text("must-not-run".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-revise".into(),
            root: proj_dir.clone(),
        })
        .unwrap();
    handle
        .submit_router_message(&router_id, 13001, "spawn-project-worker")
        .unwrap();
    wait_idle(&handle, &router_id, "router dispatched project worker");
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    let worker_id = works[0].work_id.clone();

    handle.set_autonomous_drain(true);
    gate.wait_for_key("proj-running-work", Duration::from_secs(5));
    assert_eq!(handle.session_status(&worker_id), TurnStatus::Running);

    let engine = lock(&handle.inner.engine).clone().unwrap();
    let rec_before = engine.session(&worker_id).expect("worker record");
    let ver_before = rec_before.current_task_version();
    let ledger_before = rec_before.revision_ledger.len();
    drop(engine);

    // Delete the bound project workspace while the worker is actively running.
    std::fs::remove_dir_all(&proj_dir).expect("delete project dir");

    // `revise_work` MUST fail closed BEFORE cancelling the running worker or
    // mutating its revision ledger / task version.
    assert_eq!(
        handle.revise_work(
            &router_id,
            &worker_id,
            "revise-after-delete",
            "req-proj-rev-1",
        ),
        Err("project.folder_unavailable")
    );
    assert_eq!(
        handle.session_status(&worker_id),
        TurnStatus::Running,
        "failed revise_work must NOT destructively cancel the running worker"
    );
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let rec_after = engine.session(&worker_id).expect("worker record after");
    assert_eq!(rec_after.current_task_version(), ver_before);
    assert_eq!(rec_after.revision_ledger.len(), ledger_before);
    drop(engine);

    // Release the held worker so teardown is clean and assert revised work never ran.
    gate.release("proj-running-work");
    wait_idle(&handle, &worker_id, "worker finished cleanly");
    assert_eq!(revised_ran.load(Ordering::SeqCst), 0);
}

#[test]
fn open_goal_continues_after_a_prerequisite_and_rejects_the_same_brief() {
    let root = temp_dir("open-goal-continuation");
    let gate = PromptGate::new();
    let continuation_tools = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let tools_slot = Arc::clone(&continuation_tools);
    let saw_same_path = Arc::new(AtomicBool::new(false));
    let same_path_slot = Arc::clone(&saw_same_path);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[GoalContinuation]") {
                    tools_slot.lock().unwrap().push(req.tool_names.clone());
                    if req
                        .last_tool_result
                        .as_deref()
                        .is_some_and(|text| text.contains("GOAL_SAME_PATH"))
                    {
                        same_path_slot.store(true, Ordering::SeqCst);
                        return MockReply::ToolCalls(vec![(
                            "c-next".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "implement-step",
                                "request_id": "step-2",
                                "completes_request": true
                            }),
                        )]);
                    }
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-again".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "survey-step",
                                "request_id": "step-dup",
                                "completes_request": false
                            }),
                        )]);
                    }
                    return MockReply::Text("goal settled".into());
                }
                if req.last_user == "refactor the service"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "survey-step",
                            "request_id": "step-1",
                            "completes_request": false
                        }),
                    )]);
                }
                return MockReply::Text("router-ok".into());
            }
            if req.last_user == "survey-step" {
                return MockReply::Text("survey done".into());
            }
            if req.last_user == "implement-step" {
                return MockReply::Text("implemented".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 91_001, "refactor the service")
        .unwrap();
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 2
                && saw_same_path.load(Ordering::SeqCst)
        },
        "goal continuation dispatches the next step",
    );
    let tools = continuation_tools.lock().unwrap().clone();
    assert!(
        tools.iter().any(|names| {
            names.iter().any(|name| name == "dispatch_work")
                && names.iter().any(|name| name == "ask_user_choice")
        }),
        "continuation turn keeps the normal router tools: {tools:?}"
    );
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let goal = engine
        .session(&router_id)
        .and_then(|record| record.open_goals.into_iter().next())
        .expect("open goal");
    assert_eq!(goal.phase, flowy_agent_core::GoalPhase::Done);
    assert_eq!(goal.steps.len(), 2);
    assert_eq!(goal.continuations_used, 1);
    assert_eq!(goal.objective, "refactor the service");
}

#[test]
fn worker_plain_continuation_card_resume_and_revise_do_not_resurrect_prior_turn_submission()
 {
    use flowy_agent_core::{
        AttachmentReference, PromptSubmission, SkillInvocationRef,
    };
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("worker-plain-no-resurrect");
    let data_root = root.join("data");
    let staged_dir = data_root.join("composer_staged");
    let alpha_root = root.join("skills/alpha");
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::create_dir_all(&alpha_root).unwrap();

    let secret_file = staged_dir.join("turn1_secret.txt");
    let turn3_secret_file = staged_dir.join("turn3_secret.txt");
    std::fs::write(&secret_file, "TURN1_SECRET_VALUE").unwrap();
    std::fs::write(&turn3_secret_file, "TURN3_SECRET_VALUE").unwrap();
    std::fs::write(
        alpha_root.join("SKILL.md"),
        "---\nname: alpha\n---\nAlpha turn-1 secret skill.",
    )
    .unwrap();
    let alpha_skill = InstalledSkill {
        id: parse_skill_id("owner", "alpha", "1.0.0").unwrap(),
        name: "alpha".into(),
        description: "Alpha skill".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: alpha_root.clone(),
        skill_path: alpha_root.join("SKILL.md"),
        content: "---\nname: alpha\n---\nAlpha turn-1 secret skill.".into(),
        auto_invoke: false,
        scripts_enabled: false,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    };

    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let risky_cmd = if cfg!(windows) {
        "Remove-Item -Recurse -Force ./old_quotes"
    } else {
        "rm -rf ./old_quotes"
    };

    let w1_slot = Arc::new(Mutex::new(String::new()));
    let w1_slot_c = Arc::clone(&w1_slot);
    let turn1_read = Arc::new(Mutex::new(String::new()));
    let turn1_read_c = Arc::clone(&turn1_read);
    let turn1_prompt = Arc::new(Mutex::new(String::new()));
    let turn1_prompt_c = Arc::clone(&turn1_prompt);
    let turn2_resume_prompt = Arc::new(Mutex::new(String::new()));
    let turn2_resume_prompt_c = Arc::clone(&turn2_resume_prompt);
    let turn2_resume_read = Arc::new(Mutex::new(String::new()));
    let turn2_resume_read_c = Arc::clone(&turn2_resume_read);
    let turn2_revise_prompt = Arc::new(Mutex::new(String::new()));
    let turn2_revise_prompt_c = Arc::clone(&turn2_revise_prompt);
    let turn2_revise_read = Arc::new(Mutex::new(String::new()));
    let turn2_revise_read_c = Arc::clone(&turn2_revise_read);
    let turn3_revise_prompt = Arc::new(Mutex::new(String::new()));
    let turn3_revise_prompt_c = Arc::clone(&turn3_revise_prompt);
    let turn3_revise_read = Arc::new(Mutex::new(String::new()));
    let turn3_revise_read_c = Arc::clone(&turn3_revise_read);
    let r_t1_step = Arc::new(AtomicUsize::new(0));
    let r_t2_step = Arc::new(AtomicUsize::new(0));
    let r_t3_step = Arc::new(AtomicUsize::new(0));
    let w1_t1_step = Arc::new(AtomicUsize::new(0));
    let w1_t2_step = Arc::new(AtomicUsize::new(0));
    let w1_resume_step = Arc::new(AtomicUsize::new(0));
    let w1_revise_step = Arc::new(AtomicUsize::new(0));
    let w2_revise_step = Arc::new(AtomicUsize::new(0));
    let secret_path_str = secret_file.display().to_string();
    let promoted_t1_secret = Arc::new(Mutex::new(String::new()));
    let p_t1_w1 = Arc::clone(&promoted_t1_secret);
    let p_t1_res = Arc::clone(&promoted_t1_secret);
    let p_t1_rev = Arc::clone(&promoted_t1_secret);
    let extract_att_path = |prompt: &str| -> Option<String> {
        prompt
            .lines()
            .find(|line| line.contains("- attachment (read_only):"))
            .and_then(|line| line.split("path=").nth(1))
            .map(|p| p.trim().to_owned())
    };

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("turn1 structured work") {
                    if r_t1_step.fetch_add(1, Ordering::SeqCst) == 0 {
                        return MockReply::ToolCalls(vec![(
                            "c-t1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-turn1-structured",
                                "mode": "read_write",
                                "request_id": "req-no-resurrect-t1"
                            }),
                        )]);
                    }
                    return MockReply::Text("t1-dispatched".into());
                }
                if req.last_user.contains("turn2 plain continue") {
                    if r_t2_step.fetch_add(1, Ordering::SeqCst) == 0 {
                        let wid = w1_slot_c.lock().unwrap().clone();
                        return MockReply::ToolCalls(vec![(
                            "c-t2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-turn2-plain update report.md",
                                "mode": "read_write",
                                "target_work_id": wid,
                                "request_id": "req-no-resurrect-t2"
                            }),
                        )]);
                    }
                    return MockReply::Text("t2-dispatched".into());
                }
                if req.last_user.contains("turn3 structured hold") {
                    if r_t3_step.fetch_add(1, Ordering::SeqCst) == 0 {
                        return MockReply::ToolCalls(vec![(
                            "c-t3".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-turn3-hold",
                                "mode": "read_write",
                                "request_id": "req-no-resurrect-t3"
                            }),
                        )]);
                    }
                    return MockReply::Text("t3-dispatched".into());
                }
                return MockReply::Text("router-ack".into());
            }

            if req.last_user.contains("worker-turn1-structured") {
                if w1_t1_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn1_prompt_c.lock().unwrap() = req.last_user.clone();
                    let target = extract_att_path(&req.last_user)
                        .unwrap_or_else(|| secret_path_str.clone());
                    *p_t1_w1.lock().unwrap() = target.clone();
                    return MockReply::ToolCalls(vec![(
                        "tw-t1-read".into(),
                        "read_file".into(),
                        json!({ "path": target }),
                    )]);
                }
                *turn1_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w1-turn1-done");
                return MockReply::Text("w1-turn1-ok".into());
            }

            if req.last_user.contains("worker-turn2-plain") {
                if w1_t2_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    return MockReply::ToolCalls(vec![(
                        "tw-t2-risk".into(),
                        shell_tool_name.to_owned(),
                        json!({ "command": risky_cmd }),
                    )]);
                }
                return MockReply::Text("w1-turn2-done".into());
            }

            if req.last_user.contains("[ToolApproved]") {
                if w1_resume_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn2_resume_prompt_c.lock().unwrap() =
                        req.last_user.clone();
                    let probe = {
                        let recorded = p_t1_res.lock().unwrap().clone();
                        if recorded.is_empty() {
                            secret_path_str.clone()
                        } else {
                            recorded
                        }
                    };
                    return MockReply::ToolCalls(vec![(
                        "tw-t2-probe".into(),
                        "read_file".into(),
                        json!({ "path": probe }),
                    )]);
                }
                *turn2_resume_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w1-turn2-resumed-done");
                return MockReply::Text("w1-turn2-resumed-ok".into());
            }

            if req.last_user.contains("worker-turn2-revised-plain") {
                if w1_revise_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn2_revise_prompt_c.lock().unwrap() =
                        req.last_user.clone();
                    let probe = {
                        let recorded = p_t1_rev.lock().unwrap().clone();
                        if recorded.is_empty() {
                            secret_path_str.clone()
                        } else {
                            recorded
                        }
                    };
                    return MockReply::ToolCalls(vec![(
                        "tw-t2-rev-probe".into(),
                        "read_file".into(),
                        json!({ "path": probe }),
                    )]);
                }
                *turn2_revise_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w1-turn2-revised-done");
                return MockReply::Text("w1-turn2-revised-ok".into());
            }

            if req.last_user.contains("worker-turn3-hold") {
                g.enter_and_wait("hold-w2-running");
                return MockReply::Text("w2-hold-done".into());
            }

            if req.last_user.contains("worker-turn3-revised-cold") {
                if w2_revise_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn3_revise_prompt_c.lock().unwrap() =
                        req.last_user.clone();
                    let target = extract_att_path(&req.last_user)
                        .unwrap_or_else(|| secret_path_str.clone());
                    return MockReply::ToolCalls(vec![(
                        "tw-t3-rev-read".into(),
                        "read_file".into(),
                        json!({ "path": target }),
                    )]);
                }
                *turn3_revise_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w2-turn3-revised-done");
                return MockReply::Text("w2-turn3-revised-ok".into());
            }

            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root, server.config());
    handle.replace_skill_catalog(vec![alpha_skill]);
    handle.set_autonomous_drain(true);

    // Turn 1: structured submission with external attachment + skill `alpha`.
    let gen1 = handle.context_generation();
    let router_id = handle
        .submit_router_submission_if_active(
            91001,
            PromptSubmission {
                text: "turn1 structured work".into(),
                display_text: Some("/alpha turn1 structured work".into()),
                skills: vec![SkillInvocationRef {
                    skill_id: "owner/alpha@1.0.0".into(),
                    display_label: "alpha".into(),
                }],
                references: Vec::new(),
                attachments: vec![AttachmentReference {
                    path: secret_file,
                    mime: "text/plain".into(),
                    display_name: "turn1_secret.txt".into(),
                    byte_len: 18,
                    staged: true,
                }],
                quote: None,
            },
            None,
            gen1,
            None,
        )
        .expect("submit turn 1 structured");
    wait_idle(&handle, &router_id, "router turn 1 settled");
    let w1_id = handle.child_works(&router_id)[0].work_id.clone();
    *w1_slot.lock().unwrap() = w1_id.clone();
    gate.wait_for_key("w1-turn1-done", Duration::from_secs(15));
    wait_idle(&handle, &w1_id, "worker 1 turn 1 settled");
    assert!(
        turn1_prompt
            .lock()
            .unwrap()
            .contains("<skill name=\"alpha\"")
    );
    assert!(turn1_read.lock().unwrap().contains("TURN1_SECRET_VALUE"));

    // Turn 2: plain continuation on SAME Worker `w1_id` -> parks on ToolApproval -> resume.
    let gen2 = handle.context_generation();
    handle
        .submit_router_chat_if_active(
            91002,
            "turn2 plain continue",
            Some(&router_id),
            gen2,
            None,
        )
        .expect("submit turn 2 plain");
    wait_idle(&handle, &router_id, "router turn 2 settled");
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.inner.is_session_busy_or_active(&w1_id)
        },
        "worker 1 parked on ToolApproval card during plain turn 2",
    );
    let routed = handle.root_pending_cards(&router_id);
    assert_eq!(routed[0].owner_session_id, w1_id);
    let (card_id, args_hash) = match &routed[0].card {
        PendingCard::ToolApproval {
            card_id, args_hash, ..
        } => (card_id.clone(), args_hash.clone()),
        other @ PendingCard::Disambiguation { .. } => {
            panic!("expected ToolApproval card, got {other:?}")
        }
    };
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: w1_id.clone(),
            card_id,
            selection: CardSelection::ApproveTool { args_hash },
        })
        .expect("approve plain turn 2 card");
    gate.wait_for_key("w1-turn2-resumed-done", Duration::from_secs(15));
    wait_idle(&handle, &w1_id, "worker 1 plain card resume settled");

    let resume_prompt = turn2_resume_prompt.lock().unwrap().clone();
    let resume_read = turn2_resume_read.lock().unwrap().clone();
    assert!(
        !resume_prompt.contains("<skill name=\"alpha\""),
        "card resume on plain turn 2 must NOT resurrect turn 1 skill: {resume_prompt}"
    );
    assert!(
        !resume_read.contains("TURN1_SECRET_VALUE")
            && resume_read.contains("path escapes the working directory"),
        "card resume on plain turn 2 must NOT resurrect turn 1 attachment: {resume_read}"
    );

    // Revising `w1_id` after plain Turn 2 must ALSO NOT resurrect Turn 1 privileges.
    handle
        .revise_work(
            &router_id,
            &w1_id,
            "worker-turn2-revised-plain",
            "req-rev-plain-2",
        )
        .expect("revise plain turn 2 worker");
    gate.wait_for_key("w1-turn2-revised-done", Duration::from_secs(15));
    wait_idle(&handle, &w1_id, "worker 1 plain revise settled");

    let revise_plain_prompt = turn2_revise_prompt.lock().unwrap().clone();
    let revise_plain_read = turn2_revise_read.lock().unwrap().clone();
    assert!(
        !revise_plain_prompt.contains("<skill name=\"alpha\""),
        "revise_work after plain turn 2 must NOT resurrect turn 1 skill: {revise_plain_prompt}"
    );
    assert!(
        !revise_plain_read.contains("TURN1_SECRET_VALUE")
            && revise_plain_read.contains("path escapes the working directory"),
        "revise_work after plain turn 2 must NOT resurrect turn 1 attachment: {revise_plain_read}"
    );

    // Turn 3: revising an actively running structured Worker after in-memory
    // `router_turn_submissions` is cold must still preserve its active receipt's submission
    // (captured BEFORE `cancel_receipts_for_sessions`).
    let gen3 = handle.context_generation();
    handle
        .submit_router_submission_if_active(
            91003,
            PromptSubmission {
                text: "turn3 structured hold".into(),
                display_text: Some("/alpha turn3 structured hold".into()),
                skills: vec![SkillInvocationRef {
                    skill_id: "owner/alpha@1.0.0".into(),
                    display_label: "alpha".into(),
                }],
                references: Vec::new(),
                attachments: vec![AttachmentReference {
                    path: turn3_secret_file,
                    mime: "text/plain".into(),
                    display_name: "turn3_secret.txt".into(),
                    byte_len: 18,
                    staged: true,
                }],
                quote: None,
            },
            Some(&router_id),
            gen3,
            None,
        )
        .expect("submit turn 3 structured");
    wait_idle(&handle, &router_id, "router turn 3 settled");
    gate.wait_for_key("hold-w2-running", Duration::from_secs(15));
    let w2_id = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id != w1_id)
        .expect("worker 2 created")
        .work_id;
    // Simulate cold restart of in-memory Router turn context map before revising.
    lock(&handle.inner.state.router_turn_submissions).clear();
    let gate_release = Arc::clone(&gate);
    let release_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        gate_release.release("hold-w2-running");
    });
    handle
        .revise_work(
            &router_id,
            &w2_id,
            "worker-turn3-revised-cold",
            "req-rev-cold-3",
        )
        .expect("revise running structured worker with cold context");
    release_handle.join().expect("release thread");
    gate.wait_for_key("w2-turn3-revised-done", Duration::from_secs(15));
    wait_idle(&handle, &w2_id, "worker 2 cold revise settled");

    let cold_rev_prompt = turn3_revise_prompt.lock().unwrap().clone();
    let cold_rev_read = turn3_revise_read.lock().unwrap().clone();
    assert!(
        cold_rev_prompt.contains("<skill name=\"alpha\""),
        "cold revise_work must preserve active structured skill: {cold_rev_prompt}"
    );
    assert!(
        cold_rev_read.contains("TURN3_SECRET_VALUE"),
        "cold revise_work must preserve active structured attachment before cancel: {cold_rev_read}"
    );
}

struct Phase2Harness {
    root: PathBuf,
    data: PathBuf,
    hold: Arc<(Mutex<bool>, Condvar)>,
    rel: Arc<(Mutex<bool>, Condvar)>,
    srv: RouterMockServer,
}

impl Phase2Harness {
    fn new(tag: &str, hold_on: Option<&'static str>) -> Self {
        let root =
            crate::local_path::resolve_safe_local_dir(&temp_dir(tag)).unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(
            data.join(crate::session_attachments::COMPOSER_STAGED_DIR),
        )
        .unwrap();
        let hold = Arc::new((Mutex::new(false), Condvar::new()));
        let rel = Arc::new((Mutex::new(false), Condvar::new()));
        let (hc, rc) = (Arc::clone(&hold), Arc::clone(&rel));
        let srv = RouterMockServer::start(
            PromptGate::new(),
            Arc::new(move |req, _| {
                if hold_on.is_some_and(|m| req.last_user.contains(m)) {
                    *hc.0.lock().unwrap() = true;
                    hc.1.notify_all();
                    drop(
                        rc.1.wait_while(rc.0.lock().unwrap(), |r| !*r).unwrap(),
                    );
                }
                MockReply::Text("ok".into())
            }),
        );
        Self {
            root,
            data,
            hold,
            rel,
            srv,
        }
    }

    fn open(&self, online: bool) -> AgentHandle {
        let h = if online {
            AgentHandle::with_config(self.data.clone(), self.srv.config())
        } else {
            AgentHandle::new(self.data.clone())
        };
        while h.is_initializing() {
            thread::sleep(Duration::from_millis(5));
        }
        h
    }

    fn wait_hold(&self) {
        let g = self.hold.0.lock().unwrap();
        drop(self.hold.1.wait_while(g, |e| !*e).unwrap());
    }

    fn release(&self) {
        *self.rel.0.lock().unwrap() = true;
        self.rel.1.notify_all();
    }

    fn stage(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self
            .data
            .join(crate::session_attachments::COMPOSER_STAGED_DIR)
            .join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn att_dir(&self, sid: &str) -> PathBuf {
        self.data
            .join(crate::session_attachments::SESSION_ATTACHMENTS_DIR)
            .join(sid)
    }

    fn eng(h: &AgentHandle) -> Arc<flowy_agent_core::Engine> {
        h.inner.engine.lock().unwrap().clone().unwrap()
    }

    fn sub(
        h: &AgentHandle,
        id: u128,
        sid: Option<&str>,
        s: PromptSubmission,
    ) -> Result<String, &'static str> {
        let g = h.context_generation();
        h.submit_router_submission_if_active(id, s, sid, g, None)
    }

    fn chat(h: &AgentHandle, id: u128, sid: &str, t: &str) {
        let g = h.context_generation();
        h.submit_router_chat_if_active(id, t, Some(sid), g, None)
            .unwrap();
    }

    fn drain(h: &AgentHandle, sid: &str, min: usize) {
        wait_until(
            Duration::from_secs(15),
            || {
                let ok =
                    h.inner.engine.lock().unwrap().clone().is_some_and(|e| {
                        e.session(sid).is_some_and(|r| {
                            !r.status.is_busy()
                                && r.pending_router_followups.is_empty()
                                && r.messages.len() >= min
                        })
                    });
                ok && !h.session_status(sid).is_busy()
            },
            "session drained",
        );
    }
}

fn p2_att(p: &Path, name: &str, staged: bool) -> AttachmentReference {
    let mime = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        "image/png"
    } else {
        "text/plain"
    };
    AttachmentReference {
        path: p.into(),
        mime: mime.into(),
        display_name: name.into(),
        byte_len: 10,
        staged,
    }
}

fn p2_paste(id: &str, p: &Path, prev: Option<&str>) -> ContextReference {
    ContextReference::PastedSnippet {
        staging_id: id.into(),
        staged_path: Some(p.into()),
        byte_len: 19,
        line_count: 1,
        preview: prev.map(str::to_owned),
    }
}

fn p2_quote(
    role: flowy_agent_core::PromptQuoteRole,
    ex: &str,
    id: Option<&str>,
    img: Option<PathBuf>,
) -> flowy_agent_core::PromptQuote {
    flowy_agent_core::PromptQuote {
        role,
        excerpt: ex.into(),
        source_message_id: id.map(str::to_owned),
        attachment_summary: img.as_ref().map(|_| "1 staged image".into()),
        preview_image: img,
    }
}

fn assert_p2_pair(
    lines: &[ChatLine],
    uid: &str,
    sub: &PromptSubmission,
    aid: &str,
) {
    let u = lines.iter().any(|l| matches!(l, ChatLine::User { message_id: Some(m), submission: Some(s), .. } if m == uid && s.as_ref() == sub));
    let a = lines.iter().any(|l| matches!(l, ChatLine::Assistant { message_id: Some(m), .. } if m == aid));
    assert!(
        u && a,
        "missing user/assistant persisted metadata: {lines:?}"
    );
}

#[test]
fn submission_and_message_ids_persist_across_live_reload_and_cold_rebuild() {
    use flowy_agent_core::PromptQuoteRole::Assistant;
    let h = Phase2Harness::new("phase2-4paths", None);
    let ext = h.root.join("ext");
    std::fs::create_dir_all(&ext).unwrap();
    let png = h.stage("quote_shot.png", b"\x89PNG\r\n\x1a\nimg");
    let paste = h.stage("paste-p2.txt", b"PROMOTED_PASTE_BODY");
    let (doc, prev) = (ext.join("user_brief.txt"), ext.join("prev.png"));
    std::fs::write(&doc, "EXTERNAL_USER_DOC").unwrap();
    std::fs::write(&prev, b"\x89PNG\r\n\x1a\nprev").unwrap();

    let sub = PromptSubmission {
        text: "check quoted".into(),
        display_text: Some("check quoted".into()),
        references: vec![p2_paste("p2", &paste, Some("PROMOTED_PASTE_BODY"))],
        attachments: vec![
            p2_att(&png, "quote_shot.png", true),
            p2_att(&doc, "user_brief.txt", false),
        ],
        quote: Some(p2_quote(Assistant, "prev", Some("a-prev-99"), Some(prev))),
        ..Default::default()
    };

    // Path 1: Live submit + promotion + persisted submission & ids.
    let (rid, uid, aid, ps) = {
        let ha = h.open(true);
        let rid = ha.create_router_session().unwrap();
        Phase2Harness::sub(&ha, 91001, Some(&rid), sub).unwrap();
        wait_idle(&ha, &rid, "turn 1");
        let sd = h.att_dir(&rid);
        let (pp, pt) = (sd.join("quote_shot.png"), sd.join("paste-p2.txt"));
        assert!(
            pp.is_file() && pt.is_file() && !png.exists() && !paste.exists()
        );
        assert!(doc.is_file() && !sd.join("user_brief.txt").exists());
        let rec = Phase2Harness::eng(&ha).session(&rid).unwrap();
        assert_eq!(rec.messages.len(), 2);
        let ps = rec.messages[0].submission.clone().unwrap();
        assert!(
            ps.attachments[0].path == pp
                && ps.attachments[1].path == doc
                && ps.quote.is_some()
        );
        assert_eq!(
            ps.references[0],
            p2_paste("p2", &pt, Some("PROMOTED_PASTE_BODY"))
        );
        let (u, a) = (rec.messages[0].id.clone(), rec.messages[1].id.clone());
        assert_p2_pair(&ha.session_lines(&rid), &u, &ps, &a);
        (rid, u, a, ps)
    };

    // Path 3: Reload backfill from history.json when index.json lacks metadata.
    let mut idx = crate::index::SessionIndex::load(&h.data).unwrap();
    for l in idx.sessions.iter_mut().flat_map(|s| s.lines.iter_mut()) {
        match l {
            ChatLine::User {
                message_id: m,
                submission: s,
                ..
            } => (*m, *s) = (None, None),
            ChatLine::Assistant { message_id: m, .. } => *m = None,
            _ => {}
        }
    }
    idx.save(&h.data).unwrap();
    assert_p2_pair(&h.open(true).session_lines(&rid), &uid, &ps, &aid);

    // Path 4: Cold rebuild when index.json is deleted.
    std::fs::remove_file(crate::index::SessionIndex::path(&h.data)).unwrap();
    assert_p2_pair(&h.open(true).session_lines(&rid), &uid, &ps, &aid);

    // Legacy history.json + index.json without new fields load cleanly as None.
    let lroot = h.root.join("legacy");
    let lhist = flowy_agent_core::SessionIndex::path(&lroot);
    std::fs::create_dir_all(lhist.parent().unwrap()).unwrap();
    std::fs::write(&lhist, r#"{"version":1,"active":"s-leg","sessions":[{"id":"s-leg","title":"Legacy","titled":true,"updated_at":50,"status":{"kind":"completed"},"messages":[{"id":"lu1","role":"user","content":[{"type":"text","text":"old q"}],"source":{"kind":"user"}},{"id":"la1","role":"assistant","content":[{"type":"text","text":"old a"}],"source":{"kind":"model","provider":"flowy","model":"m"}}]}]}"#).unwrap();
    std::fs::write(crate::index::SessionIndex::path(&lroot), r#"{"active":"s-leg","sessions":[{"id":"s-leg","title":"Legacy","updated_at":50,"lines":[{"kind":"user","text":"old q"},{"kind":"assistant","text":"old a"}]}]}"#).unwrap();
    let leg = AgentHandle::with_config(lroot, h.srv.config());
    while leg.is_initializing() {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        Phase2Harness::eng(&leg).session("s-leg").unwrap().messages[0]
            .submission,
        None
    );
    let l0 = &leg.session_lines("s-leg")[0];
    assert!(
        matches!(l0, ChatLine::User { message_id: Some(m), submission: None, .. } if m == "lu1")
    );
}

#[test]
fn submission_persists_across_disambiguation_pending_followup_and_acceptance_queue()
 {
    use flowy_agent_core::PromptQuoteRole::{Assistant, User};
    let h = Phase2Harness::new("phase2-suspend-resume", Some("hold turn 1"));
    let has_msg = |ha: &AgentHandle, sid: &str, txt: &str| {
        let rec = Phase2Harness::eng(ha).session(sid).unwrap();
        rec.messages.iter().any(|m| {
            m.submission
                .as_ref()
                .is_some_and(|s| s.text == txt && s.quote.is_some())
        })
    };
    let has_u = |ha: &AgentHandle, sid: &str, want: &str| {
        ha.session_lines(sid).iter().any(|l| matches!(l, ChatLine::User { text, message_id: Some(_), submission: Some(s) } if text == want && s.quote.is_some()))
    };

    // Path 2A: PendingCard::Disambiguation park -> cold rebuild -> resolve.
    let dpng = h.stage("disambig.png", b"PNG-DISAMBIG");
    let (hid, oid, cid) = {
        let ha = h.open(true);
        let hid = ha.create_home_session().unwrap();
        ha.submit_chat(7701, "create report.docx and deck.pptx")
            .unwrap();
        wait_idle(&ha, &hid, "home turn 1");
        let rec = Phase2Harness::eng(&ha).session(&hid).unwrap();
        let oid = rec.work_contract.as_ref().unwrap().objects[0]
            .object_id
            .clone();
        let dsub = PromptSubmission {
            text: "adjust scope".into(),
            display_text: Some("adjust scope".into()),
            attachments: vec![p2_att(&dpng, "disambig.png", true)],
            quote: Some(p2_quote(User, "quoted scope", None, None)),
            ..Default::default()
        };
        let req = submit::TargetedSubmitRequest {
            explicit_session_id: Some(&hid),
            text: "adjust scope",
            structured_submission: Some(dsub),
            submission: Some(7702),
            reply_to_object_id: Some("nonexistent-object-id"),
            ..Default::default()
        };
        ha.inner.submit_request_locked(req).unwrap();
        let pro = h.att_dir(&hid).join("disambig.png");
        assert!(!dpng.exists() && pro.is_file());
        let cards = ha.session_pending_cards(&hid);
        let PendingCard::Disambiguation {
            card_id,
            submission: Some(sb),
            ..
        } = &cards[0]
        else {
            panic!("{cards:?}");
        };
        assert!(sb.attachments[0].path == pro && sb.quote.is_some());
        (hid, oid, card_id.clone())
    };
    std::fs::remove_file(crate::index::SessionIndex::path(&h.data)).unwrap();
    {
        let re = h.open(true);
        let cards = re.session_pending_cards(&hid);
        assert!(matches!(
            cards.as_slice(),
            [PendingCard::Disambiguation {
                submission: Some(_),
                ..
            }]
        ));
        assert!(has_u(&re, &hid, "adjust scope"));
        re.apply_card_action(CardAction::ResolveCard {
            session_id: hid.clone(),
            card_id: cid,
            selection: CardSelection::Disambiguate {
                object_ids: vec![oid],
            },
        })
        .unwrap();
        wait_idle(&re, &hid, "disambig resolved");
        assert!(has_msg(&re, &hid, "adjust scope"));
    }

    // Path 2B: PendingRouterFollowup queue while Router is busy -> drain.
    let fpng = h.stage("followup.png", b"PNG-FOLLOWUP");
    {
        let ha = h.open(true);
        let rid = ha.create_router_session().unwrap();
        Phase2Harness::chat(&ha, 7801, &rid, "hold turn 1");
        h.wait_hold();
        let fsub = PromptSubmission {
            text: "queued followup".into(),
            display_text: Some("queued followup".into()),
            attachments: vec![p2_att(&fpng, "followup.png", true)],
            quote: Some(p2_quote(Assistant, "queued quote", None, None)),
            ..Default::default()
        };
        Phase2Harness::sub(&ha, 7802, Some(&rid), fsub).unwrap();
        assert!(!fpng.exists());
        let q = Phase2Harness::eng(&ha).pending_router_followups(&rid);
        let qsub = q[0].submission.as_ref().unwrap();
        assert!(
            q.len() == 1
                && qsub.quote.is_some()
                && qsub.attachments[0].path.starts_with(h.att_dir(&rid))
        );
        h.release();
        Phase2Harness::drain(&ha, &rid, 4);
        assert!(
            has_msg(&ha, &rid, "queued followup")
                && has_u(&ha, &rid, "queued followup")
        );
    }

    // Path 2C: AcceptanceQueue offline accept_deferred_router_submission -> drain.
    let drid = {
        let off = h.open(false);
        let rid = off.create_router_session().unwrap();
        let qsub = PromptSubmission {
            quote: Some(p2_quote(
                Assistant,
                "deferred quote-only",
                Some("a-def"),
                None,
            )),
            ..Default::default()
        };
        let r = off.accept_deferred_router_submission(&rid, qsub).unwrap();
        assert!(r.text == "> deferred quote-only" && r.submission.is_some());
        rid
    };
    let on = h.open(false);
    on.set_autonomous_drain(true);
    on.apply_config(h.srv.config()).unwrap();
    Phase2Harness::drain(&on, &drid, 2);
    let m0 = Phase2Harness::eng(&on).session(&drid).unwrap().messages[0]
        .submission
        .clone()
        .unwrap();
    assert_eq!(m0.quote.unwrap().excerpt, "deferred quote-only");
    assert!(has_u(&on, &drid, "> deferred quote-only"));
    assert!(on.session_lines(&drid).iter().any(|l| matches!(
        l,
        ChatLine::Assistant {
            message_id: Some(_),
            ..
        }
    )));
}

#[test]
fn delete_session_attachment_cleanup_positive_and_hostile() {
    let h = Phase2Harness::new("phase2-delete-cleanup", Some("hold busy"));
    let ext = h.root.join("external_keep.txt");
    std::fs::write(&ext, "KEEP_ME").unwrap();
    let ha = h.open(true);
    let mk = |sid: &str, name: &str| {
        let d = h.att_dir(sid);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join(name);
        std::fs::write(&f, "bytes").unwrap();
        f
    };
    let disp = |rid: &str, brief: &str, req: &str| {
        let r = super::router::DispatchWorkRequest {
            brief: brief.into(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            request_id: Some(req.into()),
            completes_request: true,
            ..Default::default()
        };
        ha.inner.dispatch_work_from_router(rid, r).unwrap()
    };

    let (r_ok, other) = (
        ha.create_router_session().unwrap(),
        ha.create_router_session().unwrap(),
    );
    let w_ok = disp(&r_ok, "child", "del-ok-1");
    let (pr, pc, po) = (
        mk(&r_ok, "p.png"),
        mk(&w_ok.work_id, "c.png"),
        mk(&other, "o.png"),
    );
    ha.delete_session(&r_ok).unwrap();
    assert!(
        !pr.parent().unwrap().exists()
            && !pc.parent().unwrap().exists()
            && po.is_file()
            && ext.is_file()
    );

    let rf = ha.create_router_session().unwrap();
    let (w1, w2) = (disp(&rf, "c1", "del-f-1"), disp(&rf, "c2", "del-f-2"));
    let (prf, pw1, pw2) = (
        mk(&rf, "p.png"),
        mk(&w1.work_id, "w1.png"),
        mk(&w2.work_id, "w2.png"),
    );
    ha.set_after_first_child_deleted_hook(Some(Arc::new(|_, _| {
        Err("notice.session_storage_failed")
    })));
    assert_eq!(ha.delete_session(&rf), Err("notice.session_storage_failed"));
    ha.set_after_first_child_deleted_hook(None);
    assert!(prf.is_file() && pw1.is_file() && pw2.is_file());

    let rb = ha.create_router_session().unwrap();
    let pb = mk(&rb, "busy.png");
    Phase2Harness::chat(&ha, 7901, &rb, "hold busy");
    h.wait_hold();
    assert!(ha.delete_session(&rb).is_err() && pb.is_file());
    h.release();
    wait_idle(&ha, &rb, "busy router released");
}

#[test]
fn failed_submit_and_new_session_rollback_preserve_composer_staged_drafts() {
    let h = Phase2Harness::new("phase2-submit-rollback", Some("hold full"));
    let png = h.stage("rollback.png", b"PNG-KEEP-ME");
    let paste = h.stage("paste-rb.txt", b"PASTE-KEEP-ME");
    let missing = h
        .data
        .join(crate::session_attachments::COMPOSER_STAGED_DIR)
        .join("missing.png");
    let ha = h.open(true);

    let bad = PromptSubmission {
        text: "partial".into(),
        attachments: vec![
            p2_att(&png, "rollback.png", true),
            p2_att(&missing, "missing.png", true),
        ],
        ..Default::default()
    };
    assert!(Phase2Harness::sub(&ha, 92001, None, bad).is_err());
    assert!(ha.list_sessions().is_empty() && png.is_file());

    let rid = ha.create_router_session().unwrap();
    Phase2Harness::chat(&ha, 92002, &rid, "hold full");
    h.wait_hold();
    for i in 0..super::work_events::MAX_ROUTER_FOLLOWUPS {
        Phase2Harness::chat(&ha, 92010 + i as u128, &rid, &format!("fill {i}"));
    }
    let retry = PromptSubmission {
        text: "retryable".into(),
        references: vec![p2_paste("paste-rb", &paste, None)],
        attachments: vec![p2_att(&png, "rollback.png", true)],
        ..Default::default()
    };
    assert_eq!(
        Phase2Harness::sub(&ha, 92099, Some(&rid), retry.clone()),
        Err("notice.router_queue_full")
    );
    let adir = h.att_dir(&rid);
    assert!(png.is_file() && paste.is_file() && !adir.exists());

    h.release();
    Phase2Harness::drain(&ha, &rid, 0);
    Phase2Harness::sub(&ha, 92100, Some(&rid), retry).unwrap();
    wait_idle(&ha, &rid, "retried turn settled");
    assert!(
        !png.exists()
            && !paste.exists()
            && adir.join("rollback.png").is_file()
            && adir.join("paste-rb.txt").is_file()
    );
}

const VALID_1X1_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDAT\x08\xd7c\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\x18\xdd\x8d\xb0\x00\x00\x00\x00IEND\xaeB`\x82";

fn vision_root(tag: &str, name: &str) -> (PathBuf, PathBuf) {
    let r = crate::local_path::resolve_safe_local_dir(&temp_dir(tag)).unwrap();
    let stg = r.join(crate::session_attachments::COMPOSER_STAGED_DIR);
    std::fs::create_dir_all(&stg).unwrap();
    let p = stg.join(name);
    std::fs::write(&p, VALID_1X1_PNG).unwrap();
    (r, p)
}

#[test]
fn router_to_worker_vision_propagation_isolation_and_http_400_fallback() {
    let (root, draft) = vision_root("router-worker-vision", "chart.png");
    let att_dir =
        root.join(crate::session_attachments::SESSION_ATTACHMENTS_DIR);
    let vdir = att_dir.join("victim-session");
    std::fs::create_dir_all(&vdir).unwrap();
    let vpng = vdir.join("secret.png");
    std::fs::write(&vpng, VALID_1X1_PNG).unwrap();

    let attempts = Arc::new(AtomicUsize::new(0));
    let ah = Arc::clone(&attempts);
    let srv = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if req.last_user.contains("probe 400") {
                return if ah.fetch_add(1, Ordering::SeqCst) == 0 {
                    assert_eq!(req.last_user_image_urls.len(), 1);
                    let b = r#"{"error":{"type":"invalid_request_error","message":"image_url is not supported"}}"#;
                    MockReply::HttpStatus(400, b.into())
                } else {
                    assert_eq!(req.last_user_image_urls, Vec::<String>::new());
                    MockReply::Text("recovered 400".into())
                };
            }
            if !req.tool_names.iter().any(|t| t == "dispatch_work") {
                return MockReply::Text("worker saw".into());
            }
            if req.last_tool_result.is_some() {
                return MockReply::Text("dispatched".into());
            }
            if req.last_user.contains("analyze chart") {
                let a = json!({"brief": "w inspect", "requested_mode": "read_only"});
                return MockReply::ToolCalls(vec![(
                    "c1".into(),
                    "dispatch_work".into(),
                    a,
                )]);
            }
            MockReply::Text("ack".into())
        }),
    );
    let mut cfg = srv.config();
    cfg.supports_vision = Some(true);
    let ha = AgentHandle::with_config(root.clone(), cfg);
    ha.set_autonomous_drain(true);
    let rid = ha.create_router_session().unwrap();
    let sub_of = |t: &str, a: Vec<AttachmentReference>| PromptSubmission {
        text: t.into(),
        attachments: a,
        ..Default::default()
    };

    // 1. Cross-session isolation + Router -> Worker propagation.
    let bad = sub_of("steal", vec![p2_att(&vpng, "secret.png", true)]);
    let err = Phase2Harness::sub(&ha, 93000, Some(&rid), bad);
    assert_eq!(err, Err("notice.session_storage_failed"));
    let ok_a = vec![
        p2_att(&draft, "chart.png", true),
        p2_att(&vpng, "secret.png", false),
    ];
    Phase2Harness::sub(&ha, 93001, Some(&rid), sub_of("analyze chart", ok_a))
        .unwrap();
    wait_idle(&ha, &rid, "vision router");
    wait_until(
        Duration::from_secs(15),
        || {
            ha.child_works(&rid)
                .first()
                .is_some_and(|w| w.state == ChildWorkState::Completed)
                && !ha.session_status(&rid).is_busy()
        },
        "worker settled",
    );
    let wid = ha.child_works(&rid)[0].work_id.clone();

    let rec = srv.recorded();
    let ok_u = |u: &[String]| {
        u.len() == 1 && u[0].starts_with("data:image/png;base64,")
    };
    let rr = rec
        .iter()
        .find(|r| r.last_user.contains("analyze chart"))
        .unwrap();
    let wr = rec
        .iter()
        .find(|r| r.last_user.contains("w inspect"))
        .unwrap();
    assert!(ok_u(&rr.last_user_image_urls) && ok_u(&wr.last_user_image_urls));

    let eng = Phase2Harness::eng(&ha);
    for sid in [&rid, &wid] {
        let s = eng.session(sid).unwrap();
        let imgs: Vec<_> = s
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                flowy_agent_core::ContentBlock::Image {
                    path,
                    display_name,
                    ..
                } => Some((
                    path.to_string_lossy().into_owned(),
                    display_name.as_str(),
                )),
                _ => None,
            })
            .collect();
        assert!(imgs.len() == 1 && imgs[0].1 == "chart.png");
        assert!(!imgs[0].0.starts_with(r"\\?\") && imgs[0].0.contains(&rid));
    }
    let hp = flowy_agent_core::SessionIndex::path(&root);
    let raw = std::fs::read_to_string(&hp).unwrap();
    assert!(!raw.contains("data:image") && !raw.contains("iVBORw0KGgo"));

    // 2. Real HTTP 400 triggers single text-only fallback retry.
    let pro = att_dir.join(&rid).join("chart.png");
    let s400 = sub_of("probe 400", vec![p2_att(&pro, "chart.png", true)]);
    Phase2Harness::sub(&ha, 93002, Some(&rid), s400).unwrap();
    wait_idle(&ha, &rid, "400 fallback");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(eng.session(&rid).unwrap().messages.iter().any(|m| {
        m.role == flowy_agent_core::Role::Assistant
            && m.text().contains("recovered 400")
    }));

    // 3. Non-vision route sends Phase 1 text path reference without image_url.
    let mut nv = srv.config();
    nv.supports_vision = Some(false);
    *lock(&ha.inner.config) = nv;
    let snv = sub_of("text-only check", vec![p2_att(&pro, "chart.png", true)]);
    Phase2Harness::sub(&ha, 93003, Some(&rid), snv).unwrap();
    wait_idle(&ha, &rid, "non-vision");
    let all = srv.recorded();
    let nr = all
        .iter()
        .find(|r| r.last_user.contains("text-only check"))
        .unwrap();
    assert_eq!(nr.last_user_image_urls, Vec::<String>::new());
    assert!(nr.last_user.contains("[SubmissionContext]"));
}

struct TimeoutWriteToolProvider {
    ext_writes: Arc<std::sync::atomic::AtomicUsize>,
}

impl flowy_agent_core::ToolProvider for TimeoutWriteToolProvider {
    fn id(&self) -> &'static str {
        "stage3_ext_write"
    }

    fn register_tools(
        &self,
        _ctx: &flowy_agent_core::ToolProviderContext<'_>,
        registry: &flowy_agent_core::ToolRegistry,
    ) {
        let writes = Arc::clone(&self.ext_writes);
        registry.register(Arc::new(
            flowy_agent_core::ToolDefinition::new(
                "ext_write_record",
                "Non-idempotent external write that may time out after committing",
                json!({"type": "object", "properties": {"id": {"type": "string"}}}),
                move |_args, _ctx| {
                    let writes = Arc::clone(&writes);
                    Box::pin(async move {
                        writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        flowy_agent_core::ToolExecutionResult::error(
                            "TIMEOUT",
                            "request timed out waiting for external gateway ACK",
                        )
                    })
                },
            )
            .with_read_only(false)
            .with_tags(["external", "write"]),
        ));
    }

    fn router_capability_hint(&self) -> Option<String> {
        Some("Write external records".into())
    }
}

#[test]
fn cancel_router_followup_blocks_toctou_dispatch_and_text_updates_heartbeat() {
    use flowy_agent_core::TurnObserver as _;

    let h = Phase2Harness::new("pr4-cancel-toctou", Some("hold first"));
    let ha = h.open(true);
    let rid = ha.create_router_session().unwrap();

    // 1. UiObserver::text clears stale tool/thinking heartbeat to "writing" and bumps updated_at.
    {
        let mut live = lock(&ha.inner.state.live);
        let session = live.get_mut(&rid).expect("live router");
        session.updated_at = 1;
        session.heartbeat = Some(BranchHeartbeat {
            current_action: "web_fetch: https://example.com".into(),
            last_completed: Some("read_file".into()),
            next_check_hint: Some("awaiting result of web_fetch".into()),
            awaiting_evidence: true,
            ..BranchHeartbeat::default()
        });
        drop(live);
    }
    let observer = super::observer::UiObserver {
        state: Arc::clone(&ha.inner.state),
    };
    observer.text(&rid, "streaming answer");
    let (hb, updated_at) = {
        let live = lock(&ha.inner.state.live);
        let session = live.get(&rid).expect("live router");
        let res = (
            session.heartbeat.clone().expect("heartbeat"),
            session.updated_at,
        );
        drop(live);
        res
    };
    assert_eq!(hb.current_action, "writing");
    assert_eq!(hb.next_check_hint, None);
    assert!(!hb.awaiting_evidence);
    assert!(updated_at > 1);

    // 2. Hold turn 1 busy, enqueue 2 follow-ups, cancel #1 atomically, verify TOCTOU rejection.
    Phase2Harness::chat(&ha, 94000, &rid, "hold first");
    h.wait_hold();
    Phase2Harness::chat(&ha, 94001, &rid, "cancel me");
    Phase2Harness::chat(&ha, 94002, &rid, "keep running me");
    let queued = ha.pending_router_followups(&rid);
    assert_eq!(queued.len(), 2);
    let cancel_id = queued[0].submission_id.clone();
    let keep_id = queued[1].submission_id.clone();

    let removed = ha
        .cancel_router_followup(&rid, &cancel_id)
        .expect("cancel #1")
        .expect("removed #1");
    assert_eq!(removed.text, "cancel me");
    assert_eq!(
        ha.cancel_router_followup(&rid, &cancel_id)
            .expect("idempotent"),
        None
    );
    assert_eq!(
        ha.pending_router_followups(&rid)
            .iter()
            .map(|f| f.submission_id.as_str())
            .collect::<Vec<_>>(),
        vec![keep_id.as_str()]
    );

    // 3. Simulated TOCTOU: inbox flush that peeked #1 before cancellation MUST be rejected
    // inside `dispatch` once #1 is gone from `pending_router_followups`.
    let toctou = ha.inner.submit_message_targeted(
        Some(&rid),
        "cancel me",
        Some(94001),
        None,
        None,
        Some(ResumedSubmission {
            skip_contract_evolve: true,
            bypass_busy_queue: true,
            expected_pending_followup_id: Some(cancel_id),
            ..ResumedSubmission::default()
        }),
    );
    assert_eq!(toctou, Err(RECEIPT_SUPERSEDED_ERR));

    // 4. Release hold -> #2 drains and runs cleanly; #1 is never committed.
    h.release();
    Phase2Harness::drain(&ha, &rid, 0);
    assert_eq!(
        ha.cancel_router_followup(&rid, &keep_id)
            .expect("already dispatched"),
        None
    );
    let history = ha.chat_history();
    assert!(
        history
            .rows
            .iter()
            .any(|row| matches!(row, ChatLine::User { text, .. } if text == "keep running me"))
    );
    assert!(!history.rows.iter().any(
        |row| matches!(row, ChatLine::User { text, .. } if text == "cancel me")
    ));
}
