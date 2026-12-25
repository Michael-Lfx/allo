use super::super::*;
use super::router::DispatchWorkRequest;

const ORIGIN: &str = "submission-00000000000000000000000000000001";

struct DispatchFixture {
    handle: AgentHandle,
    router: String,
    queue: AcceptanceQueue,
    root: tempfile::TempDir,
}

fn user(id: &str, text: &str) -> Message {
    Message {
        id: id.into(),
        role: Role::User,
        content: vec![ContentBlock::text(text)],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn request(n: u32, keyed: bool) -> DispatchWorkRequest {
    DispatchWorkRequest {
        brief: format!("Save episode B via segment_save. Attempt {n}"),
        caller_submission_id: Some(ORIGIN.into()),
        call_id: Some(format!("call-{n}")),
        request_id: keyed.then(|| format!("request-{n}")),
        goal_capability: Some("segment_save".into()),
        ..Default::default()
    }
}

#[test]
fn report_review_does_not_require_a_repository() {
    let f = DispatchFixture::new();
    let task = |brief: &str| DispatchWorkRequest {
        brief: brief.into(),
        caller_submission_id: Some(ORIGIN.into()),
        ..Default::default()
    };
    for brief in ["Review this repo.", "Inspect the current repository"] {
        assert_eq!(
            f.send(task(brief)).err(),
            Some("PROJECT_WORKSPACE_REQUIRED")
        );
    }
    f.send(task("Review this report: sales rose 10%")).unwrap();
}

#[test]
fn existing_project_dispatch_checks_the_resolved_workspace_before_enqueue() {
    let f = DispatchFixture::new();
    let scan =
        "用 glob 扫描当前工作区，定位这个项目的 UI，只读，不要创建文件。";
    let task = |brief: &str, required| DispatchWorkRequest {
        brief: brief.into(),
        requires_existing_project: required,
        caller_submission_id: Some(ORIGIN.into()),
        ..Default::default()
    };
    for req in [
        task(scan, false),
        task("Review the sources", true),
        task("Inspect the current project", false),
    ] {
        assert_eq!(f.send(req).err(), Some("PROJECT_WORKSPACE_REQUIRED"));
    }
    assert_eq!(f.queue.all().unwrap(), []);
    assert_eq!(f.engine().child_sessions(&f.router), []);
    let new_work = f.send(task("在当前工作区创建一个新项目", false)).unwrap();
    let continued = f
        .send(DispatchWorkRequest {
            target_work_id: Some(new_work.work_id.clone()),
            ..task(scan, true)
        })
        .unwrap();
    assert_eq!(continued.work_id, new_work.work_id);

    let root = f.root.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let project = f
        .handle
        .create_router_project_session(crate::AgentWorkspace {
            project_id: "bound".into(),
            root: root.clone(),
        })
        .unwrap();
    f.engine()
        .append_message(&project, user(ORIGIN, scan))
        .unwrap();
    let bound = f
        .handle
        .inner
        .dispatch_work_from_router(&project, task(scan, true))
        .unwrap();
    let worker = f.engine().session(&bound.work_id).unwrap();
    // Windows temp paths can contain an 8.3 alias for the user directory.
    assert_eq!(
        worker.workspace.as_ref().unwrap().root,
        crate::resolve_safe_local_dir(&root).unwrap()
    );
}

impl DispatchFixture {
    fn open(root: &Path) -> AgentHandle {
        let handle = AgentHandle::with_config(
            root.into(),
            LlmConfig {
                api_key: None,
                ..Default::default()
            },
        );
        handle.set_autonomous_drain(false);
        handle
    }

    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let handle = Self::open(root.path());
        let router = handle.create_router_session().unwrap();
        let fixture = Self {
            handle,
            router,
            queue: AcceptanceQueue::new(root.path()),
            root,
        };
        fixture
            .engine()
            .append_message(
                &fixture.router,
                user(ORIGIN, "Save the segment for episode B."),
            )
            .unwrap();
        fixture
    }

    fn reopen(mut self) -> Self {
        drop(self.handle);
        self.handle = Self::open(self.root.path());
        self.queue = AcceptanceQueue::new(self.root.path());
        assert!(self.engine().session(&self.router).is_some());
        self
    }

    fn engine(&self) -> Arc<Engine> {
        lock(&self.handle.inner.engine).clone().unwrap()
    }

    fn send(
        &self,
        req: DispatchWorkRequest,
    ) -> Result<DispatchWorkResult, &'static str> {
        self.handle
            .inner
            .dispatch_work_from_router(&self.router, req)
    }

    fn failed_attempt(
        &self,
        accepted: &DispatchWorkResult,
        n: u32,
    ) -> (work::WorkSlotLease, String, String) {
        assert!(!accepted.deduplicated);
        let engine = self.engine();
        let id = &accepted.work_id;
        let receipt = &accepted.receipt_id;
        let submission = format!("submission-{:032x}", 100 + n);
        let mut worker = engine.session(id).unwrap();
        let (lease, attempt) = self
            .handle
            .inner
            .state
            .work_pool
            .claim_work_for_test(&worker, receipt, &submission, 60_000)
            .unwrap();
        let claim = self
            .queue
            .take(receipt, &attempt, now_ms(), 60_000)
            .unwrap()
            .unwrap();
        assert_eq!(claim.origin_message_id.as_deref(), Some(ORIGIN));
        assert!(
            self.queue
                .bind(receipt, &attempt, id, &submission, now_ms())
                .unwrap()
        );
        let mut attr = worker.receipt_attributions[receipt].clone();
        assert_eq!(attr.origin_message_id.as_deref(), Some(ORIGIN));
        assert_eq!(attr.receipt_id.as_ref(), Some(receipt));
        attr.attempt_id = Some(attempt.clone());
        worker
            .submission_attributions
            .insert(submission.clone(), attr);
        let mut msg = user(&submission, &claim.text);
        msg.dispatch_receipt_id = Some(receipt.clone());
        worker.messages.push(msg);
        let revision = claim
            .expected_task_version
            .unwrap_or_else(|| worker.current_task_version() + 1);
        worker.active_task_version = Some(revision);
        let contract = worker.work_contract.as_mut().unwrap();
        contract.revision = revision;
        contract.required_items = claim.expected_deliverables;
        assert_eq!(contract.goal_capability.as_deref(), Some("segment_save"));
        worker
            .submission_revisions
            .insert(submission.clone(), contract.revision);
        worker.status = TurnState::Error {
            message: "segment_save failed".into(),
        };
        lock(&self.handle.inner.state.live)
            .get_mut(id)
            .unwrap()
            .status = observer::live_status(worker.status.clone());
        engine.insert_session(worker).unwrap();
        engine
            .set_submission_outcome(
                id,
                &submission,
                SubmissionOutcome::Failed {
                    message: "segment_save failed".into(),
                },
            )
            .unwrap();
        (lease, attempt, submission)
    }

    fn fail(&self, accepted: &DispatchWorkResult, n: u32) {
        let (mut lease, attempt, submission) = self.failed_attempt(accepted, n);
        let engine = self.engine();
        let id = &accepted.work_id;
        let receipt = &accepted.receipt_id;
        let commit = || {
            work_events::commit_worker_question_result(
                &engine,
                &self.handle.inner.state,
                work_events::CommitResultInput {
                    router_id: &self.router,
                    worker_id: id,
                    receipt_id: Some(receipt),
                    attempt_id: Some(&attempt),
                    submission_id: Some(&submission),
                    is_error: true,
                    error_body: Some("chat.status_error"),
                },
            )
            .unwrap()
            .unwrap()
            .record
        };
        let committed = commit();
        assert!(committed.is_error);
        assert_eq!(committed.origin_message_id.as_deref(), Some(ORIGIN));
        assert_eq!(committed.receipt_id.as_ref(), Some(receipt));
        assert_eq!(committed.attempt_id.as_ref(), Some(&attempt));
        assert_eq!(committed.submission_id.as_ref(), Some(&submission));
        assert_eq!(commit().result_key, committed.result_key);
        assert!(self.queue.give_up(receipt, &attempt, now_ms()).unwrap());
        assert!(lease.settle(flowy_agent_store::WorkQueueStatus::Failed));
    }

    fn assert_exhausted(&self, next: DispatchWorkRequest) {
        let count = self.queue.all().unwrap().len();
        let children = self.engine().child_sessions(&self.router).len();
        let error = self.send(next).unwrap_err();
        assert!(error.starts_with("GOAL_RETRY_EXHAUSTED"), "{error}");
        assert_eq!(self.queue.all().unwrap().len(), count);
        assert_eq!(self.engine().child_sessions(&self.router).len(), children);
    }
}

#[test]
fn completion_intent_is_part_of_dispatch_identity() {
    for completes_request in [true, false] {
        let f = DispatchFixture::new();
        let mut req = request(1, true);
        req.completes_request = completes_request;
        let sent = f.send(req.clone()).unwrap();
        let goals = f.engine().session(&f.router).unwrap().open_goals;
        let replay = f.send(req.clone()).unwrap();
        assert!(replay.deduplicated);
        assert_eq!(sent.receipt_id, replay.receipt_id);
        assert_eq!(sent.work_id, replay.work_id);
        let mut changed = req.clone();
        changed.requires_existing_project = true;
        assert_eq!(f.send(changed).unwrap_err(), "IDEMPOTENCY_CONFLICT");
        let mut changed = req.clone();
        changed.brief.push_str(" with a breakdown");
        assert_eq!(f.send(changed).unwrap_err(), "IDEMPOTENCY_CONFLICT");
        req.completes_request = !completes_request;
        assert_eq!(f.send(req).unwrap_err(), "IDEMPOTENCY_CONFLICT");
        assert_eq!(f.queue.all().unwrap().len(), 1);
        assert_eq!(f.engine().child_sessions(&f.router).len(), 1);
        assert_eq!(f.engine().session(&f.router).unwrap().open_goals, goals);
    }
}

#[test]
fn two_unkeyed_failures_block_a_third_dispatch() {
    let f = DispatchFixture::new();
    let first = f.send(request(1, false)).unwrap();
    f.fail(&first, 1);
    let second = f.send(request(2, false)).unwrap();
    assert_ne!(first.work_id, second.work_id);
    f.fail(&second, 2);
    f.assert_exhausted(request(3, false));
}

#[test]
fn omitted_completion_matches_explicit_true_through_the_tool() {
    let f = DispatchFixture::new();
    let tool = router::dispatch_work_tool(
        Arc::downgrade(&f.handle.inner),
        f.router.clone(),
    );
    let dispatch = |call: &str, arguments| {
        let result = f.handle.inner.runtime.block_on((tool.execute)(
            ToolCallArgs {
                call_id: call.into(),
                name: "dispatch_work".into(),
                arguments,
            },
            flowy_agent_core::ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some(f.router.clone()),
                cwd: None,
                todos: None,
                submission_id: Some(ORIGIN.into()),
                session_origin: SessionOrigin::Home,
                output_root: None,
                artifact_delivery_available: false,
            },
        ));
        let flowy_agent_core::ToolExecutionResult::Success { value, .. } =
            result
        else {
            panic!("expected dispatch success, got {result:?}");
        };
        serde_json::from_value::<DispatchWorkResult>(value).unwrap()
    };
    let mut args =
        serde_json::json!({"brief": "Collect totals", "request_id": "totals"});
    let first = dispatch("first", args.clone());
    assert!(!first.deduplicated);
    args["completes_request"] = true.into();
    let replay = dispatch("replay", args);
    assert!(replay.deduplicated);
    assert_eq!(first.receipt_id, replay.receipt_id);
    assert_eq!(f.queue.all().unwrap().len(), 1);
}

#[test]
fn concurrent_replays_register_one_step_and_spend_no_budget() {
    for keyed in [true, false] {
        let f = DispatchFixture::new();
        let req = DispatchWorkRequest {
            completes_request: false,
            ..request(1, keyed)
        };
        let ready = std::sync::Barrier::new(2);
        let send = || {
            ready.wait();
            f.send(req.clone()).unwrap()
        };
        let (a, b) = std::thread::scope(|scope| {
            let other = scope.spawn(send);
            (send(), other.join().unwrap())
        });
        assert_ne!(a.deduplicated, b.deduplicated);
        assert_eq!(a.work_id, b.work_id);
        assert_eq!(a.receipt_id, b.receipt_id);
        let goals = f.engine().session(&f.router).unwrap().open_goals;
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].steps.len(), 1);
        assert_eq!(goals[0].continuations_used, 0);
        assert!(goals[0].continued_through_work_id.is_none());
        let f = f.reopen();
        let replay = f.send(req.clone()).unwrap();
        assert!(replay.deduplicated);
        assert_eq!(a.receipt_id, replay.receipt_id);
        let changed = DispatchWorkRequest {
            completes_request: true,
            ..req
        };
        assert_eq!(f.send(changed).unwrap_err(), "IDEMPOTENCY_CONFLICT");
        assert_eq!(f.engine().session(&f.router).unwrap().open_goals, goals);
        assert_eq!(f.engine().child_sessions(&f.router).len(), 1);
        assert_eq!(f.queue.all().unwrap().len(), 1);
    }
}

#[test]
fn keyed_and_mixed_failures_share_the_same_retry_limit() {
    for (one, two) in [(true, true), (true, false), (false, true)] {
        let f = DispatchFixture::new();
        for (n, keyed) in [(1, one), (2, two)] {
            let accepted = f.send(request(n, keyed)).unwrap();
            f.fail(&accepted, n);
        }
        let f = f.reopen();
        for keyed in [true, false] {
            f.assert_exhausted(request(3, keyed));
        }
        let replay = f.send(request(1, one)).unwrap();
        assert!(replay.deduplicated);
        assert_eq!(f.queue.all().unwrap()[0].id, replay.receipt_id);
        assert_eq!(f.queue.all().unwrap().len(), 2);
    }
}

#[test]
fn two_failures_on_one_worker_exhaust_new_and_reused_routes() {
    for keyed in [true, false] {
        let f = DispatchFixture::new();
        let first = f.send(request(1, keyed)).unwrap();
        f.fail(&first, 1);
        let retry = DispatchWorkRequest {
            target_work_id: Some(first.work_id.clone()),
            ..request(2, keyed)
        };
        let second = f.send(retry).unwrap();
        assert_eq!(first.work_id, second.work_id);
        assert_ne!(first.receipt_id, second.receipt_id);
        f.fail(&second, 2);
        let f = f.reopen();
        let worker = f.engine().session(&first.work_id).unwrap();
        assert_eq!(worker.submission_outcomes.len(), 2);
        assert_eq!(worker.submission_attributions.len(), 2);
        f.assert_exhausted(DispatchWorkRequest {
            target_work_id: Some(first.work_id),
            ..request(3, !keyed)
        });
        f.assert_exhausted(request(4, keyed));
    }
}

#[test]
fn same_capability_does_not_charge_another_target_or_user_request() {
    let f = DispatchFixture::new();
    let for_file = |n, file: &str| DispatchWorkRequest {
        expected_files: vec![file.into()],
        ..request(n, true)
    };
    for n in [1, 2] {
        let accepted = f.send(for_file(n, "episode-b.txt")).unwrap();
        f.fail(&accepted, n);
    }
    f.assert_exhausted(for_file(3, "episode-b.txt"));
    let other = f.send(for_file(4, "episode-c.txt")).unwrap();
    assert!(!other.deduplicated);
    assert!(f.queue.cancel(&other.receipt_id, now_ms()).unwrap());
    let new_origin = "submission-00000000000000000000000000000002";
    f.engine()
        .append_message(
            &f.router,
            user(new_origin, "Save the segment for episode B."),
        )
        .unwrap();
    let fresh = f
        .send(DispatchWorkRequest {
            caller_submission_id: Some(new_origin.into()),
            ..for_file(5, "episode-b.txt")
        })
        .unwrap();
    assert!(!fresh.deduplicated);
    assert_eq!(
        f.queue
            .get(&fresh.receipt_id)
            .unwrap()
            .unwrap()
            .origin_message_id
            .as_deref(),
        Some(new_origin)
    );
}

#[test]
fn rollback_cancel_and_reclaimed_attempts_do_not_spend_extra_retries() {
    let f = DispatchFixture::new();
    f.handle
        .set_before_worker_strict_enqueue_hook(Some(Arc::new(|_, _| {
            Err("INJECTED_ENQUEUE_FAILURE")
        })));
    assert_eq!(
        f.send(request(1, true)).unwrap_err(),
        "INJECTED_ENQUEUE_FAILURE"
    );
    f.handle.set_before_worker_strict_enqueue_hook(None);
    assert_eq!(
        f.queue.all().unwrap(),
        Vec::<flowy_agent_core::AcceptedMessage>::new()
    );
    assert_eq!(f.engine().child_sessions(&f.router).len(), 0);

    let cancelled = f.send(request(1, true)).unwrap();
    assert!(!cancelled.deduplicated);
    assert!(f.queue.cancel(&cancelled.receipt_id, now_ms()).unwrap());

    // The engine persisted an error, but the receipt was released for retry.
    // Only its final bound attempt and its one committed result count.
    let first = f.send(request(2, false)).unwrap();
    let (mut old_lease, old, _) = f.failed_attempt(&first, 1);
    assert!(
        f.queue
            .release(&first.receipt_id, &old, now_ms(), 0)
            .unwrap()
    );
    assert!(old_lease.settle(flowy_agent_store::WorkQueueStatus::Queued));
    f.fail(&first, 2);
    assert_eq!(f.queue.get(&first.receipt_id).unwrap().unwrap().attempts, 2);
    assert_eq!(
        f.engine()
            .session(&f.router)
            .unwrap()
            .question_results
            .len(),
        1
    );
    let f = f.reopen();
    let second = f.send(request(3, true)).unwrap();
    f.fail(&second, 3);
    f.assert_exhausted(request(4, false));
}

#[test]
fn legacy_queue_fingerprint_replays_after_cold_recovery_without_new_writes() {
    let f = DispatchFixture::new();
    let seed = f.send(request(1, false)).unwrap();
    assert!(f.queue.cancel(&seed.receipt_id, now_ms()).unwrap());
    let req = DispatchWorkRequest {
        brief: "Collect totals".into(),
        goal_capability: None,
        target_work_id: Some(seed.work_id.clone()),
        ..request(2, true)
    };
    // Fix the old serialized shape independently of the current dispatch planner.
    let payload = serde_json::json!({
        "action": "dispatch",
        "brief": req.brief,
        "mode": "inherit_or_default",
        "target_object_ids": [],
        "target_work_id": seed.work_id,
    });
    let fingerprint =
        crate::delivery::hash_bytes(payload.to_string().as_bytes());
    let old = f
        .queue
        .accept_strict_with_origin(
            &seed.work_id,
            &req.brief,
            req.request_id.as_deref(),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(f.router.clone()),
                origin_message_id: Some(ORIGIN.into()),
                dispatch_identity: Some("req:request-2".into()),
                dispatch_fingerprint: Some(fingerprint.clone()),
                ..Default::default()
            },
            now_ms(),
        )
        .unwrap();
    let f = f.reopen();
    let recovered = f
        .engine()
        .lookup_dispatch_request(&f.router, "request-2")
        .unwrap();
    assert_eq!(recovered.fingerprint, fingerprint);
    assert_eq!(recovered.receipt_id, old.id);
    let before = f.queue.all().unwrap();
    let goals = f.engine().session(&f.router).unwrap().open_goals;
    // This legacy receipt provides no evidence of the original completion intent.
    for completes_request in [true, false] {
        let replay = f
            .send(DispatchWorkRequest {
                completes_request,
                ..req.clone()
            })
            .unwrap();
        assert!(replay.deduplicated);
        assert_eq!(replay.receipt_id, old.id);
        assert_eq!(replay.work_id, seed.work_id);
        assert_eq!(f.engine().session(&f.router).unwrap().open_goals, goals);
    }
    let changed = DispatchWorkRequest {
        brief: "Collect a breakdown".into(),
        ..req
    };
    assert_eq!(f.send(changed).unwrap_err(), "IDEMPOTENCY_CONFLICT");
    assert_eq!(f.queue.all().unwrap(), before);
    assert_eq!(f.engine().child_sessions(&f.router).len(), 1);
}

#[test]
fn retry_limit_survives_dispatch_ledger_eviction_and_restart() {
    use flowy_agent_core::engine::MAX_DISPATCH_REQUESTS;

    let f = DispatchFixture::new();
    for n in [1, 2] {
        let accepted = f.send(request(n, true)).unwrap();
        f.fail(&accepted, n);
    }
    // Cold startup reconstructs the bounded idempotency index from the journal.
    let seed = f
        .send(DispatchWorkRequest {
            brief: "Unrelated work".into(),
            goal_capability: None,
            ..request(3, false)
        })
        .unwrap();
    let later = now_ms() + 1;
    for n in 0..MAX_DISPATCH_REQUESTS {
        let key = format!("unrelated-{n}");
        f.queue
            .accept_strict_with_origin(
                &seed.work_id,
                "Unrelated work",
                Some(&key),
                flowy_agent_core::DispatchOrigin {
                    router_session_id: Some(f.router.clone()),
                    dispatch_identity: Some(format!("req:{key}")),
                    dispatch_fingerprint: Some(crate::delivery::hash_bytes(
                        key.as_bytes(),
                    )),
                    ..Default::default()
                },
                later,
            )
            .unwrap();
    }
    let f = f.reopen();
    let ledger = f.engine().session(&f.router).unwrap().dispatch_requests;
    assert_eq!(ledger.len(), MAX_DISPATCH_REQUESTS);
    assert!(!ledger.contains_key("request-1"));
    assert!(!ledger.contains_key("request-2"));
    f.assert_exhausted(request(4, true));
    f.assert_exhausted(request(5, false));
}

#[test]
fn retry_limit_normalizes_path_aliases_but_preserves_parent_directories() {
    let f = DispatchFixture::new();
    let for_file = |n, path: &str| DispatchWorkRequest {
        expected_files: vec![path.into()],
        ..request(n, false)
    };
    for n in [1, 2] {
        let accepted = f.send(for_file(n, "episode-b.txt")).unwrap();
        f.fail(&accepted, n);
    }
    for (n, alias) in [
        (3, r#""episode-b.txt""#),
        (4, "`episode-b.txt`"),
        (5, "./episode-b.txt"),
    ] {
        f.assert_exhausted(for_file(n, alias));
    }
    let other = f.send(for_file(6, "archive/episode-b.txt")).unwrap();
    assert!(!other.deduplicated);
    let receipt = f.queue.get(&other.receipt_id).unwrap().unwrap();
    assert_eq!(receipt.expected_write_paths, ["archive/episode-b.txt"]);
    assert_eq!(f.queue.all().unwrap().len(), 3);
}

#[test]
fn unbound_failure_requires_unambiguous_attempt_attribution() {
    for reclaimed in [false, true] {
        let f = DispatchFixture::new();
        let first = f.send(request(1, false)).unwrap();
        f.fail(&first, 1);

        let second = f.send(request(2, false)).unwrap();
        let receipt = &second.receipt_id;
        let claim = f
            .queue
            .take(receipt, "original", now_ms(), 60_000)
            .unwrap()
            .unwrap();
        assert_eq!(claim.origin_message_id.as_deref(), Some(ORIGIN));
        assert_eq!(claim.attempts, 1);
        assert!(claim.submission_id.is_none());

        // Receipt-only attribution can identify a single claim. Once another
        // lease takes over, this same report cannot prove that claim failed.
        let engine = f.engine();
        let mut worker = engine.session(&second.work_id).unwrap();
        let attr = worker.receipt_attributions[receipt].clone();
        assert_eq!(attr.receipt_id.as_ref(), Some(receipt));
        assert_eq!(attr.origin_message_id.as_deref(), Some(ORIGIN));
        assert!(attr.attempt_id.is_none());
        let submission = "submission-00000000000000000000000000000066";
        worker
            .submission_attributions
            .insert(submission.into(), attr);
        worker.status = TurnState::Error {
            message: "segment_save failed".into(),
        };
        engine.insert_session(worker).unwrap();
        engine
            .set_submission_outcome(
                &second.work_id,
                submission,
                SubmissionOutcome::Failed {
                    message: "segment_save failed".into(),
                },
            )
            .unwrap();

        let last = if reclaimed {
            assert!(f.queue.release(receipt, "original", now_ms(), 0).unwrap());
            let claim = f
                .queue
                .take(receipt, "replacement", now_ms(), 60_000)
                .unwrap()
                .unwrap();
            assert_eq!(claim.attempts, 2);
            assert!(claim.submission_id.is_none());
            "replacement"
        } else {
            "original"
        };
        assert!(f.queue.give_up(receipt, last, now_ms()).unwrap());
        if reclaimed {
            let retry = f.send(request(3, false)).unwrap();
            f.fail(&retry, 3);
        }
        f.assert_exhausted(request(4, false));
    }
}

fn member_request(n: u32) -> DispatchWorkRequest {
    DispatchWorkRequest {
        brief: format!("Review section {n}"),
        title: Some(format!("Section {n}")),
        goal_capability: None,
        ..request(n, true)
    }
}

fn member_object(f: &DispatchFixture, id: &str, label: String) {
    use flowy_agent_core::{
        ObjectVerifyState, TrackedObject, TrackedObjectKind,
    };
    let engine = f.engine();
    let mut contract = engine
        .session(id)
        .unwrap()
        .work_contract
        .unwrap_or_default();
    contract.objects = vec![TrackedObject {
        object_id: "obj-focus".into(),
        kind: TrackedObjectKind::Deliverable,
        filename: Some(label),
        extension: "md".into(),
        anchor_summary: String::new(),
        overrides: std::collections::BTreeMap::default(),
        verify_state: ObjectVerifyState::Unverified,
    }];
    engine
        .set_session_work_contract(id, contract, None)
        .unwrap();
}

#[test]
fn member_focus_candidate_window() {
    use flowy_agent_core::OutboundContextScope;
    let f = DispatchFixture::new();
    let tail = |scope| {
        super::router::build_router_dynamic_context_tail(
            &f.handle.inner,
            &f.router,
            false,
            &RouterTurnSubmissionContext::default(),
            Some(&scope),
        )
        .unwrap_or_default()
    };
    let home = || tail(OutboundContextScope::Scoped("home".into()));
    let target = f.send(member_request(1)).unwrap();
    assert!(f.queue.cancel(&target.receipt_id, now_ms()).unwrap());
    let mut observations = Vec::new();
    // Live and durable timestamps are merged with max(). Fix the live
    // order explicitly even when several dispatches share a millisecond.
    let stamp = |id: &str, n: u32| {
        lock(&f.handle.inner.state.live)
            .get_mut(id)
            .unwrap()
            .updated_at = u64::MAX - 10 + u64::from(n);
    };
    stamp(&target.work_id, 1);
    for rank in 1..=9 {
        if rank > 1 {
            let next = f.send(member_request(rank)).unwrap();
            assert!(f.queue.cancel(&next.receipt_id, now_ms()).unwrap());
            stamp(&next.work_id, rank);
        }
        if matches!(rank, 1 | 8 | 9) {
            let ranked = f.handle.child_works(&f.router);
            assert_eq!(ranked.len(), rank as usize);
            assert_eq!(ranked.last().unwrap().work_id, target.work_id);
            let snapshot = home();
            let visible = snapshot.contains(&target.work_id);
            let overflow = snapshot.contains("query_work_status");
            eprintln!(
                "member_focus rank={rank} visible={visible} overflow_hint={overflow} chars={}",
                snapshot.chars().count()
            );
            observations.push((visible, overflow));
            assert!(snapshot.chars().count() <= 900);
        }
    }
    assert!(
        !tail(OutboundContextScope::UnknownFailClosed)
            .contains(&target.work_id)
    );
    let newest = f.handle.child_works(&f.router)[0].work_id.clone();
    member_object(&f, &newest, format!("{}.md", "长".repeat(950)));
    let long = home();
    eprintln!(
        "member_focus long_label visible={} object={} chars={}",
        long.contains(&newest),
        long.contains("obj-focus"),
        long.chars().count()
    );
    assert_eq!(observations, [(true, false), (true, false), (false, true)]);
    assert!(long.contains("Section 9"));
    assert!(long.contains(&newest) && long.contains("obj-focus"));
    assert!(long.chars().count() <= 900);
    member_object(&f, &newest, "token=hidden\n|[fake],".into());
    let quoted = home();
    assert!(!quoted.contains("hidden") && !quoted.contains("[fake]"));
    assert_eq!(quoted.lines().count(), long.lines().count());
    // The omitted ninth worker must be discoverable through the same scoped
    // summary tool the Router sees. Dispatch only with the recovered ID.
    let registry = router::router_tool_registry(
        Arc::downgrade(&f.handle.inner),
        f.router.clone(),
        false,
    );
    let tool = registry.get("query_work_status").unwrap();
    let status = f.handle.inner.runtime.block_on((tool.execute)(
        ToolCallArgs {
            call_id: "status".into(),
            name: "query_work_status".into(),
            arguments: serde_json::json!({}),
        },
        flowy_agent_core::ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: Some(f.router.clone()),
            cwd: None,
            todos: None,
            submission_id: Some(ORIGIN.into()),
            session_origin: SessionOrigin::Home,
            output_root: None,
            artifact_delivery_available: false,
        },
    ));
    let flowy_agent_core::ToolExecutionResult::Success { value, .. } = status
    else {
        panic!("expected status summaries")
    };
    let found = value["works"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == "Section 1")
        .unwrap();
    let mut export = member_request(10);
    export.brief = "Export the review of section 1".into();
    export.target_work_id = Some(found["work_id"].as_str().unwrap().to_owned());
    let continued = f.send(export).unwrap();
    assert_eq!(continued.work_id, target.work_id);
    assert_ne!(continued.receipt_id, target.receipt_id);
    assert_eq!(f.handle.child_works(&f.router).len(), 9);
}

#[test]
fn member_focus_candidate_window_partial() {
    let f = DispatchFixture::new();
    let home = || {
        router::build_router_dynamic_context_tail(
            &f.handle.inner,
            &f.router,
            false,
            &RouterTurnSubmissionContext::default(),
            Some(&flowy_agent_core::OutboundContextScope::Scoped(
                "home".into(),
            )),
        )
        .unwrap()
    };
    for n in 1..=8 {
        let work = f.send(member_request(n)).unwrap();
        assert!(f.queue.cancel(&work.receipt_id, now_ms()).unwrap());
        let id = &work.work_id;
        lock(&f.handle.inner.state.live).get_mut(id).unwrap().title =
            "题".repeat(950);
        member_object(&f, id, "长".repeat(950));
        let engine = f.engine();
        let mut contract = engine.session(id).unwrap().work_contract.unwrap();
        let template = contract.objects.pop().unwrap();
        let count = if n == 1 { 4 } else { 3 };
        contract.objects = (1..=count)
            .map(|index| flowy_agent_core::TrackedObject {
                object_id: format!("obj-{n}-{index}"),
                ..template.clone()
            })
            .collect();
        engine
            .set_session_work_contract(id, contract, None)
            .unwrap();
        if n == 1 {
            let one = home();
            assert!(one.contains("obj-1-3") && !one.contains("obj-1-4"));
            assert!(one.contains("query_work_status"));
            assert!(
                one.contains(&"题".repeat(24))
                    && !one.contains(&"题".repeat(25))
            );
            // Remove the fourth object to isolate the character limit.
            let mut contract =
                engine.session(id).unwrap().work_contract.unwrap();
            contract.objects.truncate(3);
            engine
                .set_session_work_contract(id, contract, None)
                .unwrap();
            assert!(!home().contains("query_work_status"));
        }
    }
    let snapshot = home();
    let count = snapshot
        .lines()
        .filter(|line| line.starts_with("- "))
        .count();
    assert!((1..8).contains(&count));
    assert!(
        snapshot.contains("query_work_status")
            && snapshot.chars().count() <= 900
    );
    eprintln!(
        "member_focus budget visible={count} chars={}",
        snapshot.chars().count()
    );
}

#[test]
fn member_focus_safe_reuse() {
    let f = DispatchFixture::new();
    let seed = f.send(member_request(1)).unwrap();
    assert!(f.queue.cancel(&seed.receipt_id, now_ms()).unwrap());
    member_object(&f, &seed.work_id, "notes.md".into());
    let mut ids = Vec::new();
    for n in 2..=5 {
        let mut req = member_request(n);
        req.brief = "Export the previous review".into();
        match n {
            3 => req.target_work_id = Some(seed.work_id.clone()),
            4 => req.target_object_ids = vec!["obj-focus".into()],
            5 => req.brief = "Independently review a new section".into(),
            _ => {}
        }
        let result = f.send(req).unwrap();
        let reused = result.work_id == seed.work_id;
        eprintln!(
            "member_focus route={n} reused={reused} fresh_receipt={}",
            result.receipt_id != seed.receipt_id
        );
        assert_eq!(reused, matches!(n, 3 | 4));
        assert!(!result.deduplicated && result.receipt_id != seed.receipt_id);
        assert!(!ids.contains(&result.receipt_id));
        assert!(f.queue.cancel(&result.receipt_id, now_ms()).unwrap());
        ids.push(result.receipt_id);
    }
}

#[test]
fn member_focus_safe_reuse_scope() {
    use flowy_agent_core::TurnScope;
    let f = DispatchFixture::new();
    let seed = f.send(member_request(1)).unwrap();
    assert!(f.queue.cancel(&seed.receipt_id, now_ms()).unwrap());
    member_object(&f, &seed.work_id, "notes.md".into());
    let ws = f.root.path().join("project");
    for dir in ["a", "b"] {
        std::fs::create_dir_all(ws.join(dir)).unwrap();
        std::fs::write(ws.join(dir).join("notes.md"), "test").unwrap();
    }
    let scoped = |n| DispatchWorkRequest {
        explicit_dispatch_turn_scope: Some(TurnScope::project(
            Some("project".into()),
            ws.clone(),
        )),
        ..member_request(n)
    };
    let mut ambiguous = scoped(2);
    ambiguous.brief = "Edit notes.md".into();
    assert_eq!(
        f.send(ambiguous).err(),
        Some("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
    );
    let candidate =
        super::target_scope::verify_workspace_regular_file_in_project(
            &ws,
            Some("project"),
            "a/notes.md",
            Some(ORIGIN),
        )
        .unwrap();
    let file = candidate.candidate_id.clone();
    f.engine()
        .record_target_candidates(&f.router, vec![candidate])
        .unwrap();
    let mut edit = scoped(3);
    edit.target_object_ids = vec![file.clone()];
    let result = f.send(edit).unwrap();
    eprintln!(
        "member_focus file_only reused={} ambiguous=denied",
        result.work_id == seed.work_id
    );
    assert_ne!(result.work_id, seed.work_id);
    assert!(f.queue.cancel(&result.receipt_id, now_ms()).unwrap());
    let mut mixed = scoped(4);
    mixed.target_object_ids = vec![file, "obj-focus".into()];
    assert_eq!(f.send(mixed).err(), Some("MIXED_TARGET_OBJECTS"));
    let scope = super::router::space_state::outbound_scope_for_origin(
        &TurnScope::project(Some("project".into()), ws.clone()).origin,
        Some(&ws),
    );
    let snapshot = super::router::build_router_dynamic_context_tail(
        &f.handle.inner,
        &f.router,
        false,
        &RouterTurnSubmissionContext::default(),
        Some(&scope),
    )
    .unwrap();
    assert!(snapshot.contains(&result.work_id));
    assert!(
        !snapshot.contains(&seed.work_id) && !snapshot.contains("obj-focus")
    );
    let mut conflict = scoped(5);
    conflict.target_work_id = Some(result.work_id);
    conflict.target_object_ids = vec!["obj-focus".into()];
    assert_eq!(f.send(conflict).err(), Some("TARGET_WORK_OBJECT_MISMATCH"));
    let other = f.handle.create_router_session().unwrap();
    let send_other =
        |req| f.handle.inner.dispatch_work_from_router(&other, req);
    let mut foreign = member_request(6);
    foreign.target_work_id = Some(seed.work_id);
    let mut inferred = member_request(7);
    inferred.target_object_ids = vec!["obj-focus".into()];
    let errors = [send_other(foreign).err(), send_other(inferred).err()];
    eprintln!(
        "member_focus cross_scope hidden=true cross_root explicit={:?} inferred={:?}",
        errors[0], errors[1]
    );
    assert_eq!(
        errors,
        [
            Some("WORK_OWNERSHIP_DENIED"),
            Some("OBJECT_OWNERSHIP_DENIED")
        ]
    );
    assert_eq!(f.handle.child_works(&other).len(), 0);
    assert_eq!(f.handle.child_works(&f.router).len(), 2);
}

#[test]
fn revision_replaces_appends_or_keeps_targets_without_rewriting_history() {
    for (brief, paths, names) in [
        (
            "只读 A.txt，禁止再写 A.txt，另存并只交付 B.txt",
            vec!["B.txt"],
            vec!["B.txt"],
        ),
        (
            "追加交付 B.txt",
            vec!["A.txt", "B.txt"],
            vec!["A.txt", "B.txt"],
        ),
        ("只改格式", vec!["A.txt"], vec!["A.txt"]),
        (
            "只读 A.txt，另存并只交付 out/A.txt",
            vec!["out/A.txt"],
            vec!["A.txt"],
        ),
    ] {
        let f = DispatchFixture::new();
        let first = f
            .send(DispatchWorkRequest {
                brief: "更新并交付 A.txt".into(),
                expected_files: vec!["A.txt".into()],
                ..request(1, true)
            })
            .unwrap();
        f.fail(&first, 1);
        let previous = f.queue.get(&first.receipt_id).unwrap().unwrap();
        let revise = || {
            f.handle
                .revise_work(&f.router, &first.work_id, brief, "rev")
                .unwrap()
        };
        let revised = revise();
        assert_eq!(revise().receipt_id, revised.receipt_id);
        let f = f.reopen();
        let next = f.queue.get(&revised.receipt_id).unwrap().unwrap();
        assert_eq!(next.expected_write_paths, paths, "{brief}");
        let names_seen = next
            .expected_deliverables
            .iter()
            .map(flowy_agent_core::RequiredDeliverable::label)
            .collect::<Vec<_>>();
        assert_eq!(names_seen, names, "{brief}");
        let old = f.queue.get(&first.receipt_id).unwrap().unwrap();
        assert_eq!(old.expected_deliverables, previous.expected_deliverables);
        assert_eq!(old.expected_write_paths, previous.expected_write_paths);
        assert_eq!(old.expected_task_version, previous.expected_task_version);
        let worker = f.engine().session(&first.work_id).unwrap();
        let contract = worker.work_contract.unwrap();
        assert_eq!(Some(contract.revision), next.expected_task_version);
        assert_eq!(contract.required_items, next.expected_deliverables);
        if names == ["B.txt"] {
            assert_eq!(
                contract.missing_deliverables(&[("B.txt", "B")]).len(),
                0
            );
            assert_eq!(
                contract.missing_deliverables(&[("A.txt", "A")]),
                ["B.txt"]
            );
        }
    }
}

#[test]
fn revision_link_failure_cannot_activate_b_but_router_index_failure_is_recoverable()
 {
    for fail_worker_link in [true, false] {
        let f = DispatchFixture::new();
        let first = f
            .send(DispatchWorkRequest {
                brief: "更新并交付 A.txt".into(),
                expected_files: vec!["A.txt".into()],
                ..request(1, true)
            })
            .unwrap();
        f.fail(&first, 1);
        let worker = &first.work_id;
        let target = if fail_worker_link { worker } else { &f.router };
        let path = flowy_agent_core::SessionIndex::session_log_path(
            f.root.path(),
            target,
        );
        let blocked = path.clone();
        let backup = f.root.path().join("backup");
        let saved = backup.clone();
        f.handle
            .set_before_revise_enqueue_hook(Some(Arc::new(move |_, _| {
                std::fs::rename(&blocked, &saved).unwrap();
                std::fs::create_dir(&blocked).unwrap();
                Ok(())
            })));
        let brief = "只读 A.txt，另存并只交付 B.txt";
        let revised = f.handle.revise_work(&f.router, worker, brief, "switch");
        f.handle.set_before_revise_enqueue_hook(None);
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(&backup, &path).unwrap();
        let accepted = f
            .queue
            .all()
            .unwrap()
            .into_iter()
            .find(|r| r.text == brief)
            .unwrap();
        assert_eq!(accepted.cancelled, fail_worker_link);
        let f = f.reopen();
        let record = f.engine().session(worker).unwrap();
        let entry = record.revision_ledger.last().unwrap();
        let required = record.work_contract.unwrap().required_items;
        assert_eq!(
            required[0].label(),
            if fail_worker_link { "A.txt" } else { "B.txt" }
        );
        assert!(entry.pending_contract.is_none());
        if fail_worker_link {
            assert_eq!(revised, Err("work_stage.revision_unknown"));
            assert!(entry.receipt_id.is_none());
            assert_eq!(f.queue.pending().unwrap().len(), 0);
        } else {
            assert_eq!(revised.unwrap().receipt_id, accepted.id);
            let replay = f
                .handle
                .revise_work(&f.router, worker, brief, "switch")
                .unwrap();
            assert!(replay.deduplicated);
            assert_eq!(replay.receipt_id, accepted.id);
            assert_eq!(f.queue.pending().unwrap().len(), 1);
        }
    }
}

#[test]
fn stop_during_revision_reap_invalidates_registration_and_replay() {
    for stop_session in [false, true] {
        let f = DispatchFixture::new();
        let worker = f.send(request(1, true)).unwrap().work_id;
        let handle = f.handle.clone();
        let router = f.router.clone();
        let brief = "只读 A.txt，另存并只交付 B.txt";
        f.handle.set_before_revise_enqueue_hook(Some(Arc::new(
            move |id, key| {
                assert_eq!(
                    handle.revise_work(&router, id, brief, key),
                    Err("notice.agent_busy")
                );
                if stop_session {
                    assert_eq!(
                        handle
                            .cancel_task(TaskTarget::Session(id.to_owned()))
                            .unwrap(),
                        CancelOutcome::Cancelled
                    );
                } else {
                    assert_eq!(
                        handle.cancel_work(&router, id).unwrap().outcome,
                        "cancelled"
                    );
                }
                Ok(())
            },
        )));
        assert_eq!(
            f.handle.revise_work(&f.router, &worker, brief, "stopped"),
            Err("notice.agent_busy")
        );
        f.handle.set_before_revise_enqueue_hook(None);
        let f = f.reopen();
        let record = f.engine().session(&worker).unwrap();
        assert_eq!(record.revision_ledger.len(), 1);
        let registered = &record.revision_ledger[0];
        assert!(
            registered.cancelled_by_user && registered.receipt_id.is_none()
        );
        assert_eq!(
            f.handle.revise_work(&f.router, &worker, brief, "stopped"),
            Err("notice.target_card_resolved_hint")
        );
        assert!(!f.queue.all().unwrap().iter().any(|r| r.text == brief));
    }
}

#[test]
fn revision_write_and_publish_paths_are_checked_independently() {
    let f = DispatchFixture::new();
    let worker = f.send(request(1, true)).unwrap().work_id;
    f.handle
        .revise_work(
            &f.router,
            &worker,
            "只读 A.txt，只允许写入 stage/result.txt，只交付 out/result.txt",
            "paths",
        )
        .unwrap();
    let f = f.reopen();
    let record = f.engine().session(&worker).unwrap();
    let scope = work::revision_targets::WriteScope::for_turn(
        &record,
        f.root.path(),
        None,
    )
    .unwrap();
    for (name, path, allowed) in [
        ("write_file", "stage/result.txt", true),
        ("edit_file", "out/result.txt", false),
        ("publish_file", "stage/result.txt", false),
        ("publish_file", "out/result.txt", true),
        ("publish_file", "result.txt", false),
    ] {
        assert_eq!(
            scope
                .check(name, &serde_json::json!({"path":path}))
                .is_none(),
            allowed,
            "{name} {path}"
        );
    }
    // Ordinary reuse has no version pin. A planned assignment pins its own
    // revision. Neither can revive stage/result.txt or the read-only A.
    for pin in [None, Some(record.current_task_version() + 1)] {
        let fresh = work::revision_targets::WriteScope::for_receipt(
            &record,
            f.root.path(),
            None,
            pin,
            &["A.txt".into(), "C.txt".into()],
        )
        .unwrap();
        for path in ["A.txt", "stage/result.txt", "out/result.txt", "C.txt"] {
            assert_eq!(
                fresh
                    .check("write_file", &serde_json::json!({"path":path}))
                    .is_none(),
                path == "C.txt"
            );
        }
    }
}

#[test]
fn revision_stop_progress_and_resume_keep_read_only_inputs_across_versions() {
    let f = DispatchFixture::new();
    let worker = f
        .send(DispatchWorkRequest {
            brief: "更新并交付 A.txt".into(),
            expected_files: vec!["A.txt".into()],
            ..request(1, true)
        })
        .unwrap()
        .work_id;
    let first = f
        .handle
        .revise_work(
            &f.router,
            &worker,
            "只读 A.txt 另存为 out/A.txt",
            "redirect",
        )
        .unwrap();
    let stop = f.handle.cancel_work(&f.router, &worker).unwrap();
    assert!(stop.cancelled_receipt_ids.contains(&first.receipt_id));
    assert_eq!(
        f.handle.child_works(&f.router)[0].state,
        ChildWorkState::Stopped
    );
    let f = f.reopen();
    let before = f.queue.all().unwrap().len();
    let status = f.handle.child_works(&f.router);
    assert_eq!(status[0].state, ChildWorkState::Stopped);
    assert_eq!(before, f.queue.all().unwrap().len());
    for (id, brief, paths, names) in [
        (
            "hidden-folder",
            "改为交付 .reports/B.txt",
            vec![".reports/B.txt"],
            vec!["B.txt"],
        ),
        (
            "hidden-name",
            "改为交付 .hidden.txt",
            vec![".hidden.txt"],
            vec![".hidden.txt"],
        ),
        (
            "dot",
            "只读 A.txt，另存并只交付 ./B.txt",
            vec!["B.txt"],
            vec!["B.txt"],
        ),
        (
            "windows",
            r"只读 A.txt，另存并只交付 .\B.txt",
            vec!["B.txt"],
            vec!["B.txt"],
        ),
        (
            "back",
            "只读 A.txt 另存为 out/A.txt",
            vec!["out/A.txt"],
            vec!["A.txt"],
        ),
        ("format", "只改格式", vec!["out/A.txt"], vec!["A.txt"]),
        (
            "plain",
            "把 A.txt 改为粗体",
            vec!["out/A.txt"],
            vec!["A.txt"],
        ),
        (
            "negative",
            "不要改为 B.txt",
            vec!["out/A.txt"],
            vec!["A.txt"],
        ),
        (
            "quoted",
            "改为交付 `销售 报告.xlsx`",
            vec!["销售 报告.xlsx"],
            vec!["销售 报告.xlsx"],
        ),
        (
            "blocked",
            "禁止再写 `销售 报告.xlsx`",
            vec![],
            vec!["销售 报告.xlsx"],
        ),
        ("retry", "只改格式", vec![], vec!["销售 报告.xlsx"]),
        ("next", "另存并只交付 B.txt", vec!["B.txt"], vec!["B.txt"]),
    ] {
        let revised =
            f.handle.revise_work(&f.router, &worker, brief, id).unwrap();
        let record = f.engine().session(&worker).unwrap();
        let entry = record.revision_ledger.last().unwrap();
        let receipt = f.queue.get(&revised.receipt_id).unwrap().unwrap();
        assert!(entry.read_only_inputs.iter().any(|input| input == "A.txt"));
        assert_eq!(entry.target_version, record.current_task_version());
        assert_eq!(Some(entry.target_version), receipt.expected_task_version);
        assert_eq!(entry.write_paths.as_ref().unwrap(), &paths, "{brief}");
        assert_eq!(receipt.expected_write_paths, paths);
        assert_eq!(
            receipt
                .expected_deliverables
                .iter()
                .map(flowy_agent_core::RequiredDeliverable::label)
                .collect::<Vec<_>>(),
            names,
            "{brief}"
        );
        let scope = work::revision_targets::WriteScope::for_turn(
            &record,
            f.root.path(),
            None,
        )
        .unwrap();
        assert!(
            scope
                .check("write_file", &serde_json::json!({ "path":"./A.txt" }))
                .is_some()
        );
        if paths.is_empty() {
            assert!(
                scope
                    .check("edit_file", &serde_json::json!({ "path":"B.txt" }))
                    .is_some()
            );
        }
    }
}

#[test]
fn revision_cannot_reuse_a_grant_or_expand_a_confirmed_target_to_b() {
    let f = DispatchFixture::new();
    let first = f
        .send(DispatchWorkRequest {
            brief: "更新并交付 A.txt".into(),
            expected_files: vec!["A.txt".into()],
            ..request(1, true)
        })
        .unwrap();
    let worker = &first.work_id;
    let engine = f.engine();
    let cwd = f.root.path();
    engine
        .set_scoped_target_lock(
            worker,
            Some(flowy_agent_core::ScopedFileEditLock {
                rel_path: "A.txt".into(),
                expected_sha256: crate::delivery::hash_bytes(b"original"),
                workspace_root: cwd.to_owned(),
                project_id: None,
                card_id: None,
                origin_message_id: None,
            }),
        )
        .unwrap();
    engine
        .park_pending_card(
            worker,
            flowy_agent_core::PendingCard::ToolApproval {
                card_id: "grant-a".into(),
                created_at_ms: 1,
                tool_name: "write_file".into(),
                target_summary: "A.txt".into(),
                args_hash: "old".into(),
                risk_reason: "overwrite".into(),
                command_preview: "A.txt".into(),
            },
            None,
        )
        .unwrap();
    let fence = flowy_agent_core::tools::WriteFence::default();
    lock(&f.handle.inner.state.write_fences)
        .insert(worker.clone(), (1, fence.clone()));
    let revised = f
        .handle
        .revise_work(
            &f.router,
            worker,
            "只读 ./A.txt，另存并只交付 B.txt",
            "change",
        )
        .unwrap();
    assert!(fence.is_revoked());
    assert_eq!(
        f.handle.apply_card_action(CardAction::ResolveCard {
            session_id: worker.clone(),
            card_id: "grant-a".into(),
            selection: CardSelection::ApproveTool {
                args_hash: "old".into()
            },
        }),
        Err("notice.card_not_found")
    );
    let mut record = engine.session(worker).unwrap();
    let scope = |record: &SessionRecord| {
        work::revision_targets::WriteScope::for_turn(record, cwd, None).unwrap()
    };
    let blocked =
        scope(&record).restrict(Arc::new(|_| panic!("no write is authorized")));
    for path in [
        "A.txt",
        "./A.txt",
        "old/A.txt",
        "B.txt",
        "./B.txt",
        "old/B.txt",
    ] {
        assert!(blocked(&cwd.join(path)).is_err(), "{path}");
    }
    assert_eq!(
        f.queue
            .get(&revised.receipt_id)
            .unwrap()
            .unwrap()
            .expected_deliverables[0]
            .label(),
        "B.txt"
    );
    record.scoped_target_lock = None;
    let allowed = scope(&record).restrict(Arc::new(|_| Err("backup".into())));
    for path in ["A.txt", "./A.txt", "old/B.txt", "folder/../B.txt"] {
        assert!(
            allowed(&cwd.join(path))
                .err()
                .unwrap()
                .contains("WRITE_SCOPE_RESTRICTED"),
            "{path}"
        );
    }
    assert_eq!(allowed(&cwd.join("./B.txt")).err().unwrap(), "backup");
}
