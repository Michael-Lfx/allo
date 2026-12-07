use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{MessageSource, SessionRole, WorkAccessMode};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::super::*;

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
            active_skill_ids: Vec::new(),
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
