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
            allowed_write_targets: None,
            has_scoped_target_lock: false,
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
            expected_write_paths: Vec::new(),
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
            None,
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
                origin: flowy_agent_core::SessionOrigin::Home,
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
                    workspace_root: None,
                    project_id: None,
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
    for event in events {
        work_events::push_worker_work_event(
            &handle.inner.state,
            &router,
            event,
            Some(&engine),
        );
    }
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
        started_rx
            .recv_timeout(flowy_core::test_wait_timeout(Duration::from_secs(2)))
            .unwrap();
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
            .recv_timeout(flowy_core::test_wait_timeout(Duration::from_secs(5)))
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

struct DynamicMemoryProbe(Arc<std::sync::atomic::AtomicU8>);

impl super::super::work::MemoryPressureProbe for DynamicMemoryProbe {
    fn available_memory_percent(&self) -> Option<u8> {
        Some(self.0.load(Ordering::Acquire))
    }
}

#[test]
fn stage_b_gate1_and_gate3_fast_lane_runs_under_4_slot_saturation_and_blocks_business_writes()
 {
    let root = temp_dir("stage-b-gate1-gate3");
    let workspaces: Vec<std::path::PathBuf> = (1..=4)
        .map(|idx| {
            let dir = root.join(format!("ws-{idx}"));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        })
        .collect();
    std::fs::write(workspaces[0].join("notes.txt"), "Stage B fast-lane note\n")
        .unwrap();
    let hostile_abs_target = workspaces[0]
        .join("hijack.md")
        .to_string_lossy()
        .into_owned();
    let hijack_dir_target = workspaces[1].to_string_lossy().into_owned();

    let gate = PromptGate::new();
    let fast_step = Arc::new(AtomicUsize::new(0));
    let fast_step_c = Arc::clone(&fast_step);
    let recorded_tool_results =
        Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let results_c = Arc::clone(&recorded_tool_results);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if let Some(res) = &req.last_tool_result
                    && req.last_user == "fast-lane-check"
                {
                    results_c.lock().unwrap().push(res.clone());
                }
                for idx in 1..=4 {
                    let trigger = format!("saturate-{idx}");
                    if req.last_user == trigger
                        && req.last_tool_result.is_none()
                    {
                        return MockReply::ToolCalls(vec![(
                            format!("c-sat-{idx}"),
                            "dispatch_work".into(),
                            json!({
                                "brief": format!("bg-slot-{idx}"),
                                "request_id": format!("req-sat-{idx}")
                            }),
                        )]);
                    }
                }
                if req.last_user == "fast-lane-check" {
                    return match fast_step_c.fetch_add(1, Ordering::SeqCst) {
                        0 => MockReply::ToolCalls(vec![(
                            "fl-read".into(),
                            "inspect_file".into(),
                            json!({ "path": "notes.txt", "max_lines": 20 }),
                        )]),
                        1 => MockReply::ToolCalls(vec![(
                            "fl-hostile-plan".into(),
                            "write_plan".into(),
                            json!({
                                "name": hostile_abs_target,
                                "content": "forged business write"
                            }),
                        )]),
                        2 => MockReply::ToolCalls(vec![(
                            "fl-hostile-dir".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "injected redirect",
                                "target_dir": hijack_dir_target
                            }),
                        )]),
                        3 => MockReply::ToolCalls(vec![(
                            "fl-good-plan".into(),
                            "write_plan".into(),
                            json!({
                                "name": "sprint-plan.md",
                                "content": "# Sprint Plan\n- Stay responsive\n"
                            }),
                        )]),
                        _ => MockReply::Text("fast-lane-answered".into()),
                    };
                }
                return MockReply::Text("dispatched".into());
            }
            for idx in 1..=4 {
                let key = format!("bg-slot-{idx}");
                if req.last_user.contains(&key) {
                    g.enter_and_wait(&key);
                    return MockReply::Text(format!("done-{idx}"));
                }
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let routers: Vec<String> = workspaces
        .iter()
        .enumerate()
        .map(|(idx, ws)| {
            handle
                .create_router_project_session(AgentWorkspace {
                    project_id: format!("p-sat-{}", idx + 1),
                    root: ws.clone(),
                })
                .unwrap()
        })
        .collect();

    // Saturate all 4 homogeneous background Work slots across 4 distinct workspaces.
    for (idx, rid) in routers.iter().enumerate() {
        handle
            .submit_router_message(
                rid,
                71_000 + idx as u128,
                &format!("saturate-{}", idx + 1),
            )
            .unwrap();
    }
    for idx in 1..=4 {
        gate.wait_for_key(&format!("bg-slot-{idx}"), Duration::from_secs(6));
    }
    assert_eq!(handle.work_pool().active_slot_count(), 4);
    wait_idle(
        &handle,
        &routers[0],
        "router 1 ready for foreground fast lane",
    );

    // While ALL 4 background Work slots remain saturated, Router 1 immediately
    // reads a file, blocks hostile business write & directory hijack, writes a
    // managed Plan (exempt from business verification), and replies directly!
    handle
        .submit_router_message(&routers[0], 71_100, "fast-lane-check")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.session_status(&routers[0]).is_busy()
                && handle.session_lines(&routers[0]).iter().any(|line| {
                    matches!(line, ChatLine::Assistant { text, .. } if text.contains("fast-lane-answered"))
                })
        },
        "router fast lane answered while all 4 work slots stayed saturated",
    );
    assert_eq!(
        handle.work_pool().active_slot_count(),
        4,
        "all 4 background Work slots must still be running during fast-lane reply"
    );
    let results = recorded_tool_results.lock().unwrap().clone();
    assert_eq!(
        results.len(),
        4,
        "expected 4 fast-lane tool results: {results:?}"
    );
    let inspect_json: serde_json::Value = serde_json::from_str(&results[0])
        .unwrap_or_else(|e| {
            panic!("inspect_file returned non-JSON ({e}): {}", results[0])
        });
    assert!(
        inspect_json["content"]
            .as_str()
            .is_some_and(|s| s.contains("Stage B fast-lane note")),
        "inspect_file missing file content: {inspect_json}"
    );
    assert_eq!(inspect_json["untrusted_content"], true);
    assert_eq!(inspect_json["directory_override_allowed"], false);
    assert!(
        results[1].contains("BUSINESS_WRITE_FORBIDDEN"),
        "hostile business write_plan must fail closed: {}",
        results[1]
    );
    assert!(
        results[2].contains("DIRECTORY_HIJACK_DENIED"),
        "prompt-injected target_dir must fail closed: {}",
        results[2]
    );
    let plan_json: serde_json::Value = serde_json::from_str(&results[3])
        .unwrap_or_else(|e| {
            panic!("write_plan returned non-JSON ({e}): {}", results[3])
        });
    assert_eq!(plan_json["exempt_from_business_verification"], true);
    assert_eq!(plan_json["mutated_files"], json!([]));
    assert!(
        !flowy_core::fs::exists(workspaces[0].join("hijack.md"))
            .unwrap_or(false),
        "user business directory must receive 0 bytes from Router"
    );
    let router_plans = root.join("managed_plans").join(&routers[0]);
    let plan_for = |idx: usize| {
        let key =
            crate::handle::router::space_state::canonical_context_scope_key(
                &SessionOrigin::Project {
                    project_id: Some(format!("p-sat-{}", idx + 1)),
                },
                Some(&workspaces[idx]),
            )
            .expect("project scope");
        let digest = key.strip_prefix("project:v1:").expect("project key");
        router_plans.join(format!("project-v1-{digest}/sprint-plan.md"))
    };
    let managed_plan_path = plan_for(0);
    for forbidden in [
        router_plans.join("sprint-plan.md"),
        router_plans.join("home/sprint-plan.md"),
        plan_for(1),
        workspaces[0].join("sprint-plan.md"),
    ] {
        assert!(
            !flowy_core::fs::exists(&forbidden).unwrap(),
            "{forbidden:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&managed_plan_path).unwrap(),
        "# Sprint Plan\n- Stay responsive\n"
    );

    // Release all 4 background Works and verify clean slot release + P0 teardown.
    gate.release_all();
    wait_until(
        Duration::from_secs(8),
        || {
            handle.work_pool().active_slot_count() == 0
                && routers.iter().all(|rid| {
                    handle
                        .child_works(rid)
                        .iter()
                        .all(|w| w.state == ChildWorkState::Completed)
                })
        },
        "all 4 saturated background works settle",
    );
    assert!(handle.work_pool().teardown_count() >= 4);
}

#[test]
fn stage_b_gate2_bounded_16_queue_rejects_21st_and_memory_pressure_throttles_slots()
 {
    let root = temp_dir("stage-b-gate2");
    let workspaces: Vec<std::path::PathBuf> = (1..=4)
        .map(|idx| {
            let dir = root.join(format!("ws-{idx}"));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        })
        .collect();

    let gate = PromptGate::new();
    let mem_gate = PromptGate::new();
    let mem_gate_c = Arc::clone(&mem_gate);
    let mem_in_flight = Arc::new(AtomicUsize::new(0));
    let mem_max_in_flight = Arc::new(AtomicUsize::new(0));
    let mem_in_c = Arc::clone(&mem_in_flight);
    let mem_max_c = Arc::clone(&mem_max_in_flight);
    let task21_tool_result = Arc::new(std::sync::Mutex::new(None::<String>));
    let task21_c = Arc::clone(&task21_tool_result);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "dispatch-21st" {
                    if let Some(res) = &req.last_tool_result {
                        *task21_c.lock().unwrap() = Some(res.clone());
                        return MockReply::Text("queue-full-observed".into());
                    }
                    return MockReply::ToolCalls(vec![(
                        "c-21".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "overflow-21",
                            "request_id": "req-overflow-21"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            for idx in 1..=4 {
                let key = format!("q-run-{idx}");
                if req.last_user == key {
                    g.enter_and_wait(&key);
                    return MockReply::Text("q-run-done".into());
                }
                let mem_key = format!("mem-task-{idx}");
                if req.last_user == mem_key {
                    let cur = mem_in_c.fetch_add(1, Ordering::SeqCst) + 1;
                    mem_max_c.fetch_max(cur, Ordering::SeqCst);
                    mem_gate_c.enter_and_wait(&mem_key);
                    mem_in_c.fetch_sub(1, Ordering::SeqCst);
                    return MockReply::Text("mem-done".into());
                }
            }
            MockReply::Text("overflow-done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let mem_pct = Arc::new(std::sync::atomic::AtomicU8::new(50));
    handle.set_memory_pressure_probe_for_test(Arc::new(DynamicMemoryProbe(
        Arc::clone(&mem_pct),
    )));
    handle.set_autonomous_drain(true);
    let routers: Vec<String> = workspaces
        .iter()
        .enumerate()
        .map(|(idx, ws)| {
            handle
                .create_router_project_session(AgentWorkspace {
                    project_id: format!("p-q-{}", idx + 1),
                    root: ws.clone(),
                })
                .unwrap()
        })
        .collect();

    // Part A: 4 running slots + 16 queued in SQLite `work_queue` + 21st -> QueueFull { limit: 16 }.
    for (idx, rid) in routers.iter().enumerate() {
        handle
            .inner
            .dispatch_work_from_router(
                rid,
                super::router::DispatchWorkRequest {
                    brief: format!("q-run-{}", idx + 1),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    request_id: Some(format!("req-qrun-{}", idx + 1)),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    for idx in 1..=4 {
        gate.wait_for_key(&format!("q-run-{idx}"), Duration::from_secs(6));
    }
    assert_eq!(handle.work_pool().active_slot_count(), 4);

    for i in 1..=flowy_agent_store::DEFAULT_MAX_QUEUED_WORK {
        let rid = &routers[(i - 1) % 4];
        handle
            .inner
            .dispatch_work_from_router(
                rid,
                super::router::DispatchWorkRequest {
                    brief: format!("q-over-{i}"),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    request_id: Some(format!("req-qover-{i}")),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|err| {
                panic!("overflow task {i} must enqueue: {err}")
            });
    }
    assert_eq!(
        handle.work_pool().pending_queued_count(),
        flowy_agent_store::DEFAULT_MAX_QUEUED_WORK
    );

    // 21st concurrent task (4 running + 16 queued full) fails cleanly with WORK_QUEUE_FULL.
    let works_before: usize = routers
        .iter()
        .map(|rid| handle.child_works(rid).len())
        .sum();
    assert_eq!(works_before, 20);
    assert_eq!(
        handle
            .inner
            .dispatch_work_from_router(
                &routers[0],
                super::router::DispatchWorkRequest {
                    brief: "direct-21st".into(),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    request_id: Some("req-direct-21".into()),
                    ..Default::default()
                },
            )
            .err(),
        Some("WORK_QUEUE_FULL")
    );
    // Also verify live foreground Router receives `QueueFull (limit: 16)` immediately!
    handle
        .submit_router_message(&routers[0], 72_001, "dispatch-21st")
        .unwrap();
    wait_idle(&handle, &routers[0], "router observed QueueFull");
    let tool_err = task21_tool_result
        .lock()
        .unwrap()
        .clone()
        .expect("task 21 tool result captured");
    assert!(
        tool_err.contains("QueueFull") && tool_err.contains("limit: 16"),
        "expected QueueFull limit 16 message, got: {tool_err}"
    );
    let works_after: usize = routers
        .iter()
        .map(|rid| handle.child_works(rid).len())
        .sum();
    assert_eq!(
        works_after, 20,
        "rejected 21st task must not create any ghost Worker"
    );

    // Release 4 running tasks -> all 20 tasks drain and settle cleanly.
    gate.release_all();
    wait_until(
        Duration::from_secs(12),
        || {
            handle.work_pool().active_slot_count() == 0
                && handle.work_pool().pending_queued_count() == 0
                && routers.iter().all(|rid| {
                    handle
                        .child_works(rid)
                        .iter()
                        .all(|w| w.state == ChildWorkState::Completed)
                })
        },
        "all 20 queued+running tasks drain cleanly",
    );
    assert!(handle.work_pool().teardown_count() >= 20);

    // Part B: `< 15%` memory pressure dynamically narrows live concurrency to 2.
    mem_pct.store(12, Ordering::Release);
    assert_eq!(handle.max_concurrent_works(), 2);
    for (idx, rid) in routers.iter().enumerate() {
        handle
            .inner
            .dispatch_work_from_router(
                rid,
                super::router::DispatchWorkRequest {
                    brief: format!("mem-task-{}", idx + 1),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    request_id: Some(format!("req-mem-{}", idx + 1)),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    wait_until(
        Duration::from_secs(6),
        || mem_in_flight.load(Ordering::SeqCst) == 2,
        "2 workers arrive under <15% memory pressure",
    );
    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(
        mem_max_in_flight.load(Ordering::SeqCst),
        2,
        "<15% available memory must cap concurrent Works at 2"
    );
    assert_eq!(handle.work_pool().active_slot_count(), 2);

    // Lift memory pressure -> remaining 2 slots wake and enter concurrently!
    mem_pct.store(50, Ordering::Release);
    assert_eq!(handle.max_concurrent_works(), 4);
    handle.inner.kick_autonomous_drain();
    wait_until(
        Duration::from_secs(6),
        || mem_in_flight.load(Ordering::SeqCst) == 4,
        "remaining 2 workers wake after memory pressure lifts",
    );
    assert_eq!(mem_max_in_flight.load(Ordering::SeqCst), 4);
    mem_gate.release_all();
    wait_until(
        Duration::from_secs(8),
        || handle.work_pool().active_slot_count() == 0,
        "memory-throttled batch settles",
    );
}

#[test]
fn stage_b_gate4_similar_tasks_run_in_parallel_without_cross_dir_leakage_and_followup_pins()
 {
    let root = temp_dir("stage-b-gate4");
    let ws_a = root.join("ws-a");
    let ws_b = root.join("ws-b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let cross_escape_path = ws_b
        .join("escaped_from_a.txt")
        .to_string_lossy()
        .into_owned();

    let gate = PromptGate::new();
    let cross_write_err = Arc::new(std::sync::Mutex::new(None::<String>));
    let cross_err_c = Arc::clone(&cross_write_err);
    let pinned_work_id = Arc::new(std::sync::Mutex::new(String::new()));
    let pinned_c = Arc::clone(&pinned_work_id);
    let worker_a_step = Arc::new(AtomicUsize::new(0));
    let wa_step_c = Arc::clone(&worker_a_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "start-a" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-a".into(),
                        "dispatch_work".into(),
                        json!({ "brief": "similar-draft-a", "request_id": "g4-a" }),
                    )]);
                }
                if req.last_user == "start-b" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-b".into(),
                        "dispatch_work".into(),
                        json!({ "brief": "similar-draft-b", "request_id": "g4-b" }),
                    )]);
                }
                if req.last_user == "followup-a"
                    && req.last_tool_result.is_none()
                {
                    let wid = pinned_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-a-fu".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "followup-draft-a",
                            "target_work_id": wid,
                            "request_id": "g4-a-fu"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            if req.last_user == "similar-draft-a" {
                return match wa_step_c.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        g.enter_and_wait("g4-worker-a");
                        // Hostile: Worker A attempts cross-directory write into ws-b.
                        MockReply::ToolCalls(vec![(
                            "wa-escape".into(),
                            "write_file".into(),
                            json!({
                                "path": cross_escape_path,
                                "content": "cross-dir-leak"
                            }),
                        )])
                    }
                    1 => {
                        *cross_err_c.lock().unwrap() =
                            req.last_tool_result.clone();
                        MockReply::ToolCalls(vec![(
                            "wa-ok".into(),
                            "write_file".into(),
                            json!({
                                "path": "report_a.txt",
                                "content": "owned-by-a"
                            }),
                        )])
                    }
                    _ => MockReply::Text("worker-a-done".into()),
                };
            }
            if req.last_user == "similar-draft-b" {
                if req.last_tool_result.is_none() {
                    g.enter_and_wait("g4-worker-b");
                    return MockReply::ToolCalls(vec![(
                        "wb-ok".into(),
                        "write_file".into(),
                        json!({
                            "path": "report_b.txt",
                            "content": "owned-by-b"
                        }),
                    )]);
                }
                return MockReply::Text("worker-b-done".into());
            }
            if req.last_user == "followup-draft-a" {
                g.record_arrival("g4-followup-a-ran");
                return MockReply::Text("worker-a-followup-done".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_a = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-g4-a".into(),
            root: ws_a.clone(),
        })
        .unwrap();
    let router_b = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-g4-b".into(),
            root: ws_b.clone(),
        })
        .unwrap();

    handle
        .submit_router_message(&router_a, 74_001, "start-a")
        .unwrap();
    handle
        .submit_router_message(&router_b, 74_002, "start-b")
        .unwrap();

    // Both similar independent tasks dispatch to distinct idle Work slots concurrently.
    gate.wait_for_key("g4-worker-a", Duration::from_secs(6));
    gate.wait_for_key("g4-worker-b", Duration::from_secs(6));
    let slots = handle.work_pool().active_slot_assignments();
    assert_eq!(slots.len(), 2);
    assert_ne!(slots[0].0, slots[1].0, "must occupy distinct WorkSlotIds");
    assert_ne!(slots[0].1, slots[1].1, "must hold distinct task IDs");
    assert_ne!(slots[0].2, slots[1].2, "must run distinct Worker sessions");
    assert_ne!(
        slots[0].3, slots[1].3,
        "must mount distinct workspace scopes"
    );

    gate.release_all();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.work_pool().active_slot_count() == 0
                && handle.child_works(&router_a).first().is_some_and(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Delivered | ChildWorkState::Completed
                    )
                })
                && handle.child_works(&router_b).first().is_some_and(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Delivered | ChildWorkState::Completed
                    )
                })
        },
        "both concurrent workers settle cleanly",
    );
    assert!(
        !flowy_core::fs::exists(ws_b.join("escaped_from_a.txt"))
            .unwrap_or(false),
        "Work A must NEVER write into Work B's directory"
    );
    assert!(
        cross_write_err
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|msg| msg.contains("escapes")
                || msg.contains("outside")
                || msg.contains("DENIED")
                || msg.contains("denied")),
        "expected cross-directory write error, got {:?}",
        *cross_write_err.lock().unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(ws_a.join("report_a.txt")).unwrap(),
        "owned-by-a"
    );
    assert_eq!(
        std::fs::read_to_string(ws_b.join("report_b.txt")).unwrap(),
        "owned-by-b"
    );

    // Follow-up pinned to owning Work A reuses Work A without spawning a duplicate.
    let work_a = handle.child_works(&router_a)[0].work_id.clone();
    *pinned_work_id.lock().unwrap() = work_a.clone();
    wait_idle(&handle, &router_a, "router A idle before follow-up");
    handle
        .submit_router_message(&router_a, 74_003, "followup-a")
        .unwrap();
    gate.wait_for_key("g4-followup-a-ran", Duration::from_secs(6));
    wait_until(
        Duration::from_secs(6),
        || {
            handle.work_pool().active_slot_count() == 0
                && matches!(
                    handle.child_works(&router_a)[0].state,
                    ChildWorkState::Delivered | ChildWorkState::Completed
                )
        },
        "pinned follow-up completes on owning Work A",
    );
    let works_a = handle.child_works(&router_a);
    assert_eq!(
        works_a.len(),
        1,
        "follow-up must stay pinned to owning Work A"
    );
    assert_eq!(works_a[0].work_id, work_a);
}

#[test]
fn stage_b_l2_unverified_write_stays_failed_in_sqlite_after_full_turn_settlement()
 {
    let root = temp_dir("stage-b-l2-done-gate");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user == "make-contract-report"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-unverified".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write final_report.md",
                            "expected_files": ["final_report.md"],
                            "request_id": "req-unverified-1"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            if req.last_user.contains("write final_report.md") {
                if req.last_tool_result.is_none() {
                    // Hostile self-report: writes scratch only, skips publish/verify.
                    return MockReply::ToolCalls(vec![(
                        "w-scratch".into(),
                        "write_file".into(),
                        json!({
                            "path": "_scratch_note.txt",
                            "content": "unverified scratch draft"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "final_report.md 已完成并验证完毕！".into(),
                );
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    let dispatched = handle
        .inner
        .dispatch_work_from_router(
            &router_id,
            super::router::DispatchWorkRequest {
                brief: "write final_report.md".into(),
                requested_mode: Some(WorkAccessMode::ReadWrite),
                expected_files: vec!["final_report.md".into()],
                request_id: Some("req-unverified-direct".into()),
                ..Default::default()
            },
        )
        .unwrap();

    wait_until(
        Duration::from_secs(8),
        || {
            handle.work_pool().active_slot_count() == 0
                && !handle.has_active_claim()
                && matches!(
                    handle.receipt_state(&dispatched.receipt_id),
                    Some(
                        flowy_agent_core::ReceiptState::Completed
                            | flowy_agent_core::ReceiptState::Dead
                    )
                )
                && handle
                    .work_pool()
                    .task_status_for_test(&dispatched.receipt_id)
                    != Some(flowy_agent_store::WorkQueueStatus::Running)
        },
        "unverified write turn fully settled",
    );

    // Host terminal `done` gate MUST keep SQLite `work_queue.status = Failed`
    // after full `finish_accepted_if_owned` settlement AND after subsequent
    // `run_accepted_once()` / `reconcile_committed_acceptances` sweeps (NEVER
    // overwritten back to `Completed`!).
    assert_eq!(
        handle
            .work_pool()
            .task_status_for_test(&dispatched.receipt_id),
        Some(flowy_agent_store::WorkQueueStatus::Failed),
        "BlockedNeedsVerification must stay Failed in SQLite after full turn settlement"
    );
    assert!(handle.run_accepted_once().unwrap().is_none());
    assert_eq!(
        handle
            .work_pool()
            .task_status_for_test(&dispatched.receipt_id),
        Some(flowy_agent_store::WorkQueueStatus::Failed),
        "reconcile_committed_acceptances must never clobber terminal Failed back to Completed"
    );
    let work = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == dispatched.work_id)
        .expect("worker present");
    assert!(
        !matches!(
            work.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "unverified self-reported write must not become Completed/Delivered: {work:?}"
    );
}

#[test]
fn stage_b_l2_delete_session_frees_sqlite_capacity_and_revise_prechecks_full_queue()
 {
    let root = temp_dir("stage-b-l2-del-revise");
    let workspaces: Vec<std::path::PathBuf> = (1..=4)
        .map(|idx| {
            let dir = root.join(format!("ws-{idx}"));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        })
        .collect();

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                return MockReply::Text("ok".into());
            }
            for idx in 1..=4 {
                let key = format!("live-run-{idx}");
                if req.last_user == key {
                    g.enter_and_wait(&key);
                    return MockReply::Text("done".into());
                }
            }
            MockReply::Text("queued-done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let routers: Vec<String> = workspaces
        .iter()
        .enumerate()
        .map(|(idx, ws)| {
            handle
                .create_router_project_session(AgentWorkspace {
                    project_id: format!("p-l2-{}", idx + 1),
                    root: ws.clone(),
                })
                .unwrap()
        })
        .collect();

    // Saturate all 4 slots with running Works.
    let mut running_works = Vec::new();
    for (idx, rid) in routers.iter().enumerate() {
        let res = handle
            .inner
            .dispatch_work_from_router(
                rid,
                super::router::DispatchWorkRequest {
                    brief: format!("live-run-{}", idx + 1),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    request_id: Some(format!("l2-run-{}", idx + 1)),
                    ..Default::default()
                },
            )
            .unwrap();
        running_works.push(res);
    }
    for idx in 1..=4 {
        gate.wait_for_key(&format!("live-run-{idx}"), Duration::from_secs(6));
    }
    assert_eq!(handle.work_pool().active_slot_count(), 4);

    // Fill all 16 SQLite queued items (first one owned by a dedicated 5th Router
    // so we can verify `delete_session` cascade cancels SQLite `work_queue` too).
    let router_doomed = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-l2-doomed".into(),
            root: workspaces[0].clone(),
        })
        .unwrap();
    let mut queued_works = Vec::new();
    for i in 1..=flowy_agent_store::DEFAULT_MAX_QUEUED_WORK {
        let rid = if i == 1 {
            &router_doomed
        } else {
            &routers[(i - 1) % 4]
        };
        let res = handle
            .inner
            .dispatch_work_from_router(
                rid,
                super::router::DispatchWorkRequest {
                    brief: format!("l2-queued-{i}"),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    request_id: Some(format!("l2-q-{i}")),
                    ..Default::default()
                },
            )
            .unwrap();
        queued_works.push(res);
    }
    assert_eq!(
        handle.work_pool().pending_queued_count(),
        flowy_agent_store::DEFAULT_MAX_QUEUED_WORK
    );

    // Finding #4: `revise_work` on a RUNNING Worker at 16/16 full MUST fail closed
    // with `WORK_QUEUE_FULL` WITHOUT killing the running Worker or writing a
    // dangling Pending correction!
    let target_running = &running_works[0];
    assert_eq!(
        handle
            .revise_work(
                &routers[0],
                &target_running.work_id,
                "revised brief under full queue",
                "req-rev-full",
            )
            .err(),
        Some("WORK_QUEUE_FULL")
    );
    assert_eq!(
        handle.work_pool().active_slot_count(),
        4,
        "running Worker must remain alive when revise_work rejects WORK_QUEUE_FULL"
    );
    let running_summary = handle
        .child_works(&routers[0])
        .into_iter()
        .find(|w| w.work_id == target_running.work_id)
        .expect("running worker summary");
    assert_eq!(running_summary.state, ChildWorkState::Running);
    let ledger_len = lock(&handle.inner.engine)
        .as_ref()
        .and_then(|eng| eng.session(&target_running.work_id))
        .map_or(99, |rec| rec.revision_ledger.len());
    assert_eq!(
        ledger_len, 0,
        "failed revise_work must not leave a dangling Pending correction"
    );

    // Finding #3(a): `delete_session` on a root Router owning a queued child
    // Worker MUST cascade-cancel its SQLite `work_queue` item and free 1 slot (16 -> 15)!
    let doomed_queued = &queued_works[0];
    handle.delete_session(&router_doomed).unwrap();
    assert_eq!(
        handle.work_pool().pending_queued_count(),
        flowy_agent_store::DEFAULT_MAX_QUEUED_WORK - 1,
        "delete_session must free queued SQLite capacity immediately"
    );
    assert_eq!(
        handle
            .work_pool()
            .task_status_for_test(&doomed_queued.receipt_id),
        Some(flowy_agent_store::WorkQueueStatus::Cancelled)
    );

    // With 15/16 queued, a fresh 16th task now enqueues cleanly!
    handle
        .inner
        .dispatch_work_from_router(
            &routers[1],
            super::router::DispatchWorkRequest {
                brief: "l2-replacement".into(),
                requested_mode: Some(WorkAccessMode::ReadWrite),
                request_id: Some("l2-replacement".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        handle.work_pool().pending_queued_count(),
        flowy_agent_store::DEFAULT_MAX_QUEUED_WORK
    );

    gate.release_all();
    wait_until(
        Duration::from_secs(12),
        || {
            handle.work_pool().active_slot_count() == 0
                && handle.work_pool().pending_queued_count() == 0
        },
        "remaining tasks drain and settle cleanly",
    );
}
