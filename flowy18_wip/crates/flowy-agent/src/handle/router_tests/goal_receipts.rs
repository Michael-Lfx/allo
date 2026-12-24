//! Receipt identity across normal dispatch, correction and goal continuation.

use super::schedule_goal_continuation;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, wait_until,
};
use crate::handle::*;
use flowy_agent_core::{GoalPhase, OpenGoal};
use flowy_agent_store::WorkQueueStatus;
use serde_json::json;
use std::sync::OnceLock;
use std::time::Duration;

#[path = "goal_recovery.rs"]
mod recovery;

const ORIGIN: &str = "submission-101";
const REQUEST: &str = "先核对名单，再排除重复项，最后汇总两地人数。";
const FIRST: &str = "核对两地名单的列名";
const NEXT: &str = "按证件号排除名单内的重复项";
const LAST: &str = "按地区汇总去重后的人数并列出两地结果";

struct GoalRun {
    handle: AgentHandle,
    engine: Arc<Engine>,
    queue: AcceptanceQueue,
    router: String,
    root: tempfile::TempDir,
}

fn user_message(id: &str, text: &str, receipt: Option<String>) -> Message {
    Message {
        id: id.to_owned(),
        role: Role::User,
        source: MessageSource::User,
        content: vec![ContentBlock::text(text)],
        display_text: None,
        dispatch_receipt_id: receipt,
        turn_id: None,
        submission: None,
    }
}

impl GoalRun {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let handle = AgentHandle::with_config(
            root.path().to_path_buf(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        handle.set_autonomous_drain(false);
        let router = handle.create_router_session().unwrap();
        let engine = lock(&handle.inner.engine).clone().unwrap();
        engine
            .append_message(&router, user_message(ORIGIN, REQUEST, None))
            .unwrap();
        Self {
            handle,
            engine,
            queue: AcceptanceQueue::new(root.path()),
            router,
            root,
        }
    }

    fn goal(&self) -> OpenGoal {
        let record = self.engine.session(&self.router).unwrap();
        assert_eq!(record.open_goals.len(), 1);
        let goal = &record.open_goals[0];
        assert_eq!(goal.origin_message_id, ORIGIN);
        assert_eq!(goal.objective, REQUEST);
        goal.clone()
    }

    fn send(
        &self,
        key: &str,
        brief: &str,
        worker: Option<&str>,
        finishes: bool,
    ) -> Result<DispatchWorkResult, &'static str> {
        self.handle.inner.dispatch_work_from_router(
            &self.router,
            router::DispatchWorkRequest {
                brief: brief.to_owned(),
                requested_mode: Some(WorkAccessMode::ReadOnly),
                target_work_id: worker.map(str::to_owned),
                caller_submission_id: Some(ORIGIN.to_owned()),
                request_id: Some(key.to_owned()),
                completes_request: finishes,
                ..Default::default()
            },
        )
    }

    fn wake(&self, dispatch: &DispatchWorkResult) -> bool {
        work_events::worker_goal_needs_wake(
            &self.engine,
            &self.router,
            &dispatch.work_id,
        )
    }

    fn schedule(&self) {
        schedule_goal_continuation(&self.handle.inner, &self.router);
    }

    fn claim(
        &self,
        dispatch: &DispatchWorkResult,
    ) -> (work::WorkSlotLease, String, String) {
        let worker = &dispatch.work_id;
        let rid = &dispatch.receipt_id;
        let sub = format!("submission-{rid}");
        let mut record = self.engine.session(worker).unwrap();
        let (lease, attempt) = self
            .handle
            .inner
            .state
            .work_pool
            .claim_work_for_test(&record, rid, &sub, 60_000)
            .unwrap();
        let receipt = self
            .queue
            .take(rid, &attempt, now_ms(), 60_000)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.origin_message_id.as_deref(), Some(ORIGIN));
        assert!(
            self.queue
                .bind(rid, &attempt, worker, &sub, now_ms())
                .unwrap()
        );
        let mut attribution = record.receipt_attributions[rid].clone();
        attribution.attempt_id = Some(attempt.clone());
        record
            .submission_attributions
            .insert(sub.clone(), attribution);
        record.messages.push(user_message(
            &sub,
            &receipt.text,
            Some(rid.clone()),
        ));
        record.submission_revisions.insert(
            sub.clone(),
            self.engine.current_task_version(worker).unwrap(),
        );
        self.engine.insert_session(record).unwrap();
        (lease, attempt, sub)
    }

    fn finish_receipt(
        &self,
        rid: &str,
        attempt: &str,
        mut lease: work::WorkSlotLease,
    ) {
        assert!(self.queue.complete(rid, attempt, now_ms()).unwrap());
        assert!(lease.settle(WorkQueueStatus::Completed));
    }

    fn settle_receipt(&self, dispatch: &DispatchWorkResult) {
        let worker = &dispatch.work_id;
        let rid = &dispatch.receipt_id;
        let (lease, attempt, sub) = self.claim(dispatch);
        self.engine
            .set_submission_outcome(worker, &sub, SubmissionOutcome::Completed)
            .unwrap();
        self.engine
            .append_message(
                worker,
                Message {
                    role: Role::Assistant,
                    source: MessageSource::Model {
                        provider: "openai".into(),
                        model: "mock".into(),
                    },
                    ..user_message(&format!("reply-{rid}"), "核对完成。", None)
                },
            )
            .unwrap();
        let result = work_events::commit_worker_question_result(
            &self.engine,
            &self.handle.inner.state,
            work_events::CommitResultInput {
                router_id: &self.router,
                worker_id: worker,
                receipt_id: Some(rid),
                attempt_id: Some(&attempt),
                submission_id: Some(&sub),
                is_error: false,
                error_body: None,
            },
        )
        .unwrap()
        .unwrap()
        .record;
        assert_eq!(result.origin_message_id.as_deref(), Some(ORIGIN));
        assert_eq!(result.receipt_id.as_ref(), Some(rid));
        assert_eq!(result.submission_id.as_ref(), Some(&sub));
        assert!(!result.is_error);
        self.finish_receipt(rid, &attempt, lease);
    }

    fn complete(&self, dispatch: &DispatchWorkResult) {
        self.settle_receipt(dispatch);
        let worker = &dispatch.work_id;
        let child = self
            .handle
            .child_works(&self.router)
            .into_iter()
            .find(|child| child.work_id == *worker)
            .unwrap();
        assert_eq!(child.state, ChildWorkState::Completed);
    }

    fn consumed_prerequisite(&self) -> DispatchWorkResult {
        let first = self.send("initial", FIRST, None, false).unwrap();
        self.complete(&first);
        assert!(self.wake(&first));
        // Model the first completed continuation before issuing the next tool call.
        self.engine
            .update_open_goals(&self.router, |record| {
                let goal = &mut record.open_goals[0];
                goal.steps[0].failure_sig = Some(String::new());
                goal.continued_through_receipt_id =
                    Some(first.receipt_id.clone());
                true
            })
            .unwrap();
        assert!(!self.wake(&first));
        first
    }
}

fn saved_session(root: &Path, id: &str) -> SessionRecord {
    flowy_agent_core::SessionIndex::load(root)
        .unwrap()
        .sessions
        .into_iter()
        .find(|record| record.id == id)
        .unwrap()
}

#[test]
fn waiting_is_not_success_and_cancel_blocks_the_goal() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let last = run.send("final", LAST, Some(&first.work_id), true).unwrap();
    let (lease, attempt, _) = run.claim(&last);
    run.engine
        .park_pending_card_with_origin(
            &last.work_id,
            PendingCard::Disambiguation {
                card_id: "area-choice".into(),
                created_at_ms: now_ms(),
                prompt: "选哪一份名单？".into(),
                impact_boundary: "只核对选中的名单".into(),
                options: ["甲地", "乙地"]
                    .map(|label| flowy_agent_core::DisambiguationOption {
                        object_id: label.into(),
                        label: label.into(),
                        anchor_summary: String::new(),
                        extension: String::new(),
                    })
                    .into(),
                allow_multi: false,
                dispatch_receipt_id: Some(last.receipt_id.clone()),
                submission: None,
            },
            None,
            Some(ORIGIN.into()),
        )
        .unwrap();
    run.finish_receipt(&last.receipt_id, &attempt, lease);
    run.schedule();
    let waiting = saved_session(run.root.path(), &last.work_id);
    assert_eq!(waiting.status, TurnState::WaitingForUser);
    assert_eq!(waiting.pending_cards.len(), 1);
    let goal = run.goal();
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.steps.len(), 2);
    assert_eq!(goal.steps[1].failure_sig, None);
    assert_eq!(goal.continued_through_receipt_id, Some(first.receipt_id));
    let cancelled = run.handle.cancel_work(&run.router, &last.work_id).unwrap();
    assert_eq!(cancelled.outcome, "cancelled");
    assert_eq!(
        saved_session(run.root.path(), &last.work_id).status,
        TurnState::Stopped
    );
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Blocked);
    assert!(!run.wake(&last));
    assert_eq!(run.queue.all().unwrap().len(), 2);
}

#[test]
fn cancelled_receipt_blocks_after_reopen() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let last = run.send("final", LAST, Some(&first.work_id), true).unwrap();
    let stop = run.handle.cancel_work(&run.router, &last.work_id).unwrap();
    assert_eq!(
        stop.cancelled_receipt_ids,
        std::slice::from_ref(&last.receipt_id)
    );
    let config = run.handle.current_config();
    let run = run.restart(config);
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Blocked);
    assert!(!run.wake(&last));
    assert_eq!(
        run.handle.receipt_state(&first.receipt_id),
        Some(ReceiptState::Completed)
    );
    assert_eq!(
        run.handle.receipt_state(&last.receipt_id),
        Some(ReceiptState::Cancelled)
    );
    assert_eq!(
        run.send("after-stop", NEXT, None, false).unwrap_err(),
        "GOAL_BUDGET_EXHAUSTED"
    );
    assert_eq!(run.queue.all().unwrap().len(), 2);
}

fn assert_resumed_once(run: GoalRun, last: &DispatchWorkResult) {
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text(REVIEW.into())),
    );
    run.bind_scope(flowy_agent_core::TurnScope::home());
    let run = run.restart(server.config());
    run.schedule();
    wait_until(
        TIMEOUT,
        || !server.recorded().is_empty() && !run.handle.has_busy_session(),
        "the newly settled receipt resumed its goal",
    );
    let settled = run.goal();
    assert_eq!(
        settled.continued_through_receipt_id.as_ref(),
        Some(&last.receipt_id)
    );
    assert!(
        settled
            .steps
            .iter()
            .all(|s| s.failure_sig.as_deref() == Some(""))
    );
    assert!(!run.wake(last));
    run.schedule();
    assert_eq!(run.goal(), settled);
    let requests = server.recorded();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].last_user.starts_with("[GoalContinuation]"));
    assert!(requests[0].last_user.contains(NEXT));
}

fn assert_next_receipt(reuse: bool) {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let target = reuse.then_some(first.work_id.as_str());
    assert_eq!(
        run.send("repeat", FIRST, target, false).unwrap_err(),
        "GOAL_SAME_PATH"
    );
    let second = run.send("next", NEXT, target, false).unwrap();
    assert_eq!(first.work_id == second.work_id, reuse);
    assert_ne!(first.receipt_id, second.receipt_id);
    assert!(!second.deduplicated);
    run.schedule();
    let goal = run.goal();
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.steps.len(), 2);
    assert_eq!(goal.continuations_used, 1);
    assert_eq!(goal.steps[0].failure_sig.as_deref(), Some(""));
    assert_eq!(goal.steps[0].receipt_id.as_ref(), Some(&first.receipt_id));
    assert_eq!(goal.steps[1].receipt_id.as_ref(), Some(&second.receipt_id));
    assert_eq!(goal.steps[1].brief_preview, NEXT);
    assert_eq!(goal.steps[1].work_id, second.work_id);
    assert_eq!(goal.steps[1].failure_sig, None);
    let replay = run.send("next", NEXT, target, false).unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.receipt_id, second.receipt_id);
    assert_eq!(run.goal(), goal);
    run.complete(&second);
    assert!(run.wake(&second));
    assert_eq!(
        run.send("repeat-next", NEXT, target, false).unwrap_err(),
        "GOAL_SAME_PATH"
    );
    assert_eq!(run.queue.all().unwrap().len(), 2);
    assert_resumed_once(run, &second);
}

#[test]
fn same_worker_new_receipt_wakes_once() {
    assert_next_receipt(true);
}

#[test]
fn new_worker_new_receipt_wakes_once() {
    assert_next_receipt(false);
}

#[test]
fn revision_requires_current_evidence() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let revise = || {
        run.handle
            .revise_work(&run.router, &first.work_id, NEXT, "revision")
    };
    let revised = revise().unwrap();
    assert_eq!(revised.work_id, first.work_id);
    assert_ne!(revised.receipt_id, first.receipt_id);
    let receipt = run.queue.get(&revised.receipt_id).unwrap().unwrap();
    assert_eq!(receipt.expected_task_version, Some(2));
    assert_eq!(run.engine.current_task_version(&revised.work_id), Some(2));
    run.schedule();
    let pending = run.goal();
    assert_eq!(pending.steps.len(), 1);
    assert_eq!(
        pending.steps[0].receipt_id.as_ref(),
        Some(&first.receipt_id)
    );
    assert_eq!(
        pending.steps[0].revision_receipt_id.as_ref(),
        Some(&revised.receipt_id)
    );
    assert_eq!(pending.steps[0].task_version, Some(2));
    assert_eq!(pending.continued_through_receipt_id, None);
    assert_eq!(pending.steps[0].brief_preview, NEXT);
    assert_eq!(pending.steps[0].failure_sig, None);
    assert_eq!(pending.continuations_used, 0);
    let replay = revise().unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.receipt_id, revised.receipt_id);
    assert_eq!(run.goal(), pending);
    run.complete(&revised);
    assert!(run.wake(&revised));
    assert_resumed_once(run, &revised);
}

#[test]
fn final_receipt_stays_active_when_queued() {
    let run = GoalRun::new();
    run.consumed_prerequisite();
    let last = run.send("final", LAST, None, true).unwrap();
    let receipt = run.queue.get(&last.receipt_id).unwrap().unwrap();
    assert_eq!(receipt.state_at(now_ms()), ReceiptState::Queued);
    let pending = run.goal();
    assert_eq!(pending.phase, GoalPhase::Active);
    assert_eq!(pending.steps.len(), 2);
    assert!(pending.steps[1].completes_request);
    assert_eq!(pending.steps[1].failure_sig, None);
    assert_eq!(pending.continuations_used, 1);
}

#[test]
fn out_of_order_steps_wait_for_both_receipts() {
    let run = GoalRun::new();
    let first = run.send("initial", FIRST, None, false).unwrap();
    let second = run.send("parallel", NEXT, None, false).unwrap();
    assert_ne!(first.work_id, second.work_id);
    run.complete(&second);
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Active);
    assert_eq!(run.goal().steps[0].failure_sig, None);
    assert_eq!(run.goal().steps[1].failure_sig.as_deref(), Some(""));
    run.complete(&first);
    assert!(run.wake(&first), "the earlier dispatch settled last");
    let replay = run.send("parallel", NEXT, None, false).unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.receipt_id, second.receipt_id);
    assert_eq!(run.goal().continuations_used, 1);
    assert_eq!(run.queue.all().unwrap().len(), 2);
    assert_resumed_once(run, &second);
}

#[test]
fn final_step_waits_for_a_late_prerequisite() {
    let run = GoalRun::new();
    let first = run.send("initial", FIRST, None, false).unwrap();
    let last = run.send("final", LAST, None, true).unwrap();
    assert_ne!(first.work_id, last.work_id);
    run.complete(&last);
    run.schedule();
    let pending = run.goal();
    assert_eq!(pending.phase, GoalPhase::Active);
    assert_eq!(pending.steps[0].failure_sig, None);
    assert_eq!(pending.steps[1].failure_sig.as_deref(), Some(""));
    assert_eq!(pending.continued_through_receipt_id, None);
    run.complete(&first);
    assert!(run.wake(&first));
    run.schedule();
    let settled = run.goal();
    assert_eq!(settled.phase, GoalPhase::Done);
    assert_eq!(settled.continuations_used, 1);
    assert_eq!(settled.continued_through_receipt_id, None);
    assert!(!run.wake(&last));
    run.schedule();
    assert_eq!(run.goal(), settled);
    assert_eq!(run.queue.all().unwrap().len(), 2);
}

#[test]
fn late_receipt_does_not_complete_the_current_submission() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let old =
        run.engine.session(&run.router).unwrap().question_results[0].clone();
    let last = run.send("last", LAST, Some(&first.work_id), true).unwrap();
    run.complete(&last);
    let current =
        run.engine.session(&run.router).unwrap().question_results[0].clone();
    assert_eq!(current.receipt_id.as_ref(), Some(&last.receipt_id));
    assert_ne!(old.submission_id, current.submission_id);
    let mut wrong_attempt = current.clone();
    wrong_attempt.attempt_id.clone_from(&old.attempt_id);
    wrong_attempt.body = "旧尝试的结论".into();
    let mut wrong_submission = current.clone();
    wrong_submission
        .submission_id
        .clone_from(&old.submission_id);
    for evidence in [old, wrong_attempt, wrong_submission] {
        assert!(
            run.engine
                .record_question_result(&run.router, evidence)
                .unwrap()
        );
        run.schedule();
        let pending = run.goal();
        assert_eq!(pending.phase, GoalPhase::Active);
        assert_eq!(pending.steps[1].failure_sig, None);
        assert_eq!(
            pending.continued_through_receipt_id.as_ref(),
            Some(&first.receipt_id)
        );
    }
    assert!(
        run.engine
            .record_question_result(&run.router, current.clone())
            .unwrap()
    );
    run.schedule();
    let settled = run.goal();
    assert_eq!(settled.phase, GoalPhase::Done);
    assert!(
        !run.engine
            .record_question_result(&run.router, current)
            .unwrap()
    );
    run.schedule();
    assert_eq!(run.goal(), settled);
}

#[test]
fn replay_does_not_buy_an_extra_continuation() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let budget = flowy_agent_core::GOAL_CONTINUATION_BUDGET;
    for number in 1..=budget {
        let key = format!("step-{number}");
        let brief = format!("核对第 {number} 组名单");
        let send = || run.send(&key, &brief, Some(&first.work_id), false);
        let step = send().unwrap();
        run.complete(&step);
        let replay = send().unwrap();
        assert!(replay.deduplicated);
        assert_eq!(replay.receipt_id, step.receipt_id);
        assert_eq!(run.goal().continuations_used, number);
    }
    assert_eq!(
        run.send("excess", LAST, None, true).unwrap_err(),
        "GOAL_BUDGET_EXHAUSTED"
    );
    assert_eq!(run.goal().phase, GoalPhase::Blocked);
    assert_eq!(run.queue.all().unwrap().len(), budget as usize + 1);
}

const TIMEOUT: Duration = Duration::from_secs(10);
const TOTAL: &str = "甲地 7 人，乙地 10 人，合计 17 人。";
const REVIEW: &str = "两地结果不全，请补充乙地名单。";

struct ReleaseOnDrop<'a>(&'a PromptGate);

impl Drop for ReleaseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.release_all();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Success,
    Failed,
    Partial,
    TextGap,
}

fn goal_server(
    gate: Arc<PromptGate>,
    worker: Arc<OnceLock<String>>,
    single: bool,
    end: End,
) -> RouterMockServer {
    RouterMockServer::start(
        gate,
        Arc::new(move |req, gate| {
            let prompt = req.last_user.as_str();
            if !is_router_req(req) {
                return match prompt {
                    FIRST => {
                        gate.enter_and_wait(FIRST);
                        MockReply::Text("两地列名一致。".into())
                    }
                    NEXT => MockReply::Text("两地名单已去重。".into()),
                    LAST => {
                        gate.enter_and_wait(LAST);
                        match end {
                            End::Success => MockReply::Text(TOTAL.into()),
                            End::Failed => MockReply::HttpStatus(
                                400,
                                "INVALID_ARGS: missing region".into(),
                            ),
                            End::TextGap => MockReply::Text(
                                "甲地 7 人。\n缺项：乙地名单".into(),
                            ),
                            End::Partial => {
                                MockReply::Text("已核对甲地人数。".into())
                            }
                        }
                    }
                    _ => MockReply::Text("unexpected worker prompt".into()),
                };
            }
            if req.last_tool_result.is_some() {
                return MockReply::Text("正在核对。".into());
            }
            let (key, brief) = if prompt == REQUEST {
                if single {
                    ("last", LAST)
                } else {
                    ("first", FIRST)
                }
            } else if prompt.starts_with("[GoalContinuation]") {
                if prompt.contains(LAST) {
                    return MockReply::Text(REVIEW.into());
                }
                if prompt.contains(NEXT) {
                    ("last", LAST)
                } else {
                    ("next", NEXT)
                }
            } else {
                return MockReply::Text("汇总时遇到错误。".into());
            };
            let mut args = json!({
                "brief": brief,
                "request_id": key,
                "completes_request": brief == LAST,
            });
            if let Some(target) = worker.get() {
                args["target_work_id"] = json!(target);
            }
            if brief == LAST && end == End::Partial {
                args["expected_files"] = json!(["regions.pdf"]);
            }
            MockReply::ToolCalls(vec![(
                format!("dispatch-{key}"),
                "dispatch_work".into(),
                args,
            )])
        }),
    )
}

fn visible_reply(handle: &AgentHandle, router: &str, expected: &str) -> bool {
    let lines = handle.session_lines(router);
    assert!(!lines.iter().any(|line| matches!(line,
        ChatLine::User { text, .. } if text.contains("[GoalContinuation]"))));
    lines.iter().any(|line| {
        matches!(line, ChatLine::Assistant { text, .. } if text.contains(expected))
    })
}

fn terminal_loopback(single: bool, end: End) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let worker = Arc::new(OnceLock::new());
    let gate = PromptGate::new();
    let server =
        goal_server(Arc::clone(&gate), Arc::clone(&worker), single, end);
    let queue = AcceptanceQueue::new(root);
    let handle = AgentHandle::with_config(root.into(), server.config());
    let _release = ReleaseOnDrop(&gate);
    handle.set_autonomous_drain(true);
    let router = handle.create_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    handle
        .submit_router_message(&router, 91_042, REQUEST)
        .unwrap();
    if !single {
        gate.wait_for_key(FIRST, TIMEOUT);
        worker
            .set(handle.child_works(&router)[0].work_id.clone())
            .unwrap();
        gate.release(FIRST);
    }
    gate.wait_for_key(LAST, TIMEOUT);
    let pending = engine.session(&router).unwrap();
    assert_eq!(saved_session(root, &router).open_goals, pending.open_goals);
    let receipts = queue.all().unwrap();
    let last = receipts.iter().find(|r| r.text == LAST).unwrap();
    assert_eq!(last.state_at(now_ms()), ReceiptState::Running);
    assert!(!visible_reply(&handle, &router, TOTAL));
    if single {
        assert_eq!(pending.open_goals, Vec::<OpenGoal>::new());
    } else {
        let goal = &pending.open_goals[0];
        assert_eq!(goal.phase, GoalPhase::Active);
        assert_eq!(goal.steps.len(), 3);
        assert_eq!(goal.continuations_used, 2);
        assert_eq!(goal.steps[0].failure_sig.as_deref(), Some(""));
        assert_eq!(goal.steps[1].failure_sig.as_deref(), Some(""));
        assert_eq!(goal.steps[2].failure_sig, None);
        assert_eq!(goal.steps[2].receipt_id.as_ref(), Some(&last.id));
        assert!(goal.steps[2].completes_request);
        assert_eq!(goal.continued_through_receipt_id, goal.steps[1].receipt_id);
    }
    gate.release(LAST);
    let success = end == End::Success;
    let reply = if success { TOTAL } else { REVIEW };
    wait_until(
        TIMEOUT,
        || {
            !handle.has_busy_session()
                && !handle.has_active_claim()
                && visible_reply(&handle, &router, reply)
                && (!success
                    || single
                    || engine.session(&router).unwrap().open_goals[0].phase
                        == GoalPhase::Done)
        },
        "the last receipt settled and the router posted its answer",
    );
    let record = engine.session(&router).unwrap();
    assert_eq!(handle.child_works(&router).len(), 1);
    let result = record
        .question_results
        .iter()
        .find(|r| r.receipt_id.as_ref() == Some(&last.id))
        .unwrap();
    assert_eq!(result.origin_message_id, last.origin_message_id);
    assert_eq!(result.submission_id, last.submission_id);
    assert_eq!(result.attempt_id, last.last_attempt_id);
    assert_eq!(result.is_error, end == End::Failed);
    if end == End::TextGap {
        assert_eq!(result.missing_items, ["乙地名单"]);
        assert_eq!(result.artifact_ids, Vec::<String>::new());
    }
    if end == End::Partial {
        assert_eq!(result.missing_items, ["regions.pdf"]);
        assert_eq!(
            handle.child_works(&router)[0].state,
            ChildWorkState::Partial
        );
    }
    if single && success {
        assert_eq!(record.open_goals, Vec::<OpenGoal>::new());
    } else {
        assert_eq!(record.open_goals.len(), 1);
        let goal = &record.open_goals[0];
        assert_eq!(goal.phase == GoalPhase::Done, success);
        if !success {
            assert_eq!(
                goal.continued_through_receipt_id.as_ref(),
                Some(&last.id)
            );
        }
        assert_eq!(goal.continuations_used, if single { 0 } else { 2 });
        assert_eq!(
            goal.steps
                .last()
                .unwrap()
                .failure_sig
                .as_deref()
                .unwrap()
                .is_empty(),
            success
        );
    }
    let final_receipt = queue.get(&last.id).unwrap().unwrap();
    assert_eq!(
        final_receipt.state_at(now_ms()),
        if end == End::Failed {
            ReceiptState::Dead
        } else {
            ReceiptState::Completed
        }
    );
    assert_eq!(visible_reply(&handle, &router, TOTAL), success);
    drop(engine);
    drop(handle);
    let reopened = AgentHandle::with_config(root.into(), server.config());
    schedule_goal_continuation(&reopened.inner, &router);
    assert!(!reopened.has_busy_session());
    let restored = lock(&reopened.inner.engine)
        .as_ref()
        .unwrap()
        .session(&router)
        .unwrap();
    assert_eq!(restored.open_goals, record.open_goals);
    assert!(visible_reply(&reopened, &router, reply));
    let requests = server.recorded();
    if success {
        assert!(
            !requests
                .iter()
                .any(|r| r.last_user.starts_with("[WorkEventBatch]"))
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| is_router_req(r) && r.last_tool_result.is_none())
                .count(),
            if single { 1 } else { 3 }
        );
    }
    let workers: Vec<_> = requests
        .iter()
        .filter(|r| !is_router_req(r))
        .map(|r| r.last_user.as_str())
        .collect();
    let expected = if single {
        &[LAST][..]
    } else {
        &[FIRST, NEXT, LAST][..]
    };
    assert_eq!(workers, expected);
    let actual = queue.all().unwrap();
    assert_eq!(actual.len(), expected.len());
    assert!(
        actual.iter().all(|r| r.attempts == 1
            && r.target_session_id == last.target_session_id)
    );
    if !single {
        let versions: Vec<_> = restored.open_goals[0]
            .steps
            .iter()
            .map(|s| s.task_version)
            .collect();
        assert_eq!(versions, [Some(1), Some(2), Some(3)]);
        assert_eq!(result.contract_revision, 3);
        assert_eq!(reopened.child_works(&router)[0].contract_revision, Some(3));
    }
    let continuations = requests
        .iter()
        .filter(|r| {
            r.last_user.starts_with("[GoalContinuation]")
                && r.last_tool_result.is_none()
        })
        .count();
    assert_eq!(continuations, expected.len() - 1 + usize::from(!success));
}

#[test]
fn loopback_terminal_success_closes_once() {
    terminal_loopback(false, End::Success);
}

#[test]
fn loopback_terminal_failure_never_closes() {
    terminal_loopback(false, End::Failed);
}

#[test]
fn loopback_terminal_partial_never_closes() {
    terminal_loopback(false, End::Partial);
}

#[test]
fn loopback_single_step_success_skips_continuation() {
    terminal_loopback(true, End::Success);
}

#[test]
fn loopback_single_step_text_gap_wakes_once() {
    terminal_loopback(true, End::TextGap);
}

#[test]
fn loopback_single_step_partial_wakes_once() {
    terminal_loopback(true, End::Partial);
}

#[test]
fn consumed_revision_cannot_replace_a_later_final_dispatch() {
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text(REVIEW.into())),
    );
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let revised = run
        .handle
        .revise_work(&run.router, &first.work_id, NEXT, "revise")
        .unwrap();
    run.schedule();
    assert_eq!(run.goal().steps[0].failure_sig, None);
    run.complete(&revised);
    run.bind_scope(flowy_agent_core::TurnScope::home());
    let run = run.restart(server.config());
    run.schedule();
    wait_until(
        TIMEOUT,
        || !server.recorded().is_empty() && !run.handle.has_busy_session(),
        "the revision resumed once",
    );
    let consumed = run.goal();
    assert_eq!(consumed.steps[0].task_version, Some(2));
    assert_eq!(consumed.steps[0].failure_sig.as_deref(), Some(""));
    assert_eq!(
        consumed.continued_through_receipt_id.as_ref(),
        Some(&revised.receipt_id)
    );
    run.handle.set_autonomous_drain(false);
    let last = run.send("final", LAST, Some(&first.work_id), true).unwrap();
    assert_ne!(last.receipt_id, revised.receipt_id);
    assert_eq!(
        run.handle.receipt_state(&last.receipt_id),
        Some(ReceiptState::Queued)
    );
    run.schedule();
    let pending = run.goal();
    assert_eq!(pending.phase, GoalPhase::Active);
    assert_eq!(pending.steps.len(), 2);
    assert_eq!(pending.steps[0], consumed.steps[0]);
    assert_eq!(pending.steps[1].receipt_id.as_ref(), Some(&last.receipt_id));
    assert_eq!(pending.steps[1].revision_receipt_id, None);
    assert_eq!(pending.steps[1].brief_preview, LAST);
    assert_eq!(pending.steps[1].failure_sig, None);
    assert_eq!(pending.continuations_used, 1);
    assert_eq!(server.recorded().len(), 1);
}

#[test]
fn registered_revision_invalidates_success_before_enqueue() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let fingerprint = router::dispatch_fingerprint(
        "revise",
        Some(&first.work_id),
        None,
        NEXT,
        &[],
    );
    let version = run
        .engine
        .register_work_correction(
            &first.work_id,
            "revision",
            NEXT,
            Some(ORIGIN.into()),
            &fingerprint,
            now_ms(),
        )
        .unwrap();
    assert_eq!(version, 2);
    assert_eq!(run.queue.all().unwrap().len(), 1);
    run.schedule();
    let pending = run.goal();
    assert_eq!(pending.phase, GoalPhase::Active);
    assert_eq!(pending.steps.len(), 1);
    assert_eq!(pending.steps[0].failure_sig, None);
    assert_eq!(pending.steps[0].revision_receipt_id, None);
    assert_eq!(pending.continued_through_receipt_id, None);
    assert_eq!(pending.continued_through_work_id, None);
    assert_eq!(pending.continuations_used, 0);
    assert_eq!(run.queue.all().unwrap().len(), 1);
}

#[test]
fn queued_same_worker_steps_keep_results_after_slot_replacement() {
    let run = GoalRun::new();
    let first = run.send("first", FIRST, None, false).unwrap();
    let last = run.send("last", LAST, Some(&first.work_id), true).unwrap();
    assert_ne!(first.receipt_id, last.receipt_id);
    assert_eq!(first.work_id, last.work_id);
    assert_eq!(run.goal().steps.len(), 2);
    run.settle_receipt(&first);
    assert_eq!(run.goal().phase, GoalPhase::Active);
    run.complete(&last);
    let record = run.engine.session(&run.router).unwrap();
    assert_eq!(record.question_results.len(), 1);
    assert_eq!(
        record.question_results[0].receipt_id.as_ref(),
        Some(&last.receipt_id)
    );
    let config = run.handle.current_config();
    let run = run.restart(config);
    run.schedule();
    let settled = run.goal();
    assert_eq!(settled.phase, GoalPhase::Done);
    assert_eq!(settled.continuations_used, 1);
    assert_eq!(
        settled.steps[0].receipt_id.as_ref(),
        Some(&first.receipt_id)
    );
    assert!(
        settled
            .steps
            .iter()
            .all(|s| s.failure_sig.as_deref() == Some(""))
    );
    assert_eq!(run.queue.all().unwrap().len(), 2);
}

#[test]
fn displaced_result_still_requires_the_bound_attempt() {
    let run = GoalRun::new();
    let first = run.send("first", FIRST, None, false).unwrap();
    let last = run.send("last", LAST, Some(&first.work_id), true).unwrap();
    run.settle_receipt(&first);
    let mut stale = run
        .engine
        .session(&run.router)
        .unwrap()
        .question_results
        .remove(0);
    stale.attempt_id = Some("previous-lease".into());
    stale.body = "stale delivery".into();
    assert!(
        run.engine
            .record_question_result(&run.router, stale)
            .unwrap()
    );
    run.complete(&last);
    let config = run.handle.current_config();
    let run = run.restart(config);
    run.schedule();
    let goal = run.goal();
    let displaced = goal.steps[0].displaced_result.as_deref().unwrap();
    assert_eq!(displaced.body, "");
    assert_eq!(displaced.attempt_id.as_deref(), Some("previous-lease"));
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.steps[0].failure_sig, None);
    assert_eq!(goal.steps[1].failure_sig.as_deref(), Some(""));
    assert_eq!(run.queue.all().unwrap().len(), 2);
}

#[test]
fn correction_before_queued_final_replaces_its_own_step() {
    let run = GoalRun::new();
    let first = run.consumed_prerequisite();
    let revised = run
        .handle
        .revise_work(&run.router, &first.work_id, NEXT, "revision")
        .unwrap();
    let last = run.send("last", LAST, Some(&first.work_id), true).unwrap();
    run.schedule();
    let goal = run.goal();
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.steps.len(), 2);
    assert_eq!(
        goal.steps[0].revision_receipt_id.as_ref(),
        Some(&revised.receipt_id)
    );
    assert_eq!(goal.steps[0].task_version, Some(2));
    assert_eq!(goal.steps[0].failure_sig, None);
    assert_eq!(goal.steps[1].receipt_id.as_ref(), Some(&last.receipt_id));
    assert_eq!(goal.steps[1].revision_receipt_id, None);
    assert_eq!(goal.continued_through_receipt_id, None);
    run.settle_receipt(&revised);
    run.complete(&last);
    run.schedule();
    assert_eq!(run.goal().phase, GoalPhase::Done);
    assert_eq!(run.queue.all().unwrap().len(), 3);
}

#[test]
fn consecutive_same_worker_success_survives_reopen() {
    let run = GoalRun::new();
    let first = run.send("first", FIRST, None, false).unwrap();
    run.complete(&first);
    // No scheduler pass between the two commits. The second result can
    // replace the first in the router's (origin, worker) chat slot.
    let last = run.send("last", LAST, Some(&first.work_id), true).unwrap();
    assert_eq!(first.work_id, last.work_id);
    assert_ne!(first.receipt_id, last.receipt_id);
    let pending = run.goal();
    assert_eq!(pending.phase, GoalPhase::Active);
    assert_eq!(pending.steps.len(), 2);
    assert_eq!(pending.steps[1].receipt_id.as_ref(), Some(&last.receipt_id));
    assert_eq!(pending.steps[1].failure_sig, None);
    assert_eq!(
        run.handle.receipt_state(&last.receipt_id),
        Some(ReceiptState::Queued)
    );
    run.complete(&last);
    run.schedule();
    let settled = run.goal();
    assert_eq!(settled.phase, GoalPhase::Done);
    assert_eq!(
        settled.steps[0].receipt_id.as_ref(),
        Some(&first.receipt_id)
    );
    assert_eq!(settled.steps[0].failure_sig.as_deref(), Some(""));
    assert_eq!(settled.steps[1].failure_sig.as_deref(), Some(""));
    assert_eq!(settled.continuations_used, 1);
    assert_eq!(settled.continued_through_receipt_id, None);
    let config = run.handle.current_config();
    let run = run.restart(config);
    run.schedule();
    assert_eq!(run.goal(), settled);
    assert_eq!(run.queue.all().unwrap().len(), 2);
}
