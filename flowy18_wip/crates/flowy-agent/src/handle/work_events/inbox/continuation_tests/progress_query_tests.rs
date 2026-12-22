//! Permanent #807 baseline regressions locking one primary Router root, one
//! real Project workspace scope, target version, evidence, and continuation
//! budget across natural wakeups and explicit `schedule_goal_continuation`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, ContentBlock, GOAL_CONTINUATION_BUDGET,
    GoalPhase, MessageSource, OpenGoal, SessionIndex, SessionOrigin,
    SessionRecord, SubmissionOutcome,
};
use serde_json::json;

use crate::handle::router::space_state::canonical_context_scope_key;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, ScratchDir, is_router_req,
    temp_dir, wait_until,
};
use crate::handle::work_events::goal_continuation::schedule_goal_continuation;
use crate::handle::work_events::worker_goal_needs_wake;
use crate::handle::{AgentHandle, AgentWorkspace, ChildWorkState, lock};

const PROJECT_ID: &str = "proj-807-alpha";
const ORIGIN_SUB: u128 = 94_001;
const FOLLOWUP_SUB: u128 = 94_002;
const REQUEST: &str = "先核对华东名单，再汇总华东和华南两地人数。";
const FIRST_STEP: &str = "核对华东名单并确认人数";
const FINAL_STEP: &str = "结合华东结果汇总华东与华南两地总人数";
const FIRST_EVIDENCE: &str = "华东名单核对完成，共计 7 人。";
const FINAL_EVIDENCE: &str = "华东 7 人，华南 10 人，两地合计 17 人。";
const FREE_TEXT_QUERY: &str = "只查进度，不修改计划";
const MIXED_STOP_QUERY: &str = "先别发，顺便查一下现在做到哪一步了";
const STOP_INSTRUCTION: &str = "先暂停，等我确认。";
const LIMIT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WakeMode {
    Natural,
    Explicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FollowupCase {
    None,
    UnconfirmedQueryTool,
    UnconfirmedQueryText,
    MixedStopWithTool,
    StopInstruction,
}

impl FollowupCase {
    const fn prompt(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::UnconfirmedQueryTool | Self::UnconfirmedQueryText => {
                Some(FREE_TEXT_QUERY)
            }
            Self::MixedStopWithTool => Some(MIXED_STOP_QUERY),
            Self::StopInstruction => Some(STOP_INSTRUCTION),
        }
    }

    const fn uses_status_tool(self) -> bool {
        matches!(self, Self::UnconfirmedQueryTool | Self::MixedStopWithTool)
    }
}

fn submission_id(id: u128) -> String {
    format!("submission-{id:032x}")
}

fn project_scope_key(origin: &SessionOrigin, root: Option<&Path>) -> String {
    canonical_context_scope_key(origin, root)
        .expect("confirmed project scope key")
}

fn is_status_tool_source(source: &MessageSource) -> bool {
    matches!(
        source,
        MessageSource::Tool { tool } if tool == "query_work_status"
    )
}

struct ReleaseOnDrop(Arc<PromptGate>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release_all();
    }
}

fn build_server(
    gate: Arc<PromptGate>,
    worker_slot: Arc<OnceLock<String>>,
    followup: FollowupCase,
) -> RouterMockServer {
    RouterMockServer::start(
        gate,
        Arc::new(move |req, barrier| {
            let prompt = req.last_user.as_str();
            if !is_router_req(req) {
                return match prompt {
                    FIRST_STEP => {
                        barrier.enter_and_wait("step-1");
                        MockReply::Text(FIRST_EVIDENCE.to_owned())
                    }
                    FINAL_STEP => MockReply::Text(FINAL_EVIDENCE.to_owned()),
                    other => {
                        MockReply::Text(format!("unexpected worker: {other}"))
                    }
                };
            }
            if prompt == REQUEST {
                if req.last_tool_result.is_some() {
                    return MockReply::Text(
                        "已派发第一步，正在核对。".to_owned(),
                    );
                }
                return MockReply::ToolCalls(vec![(
                    "call-step-1".to_owned(),
                    "dispatch_work".to_owned(),
                    json!({
                        "brief": FIRST_STEP,
                        "request_id": "step-1",
                        "completes_request": false,
                    }),
                )]);
            }
            if followup.prompt() == Some(prompt) {
                if followup.uses_status_tool() && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-status".to_owned(),
                        "query_work_status".to_owned(),
                        json!({}),
                    )]);
                }
                return MockReply::Text(
                    "当前第一步处理状态已回复。".to_owned(),
                );
            }
            if prompt.starts_with("[WorkEventBatch]") {
                return MockReply::Text(FINAL_EVIDENCE.to_owned());
            }
            if prompt.starts_with("[GoalContinuation]") {
                if req.last_tool_result.is_some() {
                    return MockReply::Text("已继续安排最终汇总。".to_owned());
                }
                let mut args = json!({
                    "brief": FINAL_STEP,
                    "request_id": "step-2",
                    "completes_request": true,
                });
                if let Some(target) = worker_slot.get() {
                    args["target_work_id"] = json!(target);
                }
                return MockReply::ToolCalls(vec![(
                    "call-step-2".to_owned(),
                    "dispatch_work".to_owned(),
                    args,
                )]);
            }
            MockReply::Text(format!("unexpected router: {prompt}"))
        }),
    )
}

struct SameSpaceGoalRun {
    handle: AgentHandle,
    router: String,
    workspace: AgentWorkspace,
    expected_scope: String,
    gate: Arc<PromptGate>,
    server: RouterMockServer,
    worker_slot: Arc<OnceLock<String>>,
    root: ScratchDir,
}

impl SameSpaceGoalRun {
    fn start(tag: &str, wake: WakeMode, followup: FollowupCase) -> Self {
        let root = temp_dir(tag);
        let store_dir = root.join("store");
        let workspace_dir = root.join("project-alpha");
        flowy_core::fs::create_dir_all(&store_dir).unwrap();
        flowy_core::fs::create_dir_all(&workspace_dir).unwrap();
        let workspace = AgentWorkspace {
            project_id: PROJECT_ID.to_owned(),
            root: workspace_dir,
        };
        let expected_scope = project_scope_key(
            &SessionOrigin::Project {
                project_id: Some(PROJECT_ID.to_owned()),
            },
            Some(&workspace.root),
        );
        assert!(expected_scope.starts_with("project:v1:"));
        let gate = PromptGate::new();
        let worker_slot = Arc::new(OnceLock::new());
        let server =
            build_server(Arc::clone(&gate), Arc::clone(&worker_slot), followup);
        let handle = AgentHandle::with_config(store_dir, server.config());
        handle.set_autonomous_drain(wake == WakeMode::Natural);
        let router = handle.ensure_primary_router_session().unwrap();
        handle.select_session(&router).unwrap();
        Self {
            handle,
            router,
            workspace,
            expected_scope,
            gate,
            server,
            worker_slot,
            root,
        }
    }

    fn store_dir(&self) -> PathBuf {
        self.root.join("store")
    }

    fn record(&self) -> SessionRecord {
        let engine = lock(&self.handle.inner.engine).clone().unwrap();
        engine.session(&self.router).unwrap()
    }

    fn disk_record(&self) -> SessionRecord {
        SessionIndex::load(&self.store_dir())
            .unwrap()
            .sessions
            .into_iter()
            .find(|record| record.id == self.router)
            .unwrap()
    }

    fn worker_record(&self, worker_id: &str) -> SessionRecord {
        let engine = lock(&self.handle.inner.engine).clone().unwrap();
        engine.session(worker_id).unwrap()
    }

    fn goal(&self) -> OpenGoal {
        let record = self.record();
        assert_eq!(record.open_goals.len(), 1);
        record.open_goals[0].clone()
    }

    fn has_outcome(&self, sub_id: &str) -> bool {
        self.record().submission_outcomes.contains_key(sub_id)
    }

    fn router_idle(&self) -> bool {
        !self.handle.session_status(&self.router).is_busy()
            && !self.handle.inner.is_session_busy_or_active(&self.router)
    }

    fn receipts(&self) -> Vec<AcceptedMessage> {
        AcceptanceQueue::new(self.store_dir())
            .all()
            .unwrap()
            .into_iter()
            .filter(|receipt| {
                receipt.router_session_id.as_deref()
                    == Some(self.router.as_str())
            })
            .collect()
    }

    fn submit_in_same_space(&self, id: u128, text: &str) {
        let generation = self.handle.context_generation();
        let sid = self
            .handle
            .submit_primary_router_chat_if_active(
                id,
                text,
                Some(&self.router),
                generation,
                Some(self.workspace.clone()),
            )
            .unwrap();
        assert_eq!(sid, self.router);
    }

    fn assert_same_space_binding(&self, sub_id: &str, worker_id: &str) {
        let record = self.record();
        let turn_scope = record
            .submission_scopes
            .get(sub_id)
            .expect("durable submission scope");
        let recorded_key = project_scope_key(
            &turn_scope.origin,
            turn_scope.workspace.as_ref().map(|ws| ws.root.as_path()),
        );
        assert_eq!(recorded_key, self.expected_scope);
        let user_msg = record
            .messages
            .iter()
            .find(|msg| msg.id == sub_id)
            .expect("persisted user message");
        let turn_id = user_msg.turn_id.as_deref().expect("user turn_id");
        assert_eq!(
            record.turn_context_scopes.get(turn_id).map(String::as_str),
            Some(self.expected_scope.as_str())
        );
        let worker = self.worker_record(worker_id);
        let worker_key = project_scope_key(
            &worker.origin,
            worker.workspace.as_ref().map(|ws| ws.root.as_path()),
        );
        assert_eq!(worker_key, self.expected_scope);
    }

    fn assert_followup_trace(
        &self,
        sub_id: &str,
        worker_id: &str,
        expect_tool: bool,
    ) {
        let record = self.record();
        assert_eq!(
            record.submission_outcomes.get(sub_id),
            Some(&SubmissionOutcome::Completed)
        );
        let user_msg = record
            .messages
            .iter()
            .find(|msg| msg.id == sub_id)
            .expect("persisted followup message");
        let turn_id = user_msg.turn_id.as_deref().expect("followup turn_id");
        let mut tool_calls = Vec::new();
        let mut status_results = Vec::new();
        for msg in &record.messages {
            if msg.turn_id.as_deref() != Some(turn_id) {
                continue;
            }
            for block in &msg.content {
                match block {
                    ContentBlock::ToolCall { name, .. } => {
                        tool_calls.push(name.as_str());
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => {
                        if is_status_tool_source(&msg.source) {
                            assert_eq!(*is_error, Some(false));
                            let body: String = content
                                .iter()
                                .filter_map(ContentBlock::as_text)
                                .collect();
                            status_results.push(body);
                        }
                    }
                    _ => {}
                }
            }
        }
        if expect_tool {
            assert_eq!(tool_calls, ["query_work_status"]);
            assert_eq!(status_results.len(), 1);
            let body = &status_results[0];
            assert!(
                body.contains(worker_id),
                "status tool must observe {worker_id}: {body:?}"
            );
        } else {
            assert!(tool_calls.is_empty(), "unexpected tools: {tool_calls:?}");
            assert!(status_results.is_empty());
        }
        assert!(record.pending_cards.is_empty());
    }

    fn inbox_settled(&self) -> bool {
        let inboxes = lock(&self.handle.inner.state.router_inboxes);
        inboxes.get(&self.router).is_none_or(|inbox| {
            !inbox.flush_scheduled
                && !inbox.announcement_in_flight
                && inbox.events.is_empty()
                && inbox.in_flight.is_empty()
        })
    }

    fn inbox_flush_scheduled(&self) -> bool {
        lock(&self.handle.inner.state.router_inboxes)
            .get(&self.router)
            .is_some_and(|inbox| inbox.flush_scheduled)
    }

    fn wait_all_settled(&self, msg: &str) {
        wait_until(
            LIMIT,
            || {
                !self.handle.has_busy_session()
                    && !self.handle.has_active_claim()
                    && self.router_idle()
                    && self.inbox_settled()
            },
            msg,
        );
    }

    fn continuation_prompts(&self) -> Vec<String> {
        self.server
            .recorded()
            .into_iter()
            .filter(|req| {
                is_router_req(req)
                    && req.last_user.starts_with("[GoalContinuation]")
                    && req.last_tool_result.is_none()
            })
            .map(|req| req.last_user)
            .collect()
    }

    fn worker_prompts(&self) -> Vec<String> {
        self.server
            .recorded()
            .into_iter()
            .filter(|req| !is_router_req(req))
            .map(|req| req.last_user)
            .collect()
    }

    fn claim_and_complete(
        &self,
        expected_receipt: &str,
        gate_key: Option<&str>,
        wait_inbox: bool,
    ) {
        let run = self.handle.run_accepted_once().unwrap().unwrap();
        assert_eq!(run.receipt_id, expected_receipt);
        if let Some(key) = gate_key {
            self.gate.wait_for_key(key, LIMIT);
            self.gate.release(key);
        }
        wait_until(
            LIMIT,
            || !self.handle.has_busy_session(),
            "claimed worker finished",
        );
        assert!(!self.handle.finish_accepted(true).unwrap());
        if wait_inbox {
            self.wait_all_settled("claimed receipt settled");
        } else {
            wait_until(
                LIMIT,
                || {
                    !self.handle.has_busy_session()
                        && !self.handle.has_active_claim()
                        && self.router_idle()
                        && !self.inbox_flush_scheduled()
                },
                "claimed final receipt settled before batch drain",
            );
        }
    }

    fn reopen(self, autonomous_drain: bool) -> Self {
        let store_dir = self.store_dir();
        drop(self.handle);
        let handle = AgentHandle::with_config(store_dir, self.server.config());
        handle.select_session(&self.router).unwrap();
        handle.set_autonomous_drain(autonomous_drain);
        Self { handle, ..self }
    }
}

fn run_followup_turn(
    run: &SameSpaceGoalRun,
    worker_id: &str,
    followup: FollowupCase,
) {
    let Some(prompt) = followup.prompt() else {
        return;
    };
    let followup_id = submission_id(FOLLOWUP_SUB);
    run.submit_in_same_space(FOLLOWUP_SUB, prompt);
    wait_until(
        LIMIT,
        || run.router_idle() && run.has_outcome(&followup_id),
        "follow-up turn settled",
    );
    wait_until(
        LIMIT,
        || run.inbox_settled(),
        "follow-up inbox flush settled cleanly",
    );
    run.assert_same_space_binding(&followup_id, worker_id);
    run.assert_followup_trace(
        &followup_id,
        worker_id,
        followup.uses_status_tool(),
    );
    let mid_goal = run.goal();
    assert_eq!(mid_goal.phase, GoalPhase::Active);
    assert_eq!(mid_goal.budget, GOAL_CONTINUATION_BUDGET);
    assert_eq!(mid_goal.continuations_used, 0);
    assert_eq!(mid_goal.steps.len(), 1);
    assert_eq!(mid_goal.steps[0].task_version, Some(1));
}

fn drive_goal_to_settlement(
    run: &SameSpaceGoalRun,
    wake: WakeMode,
    followup: FollowupCase,
    first_receipt: &str,
) {
    match (wake, followup) {
        (WakeMode::Natural, FollowupCase::None) => {
            run.gate.release("step-1");
            wait_until(
                LIMIT,
                || {
                    !run.handle.has_busy_session()
                        && !run.handle.has_active_claim()
                        && run.inbox_settled()
                        && run.goal().phase == GoalPhase::Done
                },
                "natural wakeup continued and finished the goal",
            );
        }
        (WakeMode::Explicit, FollowupCase::None) => {
            schedule_goal_continuation(&run.handle.inner, &run.router);
            wait_until(
                LIMIT,
                || {
                    !run.handle.has_busy_session()
                        && run.router_idle()
                        && run.handle.pending_acceptances().len() == 1
                },
                "explicit schedule dispatched the final step",
            );
            let pending_final = run.goal();
            assert_eq!(pending_final.phase, GoalPhase::Active);
            assert_eq!(pending_final.steps.len(), 2);
            assert!(pending_final.steps[1].completes_request);
            assert_eq!(pending_final.continuations_used, 1);
            assert_eq!(
                pending_final.continued_through_receipt_id.as_deref(),
                Some(first_receipt)
            );
            let second_receipt =
                pending_final.steps[1].receipt_id.clone().unwrap();
            run.claim_and_complete(&second_receipt, None, false);
            // The second same-origin result queues an optional `[WorkEventBatch]`
            // synthesis event. Drain that final batch so `goal_continuation` sees
            // an empty inbox and marks the completed goal `Done`.
            run.handle.set_autonomous_drain(true);
            wait_until(
                LIMIT,
                || {
                    !run.handle.has_busy_session()
                        && !run.handle.has_active_claim()
                        && run.router_idle()
                        && run.inbox_settled()
                        && run.goal().phase == GoalPhase::Done
                },
                "explicit final step settled",
            );
            run.handle.set_autonomous_drain(false);
        }
        (WakeMode::Natural, _) => {
            run.gate.release("step-1");
            wait_until(
                LIMIT,
                || {
                    !run.handle.has_busy_session()
                        && !run.handle.has_active_claim()
                        && run.inbox_settled()
                        && run.goal().phase == GoalPhase::Blocked
                },
                "natural wakeup conservatively blocked the goal",
            );
        }
        (WakeMode::Explicit, _) => {
            schedule_goal_continuation(&run.handle.inner, &run.router);
            run.wait_all_settled("explicit schedule conservatively blocked");
        }
    }
}

fn assert_settled_goal_state(
    run: &SameSpaceGoalRun,
    worker_id: &str,
    followup: FollowupCase,
    first_receipt: &str,
) -> OpenGoal {
    let settled_goal = run.goal();
    assert_eq!(
        run.disk_record().open_goals.as_slice(),
        std::slice::from_ref(&settled_goal)
    );
    let continuations = run.continuation_prompts();
    if followup == FollowupCase::None {
        assert_eq!(settled_goal.phase, GoalPhase::Done);
        assert_eq!(settled_goal.budget, GOAL_CONTINUATION_BUDGET);
        assert_eq!(settled_goal.continuations_used, 1);
        assert_eq!(settled_goal.steps.len(), 2);
        assert_eq!(settled_goal.steps[0].task_version, Some(1));
        assert_eq!(settled_goal.steps[0].failure_sig.as_deref(), Some(""));
        assert_eq!(settled_goal.steps[1].task_version, Some(2));
        assert_eq!(settled_goal.steps[1].failure_sig.as_deref(), Some(""));
        assert_eq!(
            settled_goal.continued_through_receipt_id.as_deref(),
            Some(first_receipt)
        );
        assert_eq!(continuations.len(), 1);
        assert!(continuations[0].contains(REQUEST));
        assert!(continuations[0].contains(FIRST_EVIDENCE));
        assert_eq!(run.worker_prompts(), [FIRST_STEP, FINAL_STEP]);
        assert_eq!(run.receipts().len(), 2);
        assert!(run.record().question_results.iter().any(|res| {
            res.contract_revision == 2
                && res.body == FINAL_EVIDENCE
                && !res.is_error
        }));
        assert_eq!(
            run.handle.child_works(&run.router)[0].state,
            ChildWorkState::Completed
        );
    } else {
        assert_eq!(settled_goal.phase, GoalPhase::Blocked);
        assert_eq!(settled_goal.budget, GOAL_CONTINUATION_BUDGET);
        assert_eq!(settled_goal.continuations_used, 0);
        assert_eq!(settled_goal.steps.len(), 1);
        assert_eq!(settled_goal.steps[0].task_version, Some(1));
        assert_eq!(settled_goal.steps[0].failure_sig.as_deref(), Some(""));
        assert_eq!(settled_goal.continued_through_receipt_id, None);
        assert!(continuations.is_empty());
        assert_eq!(run.worker_prompts(), [FIRST_STEP]);
        assert_eq!(run.receipts().len(), 1);
        assert!(run.record().question_results.iter().any(|res| {
            res.receipt_id.as_deref() == Some(first_receipt)
                && res.contract_revision == 1
                && res.body == FIRST_EVIDENCE
                && !res.is_error
        }));
        assert!(run.worker_record(worker_id).revision_ledger.is_empty());
    }
    settled_goal
}

fn start_goal(
    tag: &str,
    wake: WakeMode,
    followup: FollowupCase,
    root_only: bool,
) -> (SameSpaceGoalRun, ReleaseOnDrop, String, String) {
    let run = SameSpaceGoalRun::start(tag, wake, followup);
    begin_goal(run, wake, root_only)
}

fn begin_goal(
    mut run: SameSpaceGoalRun,
    wake: WakeMode,
    root_only: bool,
) -> (SameSpaceGoalRun, ReleaseOnDrop, String, String) {
    if root_only {
        run.workspace = AgentWorkspace::for_root(run.workspace.root);
        run.expected_scope = project_scope_key(
            &SessionOrigin::Project { project_id: None },
            Some(&run.workspace.root),
        );
    }
    let release = ReleaseOnDrop(Arc::clone(&run.gate));
    let origin = submission_id(ORIGIN_SUB);

    run.submit_in_same_space(ORIGIN_SUB, REQUEST);
    if wake == WakeMode::Natural {
        run.gate.wait_for_key("step-1", LIMIT);
    }
    wait_until(
        LIMIT,
        || run.router_idle() && run.inbox_settled(),
        "initial dispatch settled",
    );

    let children = run.handle.child_works(&run.router);
    assert_eq!(children.len(), 1);
    let worker_id = children.into_iter().next().unwrap().work_id;
    run.worker_slot.set(worker_id.clone()).unwrap();
    run.assert_same_space_binding(&origin, &worker_id);

    let initial_goal = run.goal();
    assert_eq!(initial_goal.origin_message_id, origin);
    assert_eq!(initial_goal.phase, GoalPhase::Active);
    assert_eq!(initial_goal.budget, GOAL_CONTINUATION_BUDGET);
    assert_eq!(initial_goal.continuations_used, 0);
    assert_eq!(initial_goal.steps.len(), 1);
    assert!(!initial_goal.steps[0].completes_request);
    assert_eq!(initial_goal.steps[0].task_version, Some(1));
    assert_eq!(initial_goal.steps[0].failure_sig, None);
    let first_receipt = initial_goal.steps[0].receipt_id.clone().unwrap();

    if wake == WakeMode::Explicit {
        run.claim_and_complete(&first_receipt, Some("step-1"), true);
        let after_step_one = run.record();
        assert_eq!(after_step_one.open_goals[0].phase, GoalPhase::Active);
        assert_eq!(after_step_one.open_goals[0].continuations_used, 0);
        assert!(run.continuation_prompts().is_empty());
        assert!(after_step_one.question_results.iter().any(|res| {
            res.receipt_id.as_deref() == Some(first_receipt.as_str())
                && res.contract_revision == 1
                && res.body == FIRST_EVIDENCE
                && !res.is_error
                && res.missing_items.is_empty()
        }));
        let engine = lock(&run.handle.inner.engine).clone().unwrap();
        assert!(worker_goal_needs_wake(&engine, &run.router, &worker_id));
    }

    (run, release, worker_id, first_receipt)
}

fn run_same_space_case(tag: &str, wake: WakeMode, followup: FollowupCase) {
    let (run, _release, worker_id, first_receipt) =
        start_goal(tag, wake, followup, false);
    run_followup_turn(&run, &worker_id, followup);
    if followup != FollowupCase::None {
        run.handle
            .set_workspace_for_new_sessions(Some(run.workspace.clone()));
        let (notice, wakeup) = run.handle.goal_progress(Some(&run.workspace));
        assert_eq!(notice, "notice.goal_check");
        assert!(wakeup.is_none());
    }
    drive_goal_to_settlement(&run, wake, followup, &first_receipt);
    let settled_goal =
        assert_settled_goal_state(&run, &worker_id, followup, &first_receipt);

    if followup != FollowupCase::None {
        assert!(run.handle.chat_history().rows.iter().any(|line| {
            matches!(line, crate::handle::ChatLine::Status { text }
                if text == "notice.goal_check")
        }));
    }
    let expected_continuations = usize::from(followup == FollowupCase::None);
    let expected_receipts = 1 + expected_continuations;
    let reopened = run.reopen(wake == WakeMode::Natural);
    schedule_goal_continuation(&reopened.handle.inner, &reopened.router);
    reopened.wait_all_settled("reopened schedule is idempotent");
    assert_eq!(reopened.goal(), settled_goal);
    assert_eq!(
        reopened.continuation_prompts().len(),
        expected_continuations
    );
    assert_eq!(reopened.receipts().len(), expected_receipts);
    let engine = lock(&reopened.handle.inner.engine).clone().unwrap();
    assert!(!worker_goal_needs_wake(
        &engine,
        &reopened.router,
        &worker_id
    ));
}

#[test]
fn repeated_local_queries_do_not_consume_or_duplicate_continuations() {
    for wake in [WakeMode::Natural, WakeMode::Explicit] {
        let (run, _release, worker, first) =
            start_goal("807-local", wake, FollowupCase::None, true);
        let run = if wake == WakeMode::Explicit {
            run.reopen(false)
        } else {
            run
        };
        run.handle
            .set_workspace_for_new_sessions(Some(run.workspace.clone()));
        let before = run.goal();
        let turns = run.record().messages.len();
        let (notice, wakeup) = run.handle.goal_progress(Some(&run.workspace));
        assert_eq!(notice, "notice.goal_active");
        let (_, duplicate) = run.handle.goal_progress(Some(&run.workspace));
        assert_eq!(run.record().messages.len(), turns);
        assert_eq!(run.goal(), before);
        wakeup.unwrap()();
        duplicate.unwrap()();
        if wake == WakeMode::Explicit {
            wait_until(
                LIMIT,
                || {
                    run.router_idle()
                        && run.handle.pending_acceptances().len() == 1
                },
                "query alone recovers a missed wake after restart",
            );
        }
        drive_goal_to_settlement(&run, wake, FollowupCase::None, &first);
        let done = assert_settled_goal_state(
            &run,
            &worker,
            FollowupCase::None,
            &first,
        );
        let (notice, wakeup) = run.handle.goal_progress(Some(&run.workspace));
        assert_eq!(notice, "notice.goal_done");
        assert!(wakeup.is_none());
        assert_eq!(run.goal(), done);
        run.submit_in_same_space(FOLLOWUP_SUB, "谢谢");
        wait_until(
            LIMIT,
            || {
                run.router_idle()
                    && run.has_outcome(&submission_id(FOLLOWUP_SUB))
            },
            "acknowledgment settled",
        );
        let (notice, wakeup) = run.handle.goal_progress(Some(&run.workspace));
        assert_eq!(notice, "notice.goal_done");
        assert!(wakeup.is_none());
        assert_eq!(run.goal(), done);
    }
}

#[test]
fn local_query_respects_scope_revocation_fold_and_budget() {
    for case in [
        "switch",
        "revoked",
        "fold",
        "deferred",
        "permission",
        "budget",
    ] {
        let (run, _release, _, _) =
            start_goal(case, WakeMode::Explicit, FollowupCase::None, false);
        run.handle
            .set_workspace_for_new_sessions(Some(run.workspace.clone()));
        let (_, wakeup) = run.handle.goal_progress(Some(&run.workspace));
        match case {
            "switch" => {
                run.handle.set_workspace_for_new_sessions(None);
                assert_eq!(
                    run.handle.goal_progress(None).0,
                    "notice.goal_none"
                );
            }
            "revoked" => {
                std::fs::rename(&run.workspace.root, run.root.join("moved"))
                    .unwrap();
                assert_eq!(
                    run.handle.goal_progress(Some(&run.workspace)).0,
                    "notice.goal_check"
                );
            }
            "permission" => {
                run.handle
                    .set_session_permission_mode(
                        &run.router,
                        flowy_agent_core::PermissionMode::Auto,
                    )
                    .unwrap();
            }
            "deferred" => {
                run.handle
                    .accept_deferred_router(&run.router, STOP_INSTRUCTION)
                    .unwrap();
                let (notice, retry) =
                    run.handle.goal_progress(Some(&run.workspace));
                assert_eq!(notice, "notice.goal_check");
                assert!(retry.is_none());
            }
            "fold" => {
                run.handle.request_fold_section(&run.router).unwrap();
                assert_eq!(
                    run.handle.goal_progress(Some(&run.workspace)).0,
                    "notice.goal_check"
                );
            }
            _ => {
                let engine = lock(&run.handle.inner.engine).clone().unwrap();
                engine
                    .update_open_goals(&run.router, |rec| {
                        rec.open_goals[0].budget = 0;
                        true
                    })
                    .unwrap();
                let (notice, retry) =
                    run.handle.goal_progress(Some(&run.workspace));
                assert_eq!(notice, "notice.goal_check");
                retry.unwrap()();
            }
        }
        wakeup.unwrap()();
        run.wait_all_settled("stale wake cannot authorize new work");
        assert!(run.continuation_prompts().is_empty(), "{case}");
        assert_eq!(run.goal().continuations_used, 0, "{case}");
        assert_eq!(run.receipts().len(), 1, "{case}");
    }
}

#[test]
fn fresh_query_on_project_router_respects_changed_draft() {
    let mut run = SameSpaceGoalRun::start(
        "807-project",
        WakeMode::Explicit,
        FollowupCase::None,
    );
    run.router = run
        .handle
        .create_router_project_session(run.workspace.clone())
        .unwrap();
    run.handle.select_session(&run.router).unwrap();
    let (run, _release, _, _) = begin_goal(run, WakeMode::Explicit, false);
    let (notice, wakeup) = run.handle.goal_progress(Some(&run.workspace));
    assert_eq!(notice, "notice.goal_active");
    let other = run.root.join("project-beta");
    flowy_core::fs::create_dir_all(&other).unwrap();
    let other = AgentWorkspace::for_root(other);
    run.handle
        .set_workspace_for_new_sessions(Some(other.clone()));
    let (notice, retry) = run.handle.goal_progress(Some(&other));
    assert_eq!(notice, "notice.goal_none");
    assert!(retry.is_none());
    wakeup.unwrap()();
    assert!(run.continuation_prompts().is_empty());
    assert_eq!(run.goal().continuations_used, 0);
}

#[test]
fn historic_dead_prompt_cannot_preempt_a_new_goal() {
    let run = SameSpaceGoalRun::start(
        "807-dead",
        WakeMode::Explicit,
        FollowupCase::None,
    );
    let queue = AcceptanceQueue::new(run.store_dir());
    let old = queue
        .accept_strict(&run.router, STOP_INSTRUCTION, None, 1)
        .unwrap();
    queue.take(&old.id, "old-attempt", 2, 100).unwrap().unwrap();
    assert!(queue.give_up(&old.id, "old-attempt", 3).unwrap());
    let (run, _release, worker, first) =
        begin_goal(run, WakeMode::Explicit, false);
    run.handle
        .set_workspace_for_new_sessions(Some(run.workspace.clone()));
    let (notice, wakeup) = run.handle.goal_progress(Some(&run.workspace));
    assert_eq!(notice, "notice.goal_active");
    wakeup.unwrap()();
    drive_goal_to_settlement(
        &run,
        WakeMode::Explicit,
        FollowupCase::None,
        &first,
    );
    assert_settled_goal_state(&run, &worker, FollowupCase::None, &first);
}

#[test]
fn no_interjection_continues_once_under_natural_wake() {
    run_same_space_case("807-nat-none", WakeMode::Natural, FollowupCase::None);
}

#[test]
fn no_interjection_continues_once_under_explicit_schedule() {
    run_same_space_case("807-exp-none", WakeMode::Explicit, FollowupCase::None);
}

#[test]
fn unconfirmed_free_text_progress_query_blocks_under_natural_wake() {
    for (tag, case) in [
        ("807-nat-query-tool", FollowupCase::UnconfirmedQueryTool),
        ("807-nat-query-text", FollowupCase::UnconfirmedQueryText),
    ] {
        run_same_space_case(tag, WakeMode::Natural, case);
    }
}

#[test]
fn unconfirmed_free_text_progress_query_blocks_under_explicit_schedule() {
    for (tag, case) in [
        ("807-exp-query-tool", FollowupCase::UnconfirmedQueryTool),
        ("807-exp-query-text", FollowupCase::UnconfirmedQueryText),
    ] {
        run_same_space_case(tag, WakeMode::Explicit, case);
    }
}

#[test]
fn stop_and_mixed_stop_query_block_under_natural_wake() {
    for (tag, case) in [
        ("807-nat-stop", FollowupCase::StopInstruction),
        ("807-nat-mixed-stop", FollowupCase::MixedStopWithTool),
    ] {
        run_same_space_case(tag, WakeMode::Natural, case);
    }
}

#[test]
fn stop_and_mixed_stop_query_block_under_explicit_schedule() {
    for (tag, case) in [
        ("807-exp-stop", FollowupCase::StopInstruction),
        ("807-exp-mixed-stop", FollowupCase::MixedStopWithTool),
    ] {
        run_same_space_case(tag, WakeMode::Explicit, case);
    }
}
