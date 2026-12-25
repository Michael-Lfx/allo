//! Stage-0 empirical probes & permanent regression suite for:
//! 1. Frozen tool definitions on `final_at` turns (`prefix_drift_count == 0`).
//! 2. Sidecar cache-key namespace isolation & `CacheRetention::None`.
//! 3. Evidence-anchored segmented compaction under the frozen 300K hard cap:
//!    explicit 150K routes compact ~175K loads, while 1M routes do not cut
//!    ~175K at the legacy 150K ceiling and compact once load exceeds 300K.

#![expect(
    clippy::unwrap_used,
    reason = "integration test probes assert invariants directly"
)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flowy_agent_core::loop_runner::{
    LoopOutcome, MESSAGE_OVERHEAD, ModelRoute, StructuredRequest, TurnRequest,
    complete_structured_with_stream, estimate_text_tokens, run_turn,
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

fn push_filler_turns(
    history: &mut Vec<Message>,
    turns: std::ops::RangeInclusive<usize>,
) {
    let filler = "x".repeat(17_500);
    for i in turns {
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
}

fn anchored_goal_history() -> Vec<Message> {
    vec![
        Message {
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
        },
        Message {
            id: "a-0".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::ToolCall {
                id: "call-write-1".into(),
                name: "write_file".into(),
                arguments: r#"{"path":"reports/q3.xlsx","content":"data"}"#
                    .into(),
            }],
            source: MessageSource::Model {
                provider: "flowy".into(),
                model: "test".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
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
        },
    ]
}

/// Original ~175K-token load (~700,000 ASCII chars of filler + anchors).
fn base_175k_history() -> Vec<Message> {
    let mut history = anchored_goal_history();
    push_filler_turns(&mut history, 1..=20);
    history
}

fn host_blocks_est_tokens(blocks: &[ContentBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } | ContentBlock::Reasoning { text } => {
                estimate_text_tokens(text)
            }
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => {
                estimate_text_tokens(id)
                    + estimate_text_tokens(name)
                    + estimate_text_tokens(arguments)
                    + 16
            }
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                ..
            } => {
                host_blocks_est_tokens(content)
                    + estimate_text_tokens(tool_call_id)
            }
            ContentBlock::Image { .. } => 1_024,
        })
        .sum()
}

fn host_history_est_tokens(history: &[Message]) -> usize {
    history
        .iter()
        .map(|m| host_blocks_est_tokens(&m.content) + MESSAGE_OVERHEAD)
        .sum()
}

fn rpi_blocks_est_tokens(blocks: &[Content]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            Content::Text(t) => estimate_text_tokens(&t.text),
            Content::Thinking(t) => estimate_text_tokens(&t.thinking),
            Content::ToolCall(c) => {
                estimate_text_tokens(&c.id)
                    + estimate_text_tokens(&c.name)
                    + estimate_text_tokens(&c.arguments.to_string())
                    + 16
            }
            Content::Image(_) => 0,
        })
        .sum()
}

/// Approximate full-request envelope (messages + system + 4,096 output reserve
/// + 4,000 safety margin) matching `test_route` `max_tokens = 4_096`.
fn rpi_envelope_est_tokens(
    messages: &[RpiMessage],
    system_prompt: &str,
) -> usize {
    let system_tokens = if system_prompt.is_empty() {
        0
    } else {
        estimate_text_tokens(system_prompt) + MESSAGE_OVERHEAD
    };
    let message_tokens: usize = messages
        .iter()
        .map(|m| match m {
            RpiMessage::User(u) => match &u.content {
                UserContent::Text(t) => {
                    estimate_text_tokens(t) + MESSAGE_OVERHEAD
                }
                UserContent::Blocks(bs) => {
                    rpi_blocks_est_tokens(bs) + MESSAGE_OVERHEAD
                }
            },
            RpiMessage::Assistant(a) => {
                rpi_blocks_est_tokens(&a.content) + MESSAGE_OVERHEAD
            }
            RpiMessage::ToolResult(r) => {
                rpi_blocks_est_tokens(&r.content)
                    + estimate_text_tokens(&r.tool_call_id)
                    + estimate_text_tokens(&r.tool_name)
                    + MESSAGE_OVERHEAD
            }
        })
        .sum();
    system_tokens + message_tokens + 4_096 + 4_000
}

async fn run_probe_turn(
    session_id: &str,
    history: Vec<Message>,
    context_window: u64,
) -> (LoopOutcome, Vec<RpiMessage>) {
    let captured_msgs: Arc<Mutex<Vec<RpiMessage>>> =
        Arc::new(Mutex::new(Vec::new()));
    let captured_c = Arc::clone(&captured_msgs);
    let stream = rpi_agent::stream_fn(move |model, context, _options| {
        (*captured_c.lock().unwrap()).clone_from(&context.messages);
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
    let res = run_turn(
        TurnRequest {
            session_id: Some(session_id.into()),
            system: "Static L0".into(),
            history,
            prompt: "Continue final polish.".into(),
            route: test_route(context_window),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    let msgs = captured_msgs.lock().unwrap().clone();
    (res.outcome, msgs)
}

fn checkpoint_body(full_text: &str) -> &str {
    full_text
        .split("<conversation-checkpoint>")
        .nth(1)
        .and_then(|rest| rest.split("</conversation-checkpoint>").next())
        .unwrap_or("")
}

/// All original checkpoint evidence assertions from the 150K probe.
fn assert_checkpoint_evidence(full_text: &str) {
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

#[tokio::test]
async fn probe_150k_route_compacts_175k_and_emits_checkpoint() {
    // Explicit 150,000-token route carrying the original ~175K load.
    let history = base_175k_history();
    let input_tokens = host_history_est_tokens(&history);
    assert!(
        (150_000..200_000).contains(&input_tokens),
        "fixture precondition: ~175K input tokens, got {input_tokens}"
    );

    let (outcome, msgs) =
        run_probe_turn("sess-150k-probe", history, 150_000).await;
    assert_eq!(outcome, LoopOutcome::Completed);
    assert!(
        !msgs.is_empty(),
        "provider must receive compacted 150K request"
    );

    let full_text = rpi_messages_text(&msgs);
    let outbound_chars = full_text.chars().count();
    assert!(
        outbound_chars <= 560_000,
        "150K-window model must compact under 150K-token ceiling (~<=560K ASCII chars), got {outbound_chars} chars"
    );
    assert_checkpoint_evidence(&full_text);
    assert!(
        checkpoint_body(&full_text).contains("ANCHOR_GOAL_Q3_REVENUE_2026"),
        "original goal must live inside the checkpoint body, not only raw tail"
    );
    assert!(
        rpi_envelope_est_tokens(&msgs, "Static L0") <= 150_000,
        "outbound full request envelope must fit the 150K hard window"
    );
}

#[tokio::test]
async fn probe_1m_route_uses_300k_ceiling_instead_of_legacy_150k_cut() {
    // Case A: the same ~175K load on a 1M route is not mis-cut at legacy 150K.
    let base_history = base_175k_history();
    let (outcome_175k, msgs_175k) =
        run_probe_turn("sess-1m-175k-probe", base_history.clone(), 1_000_000)
            .await;
    assert_eq!(outcome_175k, LoopOutcome::Completed);
    assert!(
        !msgs_175k.is_empty(),
        "provider must receive non-empty 1M-route request for ~175K load"
    );

    let text_175k = rpi_messages_text(&msgs_175k);
    let chars_175k = text_175k.chars().count();
    assert!(
        !text_175k.contains("<conversation-checkpoint>"),
        "1M route at ~175K input tokens must stay below the 300K-ceiling soft trigger"
    );
    assert!(
        chars_175k > 560_000,
        "1M route ~175K history must not be cut to the legacy 150K ~560K-char budget, got {chars_175k} chars"
    );
    assert!(
        text_175k.contains("ANCHOR_GOAL_Q3_REVENUE_2026"),
        "uncompacted 1M history must preserve Turn 1 original goal"
    );
    assert!(
        text_175k.contains("reports/q3.xlsx"),
        "uncompacted 1M history must preserve modified file anchor"
    );
    assert!(
        text_175k.contains("wrote reports/q3.xlsx"),
        "uncompacted 1M history must keep original file-write tool result verbatim"
    );
    assert!(
        text_175k.contains("Turn 20 user input")
            && text_175k.contains("Turn 20 assistant reply"),
        "uncompacted 1M history must retain recent history turns"
    );
    assert!(
        rpi_envelope_est_tokens(&msgs_175k, "Static L0") <= 300_000,
        "uncompacted ~175K 1M request must already fit the 300K budget"
    );

    // Case B: grow the same ~175K fixture past 300K tokens on the 1M route.
    let mut over_history = base_history;
    push_filler_turns(&mut over_history, 21..=40);
    let over_tokens = host_history_est_tokens(&over_history);
    assert!(
        over_tokens > 300_000,
        "fixture precondition: extended load must exceed 300K tokens, got {over_tokens}"
    );

    let (outcome_over, msgs_over) =
        run_probe_turn("sess-1m-over300k-probe", over_history, 1_000_000).await;
    assert_eq!(outcome_over, LoopOutcome::Completed);
    assert!(
        !msgs_over.is_empty(),
        "provider must receive compacted <=300K request"
    );

    let text_over = rpi_messages_text(&msgs_over);
    assert_checkpoint_evidence(&text_over);
    let cp = checkpoint_body(&text_over);
    assert!(
        cp.contains("ANCHOR_GOAL_Q3_REVENUE_2026"),
        "checkpoint goal section must retain original goal after >300K compaction"
    );
    let file_writes = cp
        .split("<historical-file-writes>")
        .nth(1)
        .and_then(|rest| rest.split("</historical-file-writes>").next())
        .unwrap_or("");
    assert!(
        file_writes.contains("reports/q3.xlsx"),
        "checkpoint historical file-write log must retain reports/q3.xlsx, got: {file_writes}"
    );
    assert!(
        cp.contains("user input:"),
        "checkpoint must retain compacted human history evidence (Section 3 turn log)"
    );
    assert!(
        text_over.contains("Turn 40 assistant reply"),
        "compaction must keep the most recent uncompacted history tail alongside the checkpoint"
    );
    assert!(
        rpi_envelope_est_tokens(&msgs_over, "Static L0") <= 300_000,
        "1M route compacted request must fit the 300K hard window budget (envelope={})",
        rpi_envelope_est_tokens(&msgs_over, "Static L0")
    );
}
