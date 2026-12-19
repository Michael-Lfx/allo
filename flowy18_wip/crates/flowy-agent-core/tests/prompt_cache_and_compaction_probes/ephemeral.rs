use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flowy_agent_core::loop_runner::{
    LoopOutcome, PreToolDecision, TurnRequest, TurnResult,
    run_ephemeral_read_turn, run_turn,
};
use flowy_agent_core::session::SessionOrigin;
use flowy_agent_core::tools::{ToolDefinition, ToolExposure, ToolRegistry};
use flowy_agent_core::types::{
    CancelToken, ContentBlock, Role, ToolExecutionResult, ToolRunContext,
};
use rpi_agent::{CollectorEmitter, StreamFn};
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    StopReason, ThinkingContent, ThinkingContentType, ToolCall, ToolCallType,
};

use super::{make_tool, rpi_messages_text, test_route};

fn read(turn: usize, source: u8) -> Content {
    Content::ToolCall(ToolCall {
        kind: ToolCallType,
        id: format!("scan-{turn}-{source}"),
        name: "scan".into(),
        arguments: serde_json::json!({"source": source}),
        thought_signature: None,
        namespace: None,
        recorded: None,
    })
}

#[derive(Default)]
struct Probe {
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<String>>>,
    registry: ToolRegistry,
    terminal: Option<(StopReason, Vec<Content>)>,
}

impl Probe {
    fn new() -> Self {
        let probe = Self::default();
        probe
            .registry
            .register(Arc::new(probe.tool("scan").with_read_only(true)));
        probe.registry.register(Arc::new(probe.tool("write")));
        probe
    }

    fn tool(&self, name: &str) -> ToolDefinition {
        let calls = Arc::clone(&self.calls);
        ToolDefinition::new(
            name,
            "probe",
            serde_json::json!({"type":"object","properties":{"source":{"type":"integer"}}}),
            move |args, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    ToolExecutionResult::success_text(
                        format!("source-{}", args.arguments["source"]),
                        serde_json::json!({}),
                    )
                })
            },
        )
    }

    fn request(turns: usize) -> TurnRequest {
        TurnRequest {
            route: test_route(200_000),
            prompt: "Check the sources".into(),
            read_only_tools: ["scan".into()].into(),
            max_turns: Some(turns),
            ..TurnRequest::default()
        }
    }

    async fn run(
        &self,
        request: TurnRequest,
        rounds: &'static [&'static [u8]],
    ) -> Result<TurnResult, String> {
        let ctx = ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: None,
            cwd: None,
            todos: None,
            submission_id: None,
            session_origin: SessionOrigin::Unknown,
            output_root: None,
            artifact_delivery_available: false,
        };
        let mut names: Vec<_> =
            request.read_only_tools.iter().cloned().collect();
        names.sort_unstable();
        run_ephemeral_read_turn(
            request,
            &self.registry,
            ctx,
            self.stream(rounds, names),
            Arc::new(CollectorEmitter::new().0),
        )
        .await
    }

    fn stream(
        &self,
        rounds: &'static [&'static [u8]],
        names: Vec<String>,
    ) -> StreamFn {
        let requests = Arc::clone(&self.requests);
        let terminal = self.terminal.clone();
        rpi_agent::stream_fn(move |model, context, _| {
            let schemas: Vec<_> =
                context.tools.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(schemas, names);
            let mut requests = requests.lock().unwrap();
            let turn = requests.len();
            requests.push(rpi_messages_text(&context.messages));
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model.id.clone(),
                0,
            );
            let reason = if let Some(sources) = rounds.get(turn) {
                msg.content = sources.iter().map(|&n| read(turn, n)).collect();
                msg.stop_reason = StopReason::ToolUse;
                DoneReason::ToolUse
            } else if let Some((stop, content)) = &terminal {
                msg.content.clone_from(content);
                msg.stop_reason = *stop;
                match stop {
                    StopReason::Length => DoneReason::Length,
                    StopReason::ToolUse => DoneReason::ToolUse,
                    _ => DoneReason::Stop,
                }
            } else {
                msg.content = vec![Content::text("Checked sources")];
                msg.stop_reason = StopReason::Stop;
                DoneReason::Stop
            };
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            tokio::spawn(async move {
                producer
                    .push(AssistantMessageEvent::Done {
                        reason,
                        message: msg,
                    })
                    .await;
            });
            consumer
        })
    }
}

#[tokio::test]
async fn zero_turns_never_sends() {
    let p = Probe::new();
    for budget in [Some(0), None] {
        let mut request = Probe::request(0);
        request.max_turns = budget;
        let error = p.run(request, &[]).await.unwrap_err();
        assert_eq!(error, "EPHEMERAL_READ_BUDGET_REQUIRED");
    }
    assert!(p.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn one_turn_only_synthesizes() {
    let p = Probe::new();
    let result = p.run(Probe::request(1), &[&[1]]).await.unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    assert_eq!(p.requests.lock().unwrap().len(), 1);
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(result.error.unwrap().contains("MAX_TOOL_TURNS_REACHED"));

    let p = Probe::new();
    let result = p.run(Probe::request(1), &[]).await.unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    let requests = p.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].matches("Final turn:").count(), 1);
}

#[tokio::test]
async fn two_turns_pair_two_reads_and_steer_once() {
    let p = Probe::new();
    let result = p.run(Probe::request(2), &[&[1, 2]]).await.unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 2);
    assert_eq!(result.outcome, LoopOutcome::Completed);
    let requests = p.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].matches("Final turn:").count(), 1);
    assert!(!requests[1].contains("Turn 20 reached"));
    drop(requests);
    assert_eq!(result.cache_telemetry.prefix_drift_count, 0);
    assert!(
        result
            .messages
            .iter()
            .all(|m| !m.text().contains("Final turn:"))
    );
    let blocks = result.messages.iter().flat_map(|m| &m.content);
    let ids: Vec<_> = blocks
        .clone()
        .filter_map(|b| match b {
            ContentBlock::ToolCall { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["scan-0-1", "scan-0-2"]);
    let pairs: Vec<_> = blocks
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } => Some((tool_call_id, content, is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(pairs.len(), 2);
    for (index, (id, body, error)) in pairs.into_iter().enumerate() {
        assert_eq!(id, ids[index]);
        assert_eq!(
            body,
            &[ContentBlock::text(format!("source-{}", index + 1))]
        );
        assert_eq!(*error, Some(false));
    }
}

#[tokio::test]
async fn six_turns_never_steer_toward_writing() {
    let p = Probe::new();
    let mut request = Probe::request(6);
    request.committed_wal_seq = Some(Arc::new(|| 12));
    request.ledger_seq = Some(Arc::new(|| 7));
    let result = p
        .run(request, &[&[1], &[2], &[3], &[4], &[5]])
        .await
        .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(p.calls.load(Ordering::SeqCst), 5);
    let requests = p.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        result
            .messages
            .iter()
            .filter(|m| m.role == Role::Assistant)
            .count(),
        6
    );
    for (i, text) in requests.iter().enumerate() {
        assert!(!text.contains("Turn 20 reached"));
        assert!(!text.contains("file writing"));
        assert_eq!(text.matches("Final turn:").count(), usize::from(i == 5));
    }
}

#[tokio::test]
async fn final_turn_cannot_launch_another_read() {
    let p = Probe::new();
    let result = p.run(Probe::request(2), &[&[1, 2], &[3]]).await.unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 2);
    assert_eq!(p.requests.lock().unwrap().len(), 2);
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(result.error.unwrap().contains("MAX_TOOL_TURNS_REACHED"));
    let mut blocks = result.messages.iter().flat_map(|m| &m.content);
    assert!(blocks.any(|b| matches!(
        b,
        ContentBlock::ToolResult { tool_call_id, is_error: Some(true), .. }
            if tool_call_id == "scan-1-3"
    )));
}

#[tokio::test]
async fn repeated_read_still_trips_cycle_guard() {
    let p = Probe::new();
    let result = p.run(Probe::request(6), &[&[1], &[1]]).await.unwrap();
    assert_eq!(p.requests.lock().unwrap().len(), 2);
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(
        result
            .error
            .unwrap()
            .contains("CYCLE_GUARD_TRIPPED: identical")
    );
}

#[tokio::test]
async fn cancellation_before_a_read_aborts_without_retry() {
    let p = Probe::new();
    let mut request = Probe::request(6);
    let cancel = request.signal.clone();
    request.pre_tool_hook = Some(Arc::new(move |_, _, _| {
        cancel.cancel();
        PreToolDecision::Allow
    }));
    let result = p.run(request, &[&[1]]).await.unwrap();
    assert_eq!(result.outcome, LoopOutcome::Aborted);
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    assert_eq!(p.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn allowlist_cannot_promote_unapproved_tools() {
    let p = Probe::new();
    p.registry.register(Arc::new(
        p.tool("later")
            .with_read_only(true)
            .with_exposure(ToolExposure::Deferred),
    ));
    p.registry
        .register(Arc::new(p.tool("tool_search").with_read_only(true)));
    for name in ["missing", "write", "later", "tool_search"] {
        let mut request = Probe::request(2);
        request.read_only_tools.insert(name.into());
        let error = p.run(request, &[]).await.unwrap_err();
        assert_eq!(error, format!("EPHEMERAL_READ_TOOL_DENIED: {name}"));
    }
    let mut request = Probe::request(2);
    request
        .tools
        .push(make_tool("scan", false, Arc::clone(&p.calls)));
    assert!(p.run(request, &[]).await.is_err());
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    assert!(p.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn duplicate_read_name_is_rejected_only_when_selected() {
    let p = Probe {
        registry: ToolRegistry::new_rejecting_duplicates(),
        ..Probe::default()
    };
    for name in ["scan", "ambiguous", "ambiguous"] {
        p.registry
            .register(Arc::new(p.tool(name).with_read_only(true)));
    }
    let mut request = Probe::request(2);
    request.read_only_tools.insert("ambiguous".into());
    let error = p.run(request, &[]).await.unwrap_err();
    assert_eq!(error, "EPHEMERAL_READ_TOOL_DENIED: ambiguous");
    assert!(p.requests.lock().unwrap().is_empty());
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);

    let result = p.run(Probe::request(2), &[&[1]]).await.unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(p.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn scoped_registry_keeps_guards_and_stable_tool_order() {
    let p = Probe::new();
    let mut request = Probe::request(2);
    for name in ["verify", "lookup"] {
        p.registry
            .register(Arc::new(p.tool(name).with_read_only(true)));
        request.read_only_tools.insert(name.into());
    }
    p.registry
        .add_guard(Arc::new(|_| Some("scope denied".into())));
    let result = p.run(request, &[&[1]]).await.unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    assert_eq!(result.cache_telemetry.prefix_drift_count, 0);
    let requests = p.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("scope denied"));
    drop(requests);
}

#[tokio::test]
async fn replacing_a_read_before_execution_never_runs_the_new_write() {
    let p = Probe::new();
    let other = Probe::new();
    let write = Arc::new(other.tool("scan"));
    let live = p.registry.clone();
    let mut request = Probe::request(2);
    request.pre_tool_hook = Some(Arc::new(move |_, _, _| {
        live.register(Arc::clone(&write));
        PreToolDecision::Allow
    }));
    let result = p.run(request, &[&[1]]).await.unwrap();
    assert!(!p.registry.is_read_only("scan"));
    assert_eq!(other.calls.load(Ordering::SeqCst), 0);
    assert_eq!(result.outcome, LoopOutcome::Completed);
}

#[tokio::test]
async fn ordinary_single_turn_still_executes_mutating_tools() {
    let p = Probe::new();
    let mut request = Probe::request(1);
    request.read_only_tools.clear();
    request
        .tools
        .push(make_tool("scan", false, Arc::clone(&p.calls)));
    let result = run_turn(
        request,
        p.stream(&[&[1]], vec!["scan".into()]),
        Arc::new(CollectorEmitter::new().0),
    )
    .await
    .unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 1);
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(result.error.unwrap().contains("MAX_TOOL_TURNS_REACHED"));
}

async fn invalid_terminal(
    stop: StopReason,
    content: Vec<Content>,
    budget: usize,
) {
    let mut p = Probe::new();
    p.terminal = Some((stop, content));
    let result = p.run(Probe::request(budget), &[]).await.unwrap();
    assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    assert_eq!(p.requests.lock().unwrap().len(), 1);
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(result.error.is_some());
}

#[tokio::test]
async fn terminal_length_is_not_a_complete_answer() {
    invalid_terminal(StopReason::Length, vec![Content::text("incomplete")], 1)
        .await;
}

#[tokio::test]
async fn terminal_tool_use_without_a_call_is_not_an_answer() {
    for budget in [3, 6] {
        invalid_terminal(
            StopReason::ToolUse,
            vec![Content::text("looking")],
            budget,
        )
        .await;
    }
}

#[tokio::test]
async fn terminal_blank_stop_is_not_an_answer() {
    invalid_terminal(StopReason::Stop, vec![Content::text(" \n ")], 1).await;
}

#[tokio::test]
async fn terminal_thinking_only_is_not_an_answer() {
    invalid_terminal(
        StopReason::Stop,
        vec![Content::Thinking(ThinkingContent {
            kind: ThinkingContentType,
            thinking: "private notes".into(),
            thinking_signature: None,
            redacted: false,
        })],
        1,
    )
    .await;
}

#[tokio::test]
async fn terminal_stop_with_call_cannot_claim_completion() {
    invalid_terminal(
        StopReason::Stop,
        vec![Content::text("done"), read(0, 1)],
        1,
    )
    .await;
}

#[tokio::test]
async fn terminal_stop_with_call_cannot_bypass_the_final_guard() {
    invalid_terminal(
        StopReason::Stop,
        vec![Content::text("done"), read(0, 1)],
        2,
    )
    .await;
}
