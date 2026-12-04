use super::{
    LoopOutcome, ModelRoute, SameErrorTrip, TurnRequest, breaker_log_target,
    log_preview, repair_tool_call_history, run_turn, to_agent_message,
    to_host_messages,
};
use crate::types::{CancelToken, ContentBlock, Message, MessageSource, Role};
use rpi_agent::{AgentMessage, CollectorEmitter};
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    ErrorReason, StopReason, UserContent,
};
use std::sync::Arc;

fn route() -> ModelRoute {
    ModelRoute {
        provider: "flowy".into(),
        model: "AIPC-deepseek-v4-flash".into(),
        base_url: "https://example.invalid/claw/v1".into(),
        ..ModelRoute::default()
    }
}

#[test]
fn catalog_limits_reach_the_pi_model() {
    let route = ModelRoute {
        context_window: 1234,
        max_tokens: 567,
        ..route()
    };
    let model = route.rpi_model();
    assert_eq!(model.context_window, 1234);
    assert_eq!(model.max_tokens, 567);
    assert!(
        !model.input.contains(&rpi_ai::types::InputModality::Image),
        "default non-vision route must not advertise InputModality::Image"
    );

    let vision_route = ModelRoute {
        supports_vision: true,
        ..route
    };
    let vision_model = vision_route.rpi_model();
    assert!(
        vision_model
            .input
            .contains(&rpi_ai::types::InputModality::Image),
        "vision route must advertise InputModality::Image"
    );
    assert_eq!(
        vision_model
            .input
            .iter()
            .filter(|m| matches!(m, rpi_ai::types::InputModality::Image))
            .count(),
        1
    );
}

#[test]
fn orphan_tool_call_gets_placeholder_and_orphan_results_are_dropped() {
    let assistant = Message {
        id: "a1".into(),
        role: Role::Assistant,
        content: vec![ContentBlock::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"a.txt"}"#.into(),
        }],
        source: MessageSource::Model {
            provider: "flowy".into(),
            model: "m".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let user = Message {
        id: "u1".into(),
        role: Role::User,
        content: vec![ContentBlock::text("next")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let mut history: Vec<AgentMessage> = Vec::new();
    for message in [&assistant, &user] {
        if let Some(converted) = to_agent_message(message).unwrap() {
            history.push(converted);
        }
    }
    let repaired = repair_tool_call_history(history);
    assert_eq!(repaired.len(), 3);
    let AgentMessage::ToolResult(result) = &repaired[1] else {
        panic!("placeholder tool result expected right after assistant");
    };
    assert_eq!(result.tool_call_id, "call-1");
    assert_eq!(result.tool_name, "read_file");
    assert!(result.is_error);
    let AgentMessage::User(next) = &repaired[2] else {
        panic!("user message must stay after the repaired batch");
    };
    assert_eq!(super::user_text(&next.content), "next");
}

#[test]
fn unmatched_tool_result_is_dropped_from_provider_history() {
    let mut history: Vec<AgentMessage> = Vec::new();
    let user = Message {
        id: "u1".into(),
        role: Role::User,
        content: vec![ContentBlock::text("hi")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    history.push(to_agent_message(&user).unwrap().unwrap());
    history.push(AgentMessage::ToolResult(Box::new(
        rpi_ai::types::ToolResultMessage {
            role: rpi_ai::types::ToolResultRole,
            tool_call_id: "call-9".into(),
            tool_name: "read_file".into(),
            content: vec![Content::text("stale")],
            details: None,
            usage: None,
            added_tool_names: Vec::new(),
            is_error: false,
            timestamp: 0,
        },
    )));
    let repaired = repair_tool_call_history(history);
    assert_eq!(repaired.len(), 1);
    assert!(matches!(repaired[0], AgentMessage::User(_)));
}

#[test]
fn invalid_tool_arguments_degrade_to_an_empty_object() {
    let assistant = Message {
        id: "a1".into(),
        role: Role::Assistant,
        content: vec![ContentBlock::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: "{not json".into(),
        }],
        source: MessageSource::Model {
            provider: "flowy".into(),
            model: "m".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let converted = to_agent_message(&assistant).unwrap().unwrap();
    let AgentMessage::Assistant(assistant) = converted else {
        panic!("assistant message expected");
    };
    let Content::ToolCall(call) = &assistant.content[0] else {
        panic!("tool call expected");
    };
    assert!(call.arguments.is_object());
    assert_eq!(call.arguments, serde_json::json!({}));
}

#[test]
fn legacy_tool_result_without_tool_source_is_skipped() {
    let message = Message {
        id: "t-legacy".into(),
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_call_id: "call-9".into(),
            content: vec![ContentBlock::text("data")],
            is_error: Some(false),
            artifact: None,
        }],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    assert!(to_agent_message(&message).unwrap().is_none());
}

#[test]
fn tool_history_converts_both_ways_without_losing_pairing_or_arguments() {
    let history = vec![
        Message {
            id: "u1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("read it")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "a1".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::ToolCall {
                id: "call-1".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"a.txt","limit":10}"#.into(),
            }],
            source: MessageSource::Model {
                provider: "flowy".into(),
                model: "m".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t1".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "call-1".into(),
                content: vec![ContentBlock::text("data")],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "read_file".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ];
    for message in &history {
        assert!(to_agent_message(message).unwrap().is_some());
    }
    let assistant = to_agent_message(&history[1]).unwrap().unwrap();
    let AgentMessage::Assistant(assistant) = assistant else {
        panic!("expected assistant message");
    };
    let Content::ToolCall(call) = &assistant.content[0] else {
        panic!("expected tool call");
    };
    assert_eq!(call.id, "call-1");
    assert_eq!(call.arguments["path"], "a.txt");
    assert_eq!(assistant.stop_reason, StopReason::ToolUse);

    let back = to_host_messages(&[AgentMessage::Assistant(assistant)]);
    let ContentBlock::ToolCall { arguments, .. } = &back[0].content[0] else {
        panic!("expected tool call after round trip");
    };
    let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap();
    assert_eq!(parsed["path"], "a.txt");
}

fn scripted_stream_capturing(
    text: &'static str,
    stop: StopReason,
    captured: Arc<std::sync::Mutex<Vec<rpi_ai::types::Message>>>,
) -> rpi_agent::StreamFn {
    rpi_agent::stream_fn(move |model, context, _| {
        if let Ok(mut guard) = captured.lock() {
            *guard = context.messages.clone();
        }
        let mut message = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        message.content = vec![Content::text(text)];
        message.stop_reason = stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(message.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message,
                })
                .await;
        });
        consumer
    })
}

fn scripted_stream(
    text: &'static str,
    stop: StopReason,
) -> rpi_agent::StreamFn {
    rpi_agent::stream_fn(move |model, _, _| {
        let mut message = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        message.content = vec![Content::text(text)];
        message.stop_reason = stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(message.clone()),
                })
                .await;
            match stop {
                StopReason::Error | StopReason::Aborted => {
                    producer
                        .push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        })
                        .await;
                }
                _ => {
                    producer
                        .push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        })
                        .await;
                }
            }
        });
        consumer
    })
}

#[tokio::test]
async fn orphaned_tool_call_is_repaired_before_the_provider_request() {
    let assistant = Message {
        id: "a1".into(),
        role: Role::Assistant,
        content: vec![ContentBlock::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"a.txt"}"#.into(),
        }],
        source: MessageSource::Model {
            provider: "flowy".into(),
            model: "m".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    // Legacy row without MessageSource::Tool: converted to None, so the
    // assistant tool call would otherwise reach the provider unanswered.
    let legacy_result = Message {
        id: "t1".into(),
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_call_id: "call-1".into(),
            content: vec![ContentBlock::text("data")],
            is_error: Some(false),
            artifact: None,
        }],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: vec![assistant, legacy_result],
            prompt: "hi".into(),
            route: route(),
            tools: Vec::new(),
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        scripted_stream_capturing(
            "ok",
            StopReason::Stop,
            Arc::clone(&captured),
        ),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    let messages = captured.lock().unwrap().clone();
    assert!(messages.iter().any(|message| matches!(
        message,
        rpi_ai::types::Message::Assistant(assistant)
            if assistant.content.iter().any(|content| matches!(
                content,
                Content::ToolCall(call) if call.id == "call-1"
            ))
    )));
    let repaired = messages
        .iter()
        .find_map(|message| match message {
            rpi_ai::types::Message::ToolResult(result)
                if result.tool_call_id == "call-1" =>
            {
                Some(result)
            }
            _ => None,
        })
        .expect("provider request must carry a result for call-1");
    assert_eq!(repaired.tool_name, "read_file");
    assert!(repaired.is_error);
    assert!(
        Content::text_only(&repaired.content, "").contains("not re-executed")
    );
}

#[tokio::test]
async fn successful_turn_returns_host_messages_not_raw_ok() {
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: "be brief".into(),
            history: vec![],
            prompt: "hi".into(),
            route: route(),
            tools: Vec::new(),
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        scripted_stream("hello", StopReason::Stop),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(result.messages.len(), 2);
    assert_eq!(
        result.messages[1].content,
        vec![ContentBlock::text("hello")]
    );
}

#[tokio::test]
async fn provider_error_is_failed_not_completed() {
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: vec![],
            prompt: "hi".into(),
            route: route(),
            tools: Vec::new(),
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        scripted_stream("boom", StopReason::Error),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert_eq!(result.error.as_deref(), Some("boom"));
}

#[test]
fn log_preview_truncates_by_char_count() {
    assert_eq!(log_preview("hi", 10), "hi");
    assert_eq!(log_preview("abcdefghij", 5), "abcde…");
    assert_eq!(log_preview("你好世界", 2), "你好…");
}

#[test]
fn compact_context_truncates_oversized_tool_result_and_preserves_tool_pairing()
{
    let huge = "x".repeat(super::MAX_TOOL_RESULT_CHARS + 500);
    let messages = vec![
        AgentMessage::User(rpi_ai::types::UserMessage::new(
            rpi_ai::types::UserContent::Text("old question".into()),
            1,
        )),
        AgentMessage::Assistant(Box::new({
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                "m",
                2,
            );
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: "call-old".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg
        })),
        AgentMessage::ToolResult(Box::new(rpi_ai::types::ToolResultMessage {
            role: rpi_ai::types::ToolResultRole,
            tool_call_id: "call-old".into(),
            tool_name: "read_file".into(),
            content: vec![Content::text(huge)],
            details: None,
            usage: None,
            added_tool_names: Vec::new(),
            is_error: false,
            timestamp: 3,
        })),
        AgentMessage::User(rpi_ai::types::UserMessage::new(
            rpi_ai::types::UserContent::Text("latest question".into()),
            4,
        )),
        AgentMessage::Assistant(Box::new({
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                "m",
                5,
            );
            msg.content = vec![Content::text("latest answer")];
            msg
        })),
    ];

    // Large budget keeps all messages but still truncates the giant tool output.
    let truncated_only = super::compact_context_messages(
        messages.clone(),
        super::DEFAULT_CONTEXT_CHAR_BUDGET,
    );
    assert_eq!(truncated_only.len(), 5);
    let AgentMessage::ToolResult(tr) = &truncated_only[2] else {
        panic!("expected tool result at index 2");
    };
    let Content::Text(text) = &tr.content[0] else {
        panic!("expected text block");
    };
    assert!(text.text.contains("truncated by host context guard"));
    assert!(text.text.chars().count() < super::MAX_TOOL_RESULT_CHARS + 100);

    // Tight budget drops oldest turns cleanly without leaving an orphaned ToolResult.
    let tightened = super::compact_context_messages(messages, 100);
    assert!(tightened.len() <= 3);
    assert!(!matches!(
        tightened.first(),
        Some(AgentMessage::ToolResult(_))
    ));
}

#[tokio::test]
async fn run_turn_stops_at_max_tool_turns_cap() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, _context, _| {
        let idx = calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: format!("loop-call-{idx}"),
            name: "noop_tool".into(),
            arguments: serde_json::json!({}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(msg.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "noop_tool",
        "always succeeds",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "ok",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "loop forever".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Failed);
    let err = result
        .error
        .as_deref()
        .expect("max tool turn cap truncation must emit a failure reason");
    assert!(
        err.contains("MAX_TOOL_TURNS_REACHED"),
        "expected deterministic cap marker, got {err:?}"
    );
    assert_eq!(
        crate::retry_policy::classify_failure(err),
        crate::retry_policy::FailureClass::Deterministic
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::MAX_TOOL_TURNS_PER_SUBMISSION
    );
}

#[tokio::test]
async fn long_tool_run_gets_one_steering_message_before_the_cap() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let captured = Arc::new(std::sync::Mutex::new(None));
    let captured_ref = Arc::clone(&captured);
    let stream = rpi_agent::stream_fn(move |model, context, _| {
        let idx = calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if idx == super::TOOL_TURN_STEERING_AT {
            *captured_ref.lock().unwrap() = Some(context.messages.clone());
        }
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if idx < super::TOOL_TURN_STEERING_AT {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: format!("steer-call-{idx}"),
                name: "noop_tool".into(),
                arguments: serde_json::json!({}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
        } else {
            msg.content = vec![Content::text("final synthesis")];
            msg.stop_reason = StopReason::Stop;
        }
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(msg.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "noop_tool",
        "always succeeds",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "ok",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "long task".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::TOOL_TURN_STEERING_AT + 1
    );
    let context = captured.lock().unwrap().clone().expect("steering context");
    assert!(context.iter().any(|message| matches!(
        message,
        rpi_ai::types::Message::User(user)
            if matches!(&user.content, rpi_ai::types::UserContent::Text(text)
                if text == super::TOOL_TURN_STEERING_TEXT)
    )));
    assert!(!result.messages.iter().any(|message| {
        message.role == Role::User
            && message.text() == super::TOOL_TURN_STEERING_TEXT
    }));
}

/// Streams a tool call for `noop_tool` unless the request carries no tools, in
/// which case it replies with a plain-text final answer. Records, per request,
/// the tool names offered and whether the final steering text was visible.
type RequestLog = Arc<std::sync::Mutex<Vec<(Vec<String>, bool)>>>;

fn tool_unless_stripped_stream(
    calls: Arc<std::sync::atomic::AtomicUsize>,
    log: RequestLog,
) -> rpi_agent::StreamFn {
    rpi_agent::stream_fn(move |model, context, _| {
        let idx = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let names: Vec<String> =
            context.tools.iter().map(|tool| tool.name.clone()).collect();
        let saw_final = context.messages.iter().any(|message| {
            matches!(message, rpi_ai::types::Message::User(user)
                if matches!(&user.content, rpi_ai::types::UserContent::Text(text)
                    if text == super::TOOL_TURN_FINAL_TEXT))
        });
        let stripped = names.is_empty();
        log.lock().unwrap().push((names, saw_final));
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if stripped {
            msg.content = vec![Content::text("grounded final answer")];
            msg.stop_reason = StopReason::Stop;
        } else {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: format!("final-call-{idx}"),
                name: "noop_tool".into(),
                arguments: serde_json::json!({}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
        }
        let reason = if stripped {
            DoneReason::Stop
        } else {
            DoneReason::ToolUse
        };
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(msg.clone()),
                })
                .await;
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

#[tokio::test]
async fn final_turn_strips_tools_and_converts_cap_into_grounded_answer() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let log: RequestLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stream =
        tool_unless_stripped_stream(Arc::clone(&calls), Arc::clone(&log));
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "noop_tool",
        "always succeeds",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "ok",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "investigate everything".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::from([
                "noop_tool".to_owned()
            ]),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(result.outcome, LoopOutcome::Completed, "{:?}", result.error);
    assert!(result.error.is_none());
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::MAX_TOOL_TURNS_PER_SUBMISSION
    );
    let log = log.lock().unwrap().clone();
    for (idx, (names, saw_final)) in log.iter().enumerate() {
        if idx + 1 < super::MAX_TOOL_TURNS_PER_SUBMISSION {
            assert_eq!(names, &vec!["noop_tool".to_owned()], "turn {idx}");
            assert!(!saw_final, "turn {idx} must not see the final notice");
        } else {
            assert!(names.is_empty(), "last turn must have no tools");
            assert!(saw_final, "last turn must carry the final notice");
        }
    }
    let last = result
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant)
        .expect("assistant message");
    assert_eq!(last.text(), "grounded final answer");
    assert!(!result.messages.iter().any(|message| {
        message.role == Role::User
            && message.text() == super::TOOL_TURN_FINAL_TEXT
    }));
}

#[tokio::test]
async fn final_turn_keeps_mutating_tools_available() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let last_tools = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let last_tools_ref = Arc::clone(&last_tools);
    let stream = rpi_agent::stream_fn(move |model, context, _| {
        let idx = calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *last_tools_ref.lock().unwrap() =
            context.tools.iter().map(|tool| tool.name.clone()).collect();
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: format!("mixed-{idx}"),
            name: "scan".into(),
            arguments: serde_json::json!({}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    let make = |name: &'static str| {
        make_test_tool(crate::tools::ToolDefinition::new(
            name,
            "test tool",
            serde_json::json!({"type": "object"}),
            |_args, _ctx| {
                Box::pin(async {
                    crate::types::ToolExecutionResult::success_text(
                        "ok",
                        serde_json::json!({"ok": true}),
                    )
                })
            },
        ))
    };
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "mixed".into(),
            route: route(),
            tools: vec![make("scan"), make("write_step")],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::from([
                "scan".to_owned()
            ]),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    // `scan` vanishes from the last request, `write_step` stays callable.
    assert_eq!(*last_tools.lock().unwrap(), vec!["write_step".to_owned()]);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::MAX_TOOL_TURNS_PER_SUBMISSION
    );
    // The model ignored the notice and kept calling a stripped tool: the cap
    // contract is unchanged.
    assert_eq!(result.outcome, LoopOutcome::Failed);
}

#[tokio::test]
async fn unknown_tool_error_lists_available_tools() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let captured = Arc::new(std::sync::Mutex::new(None));
    let captured_ref = Arc::clone(&captured);
    let stream = rpi_agent::stream_fn(move |model, context, _| {
        let idx = calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if idx == 1 {
            *captured_ref.lock().unwrap() = Some(context.messages.clone());
        }
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if idx == 0 {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: "unknown-call".into(),
                name: "noop".into(),
                arguments: serde_json::json!({}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
        } else {
            msg.content = vec![Content::text("done")];
            msg.stop_reason = StopReason::Stop;
        }
        let reason = if idx == 0 {
            DoneReason::ToolUse
        } else {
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
    });
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "noop_tool",
        "always succeeds",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "ok",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "use a tool".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    let context = captured.lock().unwrap().clone().expect("second request");
    let hint = context
        .iter()
        .find_map(|message| match message {
            rpi_ai::types::Message::ToolResult(result) => {
                result.content.iter().find_map(|content| match content {
                    Content::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("tool result for unknown tool");
    assert!(hint.contains("`noop` does not exist"), "{hint}");
    assert!(hint.contains("Did you mean `noop_tool`?"), "{hint}");
    assert!(hint.contains("Available tools: noop_tool."), "{hint}");
}

#[tokio::test]
async fn complete_structured_extracts_tool_call_arguments_in_one_request() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, context, _| {
        calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(context.tools.len(), 1);
        assert_eq!(context.tools[0].name, "submit_verdict");
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: "call-struct-1".into(),
            name: "submit_verdict".into(),
            arguments: serde_json::json!({
                "ok": false,
                "issues": [{"where": "S0", "what": "wrong region", "why": "brief says East"}]
            }),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    let value = super::complete_structured_with_stream(
        super::StructuredRequest {
            session_id: Some("struct-1".into()),
            system: "judge".into(),
            prompt: "check".into(),
            tool_name: "submit_verdict".into(),
            tool_description: "submit verdict".into(),
            schema: serde_json::json!({"type": "object"}),
            route: route(),
            signal: CancelToken::new(),
        },
        stream,
    )
    .await
    .expect("structured value");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(value["ok"], false);
    assert_eq!(value["issues"][0]["where"], "S0");
}

#[tokio::test]
async fn complete_structured_falls_back_to_json_text_and_rejects_garbage() {
    let json_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::text(
            "```json\n{\"ok\": true, \"issues\": []}\n```",
        )];
        msg.stop_reason = StopReason::Stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    let req = || super::StructuredRequest {
        session_id: None,
        system: "judge".into(),
        prompt: "check".into(),
        tool_name: "submit_verdict".into(),
        tool_description: "submit verdict".into(),
        schema: serde_json::json!({"type": "object"}),
        route: route(),
        signal: CancelToken::new(),
    };
    let value = super::complete_structured_with_stream(req(), json_stream)
        .await
        .expect("json fallback");
    assert_eq!(value["ok"], true);

    let bad_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::text("not valid json")];
        msg.stop_reason = StopReason::Stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    assert!(
        super::complete_structured_with_stream(req(), bad_stream)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn complete_structured_rejects_length_truncation_non_object_and_cancelled_signal()
 {
    let make_req = |signal: CancelToken| super::StructuredRequest {
        session_id: None,
        system: "judge".into(),
        prompt: "check".into(),
        tool_name: "submit_verdict".into(),
        tool_description: "submit verdict".into(),
        schema: serde_json::json!({"type": "object"}),
        route: route(),
        signal,
    };

    // 1) Truncated `DoneReason::Length` must fail closed even if partial
    //    tool arguments look like `{"ok": true}`.
    let truncated_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: "tc-trunc".into(),
            name: "submit_verdict".into(),
            arguments: serde_json::json!({"ok": true}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::Length;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Length,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    assert!(
        super::complete_structured_with_stream(
            make_req(CancelToken::new()),
            truncated_stream,
        )
        .await
        .is_err()
    );

    // 2) Non-object JSON fallback (e.g. `true` or `[1,2]`) must be rejected.
    let scalar_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::text("true")];
        msg.stop_reason = StopReason::Stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    assert!(
        super::complete_structured_with_stream(
            make_req(CancelToken::new()),
            scalar_stream,
        )
        .await
        .is_err()
    );

    // 3) Pre-cancelled token returns error immediately without waiting on stream.
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let hanging_stream = rpi_agent::stream_fn(|_, _, _| {
        let (_producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        consumer
    });
    assert!(
        super::complete_structured_with_stream(
            make_req(cancelled),
            hanging_stream,
        )
        .await
        .is_err()
    );
}

fn make_test_tool(
    def: crate::tools::ToolDefinition,
) -> Arc<dyn rpi_agent::AgentTool> {
    let registry = crate::tools::ToolRegistry::new();
    let def = Arc::new(def);
    registry.register(Arc::clone(&def));
    Arc::new(
        crate::tools::RegistryTool::new(
            registry,
            def,
            crate::types::ToolRunContext {
                signal: CancelToken::new(),
                agent_id: None,
                cwd: None,
                todos: None,
                submission_id: None,
                session_origin: crate::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            },
        )
        .unwrap(),
    )
}

fn make_tool_stream(
    tool_name: &'static str,
    args: serde_json::Value,
    calls: Arc<std::sync::atomic::AtomicUsize>,
) -> rpi_agent::StreamFn {
    rpi_agent::stream_fn(move |model, _context, _| {
        let idx = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: format!("cb-call-{idx}"),
            name: tool_name.into(),
            arguments: args.clone(),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: msg,
                })
                .await;
        });
        consumer
    })
}

#[tokio::test]
async fn same_non_transient_error_trips_circuit_breaker_without_burning_24_turns()
 {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "write_file",
        "always returns permission denied",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::error(
                    "PERMISSION_DENIED",
                    "cannot write outside workspace",
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "write protected file".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        make_tool_stream(
            "write_file",
            serde_json::json!({"path": "/etc/hosts"}),
            Arc::clone(&calls),
        ),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|e| e.contains("SAME_ERROR_CIRCUIT_BREAKER")),
        "circuit breaker trip must return Failed with diagnostic error: {:?}",
        result.error
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "identical non-transient error must trip on 2nd identical failure (0 extra retries), never burning all 24"
    );
}

#[tokio::test]
async fn transient_readonly_tool_error_allows_one_retry_before_tripping() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "read_file",
        "always times out transiently",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::error(
                    "IO_ERROR",
                    "file temporarily unavailable: sharing violation (try again)",
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "read busy file".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        make_tool_stream(
            "read_file",
            serde_json::json!({"path": "report.xlsx"}),
            Arc::clone(&calls),
        ),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Failed);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|e| e.contains("SAME_ERROR_CIRCUIT_BREAKER")),
        "transient circuit breaker trip must return Failed with diagnostic error: {:?}",
        result.error
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "transient read-only error gets 1 identical retry (attempt 2) and trips on attempt 3"
    );
}

#[tokio::test]
async fn different_args_on_same_file_do_not_false_trip_circuit_breaker() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_stream = Arc::clone(&calls);
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "edit_file",
        "succeeds only when old_string matches target line",
        serde_json::json!({"type": "object"}),
        |args, _ctx| {
            let matched = args
                .arguments
                .get("old_string")
                .and_then(serde_json::Value::as_str)
                == Some("needle_3");
            Box::pin(async move {
                if matched {
                    crate::types::ToolExecutionResult::success_text(
                        "edited",
                        serde_json::json!({"ok": true}),
                    )
                } else {
                    crate::types::ToolExecutionResult::error(
                        "NOT_FOUND",
                        "old_string not found",
                    )
                }
            })
        },
    ));
    let stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx =
            calls_stream.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        let (reason, stop) = if idx < 3 {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: format!("edit-call-{idx}"),
                name: "edit_file".into(),
                arguments: serde_json::json!({
                    "path": "src/lib.rs",
                    "old_string": format!("needle_{}", idx + 1),
                    "new_string": "replacement",
                }),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            (DoneReason::ToolUse, StopReason::ToolUse)
        } else {
            msg.content = vec![Content::text("edit applied")];
            (DoneReason::Stop, StopReason::Stop)
        };
        msg.stop_reason = stop;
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
    });
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "edit src/lib.rs".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "different edit_file arguments on the same path must never false-trip the breaker"
    );
}

#[tokio::test]
async fn intervening_successful_tool_evidence_resets_error_breaker() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let exec_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let exec_ref = Arc::clone(&exec_count);
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "write_file",
        "fails on turns 0, 2, 3; succeeds on turn 1",
        serde_json::json!({"type": "object"}),
        move |_args, _ctx| {
            let n = exec_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                if n == 1 {
                    crate::types::ToolExecutionResult::success_text(
                        "ok",
                        serde_json::json!({"ok": true}),
                    )
                } else {
                    crate::types::ToolExecutionResult::error(
                        "CONFLICT",
                        "stale lock",
                    )
                }
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "retry after evidence".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        make_tool_stream(
            "write_file",
            serde_json::json!({"path": "out.txt"}),
            Arc::clone(&calls),
        ),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Failed);
    // Turn 0: err (streak=1) -> Turn 1: ok (streak=0) -> Turn 2: err (streak=1) -> Turn 3: err (streak=2 -> stop)
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
}

#[tokio::test]
async fn before_tool_call_ask_suspends_cleanly_without_executing_tool() {
    let executed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let executed_ref = Arc::clone(&executed);
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "powershell",
        "risky shell command",
        serde_json::json!({"type": "object"}),
        move |_args, _ctx| {
            executed_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "ran",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook: super::PreToolHook = Arc::new(|_call_id, name, args| {
        let canonical = super::canonical_tool_args_json(name, args);
        super::PreToolDecision::Ask {
            target_summary: name.to_owned(),
            args_hash: format!("hash:{canonical}"),
            risk_reason: "destructive workspace delete".to_owned(),
            command_preview: "Remove-Item -Recurse -Force ./deliverables"
                .to_owned(),
        }
    });
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: Some("s-ask".into()),
            system: String::new(),
            history: Vec::new(),
            prompt: "clean deliverables".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: Some(hook),
            ..TurnRequest::default()
        },
        make_tool_stream(
            "powershell",
            serde_json::json!({"command": "Remove-Item -Recurse -Force ./deliverables"}),
            Arc::clone(&calls),
        ),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::WaitingForUser);
    assert_eq!(
        executed.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "tool body must NEVER execute when pre_tool_hook returns Ask"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    match result.pending_approval {
        Some(crate::session::PendingCard::ToolApproval {
            tool_name,
            risk_reason,
            ..
        }) => {
            assert_eq!(tool_name, "powershell");
            assert_eq!(risk_reason, "destructive workspace delete");
        }
        other => {
            panic!("expected PendingCard::ToolApproval, got {other:?}")
        }
    }
}

#[test]
fn canonical_args_strip_shell_description_and_breaker_respects_turns_and_trailing_success()
 {
    // 1. Shell `description` drift and float-vs-int timeout normalize identically.
    let a = serde_json::json!({
        "command": "rm -rf ./deliverables",
        "description": "first wording",
        "timeout": 120,
    });
    let b = serde_json::json!({
        "timeout": 120.0,
        "description": "different wording",
        "command": "rm -rf ./deliverables",
    });
    assert_eq!(
        super::canonical_tool_args_json("bash", &a),
        super::canonical_tool_args_json("bash", &b)
    );
    // Non-shell tool preserves `description`.
    assert_ne!(
        super::canonical_tool_args_json("write_file", &a),
        super::canonical_tool_args_json("write_file", &b)
    );

    // 2. Bare digits like line 503 or 429 bytes are not transient HTTP errors.
    assert!(!super::is_transient_tool_error("parse error at line 503"));
    assert!(!super::is_transient_tool_error("wrote 429 bytes"));
    assert!(super::is_transient_tool_error(
        "HTTP 503 Service Unavailable"
    ));
    assert!(super::is_transient_tool_error("status=429 rate exceeded"));

    // 3. Same-turn parallel failures do not trip, and a trailing success resets.
    let mk_assistant = |calls: &[(&str, &str)]| {
        let mut msg =
            AssistantMessage::empty(Api::Other("test".into()), "flowy", "m", 0);
        msg.content = calls
            .iter()
            .map(|(id, path)| {
                Content::ToolCall(rpi_ai::types::ToolCall {
                    kind: rpi_ai::types::ToolCallType,
                    id: (*id).into(),
                    name: "write_file".into(),
                    arguments: serde_json::json!({"path": path}),
                    thought_signature: None,
                    namespace: None,
                    recorded: None,
                })
            })
            .collect();
        AgentMessage::Assistant(Box::new(msg))
    };
    let mk_res = |id: &str, is_error: bool, text: &str| {
        AgentMessage::ToolResult(Box::new(rpi_ai::types::ToolResultMessage {
            role: rpi_ai::types::ToolResultRole,
            tool_call_id: id.into(),
            tool_name: "write_file".into(),
            content: vec![Content::text(text)],
            details: None,
            usage: None,
            added_tool_names: Vec::new(),
            is_error,
            timestamp: 0,
        }))
    };
    let same_turn_batch = vec![
        mk_assistant(&[("c1", "a.txt"), ("c2", "a.txt")]),
        mk_res("c1", true, "denied"),
        mk_res("c2", true, "denied"),
    ];
    assert!(
        super::should_trip_same_error_breaker(&same_turn_batch).is_none(),
        "duplicate calls inside a single assistant turn must not trip before the model sees the error"
    );
    let trailing_ok = vec![
        mk_assistant(&[("c1", "a.txt")]),
        mk_res("c1", true, "denied"),
        mk_assistant(&[("c2", "a.txt"), ("c3", "b.txt")]),
        mk_res("c2", true, "denied"),
        mk_res("c3", false, "ok"),
    ];
    assert!(
        super::should_trip_same_error_breaker(&trailing_ok).is_none(),
        "trailing successful tool result provides new evidence and must clear prior streak"
    );
    let real_repeat = vec![
        mk_assistant(&[("c1", "a.txt")]),
        mk_res("c1", true, "denied"),
        mk_assistant(&[("c2", "a.txt")]),
        mk_res("c2", true, "denied"),
    ];
    assert!(
        super::should_trip_same_error_breaker(&real_repeat).is_some(),
        "two consecutive assistant turns with identical error must trip"
    );
}

#[tokio::test]
async fn cancelled_turn_takes_priority_over_pre_tool_approval() {
    let signal = CancelToken::new();
    let hook_signal = signal.clone();
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "powershell",
        "risky shell command",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "ran",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook: super::PreToolHook = Arc::new(move |_call_id, name, args| {
        // Simulate cancel arriving right as before_tool_call runs.
        hook_signal.cancel();
        super::PreToolDecision::Ask {
            target_summary: name.to_owned(),
            args_hash: super::canonical_tool_args_json(name, args),
            risk_reason: "risky".to_owned(),
            command_preview: "rm -rf ./deliverables".to_owned(),
        }
    });
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: Some("s-abort-wins".into()),
            system: String::new(),
            history: Vec::new(),
            prompt: "clean".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal,
            pre_tool_hook: Some(hook),
            ..TurnRequest::default()
        },
        make_tool_stream(
            "powershell",
            serde_json::json!({"command": "rm -rf ./deliverables"}),
            calls,
        ),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Aborted);
    assert!(
        result.pending_approval.is_none(),
        "cancelled turn must discard pending_approval instead of parking WaitingForUser"
    );
}

#[test]
fn failure_detail_prefers_error_message_and_falls_back_to_plain_text() {
    let mut msg =
        AssistantMessage::empty(Api::Other("test".into()), "flowy", "m", 0);
    msg.stop_reason = StopReason::Error;
    msg.error_message = Some("HTTP 429 rate limit".into());
    let with_err_msg = [AgentMessage::Assistant(Box::new(msg))];
    assert_eq!(
        super::failure_detail(&with_err_msg).as_deref(),
        Some("HTTP 429 rate limit")
    );

    let mut blank_err_msg =
        AssistantMessage::empty(Api::Other("test".into()), "flowy", "m", 0);
    blank_err_msg.stop_reason = StopReason::Error;
    blank_err_msg.error_message = Some("   ".into());
    blank_err_msg.content = vec![Content::text("upstream closed stream")];
    let fallback_text = [AgentMessage::Assistant(Box::new(blank_err_msg))];
    assert_eq!(
        super::failure_detail(&fallback_text).as_deref(),
        Some("upstream closed stream")
    );
}

#[tokio::test]
async fn custom_read_only_metadata_allows_one_transient_retry_while_mutating_trips_on_second()
 {
    let transient_tool = || {
        make_test_tool(
            crate::tools::ToolDefinition::new(
                "custom_probe",
                "custom probe returning transient 503",
                serde_json::json!({"type": "object"}),
                |_args, _ctx| {
                    Box::pin(async {
                        crate::types::ToolExecutionResult::error(
                            "REMOTE_503",
                            "HTTP 503 service unavailable",
                        )
                    })
                },
            )
            .with_read_only(true),
        )
    };

    let mutating_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (emitter_m, _) = CollectorEmitter::new();
    let res_mut = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "probe".into(),
            route: route(),
            tools: vec![transient_tool()],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        make_tool_stream(
            "custom_probe",
            serde_json::json!({}),
            Arc::clone(&mutating_calls),
        ),
        Arc::new(emitter_m),
    )
    .await
    .unwrap();
    assert_eq!(res_mut.outcome, LoopOutcome::Failed);
    assert_eq!(mutating_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let readonly_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (emitter_r, _) = CollectorEmitter::new();
    let res_ro = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "probe".into(),
            route: route(),
            tools: vec![transient_tool()],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::from([
                "custom_probe".into()
            ]),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        make_tool_stream(
            "custom_probe",
            serde_json::json!({}),
            Arc::clone(&readonly_calls),
        ),
        Arc::new(emitter_r),
    )
    .await
    .unwrap();
    assert_eq!(res_ro.outcome, LoopOutcome::Failed);
    assert_eq!(readonly_calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[tokio::test]
async fn s2_t0_repro_24_turn_scratch_loop_without_final_body() {
    let root = std::env::temp_dir().join(format!(
        "flowy-loop-s2-t0-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let scratch_path = root.join("_scratch_note.txt");
    let scratch_writer = scratch_path.clone();

    let tool = make_test_tool(
        crate::tools::ToolDefinition::new(
            "write_scratch",
            "write an 11-byte scratch note",
            serde_json::json!({
                "type": "object",
                "properties": { "step": { "type": "integer" } },
                "required": ["step"]
            }),
            move |args, _ctx| {
                let path = scratch_writer.clone();
                let step = args
                    .arguments
                    .get("step")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                Box::pin(async move {
                    if step == 0 {
                        std::fs::write(&path, b"todo: retry").unwrap();
                    }
                    crate::types::ToolExecutionResult::success_text(
                        format!("scratch_step_{step}"),
                        serde_json::json!({ "step": step }),
                    )
                })
            },
        )
        .with_read_only(false),
    );

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stream_calls = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, _context, _| {
        let idx =
            stream_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: format!("t0-scratch-{idx}"),
            name: "write_scratch".into(),
            arguments: serde_json::json!({ "step": idx }),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message: msg,
                })
                .await;
        });
        consumer
    });

    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            session_id: None,
            system: String::new(),
            history: Vec::new(),
            prompt: "检索今天要闻并整理简报".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::MAX_TOOL_TURNS_PER_SUBMISSION
    );
    assert_eq!(std::fs::metadata(&scratch_path).unwrap().len(), 11);
    let has_final_body = res.messages.iter().any(|m| {
        m.role == crate::Role::Assistant && !m.text().trim().is_empty()
    });
    assert!(
        !has_final_body,
        "24-turn cap baseline produced 0 final body"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn s2_t2a_turn_24_normal_final_answer_still_completes() {
    let tool = make_test_tool(crate::tools::ToolDefinition::new(
        "probe_step",
        "tool step before final text on turn 24",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                crate::types::ToolExecutionResult::success_text(
                    "step ok",
                    serde_json::json!({"ok": true}),
                )
            })
        },
    ));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stream_calls = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, _context, _| {
        let idx =
            stream_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        let reason = if idx + 1 < super::MAX_TOOL_TURNS_PER_SUBMISSION {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: format!("t24-ok-{idx}"),
                name: "probe_step".into(),
                arguments: serde_json::json!({"step": idx}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
            DoneReason::ToolUse
        } else {
            msg.content = vec![Content::text("第 24 轮给出最终结论。")];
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
    });

    let (emitter, _) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: Some("s-turn24-ok".into()),
            system: String::new(),
            history: Vec::new(),
            prompt: "整理第 24 轮结果".into(),
            route: route(),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(result.outcome, LoopOutcome::Completed);
    assert_eq!(result.error, None);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::MAX_TOOL_TURNS_PER_SUBMISSION
    );
    assert!(result.messages.iter().any(|m| {
        m.role == crate::Role::Assistant
            && m.text().contains("第 24 轮给出最终结论")
    }));
}

#[tokio::test]
async fn s2_t2a_turn_24_cancel_approval_and_provider_error_preserve_semantics()
{
    let make_step_tool = || {
        make_test_tool(crate::tools::ToolDefinition::new(
            "probe_step",
            "step tool",
            serde_json::json!({"type": "object"}),
            |_args, _ctx| {
                Box::pin(async {
                    crate::types::ToolExecutionResult::success_text(
                        "ok",
                        serde_json::json!({"ok": true}),
                    )
                })
            },
        ))
    };

    // 1) WaitingForUser on turn 24
    let calls_ask = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sc_ask = Arc::clone(&calls_ask);
    let hook_ask: super::PreToolHook = Arc::new(|call_id, name, args| {
        if call_id == "ask-23" {
            super::PreToolDecision::Ask {
                target_summary: name.to_owned(),
                args_hash: super::canonical_tool_args_json(name, args),
                risk_reason: "turn 24 confirm".to_owned(),
                command_preview: "echo confirm".to_owned(),
            }
        } else {
            super::PreToolDecision::Allow
        }
    });
    let stream_ask = rpi_agent::stream_fn(move |model, _, _| {
        let idx = sc_ask.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: format!("ask-{idx}"),
            name: "probe_step".into(),
            arguments: serde_json::json!({"step": idx}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut p, c) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            p.push(AssistantMessageEvent::Done {
                reason: DoneReason::ToolUse,
                message: msg,
            })
            .await;
        });
        c
    });
    let (e1, _) = CollectorEmitter::new();
    let r_ask = run_turn(
        TurnRequest {
            session_id: Some("s-t24-ask".into()),
            system: String::new(),
            history: Vec::new(),
            prompt: "p".into(),
            route: route(),
            tools: vec![make_step_tool()],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: Some(hook_ask),
            ..TurnRequest::default()
        },
        stream_ask,
        Arc::new(e1),
    )
    .await
    .unwrap();
    assert_eq!(r_ask.outcome, LoopOutcome::WaitingForUser);
    assert!(r_ask.pending_approval.is_some());

    // 2) Aborted on turn 24
    let sig = CancelToken::new();
    let hook_sig = sig.clone();
    let calls_ab = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sc_ab = Arc::clone(&calls_ab);
    let hook_ab: super::PreToolHook = Arc::new(move |call_id, _, _| {
        if call_id == "ab-23" {
            hook_sig.cancel();
        }
        super::PreToolDecision::Allow
    });
    let stream_ab = rpi_agent::stream_fn(move |model, _, _| {
        let idx = sc_ab.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
            kind: rpi_ai::types::ToolCallType,
            id: format!("ab-{idx}"),
            name: "probe_step".into(),
            arguments: serde_json::json!({"step": idx}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.stop_reason = StopReason::ToolUse;
        let (mut p, c) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            p.push(AssistantMessageEvent::Done {
                reason: DoneReason::ToolUse,
                message: msg,
            })
            .await;
        });
        c
    });
    let (e2, _) = CollectorEmitter::new();
    let r_ab = run_turn(
        TurnRequest {
            session_id: Some("s-t24-ab".into()),
            system: String::new(),
            history: Vec::new(),
            prompt: "p".into(),
            route: route(),
            tools: vec![make_step_tool()],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: sig,
            pre_tool_hook: Some(hook_ab),
            ..TurnRequest::default()
        },
        stream_ab,
        Arc::new(e2),
    )
    .await
    .unwrap();
    assert_eq!(r_ab.outcome, LoopOutcome::Aborted);

    // 3) Provider StopReason::Error on turn 24 preserves provider error message
    let calls_err = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sc_err = Arc::clone(&calls_err);
    let stream_err = rpi_agent::stream_fn(move |model, _, _| {
        let idx = sc_err.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        let reason = if idx + 1 < super::MAX_TOOL_TURNS_PER_SUBMISSION {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: format!("err-{idx}"),
                name: "probe_step".into(),
                arguments: serde_json::json!({"step": idx}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
            DoneReason::ToolUse
        } else {
            msg.stop_reason = StopReason::Error;
            msg.error_message = Some("upstream 502 bad gateway".into());
            DoneReason::Stop
        };
        let (mut p, c) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            p.push(AssistantMessageEvent::Done {
                reason,
                message: msg,
            })
            .await;
        });
        c
    });
    let (e3, _) = CollectorEmitter::new();
    let r_err = run_turn(
        TurnRequest {
            session_id: Some("s-t24-err".into()),
            system: String::new(),
            history: Vec::new(),
            prompt: "p".into(),
            route: route(),
            tools: vec![make_step_tool()],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: std::collections::HashSet::new(),
            signal: CancelToken::new(),
            pre_tool_hook: None,
            ..TurnRequest::default()
        },
        stream_err,
        Arc::new(e3),
    )
    .await
    .unwrap();
    assert_eq!(r_err.outcome, LoopOutcome::Failed);
    let err_msg = r_err.error.as_deref().unwrap_or("");
    assert!(err_msg.contains("upstream 502"), "got {err_msg:?}");
    assert!(!err_msg.contains("MAX_TOOL_TURNS_REACHED"));
}

fn trip_for(tool_name: &str, target_sig: &str) -> SameErrorTrip {
    SameErrorTrip {
        tool_name: tool_name.to_owned(),
        target_sig: target_sig.to_owned(),
        error_sig: "upstream 502".to_owned(),
        streak: 3,
        transient: false,
    }
}

#[test]
fn breaker_log_target_never_exposes_web_tool_targets() {
    for tool in ["web_search", "web_fetch"] {
        let trip = trip_for(tool, "{\"query\":\"my private search\"}");
        assert_eq!(breaker_log_target(&trip), "", "tool {tool} leaked");
    }
}

#[test]
fn breaker_log_target_keeps_targets_of_other_tools() {
    let trip = trip_for("read_file", "src/main.rs");
    assert_eq!(breaker_log_target(&trip), "src/main.rs");
}

fn mm_temp_dir(tag: &str) -> std::path::PathBuf {
    let raw = std::env::temp_dir()
        .join(format!("flowy-loop-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&raw);
    std::fs::create_dir_all(&raw).unwrap();
    let canon = std::fs::canonicalize(&raw).unwrap_or(raw);
    let txt = canon.to_string_lossy();
    txt.strip_prefix(r"\\?\")
        .map_or_else(|| canon.clone(), std::path::PathBuf::from)
}

fn write_test_png(path: &std::path::Path) -> ContentBlock {
    const PNG1X1: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDAT\x08\xd7c\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\x18\xdd\x8d\xb0\x00\x00\x00\x00IEND\xaeB`\x82";
    std::fs::write(path, PNG1X1).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    ContentBlock::Image {
        path: path.to_path_buf(),
        mime_type: "image/png".into(),
        display_name: name,
        byte_len: PNG1X1.len() as u64,
        width: None,
        height: None,
        sha256: None,
    }
}

fn user_img_counts(ctx: &rpi_ai::types::Context) -> Vec<usize> {
    ctx.messages
        .iter()
        .filter_map(|msg| match msg {
            rpi_ai::types::Message::User(usr) => Some(match &usr.content {
                UserContent::Blocks(blks) => blks
                    .iter()
                    .filter(|blk| matches!(blk, Content::Image(_)))
                    .count(),
                UserContent::Text(_) => 0,
            }),
            _ => None,
        })
        .collect()
}

fn push_reply(
    mid: String,
    text: Option<&str>,
    err: Option<&str>,
    partial: bool,
) -> rpi_ai::event_stream::AssistantMessageEventStream {
    use rpi_ai::types::{AssistantMessageEvent as Ev, ErrorReason};
    let (mut tx, rx) =
        rpi_ai::event_stream::create_assistant_message_event_stream();
    let mut msg =
        AssistantMessage::empty(Api::Other("test".into()), "flowy", mid, 0);
    let (txt, err_s) = (text.map(str::to_owned), err.map(str::to_owned));
    tokio::spawn(async move {
        if partial {
            tx.push(Ev::Start {
                partial: Arc::new(msg.clone()),
            })
            .await;
            msg.content = vec![Content::text("partial ")];
            let ev = Ev::TextDelta {
                content_index: 0,
                delta: "partial ".into(),
                partial: Arc::new(msg.clone()),
            };
            tx.push(ev).await;
        }
        if let Some(reason) = err_s {
            msg.stop_reason = StopReason::Error;
            msg.error_message = Some(reason);
            tx.push(Ev::Error {
                reason: ErrorReason::Error,
                error: msg,
            })
            .await;
        } else {
            msg.content = vec![Content::text(txt.unwrap_or_default())];
            msg.stop_reason = StopReason::Stop;
            tx.push(Ev::Done {
                reason: DoneReason::Stop,
                message: msg,
            })
            .await;
        }
    });
    rx
}

async fn run_mm(
    sid: &str,
    img: ContentBlock,
    vision: bool,
    stream: rpi_agent::StreamFn,
) -> (
    crate::TurnResult,
    Vec<crate::multimodal::VisionDowngradeReason>,
) {
    let mut rt = route();
    rt.supports_vision = vision;
    let dgs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let dc = Arc::clone(&dgs);
    let (emit, _) = CollectorEmitter::new();
    let req = TurnRequest {
        session_id: Some(sid.into()),
        prompt: "inspect\n[SubmissionContext]".into(),
        prompt_images: vec![img],
        route: rt,
        on_vision_downgrade: Some(Arc::new(move |rsn| {
            dc.lock().unwrap().push(rsn);
        })),
        ..TurnRequest::default()
    };
    let res = run_turn(req, stream, Arc::new(emit)).await.unwrap();
    let rec = dgs.lock().unwrap().clone();
    (res, rec)
}

#[tokio::test]
async fn vision_route_non_vision_and_http_400_fallback_matrix() {
    use crate::multimodal::VisionDowngradeReason as Dg;
    use rpi_ai::types::InputModality::Image;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let dir = mm_temp_dir("vision-matrix");
    let img = write_test_png(&dir.join("diagram.png"));

    let s1 = rpi_agent::stream_fn(|md, ctx, _| {
        assert!(md.input.contains(&Image) && user_img_counts(ctx) == vec![1]);
        push_reply(md.id.clone(), Some("saw image"), None, false)
    });
    let (r1, d1) = run_mm("s-vis", img.clone(), true, s1).await;
    assert_eq!(
        (r1.outcome, r1.vision_downgraded, d1),
        (LoopOutcome::Completed, None, vec![])
    );

    let s2 = rpi_agent::stream_fn(|md, ctx, _| {
        assert!(!md.input.contains(&Image) && user_img_counts(ctx) == vec![0]);
        push_reply(md.id.clone(), Some("text fallback"), None, false)
    });
    let (r2, d2) = run_mm("s-nv", img.clone(), false, s2).await;
    assert_eq!(
        (r2.outcome, r2.vision_downgraded, d2),
        (
            LoopOutcome::Completed,
            Some(Dg::ModelDoesNotSupportVision),
            vec![Dg::ModelDoesNotSupportVision]
        )
    );

    let ca = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&ca);
    let sa = rpi_agent::stream_fn(move |md, ctx, _| {
        let has_i = user_img_counts(ctx) == vec![1];
        if cc.fetch_add(1, SeqCst) == 0 {
            assert!(has_i && md.input.contains(&Image));
            let er = "http error 400: invalid_request_error: image_url is not supported";
            push_reply(md.id.clone(), None, Some(er), false)
        } else {
            assert!(!has_i && !md.input.contains(&Image));
            push_reply(md.id.clone(), Some("recovered"), None, false)
        }
    });
    let (ra, da) = run_mm("s-400", img.clone(), true, sa).await;
    assert!(ra.outcome == LoopOutcome::Completed && ca.load(SeqCst) == 2);
    assert_eq!(
        (ra.vision_downgraded, da),
        (
            Some(Dg::GatewayRejectedImageInput),
            vec![Dg::GatewayRejectedImageInput]
        )
    );

    for (sid, err_msg, mid) in [
        ("s-400-o", "http error 400: context_length_exceeded", false),
        (
            "s-400-m",
            "http error 400: image_url stream interrupted",
            true,
        ),
    ] {
        let cnt = Arc::new(AtomicUsize::new(0));
        let cc = Arc::clone(&cnt);
        let st = rpi_agent::stream_fn(move |md, _, _| {
            cc.fetch_add(1, SeqCst);
            push_reply(md.id.clone(), None, Some(err_msg), mid)
        });
        let (res, dg) = run_mm(sid, img.clone(), true, st).await;
        assert!(res.outcome == LoopOutcome::Failed && cnt.load(SeqCst) == 1);
        assert!(res.vision_downgraded.is_none() && dg.is_empty());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn engine_persists_image_metadata_without_base64_and_enforces_k3_window()
{
    struct Quiet;
    impl crate::engine::TurnObserver for Quiet {}
    let root = mm_temp_dir("engine-k3");
    let mut vr = route();
    vr.supports_vision = true;
    let cfg = crate::engine::EngineConfig {
        route: vr,
        api_key: None,
        system: String::new(),
        registry: crate::tools::ToolRegistry::new(),
        cwd: None,
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
    };
    let eng = Arc::new(
        crate::engine::Engine::open(root.clone(), cfg.clone(), Arc::new(Quiet))
            .unwrap(),
    );
    eng.create_session("s-k3".into(), 1).unwrap();
    let obs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let oc = Arc::clone(&obs);
    let st = rpi_agent::stream_fn(move |md, ctx, _| {
        oc.lock().unwrap().push(user_img_counts(ctx));
        push_reply(md.id.clone(), Some("ok"), None, false)
    });
    for idx in 1..=4 {
        let img = write_test_png(&root.join(format!("img-{idx}.png")));
        let turn = crate::types::PromptTurn::plain(format!("t{idx}"))
            .with_images(vec![img]);
        let fut = eng
            .start_with_config(
                "s-k3".into(),
                turn,
                cfg.clone(),
                Some(Arc::clone(&st)),
                None,
            )
            .unwrap();
        assert_eq!(fut.await.unwrap(), LoopOutcome::Completed);
    }
    let cnts = obs.lock().unwrap().clone();
    assert!(cnts.len() == 4 && cnts[3] == vec![0, 1, 1, 1]);
    let rec = eng.session("s-k3").unwrap();
    let um: Vec<_> = rec
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .collect();
    assert_eq!(um.len(), 4);
    assert!(um.iter().all(|m| {
        m.content
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. }))
    }));
    let hp = crate::session::SessionIndex::path(&root);
    let raw = std::fs::read_to_string(&hp).unwrap();
    assert!(raw.contains("\"image\"") && !raw.contains("data:image"));
    assert!(!raw.contains("iVBORw0KGgo"));
    let _ = std::fs::remove_dir_all(&root);
}
