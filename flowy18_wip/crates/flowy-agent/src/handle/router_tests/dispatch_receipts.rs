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
    ) -> (String, String) {
        assert!(!accepted.deduplicated);
        let engine = self.engine();
        let id = &accepted.work_id;
        let receipt = &accepted.receipt_id;
        let attempt = format!("attempt-{n}");
        let submission = format!("submission-{:032x}", 100 + n);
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
        let mut worker = engine.session(id).unwrap();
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
        (attempt, submission)
    }

    fn fail(&self, accepted: &DispatchWorkResult, n: u32) {
        let (attempt, submission) = self.failed_attempt(accepted, n);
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
    let (old, _) = f.failed_attempt(&first, 1);
    assert!(
        f.queue
            .release(&first.receipt_id, &old, now_ms(), 0)
            .unwrap()
    );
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
