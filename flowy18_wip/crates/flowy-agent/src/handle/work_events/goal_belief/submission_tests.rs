//! Submission proof on real Router dispatches and journal claims. Only the
//! persisted model/tool messages and terminal outcomes are supplied here.
use std::sync::Arc;

use flowy_agent_core::{
    AcceptanceQueue, ContentBlock, Engine, Message, MessageSource,
    RequiredDeliverable, Role, SessionRecord, SubmissionOutcome, TurnState,
};

use super::super::{
    CommitResultInput, commit_worker_question_result,
    result_settlement::worker_failure_evidence, worker_failure_error_key,
};
use super::capability_goal_met;
use crate::handle::{
    AgentHandle, lock, now_ms, observer, router::DispatchWorkRequest,
};

const ORIGIN: &str = "submission-00000000000000000000000000000004";
const GOAL: &str = "segment_save";

fn user(id: &str, text: &str) -> Message {
    Message {
        id: id.into(),
        role: Role::User,
        content: vec![ContentBlock::text(text)],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: Some(format!("turn-{id}")),
        submission: None,
    }
}

pub(super) fn trace(
    sub: &str,
    id: &str,
    name: &str,
    episode: &str,
    ok: bool,
) -> [Message; 2] {
    let mut call = user(sub, "");
    call.id = format!("{id}-call");
    call.role = Role::Assistant;
    call.source = MessageSource::Model {
        provider: "offline".into(),
        model: "fixture".into(),
    };
    call.content = vec![ContentBlock::ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: serde_json::json!({"episode": episode}).to_string(),
    }];
    let mut answer = user(sub, "");
    answer.id = format!("{id}-result");
    answer.source = MessageSource::Tool { tool: name.into() };
    answer.content = vec![ContentBlock::ToolResult {
        tool_call_id: id.into(),
        content: vec![ContentBlock::text(if ok { "saved" } else { "failed" })],
        is_error: Some(!ok),
        artifact: None,
    }];
    [call, answer]
}

pub(super) struct Fixture {
    handle: AgentHandle,
    engine: Arc<Engine>,
    router: String,
    worker: String,
    pub(super) sub: String,
    receipt: String,
    goal: &'static str,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new(episode: &str) -> Self {
        Self::for_goal(episode, GOAL)
    }

    pub(super) fn for_goal(episode: &str, goal: &'static str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let handle = AgentHandle::with_config(
            root.path().into(),
            crate::LlmConfig {
                api_key: None,
                ..Default::default()
            },
        );
        handle.set_autonomous_drain(false);
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let router = handle.create_router_session().unwrap();
        engine
            .append_message(
                &router,
                user(ORIGIN, "Save segment A, then segment B."),
            )
            .unwrap();
        let mut fixture = Self {
            handle,
            engine,
            router,
            root,
            worker: String::new(),
            sub: String::new(),
            receipt: String::new(),
            goal,
        };
        fixture.dispatch(episode, 1);
        fixture
    }

    fn dispatch(&mut self, episode: &str, revision: u32) {
        let brief = format!("Save segment {episode}");
        let target = (!self.worker.is_empty()).then(|| self.worker.clone());
        let sent = self
            .handle
            .inner
            .dispatch_work_from_router(
                &self.router,
                DispatchWorkRequest {
                    brief: brief.clone(),
                    request_id: Some(format!("save-{episode}")),
                    caller_submission_id: Some(ORIGIN.into()),
                    target_work_id: target.clone(),
                    goal_capability: Some(self.goal.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        if let Some(previous) = target {
            assert_eq!(sent.work_id, previous);
        }
        self.worker = sent.work_id;
        self.receipt = sent.receipt_id;
        self.sub = format!("submission-{:032x}", 100 + revision);
        let attempt = format!("try-{episode}");
        let queue = AcceptanceQueue::new(self.root.path());
        let claim = queue
            .take(&self.receipt, &attempt, now_ms(), 60_000)
            .unwrap()
            .unwrap();
        assert_eq!(claim.origin_message_id.as_deref(), Some(ORIGIN));
        assert!(
            queue
                .bind(
                    &self.receipt,
                    &attempt,
                    &self.worker,
                    &self.sub,
                    now_ms()
                )
                .unwrap()
        );

        let mut rec = self.record();
        let mut attr = rec.receipt_attributions[&self.receipt].clone();
        attr.attempt_id = Some(attempt);
        rec.submission_attributions.insert(self.sub.clone(), attr);
        let mut anchor = user(&self.sub, &brief);
        anchor.dispatch_receipt_id = Some(self.receipt.clone());
        rec.messages.push(anchor);
        rec.active_task_version = Some(revision);
        rec.submission_revisions.insert(self.sub.clone(), revision);
        let contract = rec.work_contract.as_mut().unwrap();
        assert_eq!(contract.goal_capability.as_deref(), Some(self.goal));
        assert_eq!(contract.required_items.len(), 0);
        contract.revision = revision;
        let message = format!("could not save {episode}");
        rec.status = TurnState::Error {
            message: message.clone(),
        };
        rec.submission_outcomes
            .insert(self.sub.clone(), SubmissionOutcome::Failed { message });
        self.save(rec);
    }

    pub(super) fn record(&self) -> SessionRecord {
        self.engine.session(&self.worker).unwrap()
    }

    fn save(&self, rec: SessionRecord) {
        lock(&self.handle.inner.state.live)
            .get_mut(&self.worker)
            .unwrap()
            .status = observer::live_status(rec.status.clone());
        self.engine.insert_session(rec).unwrap();
    }

    pub(super) fn met(&self, rec: SessionRecord) -> bool {
        self.save(rec);
        capability_goal_met(&self.engine, &self.worker, Some(&self.sub))
    }

    fn evidence(&self) -> String {
        worker_failure_evidence(&self.engine, &self.worker, Some(&self.sub), 1)
    }
}

#[test]
fn sc03c_previous_success_cannot_settle_a_failed_continuation() {
    let mut f = Fixture::new("A");
    let mut prior = f.record();
    prior.status = TurnState::Completed;
    prior
        .submission_outcomes
        .insert(f.sub.clone(), SubmissionOutcome::Completed);
    prior
        .messages
        .extend(trace(&f.sub, "save-a", GOAL, "A", true));
    assert!(f.met(prior));
    assert!(
        AcceptanceQueue::new(f.root.path())
            .complete(&f.receipt, "try-A", now_ms())
            .unwrap()
    );

    f.dispatch("B", 2);
    let mut current = f.record();
    assert_eq!(current.submission_revisions.len(), 2);
    assert!(current.messages.iter().any(|msg| msg.id == "save-a-result"));
    current
        .messages
        .extend(trace(&f.sub, "save-b", GOAL, "B", false));
    let met = f.met(current);
    let evidence = f.evidence();
    let sub = Some(f.sub.as_str());
    let result = commit_worker_question_result(
        &f.engine,
        &f.handle.inner.state,
        CommitResultInput {
            router_id: &f.router,
            worker_id: &f.worker,
            receipt_id: None,
            attempt_id: None,
            submission_id: sub,
            is_error: !met,
            error_body: (!met)
                .then(|| worker_failure_error_key(&f.engine, &f.worker, sub)),
        },
    )
    .unwrap()
    .unwrap()
    .record;
    assert_eq!(result.submission_id.as_deref(), sub);
    assert_eq!(result.receipt_id.as_ref(), Some(&f.receipt));
    assert_eq!(result.attempt_id.as_deref(), Some("try-B"));
    assert_eq!(result.origin_message_id.as_deref(), Some(ORIGIN));
    assert_eq!(result.contract_revision, 2);
    assert!(matches!(
        f.record().submission_outcomes[&f.sub],
        SubmissionOutcome::Failed { .. }
    ));
    // Even the original empty-body fallback produced an error. Check the
    // predicate, diagnostic and reason independently of the chat error bit.
    assert!(result.is_error && result.delivered_to_chat, "{result:?}");
    assert_eq!(
        (met, result.body.as_str(), evidence.contains("succeeded=[]")),
        (false, "chat.status_error", true),
        "{evidence}"
    );
}

#[test]
fn sc03c_duplicate_calls_and_late_returns_are_not_proof() {
    let f = Fixture::new("B");
    let base = f.record();
    let [call, result] = trace(&f.sub, "same", GOAL, "B", true);
    let [mut other, mut error] = trace(&f.sub, "same", GOAL, "B", false);
    other.id = "other-call".into();
    error.id = "other-result".into();
    let [_, late] = trace("older", "same", GOAL, "B", true);
    let mut wrong_tool = result.clone();
    wrong_tool.source = MessageSource::Tool {
        tool: "powershell".into(),
    };
    let cases = [
        vec![call.clone(), result.clone(), other, error.clone()],
        vec![call.clone(), error, result.clone()],
        vec![call.clone(), late],
        vec![result, call.clone()],
        vec![call, wrong_tool],
    ];
    let observed = cases.map(|messages| {
        let mut rec = base.clone();
        rec.messages.extend(messages);
        f.met(rec)
    });
    assert_eq!(observed, [false; 5]);
}

#[test]
fn sc03c_summary_or_unattributed_messages_are_not_proof() {
    let f = Fixture::new("B");
    let mut compacted = f.record();
    let mut summary = user("summary", "segment_save succeeded");
    summary.source = MessageSource::SystemEvent {
        event_kind: "context_compaction".into(),
    };
    compacted.messages.push(summary);
    assert!(!f.met(compacted.clone()));

    let mut rec = compacted;
    let _ = rec.messages.pop();
    let [call, result] = trace(&f.sub, "save", GOAL, "B", true);
    rec.messages.extend([call, result]);
    let mut no_anchor = rec.clone();
    no_anchor.messages.retain(|msg| msg.id != f.sub);
    let mut unowned = rec.clone();
    unowned.messages.last_mut().unwrap().turn_id = None;
    let mut wrong_receipt = rec.clone();
    wrong_receipt
        .messages
        .last_mut()
        .unwrap()
        .dispatch_receipt_id = Some("other".into());
    rec.submission_attributions.remove(&f.sub);
    assert_eq!(
        [no_anchor, unowned, wrong_receipt, rec].map(|r| f.met(r)),
        [false; 4]
    );
}

#[test]
fn sc03c_conflicting_attempt_router_scope_or_revision_is_not_proof() {
    let f = Fixture::new("B");
    let mut rec = f.record();
    rec.messages.extend(trace(&f.sub, "save", GOAL, "B", true));
    let mut attempt = rec.clone();
    attempt
        .submission_attributions
        .get_mut(&f.sub)
        .unwrap()
        .attempt_id = Some("older".into());
    let mut router = rec.clone();
    router
        .submission_attributions
        .get_mut(&f.sub)
        .unwrap()
        .router_session_id = Some("different".into());
    let mut scope = rec.clone();
    scope
        .turn_context_scopes
        .insert(format!("turn-{}", f.sub), "project:other".into());
    rec.submission_revisions.insert(f.sub.clone(), 2);
    assert_eq!([attempt, router, scope, rec].map(|r| f.met(r)), [false; 4]);
}

#[test]
fn sc03c_other_object_success_cannot_hide_target_failure() {
    let f = Fixture::new("B");
    let mut rec = f.record();
    rec.messages
        .extend(trace(&f.sub, "save-a", GOAL, "A", true));
    rec.messages
        .extend(trace(&f.sub, "save-b", GOAL, "B", false));
    assert!(!f.met(rec));
}

#[test]
fn sc03c_current_success_survives_an_unrelated_tool_failure() {
    let f = Fixture::new("B");
    let mut rec = f.record();
    rec.messages.extend(trace(&f.sub, "save", GOAL, "B", true));
    rec.messages
        .extend(trace(&f.sub, "inspect", "powershell", "B", false));
    assert!(f.met(rec));
    assert!(f.evidence().contains("succeeded=[segment_save]"));
}

#[test]
fn sc03c_tool_success_cannot_replace_a_required_file() {
    let f = Fixture::new("B");
    let mut rec = f.record();
    rec.messages.extend(trace(&f.sub, "save", GOAL, "B", true));
    rec.work_contract.as_mut().unwrap().required_items.push(
        RequiredDeliverable {
            filename: Some("chapter.docx".into()),
            extension: "docx".into(),
        },
    );
    assert!(!f.met(rec));
}

fn reopen_engine(root: &std::path::Path) -> Engine {
    struct Observer;
    impl flowy_agent_core::TurnObserver for Observer {}
    Engine::open(
        root.to_owned(),
        crate::handle::engine_config(&crate::LlmConfig::default(), root, root),
        Arc::new(Observer),
    )
    .unwrap()
}

#[test]
fn sc03c_reused_call_ids_preserve_the_actual_success_after_reopen() {
    let mut failures = Vec::new();
    for (split, summary_id) in [
        (false, "call_2"),
        (false, "call_1"),
        (true, "call_2"),
        (true, "call_1"),
    ] {
        for (goal, expected) in [("count_cells", false), ("summarize", true)] {
            let mut f = Fixture::for_goal("A", goal);
            let mut rec = f.record();
            rec.messages.extend(trace(
                &f.sub,
                "call_1",
                "count_cells",
                "A",
                false,
            ));
            if split {
                rec.status = TurnState::Completed;
                rec.submission_outcomes
                    .insert(f.sub.clone(), SubmissionOutcome::Completed);
                f.save(rec);
                assert!(
                    AcceptanceQueue::new(f.root.path())
                        .complete(&f.receipt, "try-A", now_ms())
                        .unwrap()
                );
                f.dispatch("B", 2);
                rec = f.record();
            }
            let [mut call, mut result] = trace(
                &f.sub,
                summary_id,
                "summarize",
                if split { "B" } else { "A" },
                true,
            );
            // Only the provider call id repeats, never the stored message ids.
            call.id = "summary-call".into();
            result.id = "summary-result".into();
            rec.messages.extend([call, result]);
            f.save(rec);

            let observe = |engine: &Engine| {
                let met = capability_goal_met(engine, &f.worker, Some(&f.sub));
                let evidence =
                    worker_failure_evidence(engine, &f.worker, Some(&f.sub), 1);
                (met, evidence)
            };
            let hot = observe(&f.engine);
            drop(f.handle);
            drop(f.engine);
            let cold = reopen_engine(f.root.path());
            let reloaded = cold.session(&f.worker).unwrap();
            assert_eq!(
                reloaded.work_contract.unwrap().goal_capability.as_deref(),
                Some(goal)
            );
            assert!(
                reloaded
                    .messages
                    .iter()
                    .any(|msg| msg.id == "summary-result")
            );
            for (stage, (met, evidence)) in
                [("hot", hot), ("cold", observe(&cold))]
            {
                if met != expected
                    || !evidence.contains("succeeded=[summarize]")
                {
                    failures.push(format!(
                        "{stage} split={split} summary_id={summary_id} goal={goal} met={met} {evidence}"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn sc03c_dispatched_glob_survives_a_real_grep_error_after_reopen() {
    use crate::handle::router_tests::common::{
        MockReply, PromptGate, RouterMockServer, is_router_req, wait_idle,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("project");
    flowy_core::fs::create_dir_all(&workspace).unwrap();
    let step = AtomicUsize::new(0);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                return if req.last_user == "List local markers"
                    && req.last_tool_result.is_none()
                {
                    MockReply::ToolCalls(vec![(
                        "dispatch".into(),
                        "dispatch_work".into(),
                        json!({"brief":"Find the local markers", "goal_capability":"glob", "request_id":"markers", "mode":"read_write"}),
                    )])
                } else {
                    MockReply::Text("Noted".into())
                };
            }
            if !req.tool_names.iter().any(|name| name == "glob") {
                return MockReply::Text("Noted".into());
            }
            match step.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "find".into(),
                    "glob".into(),
                    json!({"path":"fixtures", "pattern":"marker-*"}),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "inspect".into(),
                    "grep".into(),
                    json!({"pattern":"["}),
                )]),
                _ => MockReply::Text("One local marker found.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.path().into(), server.config());
    handle.set_autonomous_drain(false);
    let router = handle
        .create_router_project_session(crate::AgentWorkspace {
            project_id: "local-proof".into(),
            root: workspace,
        })
        .unwrap();
    handle
        .submit_router_message(&router, 4, "List local markers")
        .unwrap();
    wait_idle(&handle, &router, "Router dispatches the marker search");
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let workers = engine.child_sessions(&router);
    assert_eq!(workers.len(), 1, "requests={:?}", server.recorded());
    let worker = &workers[0];
    let cwd = handle.inner.resolve_session_cwd(&worker.id, worker);
    assert!(
        flowy_core::fs::canonicalize(&cwd)
            .unwrap()
            .starts_with(flowy_core::fs::canonicalize(root.path()).unwrap()),
        "unexpected Worker cwd {cwd:?}"
    );
    let fixtures = cwd.join("fixtures");
    flowy_core::fs::create_dir_all(&fixtures).unwrap();
    flowy_core::fs::write(fixtures.join("marker-local.txt"), "local").unwrap();
    let run = handle.run_accepted_once().unwrap().unwrap();
    assert_eq!(run.session_id, worker.id);
    wait_idle(&handle, &run.session_id, "Worker executes glob and grep");
    let sub = format!("submission-{:032x}", run.submission);
    assert_eq!(
        engine
            .session(&run.session_id)
            .unwrap()
            .submission_outcomes
            .get(&sub),
        Some(&SubmissionOutcome::Completed),
        "requests={:?}",
        server.recorded()
    );
    assert!(!handle.finish_accepted(true).unwrap());
    drop(handle);
    drop(engine);

    let cold = reopen_engine(root.path());
    let rec = cold.session(&run.session_id).unwrap();
    let attr = &rec.submission_attributions[&sub];
    assert_eq!(attr.receipt_id.as_ref(), Some(&run.receipt_id));
    assert_eq!(attr.attempt_id.as_ref(), Some(&run.attempt_id));
    let results = rec
        .messages
        .iter()
        .filter_map(|message| {
            match (&message.source, message.content.as_slice()) {
                (
                    MessageSource::Tool { tool },
                    [ContentBlock::ToolResult { is_error, .. }],
                ) => Some((tool.as_str(), *is_error)),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        results,
        [("glob", Some(false)), ("grep", Some(true))],
        "requests={:?}",
        server.recorded()
    );
    // The HTTP mock only exposes the last tool reply if no later context
    // message masks it. Verify the output retained by the engine itself.
    let glob = rec
        .messages
        .iter()
        .find_map(|msg| match (&msg.source, msg.content.as_slice()) {
            (
                MessageSource::Tool { tool },
                [ContentBlock::ToolResult { content, .. }],
            ) if tool == "glob" => Some(content),
            _ => None,
        })
        .unwrap();
    assert!(
        glob.iter()
            .filter_map(ContentBlock::as_text)
            .any(|text| text.contains("marker-local.txt")),
        "cwd={cwd:?}, glob={glob:?}, requests={:?}",
        server.recorded()
    );
    assert_eq!(
        super::succeeded_tool_names(&rec, Some(&sub)),
        ["glob"],
        "cwd={cwd:?}, messages={:?}, attr={attr:?}, versions={:?}",
        rec.messages,
        rec.submission_revisions
    );
    assert!(
        capability_goal_met(&cold, &run.session_id, Some(&sub)),
        "cwd={cwd:?}, attr={attr:?}, contract={:?}, receipt={:?}",
        rec.work_contract,
        AcceptanceQueue::new(root.path()).get(&run.receipt_id)
    );
}

#[test]
fn sc03c_pending_continuation_cannot_change_the_claimed_goal() {
    let mut observations = Vec::new();
    for replacement in [Some("glob"), None] {
        for saved in [false, true] {
            let f = Fixture::new("A");
            let mut running = f.record();
            running.status = TurnState::Running;
            running.submission_outcomes.remove(&f.sub);
            f.save(running);

            let next = f
                .handle
                .inner
                .dispatch_work_from_router(
                    &f.router,
                    DispatchWorkRequest {
                        brief: "List the local markers".into(),
                        request_id: Some("next".into()),
                        caller_submission_id: Some(ORIGIN.into()),
                        target_work_id: Some(f.worker.clone()),
                        goal_capability: replacement.map(str::to_owned),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(next.work_id, f.worker);
            assert_ne!(next.receipt_id, f.receipt);
            let queue = AcceptanceQueue::new(f.root.path());
            let pending = queue.get(&next.receipt_id).unwrap().unwrap();
            assert_eq!(pending.attempts, 0);
            assert!(pending.submission_id.is_none() && pending.lease.is_none());
            let bound = queue.get(&f.receipt).unwrap().unwrap();
            assert_eq!(bound.submission_id.as_ref(), Some(&f.sub));
            assert!(bound.lease.is_some() && bound.completed_at_ms.is_none());

            let mut current = f.record();
            assert_eq!(current.status, TurnState::Running);
            current
                .messages
                .extend(trace(&f.sub, "list", "glob", "A", !saved));
            current
                .messages
                .extend(trace(&f.sub, "save", GOAL, "A", saved));
            let message = "turn failed".to_owned();
            current.status = TurnState::Error {
                message: message.clone(),
            };
            current
                .submission_outcomes
                .insert(f.sub.clone(), SubmissionOutcome::Failed { message });
            let hot = f.met(current);
            drop(f.handle);
            drop(f.engine);
            let cold = reopen_engine(f.root.path());
            let record = cold.session(&f.worker).unwrap();
            assert_eq!(
                super::succeeded_tool_names(&record, Some(&f.sub)),
                [if saved { GOAL } else { "glob" }]
            );
            let reopened = capability_goal_met(&cold, &f.worker, Some(&f.sub));
            let evidence =
                worker_failure_evidence(&cold, &f.worker, Some(&f.sub), 1);
            assert!(
                evidence.starts_with(&format!("goal={GOAL} ")),
                "{evidence}"
            );
            observations.push((replacement, saved, hot, reopened));
        }
    }
    assert_eq!(
        observations,
        [
            (Some("glob"), false, false, false),
            (Some("glob"), true, true, true),
            (None, false, false, false),
            (None, true, true, true),
        ],
        "(queued goal, segment_save success, hot predicate, reopened predicate)"
    );
}
