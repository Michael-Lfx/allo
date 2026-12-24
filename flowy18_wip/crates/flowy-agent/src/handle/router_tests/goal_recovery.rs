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
        assert_eq!(
            run.engine.session(&run.router).unwrap().open_goals,
            Vec::<OpenGoal>::new()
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
    assert_eq!(
        run.engine.session(&run.router).unwrap().open_goals,
        Vec::<OpenGoal>::new()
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

fn other_completion(run: &GoalRun) {
    let other = run
        .queue
        .accept(Some("unrelated"), "other session", now_ms())
        .unwrap();
    assert!(
        run.queue
            .take(&other.id, "other", now_ms(), 60_000)
            .unwrap()
            .is_some()
    );
    assert!(run.queue.complete(&other.id, "other", now_ms()).unwrap());
}

/// Let other sessions age the first completed receipt out of the shared
/// journal. Neither a larger history limit nor a fabricated saved goal is
/// involved in the positive case.
fn after_compaction(reuse: bool) -> GoalRun {
    let run = GoalRun::new();
    let first = run.send("first", FIRST, None, false).unwrap();
    run.complete(&first);
    let last = run
        .send("last", LAST, reuse.then_some(&first.work_id), true)
        .unwrap();
    assert_eq!(run.goal().steps[0].failure_sig.as_deref(), Some(""));
    assert_eq!(run.goal().steps[1].failure_sig, None);
    let fill = || other_completion(&run);
    for _ in 0..198 {
        fill();
    }
    if !reuse {
        fill();
    }
    run.complete(&last);
    crate::handle::evict_terminal_receipts(run.root.path(), 200);
    if reuse {
        let before = run.queue.all().unwrap();
        assert_eq!(before.len(), 200);
        assert!(before.iter().any(|r| r.id == first.receipt_id));
        let mut record = run.engine.session(&run.router).unwrap();
        super::super::refresh_goals(
            &mut record,
            &before,
            &run.engine.child_sessions(&run.router),
        );
        assert_eq!(record.open_goals[0].phase, GoalPhase::Done);
        fill();
        crate::handle::evict_terminal_receipts(run.root.path(), 200);
    }
    assert_eq!(run.queue.all().unwrap().len(), 200);
    assert!(run.queue.get(&first.receipt_id).unwrap().is_none());
    assert!(run.queue.get(&last.receipt_id).unwrap().is_some());
    let config = run.handle.current_config();
    run.restart(config)
}

#[test]
fn verified_steps_survive_terminal_history_compaction() {
    let run = after_compaction(true);
    run.bind_scope(TurnScope::home());
    run.handle.select_session(&run.router).unwrap();
    let (_, wake) = run.handle.goal_progress(None);
    if let Some(wake) = wake {
        wake();
    }
    run.schedule();
    let goal = run.goal();
    assert_eq!(goal.phase, GoalPhase::Done);
    assert_eq!(goal.steps[0].failure_sig.as_deref(), Some(""));
    assert_eq!(goal.steps[1].failure_sig.as_deref(), Some(""));
    assert_eq!(goal.continuations_used, 1);
    let (notice, wake) = run.handle.goal_progress(None);
    assert_eq!(notice, "notice.goal_done");
    assert!(wake.is_none());
    run.schedule();
    assert_eq!(run.goal(), goal);
    assert_eq!(run.queue.all().unwrap().len(), 200);
}

#[test]
fn missing_journal_without_current_proof_blocks_recovery() {
    let run = after_compaction(false);
    let receipts = run.queue.all().unwrap();
    let original = run.engine.session(&run.router).unwrap();
    let first = &original.open_goals[0].steps[0];
    let sub = original
        .question_results
        .iter()
        .find(|r| r.receipt_id == first.receipt_id)
        .unwrap()
        .submission_id
        .as_ref()
        .unwrap();
    for cause in ["unsettled", "attempt", "owner", "version", "missing"] {
        let mut record = original.clone();
        let mut workers = run.engine.child_sessions(&run.router);
        let worker =
            workers.iter_mut().find(|w| w.id == first.work_id).unwrap();
        match cause {
            "unsettled" => record.open_goals[0].steps[0].failure_sig = None,
            "attempt" => {
                worker
                    .submission_attributions
                    .get_mut(sub)
                    .unwrap()
                    .attempt_id = Some("old-lease".into());
            }
            "owner" => {
                worker
                    .submission_attributions
                    .get_mut(sub)
                    .unwrap()
                    .router_session_id = Some("another-router".into());
            }
            "version" => {
                worker.submission_revisions.insert(sub.clone(), 2);
            }
            _ => record
                .question_results
                .retain(|r| r.receipt_id != first.receipt_id),
        }
        super::super::refresh_goals(&mut record, &receipts, &workers);
        assert_eq!(record.open_goals[0].phase, GoalPhase::Blocked, "{cause}");
        assert_eq!(record.open_goals[0].continuations_used, 1);
    }
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Done);
    assert_eq!(run.queue.all().unwrap().len(), 200);
}

#[test]
fn revision_supersedes_compacted_success_before_it_can_close() {
    let run = after_compaction(false);
    let worker = &run.goal().steps[0].work_id;
    let revision = run
        .handle
        .revise_work(&run.router, worker, NEXT, "correction")
        .unwrap();
    assert_eq!(
        run.handle.receipt_state(&revision.receipt_id),
        Some(ReceiptState::Queued)
    );
    run.schedule();
    let pending = run.goal();
    assert_eq!(pending.phase, GoalPhase::Active);
    assert_eq!(
        pending.steps[0].revision_receipt_id.as_ref(),
        Some(&revision.receipt_id)
    );
    assert_eq!(pending.steps[0].failure_sig, None);
    assert_eq!(pending.steps[0].task_version, Some(2));
    run.complete(&revision);
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Done);
}

fn evict_old_terminals(run: &GoalRun) {
    for _ in 0..200 {
        other_completion(run);
    }
    crate::handle::evict_terminal_receipts(run.root.path(), 200);
}

#[test]
fn verified_correction_survives_its_own_journal_eviction() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let revision = run
        .handle
        .revise_work(&run.router, &first.work_id, NEXT, "correction")
        .unwrap();
    run.schedule();
    run.complete(&revision);
    let last = run.send("final", LAST, None, true).unwrap();
    let active = run.goal();
    assert_eq!(active.steps[0].task_version, Some(2));
    assert_eq!(active.steps[0].failure_sig.as_deref(), Some(""));
    evict_old_terminals(&run);
    assert!(run.queue.get(&revision.receipt_id).unwrap().is_none());
    run.complete(&last);
    let config = run.handle.current_config();
    let run = run.restart(config);
    run.schedule();
    let settled = run.goal();
    assert_eq!(settled.phase, GoalPhase::Done);
    assert_eq!(
        settled.steps[0].revision_receipt_id.as_ref(),
        Some(&revision.receipt_id)
    );
    assert_eq!(settled.continuations_used, 1);
}

#[test]
fn new_final_dispatch_after_compaction_survives_registration_loss() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    evict_old_terminals(&run);
    assert!(run.queue.get(&first.receipt_id).unwrap().is_none());
    let old = run.goal();
    let last = run.send("last", LAST, None, true).unwrap();
    let pending = run.goal();
    assert_eq!(pending.steps.len(), 2);
    assert_eq!(pending.steps[1].receipt_id.as_ref(), Some(&last.receipt_id));
    assert_eq!(pending.continuations_used, 1);
    assert_eq!(pending.phase, GoalPhase::Active);
    // Restore the index as it was just before acceptance. Rebuild only
    // from the surviving journal and the previously settled goal.
    run.engine
        .update_open_goals(&run.router, |rec| {
            rec.open_goals[0] = old;
            true
        })
        .unwrap();
    let config = run.handle.current_config();
    let run = run.restart(config);
    assert_eq!(run.goal(), pending);
    let replay = run.send("last", LAST, None, true).unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.receipt_id, last.receipt_id);
    assert_eq!(run.goal(), pending);
    run.complete(&last);
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Done);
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
