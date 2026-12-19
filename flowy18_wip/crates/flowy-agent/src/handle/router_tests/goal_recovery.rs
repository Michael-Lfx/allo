//! Exercise durable cut points with real acceptance, execution and engine stores.

use super::super::{
    Interruption, drive_goal, mark_consumed, schedule_goal_continuation,
};
use super::*;
use flowy_agent_core::TurnScope;

impl GoalRun {
    pub(super) fn restart(mut self, config: LlmConfig) -> Self {
        drop(self.engine);
        drop(self.handle);
        self.handle =
            AgentHandle::with_config(self.root.path().to_path_buf(), config);
        self.engine = lock(&self.handle.inner.engine).clone().unwrap();
        self.queue = AcceptanceQueue::new(self.root.path());
        self
    }

    pub(super) fn bind_scope(&self, scope: TurnScope) {
        let mut router = self.engine.session(&self.router).unwrap();
        router.submission_scopes.insert(ORIGIN.to_owned(), scope);
        self.engine.insert_session(router).unwrap();
    }
}

#[test]
fn interrupted_registration_replays_one_receipt_and_one_step() {
    for keyed in [true, false] {
        let run = GoalRun::new();
        let send = |run: &GoalRun| {
            run.handle.inner.dispatch_work_from_router(
                &run.router,
                router::DispatchWorkRequest {
                    brief: FIRST.to_owned(),
                    caller_submission_id: Some(ORIGIN.into()),
                    request_id: keyed.then(|| "first".into()),
                    call_id: Some("call".into()),
                    completes_request: false,
                    ..Default::default()
                },
            )
        };
        run.handle
            .set_after_worker_strict_enqueue_before_ledger_hook(Some(
                Arc::new(|_, _| Err("INTERRUPTED_AFTER_ENQUEUE")),
            ));
        assert_eq!(send(&run).unwrap_err(), "INTERRUPTED_AFTER_ENQUEUE");
        let accepted = run.queue.all().unwrap();
        assert_eq!(accepted.len(), 1);
        assert!(
            run.engine
                .session(&run.router)
                .unwrap()
                .open_goals
                .is_empty()
        );
        let run = run.restart(LlmConfig {
            api_key: None,
            ..Default::default()
        });
        let restored = run.goal();
        assert_eq!(
            restored.steps[0].receipt_id.as_ref(),
            Some(&accepted[0].id)
        );
        let replay = send(&run).unwrap();
        assert!(replay.deduplicated);
        assert_eq!(replay.receipt_id, accepted[0].id);
        assert_eq!(run.goal(), restored);
        assert_eq!(restored.continuations_used, 0);
        assert_eq!(run.queue.all().unwrap(), accepted);
    }
}

fn interrupted_continuation(at: Interruption) {
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|req, _| {
            assert!(is_router_req(req));
            assert!(req.last_user.starts_with("[GoalContinuation]"));
            MockReply::Text("还缺少乙地名单。".into())
        }),
    );
    let run = GoalRun::new();
    run.bind_scope(TurnScope::home());
    let first = run.send("first", FIRST, None, false).unwrap();
    run.complete(&first);
    let run = run.restart(server.config());
    drive_goal(&run.handle.inner, &run.router, Some(at));
    if at == Interruption::BeforeCursor {
        wait_until(
            TIMEOUT,
            || !server.recorded().is_empty() && !run.handle.has_busy_session(),
            "committed without cursor",
        );
        assert_eq!(server.recorded().len(), 1);
    } else {
        assert!(server.recorded().is_empty());
    }
    let armed = run.goal();
    assert_eq!(armed.steps[0].failure_sig.as_deref(), Some(""));
    assert!(armed.continued_through_receipt_id.is_none());

    let run = run.restart(server.config());
    run.handle.set_autonomous_drain(true);
    wait_until(
        TIMEOUT,
        || {
            run.goal().continued_through_receipt_id.as_ref()
                == Some(&first.receipt_id)
                && !server.recorded().is_empty()
                && !run.handle.has_busy_session()
        },
        "recovered once",
    );
    schedule_goal_continuation(&run.handle.inner, &run.router);
    assert!(!run.wake(&first));
    assert_eq!(run.goal().continuations_used, 0);
    assert_eq!(server.recorded().len(), 1);
    assert_eq!(run.queue.all().unwrap().len(), 1);
    run.handle.set_autonomous_drain(false);
    let second = run.send("next", NEXT, Some(&first.work_id), false).unwrap();
    let current = run.goal();
    assert!(
        !run.engine
            .update_open_goals(&run.router, |record| mark_consumed(
                record, &armed
            ))
            .unwrap()
    );
    assert_eq!(run.goal(), current);
    assert_eq!(
        current.steps[1].receipt_id.as_ref(),
        Some(&second.receipt_id)
    );
    assert_eq!(current.continuations_used, 1);
}

#[test]
fn interrupted_before_submission_recovers_once() {
    interrupted_continuation(Interruption::BeforeSubmit);
}

#[test]
fn lost_submission_response_reconciles_without_new_model_request() {
    interrupted_continuation(Interruption::BeforeCursor);
}

#[test]
fn lost_scope_fold_or_later_user_turn_cannot_authorize_a_continuation() {
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text("unexpected".into())),
    );
    for case in ["missing", "mismatch", "fold", "later"] {
        let run = GoalRun::new();
        let first = run.send("first", FIRST, None, false).unwrap();
        run.complete(&first);
        let config = run.handle.current_config();
        let run = run.restart(config);
        match case {
            "mismatch" => run.bind_scope(TurnScope::project(
                Some("other".into()),
                run.root.path().to_path_buf(),
            )),
            "fold" => {
                run.bind_scope(TurnScope::home());
                assert!(matches!(
                    run.handle.request_fold_section(&run.router).unwrap(),
                    FoldSectionOutcome::Folded { .. }
                ));
            }
            "later" => {
                run.bind_scope(TurnScope::home());
                run.engine
                    .append_message(
                        &run.router,
                        user_message("new", "先暂停，等我确认。", None),
                    )
                    .unwrap();
            }
            _ => {}
        }
        let run = run.restart(server.config());
        schedule_goal_continuation(&run.handle.inner, &run.router);
        let parked = run.goal();
        assert_eq!(parked.phase, GoalPhase::Blocked, "{case}");
        assert_eq!(parked.continuations_used, 0);
        assert!(parked.continued_through_receipt_id.is_none());
        assert_eq!(run.queue.all().unwrap().len(), 1);
        assert_eq!(run.restart(server.config()).goal(), parked);
        assert!(server.recorded().is_empty());
    }
}

#[test]
fn replaying_a_single_dispatch_cannot_append_it_to_a_later_goal() {
    let run = GoalRun::new();
    let old = run.send("single", LAST, None, true).unwrap();
    assert!(
        run.engine
            .session(&run.router)
            .unwrap()
            .open_goals
            .is_empty()
    );
    run.send("first", FIRST, None, false).unwrap();
    let goal = run.goal();
    let replay = run.send("single", LAST, None, true).unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.receipt_id, old.receipt_id);
    assert_eq!(run.goal(), goal);
    let config = run.handle.current_config();
    assert_eq!(run.restart(config).goal(), goal);
}

#[test]
fn legacy_active_goal_requires_one_proven_receipt() {
    for copies in [1, 2] {
        let run = GoalRun::new();
        let seed = run.send("seed", NEXT, None, true).unwrap();
        assert!(run.queue.cancel(&seed.receipt_id, now_ms()).unwrap());
        let worker = &seed.work_id;
        let mut original = String::new();
        for i in 0..copies {
            let request = format!("legacy-{i}");
            let receipt = run
                .queue
                .accept_strict_with_origin(
                    worker,
                    FIRST,
                    Some(&request),
                    flowy_agent_core::DispatchOrigin {
                        router_session_id: Some(run.router.clone()),
                        origin_message_id: Some(ORIGIN.into()),
                        dispatch_identity: Some(format!("req:{request}")),
                        dispatch_fingerprint: Some(
                            router::dispatch_fingerprint(
                                "dispatch",
                                Some(worker),
                                Some(WorkAccessMode::ReadOnly),
                                FIRST,
                                &[],
                            ),
                        ),
                        ..Default::default()
                    },
                    now_ms(),
                )
                .unwrap();
            original = receipt.id;
        }
        let legacy: OpenGoal = serde_json::from_value(json!({
            "origin_message_id": ORIGIN, "objective": REQUEST, "phase":"active",
            "continued_through_work_id":worker,
            "steps":[{"work_id":worker,"brief_hash":flowy_agent_core::brief_fingerprint(FIRST),"brief_preview":FIRST,"failure_sig":""}]
        })).unwrap();
        run.engine
            .update_open_goals(&run.router, |r| {
                r.open_goals.push(legacy);
                true
            })
            .unwrap();
        let config = run.handle.current_config();
        let run = run.restart(config);
        let goal = run.goal();
        if copies == 1 {
            assert_eq!(goal.steps[0].receipt_id.as_ref(), Some(&original));
            assert_eq!(goal.continued_through_receipt_id, Some(original));
            assert_eq!(goal.phase, GoalPhase::Active);
        } else {
            assert_eq!(goal.phase, GoalPhase::Blocked);
            assert!(goal.steps[0].receipt_id.is_none());
        }
        assert_eq!(goal.continuations_used, 0);
        assert_eq!(run.queue.all().unwrap().len(), copies + 1);
    }
}
