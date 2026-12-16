//! White-box `loop_runner` unit tests exercising module-private helpers
//! (`repair_tool_call_history`, `to_agent_message`, `to_host_messages`,
//! `compact_context_messages`, `SameErrorTrip`, `breaker_log_target`,
//! `TOOL_TURN_STEERING_*`, `failure_detail`).
//!
//! Pure public-API black-box tests live in `crates/flowy-agent-core/tests/loop_runner.rs`.

use super::{
    LoopOutcome, ModelRoute, SameErrorTrip, TurnRequest, breaker_log_target,
    repair_tool_call_history, run_turn, to_agent_message, to_host_messages,
};
use crate::types::{CancelToken, ContentBlock, Message, MessageSource, Role};
use rpi_agent::{AgentMessage, CollectorEmitter};
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    StopReason,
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
    let truncated_only = super::compact_segmented_history(
        messages.clone(),
        super::CompactionPolicy::for_context_window(0),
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

    // Tight budget folds oldest turns into a checkpoint without leaving an orphaned ToolResult.
    let tightened = super::compact_segmented_history(
        messages,
        super::CompactionPolicy::from_trigger_tokens(512),
    );
    assert!(tightened.len() <= 3);
    assert!(!matches!(
        tightened.first(),
        Some(AgentMessage::ToolResult(_))
    ));
    assert!(!matches!(
        tightened.get(1),
        Some(AgentMessage::ToolResult(_))
    ));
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
                arguments: serde_json::json!({"step": idx}),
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

/// Streams a tool call for `noop_tool` until the final-turn steering notice is
/// injected, in which case it replies with a plain-text final answer while
/// verifying L0 tool definitions stay frozen across turns.
type RequestLog = Arc<std::sync::Mutex<Vec<(Vec<String>, bool)>>>;

fn tool_unless_final_notice_stream(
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
        log.lock().unwrap().push((names, saw_final));
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if saw_final {
            msg.content = vec![Content::text("grounded final answer")];
            msg.stop_reason = StopReason::Stop;
        } else {
            msg.content = vec![Content::ToolCall(rpi_ai::types::ToolCall {
                kind: rpi_ai::types::ToolCallType,
                id: format!("final-call-{idx}"),
                name: "noop_tool".into(),
                arguments: serde_json::json!({"step": idx}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
        }
        let reason = if saw_final {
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
async fn final_turn_freezes_tools_and_converts_cap_into_grounded_answer() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let log: RequestLog = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stream =
        tool_unless_final_notice_stream(Arc::clone(&calls), Arc::clone(&log));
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
    assert_eq!(result.cache_telemetry.prefix_drift_count, 0);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        super::MAX_TOOL_TURNS_PER_SUBMISSION
    );
    let log = log.lock().unwrap().clone();
    for (idx, (names, saw_final)) in log.iter().enumerate() {
        assert_eq!(
            names,
            &vec!["noop_tool".to_owned()],
            "turn {idx} must preserve frozen L0 tools[]"
        );
        if idx + 1 < super::MAX_TOOL_TURNS_PER_SUBMISSION {
            assert!(!saw_final, "turn {idx} must not see the final notice");
        } else {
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
                project_session_id: None,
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

#[test]
fn to_agent_message_keeps_automation_result_and_skips_reminder() {
    use crate::types::{AutomationResultMetadata, AutomationRunOutcome};

    let auto_msg = Message {
        id: "auto-1".into(),
        role: Role::User,
        content: vec![ContentBlock::text(
            "[Scheduled automation result]\nDaily report body",
        )],
        source: MessageSource::AutomationResult(Box::new(
            AutomationResultMetadata {
                automation_id: "a1".into(),
                run_id: "r1".into(),
                title: "Daily".into(),
                outcome: AutomationRunOutcome::Succeeded,
                started_at_ms: Some(1_000),
                duration_secs: Some(5),
                prompt: "Run daily report".into(),
                full_body: None,
            },
        )),
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let converted = to_agent_message(&auto_msg)
        .expect("automation result conversion succeeds")
        .expect("automation result must remain in model context");
    let AgentMessage::User(user_msg) = converted else {
        panic!("expected user agent message for automation result");
    };
    assert_eq!(
        user_msg.content,
        rpi_ai::types::UserContent::Text(
            "[Scheduled automation result]\nDaily report body".into()
        )
    );

    let reminder_msg = Message {
        id: "rem-1".into(),
        role: Role::User,
        content: vec![ContentBlock::text("Drink water")],
        source: MessageSource::Reminder {
            automation_id: "a2".into(),
            run_id: "r2".into(),
            title: "Hydrate".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    assert!(
        to_agent_message(&reminder_msg)
            .expect("reminder conversion succeeds")
            .is_none(),
        "persisted reminders must never enter outbound LLM prompts"
    );
}

#[test]
fn prepare_outbound_inputs_compacts_older_automation_results_past_three() {
    use crate::types::{AutomationResultMetadata, AutomationRunOutcome};

    let make_body = |tag: &str| {
        format!("{tag}-START {} {tag}-TAIL-MARKER", "内容".repeat(200))
    };
    let mk_typed = |idx: usize, outcome: AutomationRunOutcome, body: String| {
        Message {
            id: format!("auto-{idx}"),
            role: Role::User,
            content: vec![ContentBlock::text(format!(
                "[Scheduled automation result]\nTask {idx} (succeeded, 5s)\n\n{body}"
            ))],
            source: MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: format!("a-{idx}"),
                    run_id: format!("r-{idx}"),
                    title: format!("Task {idx}"),
                    outcome,
                    started_at_ms: Some(1_000),
                    duration_secs: Some(5),
                    prompt: format!("Prompt {idx}"),
                    full_body: None,
                },
            )),
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }
    };
    let legacy_oldest = Message {
        id: "auto-1".into(),
        role: Role::User,
        content: vec![ContentBlock::text(format!(
            "[Scheduled automation result]\nLegacy Digest\n\n{}",
            make_body("RUN1")
        ))],
        source: MessageSource::SystemEvent {
            event_kind: "automation_result".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let user_turn = Message {
        id: "u-mid".into(),
        role: Role::User,
        content: vec![ContentBlock::text("regular user question")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let history = vec![
        legacy_oldest,
        mk_typed(2, AutomationRunOutcome::Failed, make_body("RUN2")),
        user_turn,
        mk_typed(3, AutomationRunOutcome::Succeeded, make_body("RUN3")),
        mk_typed(4, AutomationRunOutcome::Interrupted, make_body("RUN4")),
        mk_typed(5, AutomationRunOutcome::Succeeded, make_body("RUN5")),
    ];
    let snapshot_before = history.clone();

    let prepared =
        super::prepare_outbound_inputs(&history, "follow up", &[], false)
            .expect("prepare outbound inputs succeeds");
    assert_eq!(
        history, snapshot_before,
        "persisted history messages must never be mutated"
    );
    assert_eq!(prepared.history.len(), 6);

    let texts: Vec<String> = prepared
        .history
        .iter()
        .map(|msg| match msg {
            AgentMessage::User(u) => super::user_text(&u.content),
            other => panic!("expected user message, got {other:?}"),
        })
        .collect();

    // Oldest 2 (indices 0 and 1) are compacted: 1-line header + <=240-char UTF-8 safe summary.
    for (idx, tag) in [(0, "RUN1"), (1, "RUN2")] {
        let lines: Vec<&str> = texts[idx].lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "compacted entry {idx} should be header + 1-line summary: {:?}",
            texts[idx]
        );
        assert!(lines[0].contains("[Scheduled automation result (summary)]"));
        assert!(lines[1].contains(&format!("{tag}-START")));
        assert!(
            !texts[idx].contains(&format!("{tag}-TAIL-MARKER")),
            "compacted entry {idx} must trim tail"
        );
        // 240 chars + trailing ellipsis.
        assert!(
            lines[1].chars().count() <= 241,
            "summary exceeded 240 chars + ellipsis: {}",
            lines[1].chars().count()
        );
        assert!(
            !texts[idx].contains('\u{00b7}'),
            "compacted entry must not introduce U+00B7 middle dots"
        );
    }
    assert!(texts[1].contains("Task 2 (failed, 5s)"));
    assert_eq!(texts[2], "regular user question");

    // Latest 3 (indices 3, 4, 5) remain completely intact at full length.
    for (idx, tag) in [(3, "RUN3"), (4, "RUN4"), (5, "RUN5")] {
        assert!(
            texts[idx].contains(&format!("{tag}-TAIL-MARKER")),
            "recent entry {idx} must stay at full text"
        );
    }
}

#[tokio::test]
async fn sidecar_completions_emit_normalized_telemetry_including_retry_and_cancel()
 {
    use crate::invocation_telemetry::{
        InvocationTelemetryKind, InvocationTelemetryStatus,
    };
    use rpi_ai::types::{
        Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
        ErrorReason, StopReason, ToolCall, ToolCallType, Usage,
    };

    // 1. complete_text_with_stream_and_telemetry records tokens, request_id,
    //    turn_index=0, turn_id, and http_status=200.
    let text_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            1,
        );
        msg.response_id = Some("req-title-1".to_owned());
        msg.content = vec![Content::text("Quarterly Deck")];
        msg.stop_reason = StopReason::Stop;
        msg.usage = Usage {
            input: 40,
            output: 5,
            cache_read: 10,
            ..Usage::zero()
        };
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::TextDelta {
                    content_index: 0,
                    delta: "Quarterly Deck".to_owned(),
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
    let route = ModelRoute {
        provider: "flowy".to_owned(),
        model: "flowy-fast".to_owned(),
        turn_id: Some("turn-title-0".to_owned()),
        ..ModelRoute::default()
    };
    let (text_res, text_recs) = super::complete_text_with_stream_and_telemetry(
        Some("title-s1".to_owned()),
        "summarize",
        "hello",
        route.clone(),
        text_stream,
        CancelToken::new(),
        0,
    )
    .await;
    assert_eq!(text_res.as_deref(), Ok("Quarterly Deck"));
    assert_eq!(text_recs.len(), 1);
    assert_eq!(text_recs[0].kind, InvocationTelemetryKind::LlmCall);
    assert_eq!(text_recs[0].status, InvocationTelemetryStatus::Ok);
    assert_eq!(text_recs[0].turn_index, 0);
    assert_eq!(text_recs[0].turn_id.as_deref(), Some("turn-title-0"));
    assert_eq!(text_recs[0].request_id.as_deref(), Some("req-title-1"));
    assert_eq!(text_recs[0].input_tokens, Some(50));
    assert_eq!(text_recs[0].cache_read_tokens, Some(10));
    assert_eq!(text_recs[0].output_tokens, Some(5));
    assert_eq!(text_recs[0].http_status, Some(200));
    assert!(text_recs[0].is_sidecar);

    // 2. complete_structured_with_streams_and_telemetry records BOTH the
    //    tool_choice 400 rejection AND the unpinned fallback success.
    let rejected_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut err = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            1,
        );
        err.stop_reason = StopReason::Error;
        err.error_message = Some(
            r#"http error 400: {"error":{"code":"invalid_tool_choice","message":"tool_choice unsupported"}}"#
                .to_owned(),
        );
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Error {
                    reason: ErrorReason::Error,
                    error: err,
                })
                .await;
        });
        consumer
    });
    let fallback_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            2,
        );
        msg.response_id = Some("req-fallback-2".to_owned());
        msg.stop_reason = StopReason::ToolUse;
        msg.content = vec![Content::ToolCall(ToolCall {
            kind: ToolCallType,
            id: "call-1".to_owned(),
            name: "submit_verdict".to_owned(),
            arguments: serde_json::json!({"ok": true}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        msg.usage = Usage {
            input: 80,
            output: 12,
            ..Usage::zero()
        };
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
    let req = super::StructuredRequest {
        session_id: Some("l3-retry".to_owned()),
        system: "verify".to_owned(),
        prompt: "deck".to_owned(),
        tool_name: "submit_verdict".to_owned(),
        tool_description: "submit".to_owned(),
        schema: serde_json::json!({"type": "object"}),
        route: ModelRoute {
            provider: "flowy".to_owned(),
            model: "flowy-l3".to_owned(),
            turn_id: Some("turn-l3-retry".to_owned()),
            ..ModelRoute::default()
        },
        signal: CancelToken::new(),
    };
    let (retry_res, retry_recs) =
        super::complete_structured_with_streams_and_telemetry(
            req,
            rejected_stream,
            move || fallback_stream,
            2,
        )
        .await;
    assert_eq!(retry_res, Ok(serde_json::json!({"ok": true})));
    assert_eq!(retry_recs.len(), 2);
    assert_eq!(retry_recs[0].status, InvocationTelemetryStatus::Error);
    assert_eq!(retry_recs[0].http_status, Some(400));
    assert_eq!(retry_recs[0].turn_index, 2);
    assert_eq!(retry_recs[1].status, InvocationTelemetryStatus::Ok);
    assert_eq!(retry_recs[1].http_status, Some(200));
    assert_eq!(retry_recs[1].request_id.as_deref(), Some("req-fallback-2"));
    assert_eq!(retry_recs[1].turn_index, 2);
    assert!(retry_recs[0].is_sidecar);
    assert!(retry_recs[1].is_sidecar);

    // 3. Mid-stream cancel produces exactly 1 Aborted record (never dropped).
    let cancel = CancelToken::new();
    let cancel_trigger = cancel.clone();
    let stalled_stream = rpi_agent::stream_fn(move |_, _, _| {
        let (producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let trigger = cancel_trigger.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            trigger.cancel();
            // Keep producer alive past cancel so `flush_in_flight_aborted` settles it.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            drop(producer);
        });
        consumer
    });
    let cancel_req = super::StructuredRequest {
        session_id: Some("l3-cancel".to_owned()),
        system: "verify".to_owned(),
        prompt: "deck".to_owned(),
        tool_name: "submit_verdict".to_owned(),
        tool_description: "submit".to_owned(),
        schema: serde_json::json!({"type": "object"}),
        route: ModelRoute {
            provider: "flowy".to_owned(),
            model: "flowy-l3".to_owned(),
            turn_id: Some("turn-l3-cancel".to_owned()),
            ..ModelRoute::default()
        },
        signal: cancel,
    };
    let (cancel_res, cancel_recs) =
        super::complete_structured_with_streams_and_telemetry(
            cancel_req,
            stalled_stream,
            || crate::transport::echo_stream_fn(String::new()),
            4,
        )
        .await;
    assert!(cancel_res.is_err());
    assert_eq!(cancel_recs.len(), 1);
    assert_eq!(cancel_recs[0].status, InvocationTelemetryStatus::Aborted);
    assert_eq!(cancel_recs[0].turn_index, 4);
    assert_eq!(cancel_recs[0].turn_id.as_deref(), Some("turn-l3-cancel"));
    assert!(cancel_recs[0].is_sidecar);
}
