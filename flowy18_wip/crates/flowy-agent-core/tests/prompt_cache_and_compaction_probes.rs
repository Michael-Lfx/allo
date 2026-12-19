//! Stage-0 empirical probes & permanent regression suite for:
//! 1. Frozen tool definitions on `final_at` turns (`prefix_drift_count == 0`).
//! 2. Sidecar cache-key namespace isolation & `CacheRetention::None`.
//! 3. 150K evidence-anchored segmented compaction capping 1M-window routes.

#![expect(
    clippy::unwrap_used,
    reason = "integration test probes assert invariants directly"
)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flowy_agent_core::loop_runner::{
    LoopOutcome, ModelRoute, StructuredRequest, TurnRequest,
    complete_structured_with_stream, run_turn,
};
use flowy_agent_core::tools::{RegistryTool, ToolDefinition, ToolRegistry};
use flowy_agent_core::types::{
    CancelToken, ContentBlock, Message, MessageSource, Role,
    ToolExecutionResult, ToolRunContext,
};
use rpi_agent::{AgentTool, CollectorEmitter};
use rpi_ai::provider::CacheRetention;
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    Message as RpiMessage, StopReason, ToolCall, ToolCallType, UserContent,
};

#[path = "prompt_cache_and_compaction_probes/ephemeral.rs"]
mod ephemeral;

fn test_route(context_window: u64) -> ModelRoute {
    ModelRoute {
        provider: "flowy".into(),
        model: "AIPC-test-model".into(),
        base_url: "https://example.invalid/v1".into(),
        context_window,
        max_tokens: 4096,
        turn_id: Some("turn-probe-1".into()),
        session_id: Some("sess-main-123".into()),
        supports_vision: false,
        thinking: None,
        thinking_wire: None,
    }
}

fn make_tool(
    name: &str,
    read_only: bool,
    hits: Arc<AtomicUsize>,
) -> Arc<dyn AgentTool> {
    let reg = ToolRegistry::new();
    let label = name.to_owned();
    let def = Arc::new(
        ToolDefinition::new(
            name,
            "probe tool",
            serde_json::json!({ "type": "object", "properties": {} }),
            move |_args, _ctx| {
                let hits = Arc::clone(&hits);
                let label = label.clone();
                Box::pin(async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    ToolExecutionResult::success_text(
                        format!("{label}-ok"),
                        serde_json::json!({}),
                    )
                })
            },
        )
        .with_read_only(read_only),
    );
    reg.register(Arc::clone(&def));
    Arc::new(
        RegistryTool::new(
            reg,
            def,
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: None,
                cwd: None,
                todos: None,
                submission_id: None,
                session_origin:
                    flowy_agent_core::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            },
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn probe_final_turn_keeps_tool_definitions_frozen_and_blocks_readonly_execution()
 {
    let scan_hits = Arc::new(AtomicUsize::new(0));
    let write_hits = Arc::new(AtomicUsize::new(0));
    let seen_tools: Arc<Mutex<Vec<Vec<String>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let seen_tools_c = Arc::clone(&seen_tools);
    let call_idx = Arc::new(AtomicUsize::new(0));
    let call_idx_c = Arc::clone(&call_idx);

    let stream = rpi_agent::stream_fn(move |model, context, _options| {
        let idx = call_idx_c.fetch_add(1, Ordering::SeqCst);
        let names: Vec<String> =
            context.tools.iter().map(|t| t.name.clone()).collect();
        seen_tools_c.lock().unwrap().push(names);

        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        // Keep attempting read-only `scan` on every turn including the final turn.
        msg.content = vec![Content::ToolCall(ToolCall {
            kind: ToolCallType,
            id: format!("scan-{idx}"),
            name: "scan".into(),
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

    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id: Some("sess-frozen-tools".into()),
            system: "Static L0 system".into(),
            history: Vec::new(),
            prompt: "keep scanning".into(),
            route: test_route(200_000),
            tools: vec![
                make_tool("scan", true, Arc::clone(&scan_hits)),
                make_tool("write_step", false, Arc::clone(&write_hits)),
            ],
            read_only_tools: HashSet::from(["scan".to_owned()]),
            max_turns: Some(3),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    let recorded = seen_tools.lock().unwrap().clone();
    assert!(
        recorded.len() >= 3,
        "expected 3 turns up to max_turns, got {recorded:?}"
    );
    let expected = vec!["scan".to_owned(), "write_step".to_owned()];
    for (turn_i, tools) in recorded.iter().enumerate() {
        assert_eq!(
            tools, &expected,
            "turn {turn_i} mutated tool list (breaks L0 KV cache): {recorded:?}"
        );
    }
    assert_eq!(
        result.cache_telemetry.prefix_drift_count, 0,
        "L0 tool manifest must never drift on final_at turn"
    );
    // Final turn must still physically deny read-only `scan` execution (turns 0 & 1 ran, turn 2 blocked).
    assert_eq!(
        scan_hits.load(Ordering::SeqCst),
        2,
        "read-only `scan` must execute on turns 0-1 and be blocked on final turn 2"
    );
    assert_eq!(result.outcome, LoopOutcome::Failed);
}

#[tokio::test]
async fn probe_sidecar_isolates_cache_key_and_disables_cache_retention() {
    let captured_sid: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let captured_ret: Arc<Mutex<Option<CacheRetention>>> =
        Arc::new(Mutex::new(None));
    let sid_c = Arc::clone(&captured_sid);
    let ret_c = Arc::clone(&captured_ret);

    let stream = rpi_agent::stream_fn(move |model, _context, options| {
        *sid_c.lock().unwrap() = options.session_id.clone();
        *ret_c.lock().unwrap() = Some(options.cache_retention);

        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::ToolCall(ToolCall {
            kind: ToolCallType,
            id: "verdict-1".into(),
            name: "submit_semantic_verdict".into(),
            arguments: serde_json::json!({ "ok": true, "issues": [] }),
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

    let _val = complete_structured_with_stream(
        StructuredRequest {
            session_id: Some("sess-main-123".into()),
            system: "L3 verifier".into(),
            prompt: "check".into(),
            tool_name: "submit_semantic_verdict".into(),
            tool_description: "verdict".into(),
            schema: serde_json::json!({ "type": "object" }),
            route: test_route(200_000),
            signal: CancelToken::new(),
        },
        stream,
    )
    .await
    .unwrap();

    let sent_sid = captured_sid.lock().unwrap().clone().unwrap_or_default();
    let sent_ret = captured_ret.lock().unwrap().unwrap();
    assert_ne!(
        sent_sid, "sess-main-123",
        "sidecar must never reuse raw main session_id cache key"
    );
    assert!(
        sent_sid.len() <= 64 && sent_sid.starts_with("h:"),
        "sidecar cache key must be namespaced <=64B hash, got `{sent_sid}`"
    );
    assert_eq!(
        sent_ret,
        CacheRetention::None,
        "one-shot sidecar must set CacheRetention::None"
    );
}

fn rpi_messages_text(messages: &[RpiMessage]) -> String {
    let mut out = String::new();
    for msg in messages {
        match msg {
            RpiMessage::User(u) => match &u.content {
                UserContent::Text(t) => {
                    out.push_str(t);
                    out.push('\n');
                }
                UserContent::Blocks(bs) => {
                    for b in bs {
                        if let Content::Text(t) = b {
                            out.push_str(&t.text);
                            out.push('\n');
                        }
                    }
                }
            },
            RpiMessage::Assistant(a) => {
                for b in &a.content {
                    if let Content::Text(t) = b {
                        out.push_str(&t.text);
                        out.push('\n');
                    }
                }
            }
            RpiMessage::ToolResult(r) => {
                for b in &r.content {
                    if let Content::Text(t) = b {
                        out.push_str(&t.text);
                        out.push('\n');
                    }
                }
            }
        }
    }
    out
}

#[tokio::test]
async fn probe_150k_segmented_compaction_caps_1m_window_and_emits_checkpoint() {
    // Build a ~175K-token history (~700,000 ASCII chars) on a 1,000,000-token model.
    let mut history: Vec<Message> = Vec::new();
    history.push(Message {
        id: "u-0".into(),
        role: Role::User,
        content: vec![ContentBlock::text(
            "ANCHOR_GOAL_Q3_REVENUE_2026: Update Q3 revenue workbook and keep all formulas intact.",
        )],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    history.push(Message {
        id: "a-0".into(),
        role: Role::Assistant,
        content: vec![ContentBlock::ToolCall {
            id: "call-write-1".into(),
            name: "write_file".into(),
            arguments: r#"{"path":"reports/q3.xlsx","content":"data"}"#.into(),
        }],
        source: MessageSource::Model {
            provider: "flowy".into(),
            model: "test".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    history.push(Message {
        id: "t-0".into(),
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_call_id: "call-write-1".into(),
            content: vec![ContentBlock::text("wrote reports/q3.xlsx")],
            is_error: Some(false),
            artifact: None,
        }],
        source: MessageSource::Tool {
            tool: "write_file".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    let filler = "x".repeat(17_500);
    for i in 1..=20 {
        history.push(Message {
            id: format!("u-{i}"),
            role: Role::User,
            content: vec![ContentBlock::text(format!(
                "Turn {i} user input: {filler}"
            ))],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        history.push(Message {
            id: format!("a-{i}"),
            role: Role::Assistant,
            content: vec![ContentBlock::text(format!(
                "Turn {i} assistant reply: {filler}"
            ))],
            source: MessageSource::Model {
                provider: "flowy".into(),
                model: "test".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
    }

    let captured_msgs: Arc<Mutex<Vec<RpiMessage>>> =
        Arc::new(Mutex::new(Vec::new()));
    let captured_c = Arc::clone(&captured_msgs);
    let stream = rpi_agent::stream_fn(move |model, context, _options| {
        *captured_c.lock().unwrap() = context.messages.clone();
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        msg.content = vec![Content::text("ok")];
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

    let (emitter, _events) = CollectorEmitter::new();
    let _res = run_turn(
        TurnRequest {
            session_id: Some("sess-150k-probe".into()),
            system: "Static L0".into(),
            history,
            prompt: "Continue final polish.".into(),
            route: test_route(1_000_000),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    let msgs = captured_msgs.lock().unwrap().clone();
    let full_text = rpi_messages_text(&msgs);
    let outbound_chars = full_text.chars().count();
    assert!(
        outbound_chars <= 560_000,
        "1M-window model must still compact under 150K-token ceiling (~<=560K ASCII chars), got {outbound_chars} chars"
    );
    assert!(
        full_text.contains("<conversation-checkpoint>"),
        "compacted history must emit a byte-stable <conversation-checkpoint> instead of FIFO dropping head"
    );
    assert!(
        full_text.contains("ANCHOR_GOAL_Q3_REVENUE_2026"),
        "checkpoint must preserve Turn 1 original goal"
    );
    assert!(
        full_text.contains("reports/q3.xlsx"),
        "checkpoint must preserve program-authoritative modified file anchor"
    );
}
