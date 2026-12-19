//! Red-test-first acceptance & hostile regression suite for PR-1 (DM-01..DM-04):
//! - DM-01: Paired file writes (incl. Office tools), non-masquerading failed, unpaired, `validate_only`, and preflight calls, honest non-delivery labels.
//! - DM-02: Task goal + unoverridden formula constraint + chronological 32万->33万 corrections across >6 filler turns & multiple compactions, excluding trial estimates, assistant prose, Standing Facts, and Decisions & Milestones.
//! - DM-03: Host provenance preserved before codec loss; `AutomationResult`, `CardResume`, `SystemEvent`, restarted/derived Worker instructions, and unknown User-role messages never enter human directives.
//! - DM-04: Full-request budget (system + tools + images + text + checkpoint + `dynamic_context_tail` + output reserve), prefix stability when fitting, re-cut or explicit fail-closed rejection when overflowing, and honest Thinking pruning preserving active protocol fields & tool pairing.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test helpers assert invariants directly"
)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flowy_agent_core::engine::{Engine, EngineConfig, TurnObserver};
use flowy_agent_core::loop_runner::{
    IncompleteStopReason, LoopOutcome, ModelRoute, TurnRequest, run_turn,
};
use flowy_agent_core::session::{SessionOrigin, SessionRole, WorkAccessMode};
use flowy_agent_core::tools::{RegistryTool, ToolDefinition, ToolRegistry};
use flowy_agent_core::types::{
    AutomationResultMetadata, AutomationRunOutcome, CancelToken, ContentBlock,
    Message, MessageSource, Role, ToolExecutionResult, ToolRunContext,
};
use rpi_agent::{AgentTool, CollectorEmitter};
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    Message as RpiMessage, StopReason, ThinkingContent, ThinkingContentType,
    ToolCall, ToolCallType, UserContent,
};

struct NoopObserver;
impl TurnObserver for NoopObserver {}

struct ScratchDir(std::path::PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "flowy-pr1-dm-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn route_with_window(context_window: u64, max_tokens: u64) -> ModelRoute {
    ModelRoute {
        provider: "flowy".into(),
        model: "AIPC-test-model".into(),
        base_url: "https://example.invalid/v1".into(),
        context_window,
        max_tokens,
        turn_id: Some("turn-dm-1".into()),
        session_id: Some("sess-dm-1".into()),
        supports_vision: false,
        thinking: None,
        thinking_wire: None,
    }
}

fn host_user(id: &str, text: &str) -> Message {
    Message {
        id: id.into(),
        role: Role::User,
        content: vec![ContentBlock::text(text)],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn host_assistant(id: &str, text: &str) -> Message {
    Message {
        id: id.into(),
        role: Role::Assistant,
        content: vec![ContentBlock::text(text)],
        source: MessageSource::Model {
            provider: "flowy".into(),
            model: "test".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn host_tool_call(
    id: &str,
    call_id: &str,
    name: &str,
    args: &serde_json::Value,
) -> Message {
    Message {
        id: id.into(),
        role: Role::Assistant,
        content: vec![ContentBlock::ToolCall {
            id: call_id.into(),
            name: name.into(),
            arguments: args.to_string(),
        }],
        source: MessageSource::Model {
            provider: "flowy".into(),
            model: "test".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn host_tool_result(
    id: &str,
    call_id: &str,
    name: &str,
    text: &str,
    is_error: bool,
) -> Message {
    Message {
        id: id.into(),
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_call_id: call_id.into(),
            content: vec![ContentBlock::text(text)],
            is_error: Some(is_error),
            artifact: None,
        }],
        source: MessageSource::Tool { tool: name.into() },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn capturing_ok_stream(
    captured: Arc<Mutex<Vec<RpiMessage>>>,
    calls: Arc<AtomicUsize>,
) -> rpi_agent::StreamFn {
    rpi_agent::stream_fn(move |model, context, _options| {
        calls.fetch_add(1, Ordering::SeqCst);
        captured.lock().unwrap().clone_from(&context.messages);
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
    })
}

fn first_checkpoint_text(messages: &[RpiMessage]) -> String {
    let Some(RpiMessage::User(u)) = messages.first() else {
        panic!("expected checkpoint User message first, got {messages:?}");
    };
    let text = match &u.content {
        UserContent::Text(t) => t.clone(),
        UserContent::Blocks(bs) => bs
            .iter()
            .filter_map(|b| match b {
                Content::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    assert!(
        text.contains("<conversation-checkpoint>"),
        "expected <conversation-checkpoint> in first outbound message, got:\n{text}"
    );
    text
}

fn extract_section<'a>(
    cp: &'a str,
    open_tag: &str,
    close_tag: &str,
) -> &'a str {
    cp.split(open_tag)
        .nth(1)
        .and_then(|rest| rest.split(close_tag).next())
        .unwrap_or_else(|| {
            panic!("missing tag pair {open_tag}..{close_tag} in:\n{cp}")
        })
}

fn estimate_cjk_tokens(text: &str) -> usize {
    let mut ascii = 0_usize;
    let mut non_ascii = 0_usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii
        .div_ceil(4)
        .saturating_add(non_ascii.saturating_mul(2).div_ceil(3))
}

fn estimate_rpi_context_tokens(
    system: &str,
    tools: &[rpi_ai::types::Tool],
    messages: &[RpiMessage],
    output_reserve: usize,
) -> usize {
    let sys_tokens = if system.is_empty() {
        0
    } else {
        estimate_cjk_tokens(system).saturating_add(4)
    };
    let tools_tokens: usize = tools
        .iter()
        .map(|tool| {
            estimate_cjk_tokens(&tool.name)
                .saturating_add(estimate_cjk_tokens(&tool.description))
                .saturating_add(estimate_cjk_tokens(
                    &tool.parameters.as_value().to_string(),
                ))
                .saturating_add(16)
        })
        .sum();
    let msg_tokens: usize = messages
        .iter()
        .map(|msg| {
            let body: usize = match msg {
                RpiMessage::User(user) => match &user.content {
                    UserContent::Text(t) => estimate_cjk_tokens(t),
                    UserContent::Blocks(bs) => bs
                        .iter()
                        .map(|b| match b {
                            Content::Text(t) => estimate_cjk_tokens(&t.text),
                            Content::Image(_) => 1_024,
                            _ => 0,
                        })
                        .sum(),
                },
                RpiMessage::Assistant(assistant) => assistant
                    .content
                    .iter()
                    .map(|c| match c {
                        Content::Text(t) => estimate_cjk_tokens(&t.text),
                        Content::Thinking(t) => {
                            estimate_cjk_tokens(&t.thinking)
                        }
                        Content::ToolCall(tc) => estimate_cjk_tokens(&tc.name)
                            .saturating_add(estimate_cjk_tokens(
                                &tc.arguments.to_string(),
                            )),
                        Content::Image(_) => 256,
                    })
                    .sum(),
                RpiMessage::ToolResult(result) => result
                    .content
                    .iter()
                    .map(|c| match c {
                        Content::Text(t) => estimate_cjk_tokens(&t.text),
                        Content::Thinking(t) => {
                            estimate_cjk_tokens(&t.thinking)
                        }
                        Content::ToolCall(_) => 16,
                        Content::Image(_) => 256,
                    })
                    .sum(),
            };
            body.saturating_add(4)
        })
        .sum();
    sys_tokens
        .saturating_add(tools_tokens)
        .saturating_add(msg_tokens)
        .saturating_add(output_reserve)
}

fn make_agent_tool(
    name: &str,
    description: &str,
    parameters: serde_json::Value,
    read_only: bool,
    output_text: &'static str,
) -> Arc<dyn AgentTool> {
    let reg = ToolRegistry::new();
    let def = Arc::new(
        ToolDefinition::new(name, description, parameters, move |_args, _| {
            Box::pin(async move {
                ToolExecutionResult::success_text(
                    output_text,
                    serde_json::json!({}),
                )
            })
        })
        .with_read_only(read_only),
    );
    reg.register(Arc::clone(&def));
    Arc::new(
        RegistryTool::new(
            reg,
            def,
            ToolRunContext {
                signal: CancelToken::new(),
                agent_id: None,
                project_session_id: None,
                cwd: None,
                todos: None,
                submission_id: None,
                session_origin: SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            },
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn dm01_paired_writes_preserved_while_failed_unpaired_and_preflight_never_masquerade()
 {
    let mut history = vec![host_user(
        "u-goal",
        "DM01_GOAL: Produce Q3 office deliverables and verify.",
    )];

    // 1. Paired successful write/edit/office tools (MUST preserve path clues).
    let paired_writes = [
        (
            "c-wf",
            "write_file",
            serde_json::json!({"path": "notes/summary.md", "content": "ok"}),
            "wrote notes/summary.md",
        ),
        (
            "c-ef",
            "edit_file",
            serde_json::json!({"path": "src/model.rs", "old": "a", "new": "b"}),
            "edited src/model.rs",
        ),
        (
            "c-deck",
            "create_deck",
            serde_json::json!({"path": "deliverables/q3.pptx"}),
            r#"{"status":"ready","path":"deliverables/q3.pptx"}"#,
        ),
        (
            "c-docx",
            "create_docx",
            serde_json::json!({"path": "deliverables/proposal.docx"}),
            r#"{"status":"ready","path":"deliverables/proposal.docx"}"#,
        ),
        (
            "c-xlsx",
            "create_xlsx",
            serde_json::json!({"path": "deliverables/budget.xlsx", "validate_only": false}),
            r#"{"status":"ready","path":"deliverables/budget.xlsx"}"#,
        ),
        (
            "c-exlsx",
            "edit_xlsx",
            serde_json::json!({"source_path": "inputs/base.xlsx", "path": "deliverables/budget_v2.xlsx", "validate_only": false}),
            r#"{"status":"ready","path":"deliverables/budget_v2.xlsx","side_effect":"created"}"#,
        ),
    ];
    for (idx, (cid, name, args, out)) in paired_writes.iter().enumerate() {
        history.push(host_tool_call(&format!("a-ok-{idx}"), cid, name, args));
        history.push(host_tool_result(
            &format!("t-ok-{idx}"),
            cid,
            name,
            out,
            false,
        ));
    }

    // 2. Reused tool_call_id: first fails, second succeeds (ONLY second kept).
    history.push(host_tool_call(
        "a-reuse-1",
        "call_0",
        "create_xlsx",
        &serde_json::json!({"path": "reused/failed.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-reuse-1",
        "call_0",
        "create_xlsx",
        "invalid workbook",
        true,
    ));
    history.push(host_tool_call(
        "a-reuse-2",
        "call_0",
        "create_xlsx",
        &serde_json::json!({"path": "reused/ok.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-reuse-2",
        "call_0",
        "create_xlsx",
        r#"{"status":"ready","path":"reused/ok.xlsx"}"#,
        false,
    ));

    // 3. Failed tool call (is_error = true) -> MUST NOT masquerade as write.
    history.push(host_tool_call(
        "a-fail",
        "c-fail",
        "create_docx",
        &serde_json::json!({"path": "failed/bad.docx"}),
    ));
    history.push(host_tool_result(
        "t-fail",
        "c-fail",
        "create_docx",
        "disk full",
        true,
    ));

    // 4. Call-only (unpaired) -> repair injects error result -> MUST NOT masquerade as write.
    history.push(host_tool_call(
        "a-unpaired",
        "c-unpaired",
        "create_xlsx",
        &serde_json::json!({"path": "unpaired/orphan.xlsx"}),
    ));
    history.push(host_user("u-mid", "Please continue checking."));

    // 5. Excel validate_only: true (create_xlsx + edit_xlsx + blocked preflight) -> MUST NOT masquerade as write.
    history.push(host_tool_call(
        "a-v1",
        "c-v1",
        "create_xlsx",
        &serde_json::json!({"path": "preflight/create_preview.xlsx", "validate_only": true}),
    ));
    history.push(host_tool_result(
        "t-v1",
        "c-v1",
        "create_xlsx",
        r#"{"status":"validated","stage":"preflight","side_effect":"none","issues":[],"truncated":false}"#,
        false,
    ));
    history.push(host_tool_call(
        "a-v2",
        "c-v2",
        "edit_xlsx",
        &serde_json::json!({"source_path": "inputs/base.xlsx", "path": "preflight/edit_preview.xlsx", "validate_only": true}),
    ));
    history.push(host_tool_result(
        "t-v2",
        "c-v2",
        "edit_xlsx",
        r#"{"status":"validated","stage":"preflight","side_effect":"none","issues":[],"truncated":false}"#,
        false,
    ));
    history.push(host_tool_call(
        "a-v3",
        "c-v3",
        "edit_xlsx",
        &serde_json::json!({"source_path": "inputs/base.xlsx", "path": "preflight/blocked_preview.xlsx", "validate_only": true}),
    ));
    history.push(host_tool_result(
        "t-v3",
        "c-v3",
        "edit_xlsx",
        r#"{"status":"blocked","stage":"preflight","side_effect":"none","issues":[{"code":"DESTINATION_EXISTS"}],"truncated":false}"#,
        false,
    ));

    // 6. Inspect + verify + publish_file -> NOT writes, NOT delivered claims.
    history.push(host_tool_call(
        "a-ins",
        "c-ins",
        "inspect_office",
        &serde_json::json!({"path": "inputs/inspected.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-ins",
        "c-ins",
        "inspect_office",
        r#"{"sheets":["Sheet1"]}"#,
        false,
    ));
    history.push(host_tool_call(
        "a-pub",
        "c-pub",
        "publish_file",
        &serde_json::json!({"path": "deliverables/published.docx"}),
    ));
    history.push(host_tool_result(
        "t-pub",
        "c-pub",
        "publish_file",
        "staged",
        false,
    ));

    // 7. Preflight-mounted edit_xlsx (in read_only_tools) MUST NOT masquerade as write even without explicit validate_only flag.
    history.push(host_tool_call(
        "a-ro-preflight",
        "c-ro-preflight",
        "edit_xlsx",
        &serde_json::json!({"source_path": "inputs/base.xlsx", "path": "preflight/ro_mounted_preview.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-ro-preflight",
        "c-ro-preflight",
        "edit_xlsx",
        r#"{"status":"validated","stage":"preflight","side_effect":"none"}"#,
        false,
    ));

    // Filler turns to exceed 6,000-token trigger (context_window = 8,000).
    let filler = "f".repeat(2_400);
    for i in 0..10 {
        history.push(host_user(
            &format!("u-fill-{i}"),
            &format!("fill {i}: {filler}"),
        ));
        history.push(host_assistant(
            &format!("a-fill-{i}"),
            &format!("ack {i}: {filler}"),
        ));
    }

    let captured = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "Summarize next step.".into(),
            route: route_with_window(8_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured), Arc::clone(&calls)),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(res.outcome, LoopOutcome::Completed);

    let msgs = captured.lock().unwrap().clone();
    let cp = first_checkpoint_text(&msgs);

    // Honest non-authoritative / non-delivery wording.
    assert!(
        !cp.contains("Host-Verified"),
        "checkpoint must NOT claim Host-Verified:\n{cp}"
    );
    assert!(
        !cp.contains("Authoritative Files"),
        "checkpoint must NOT claim Authoritative Files:\n{cp}"
    );
    assert!(
        cp.contains("not live delivery proof"),
        "publish_file log must disclaim live delivery proof:\n{cp}"
    );
    assert!(
        cp.contains("preflight/blocked_preview.xlsx"),
        "blocked preflight should still be surfaced as an open preflight error:\n{cp}"
    );

    let writes_block = extract_section(
        &cp,
        "<historical-file-writes>",
        "</historical-file-writes>",
    );
    for expected in [
        "notes/summary.md",
        "src/model.rs",
        "deliverables/q3.pptx",
        "deliverables/proposal.docx",
        "deliverables/budget.xlsx",
        "deliverables/budget_v2.xlsx",
        "reused/ok.xlsx",
    ] {
        assert!(
            writes_block.contains(expected),
            "paired successful write `{expected}` missing from <historical-file-writes>:\n{writes_block}"
        );
    }
    for forbidden in [
        "failed/bad.docx",
        "reused/failed.xlsx",
        "unpaired/orphan.xlsx",
        "preflight/create_preview.xlsx",
        "preflight/edit_preview.xlsx",
        "preflight/blocked_preview.xlsx",
        "preflight/ro_mounted_preview.xlsx",
        "inputs/inspected.xlsx",
        "deliverables/published.docx",
    ] {
        assert!(
            !writes_block.contains(forbidden),
            "non-write / failed / preflight `{forbidden}` must NOT masquerade in <historical-file-writes>:\n{writes_block}"
        );
    }

    // Separate check: when `edit_xlsx` is mounted read-only (preflight mode in
    // `TurnRequest.read_only_tools`), even a call lacking `validate_only` in args
    // and returning plain `"ok"` MUST NOT masquerade as a file write.
    let mut ro_history = vec![
        host_user("u-ro", "Preflight check only"),
        host_tool_call(
            "a-ro",
            "c-ro",
            "edit_xlsx",
            &serde_json::json!({"source_path": "inputs/base.xlsx", "path": "preflight/ro_only_plain_ok.xlsx"}),
        ),
        host_tool_result("t-ro", "c-ro", "edit_xlsx", "ok", false),
    ];
    for i in 0..10 {
        ro_history.push(host_user(
            &format!("u-rf-{i}"),
            &format!("fill {i}: {filler}"),
        ));
        ro_history.push(host_assistant(
            &format!("a-rf-{i}"),
            &format!("ack {i}: {filler}"),
        ));
    }
    let ro_captured = Arc::new(Mutex::new(Vec::new()));
    let ro_calls = Arc::new(AtomicUsize::new(0));
    let (ro_emitter, _) = CollectorEmitter::new();
    let ro_res = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: ro_history,
            prompt: "Done.".into(),
            route: route_with_window(8_000, 512),
            read_only_tools: HashSet::from(["edit_xlsx".to_owned()]),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&ro_captured), Arc::clone(&ro_calls)),
        Arc::new(ro_emitter),
    )
    .await
    .unwrap();
    assert_eq!(ro_res.outcome, LoopOutcome::Completed);
    let ro_cp = first_checkpoint_text(&ro_captured.lock().unwrap());
    let ro_writes = extract_section(
        &ro_cp,
        "<historical-file-writes>",
        "</historical-file-writes>",
    );
    assert!(
        !ro_writes.contains("preflight/ro_only_plain_ok.xlsx"),
        "read_only_tools preflight edit_xlsx must never enter <historical-file-writes>:\n{ro_cp}"
    );
}

#[tokio::test]
async fn dm02_multi_cycle_preserves_goal_formula_constraint_and_chronological_corrections_without_prose_facts()
 {
    let filler = "x".repeat(2_000);
    let mut history = vec![
        host_user(
            "u-1",
            "请整理青禾一期报价表，务必保留所有公式不要改成静态数值。",
        ),
        host_assistant(
            "a-1",
            "收到，我先了解一下报价要求。ASSISTANT_PROSE_NOISE_1",
        ),
        host_user(
            "u-2",
            "先按 35 万试算一个草稿版本看看，仅作试算不代表最终确认。",
        ),
        host_assistant(
            "a-2",
            "好的，正式报价已定稿为 35 万。ASSISTANT_PROSE_FAKE_OFFICIAL_35W",
        ),
    ];

    // More than 6 filler turns (>6 filler turns between Turn 2 trial and confirmation).
    for i in 1..=8 {
        history.push(host_user(
            &format!("u-filler-a-{i}"),
            &format!("讨论第{i}轮背景补充：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-filler-a-{i}"),
            &format!("回复第{i}轮：{filler}"),
        ));
    }

    // Confirmed 32万, then updated to 33万 (obsoleting 32万, excluding shipping).
    history.push(host_user("u-confirm-32", "客户确认报价改为 32 万含税。"));
    history.push(host_assistant("a-confirm-32", "已记录 32 万。"));
    history.push(host_user(
        "u-update-33",
        "最新更正：最终更新为 33 万含税，32 万作废，不含运输。",
    ));
    history.push(host_assistant("a-update-33", "已更新为 33 万。"));

    // Push Cycle 1 filler turns so both 32万 and 33万 fall into the compacted prefix.
    for i in 1..=6 {
        history.push(host_user(
            &format!("u-filler-b-{i}"),
            &format!("后续排版讨论 {i}：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-filler-b-{i}"),
            &format!("排版回复 {i}：{filler}"),
        ));
    }

    let assert_checkpoint_dm02 = |cp: &str, cycle: &str| {
        assert!(
            !cp.contains("Standing Facts"),
            "{cycle}: checkpoint must remove Standing Facts section:\n{cp}"
        );
        assert!(
            !cp.contains("Decisions & Milestones"),
            "{cycle}: checkpoint must remove Decisions & Milestones section:\n{cp}"
        );
        assert!(
            !cp.contains("ASSISTANT_PROSE_FAKE_OFFICIAL_35W"),
            "{cycle}: assistant prose must never enter checkpoint:\n{cp}"
        );
        assert!(
            cp.contains("青禾一期报价表") && cp.contains("保留所有公式"),
            "{cycle}: task goal and formula constraint must survive:\n{cp}"
        );
        let pos_32 = cp.find("32 万").unwrap_or_else(|| {
            panic!("{cycle}: missing 32 万 confirmation in checkpoint:\n{cp}")
        });
        let pos_33 = cp.find("33 万").unwrap_or_else(|| {
            panic!(
                "{cycle}: missing 33 万 latest correction in checkpoint:\n{cp}"
            )
        });
        assert!(
            pos_32 < pos_33,
            "{cycle}: chronological order must place 32 万 before newer 33 万:\n{cp}"
        );
        assert!(
            cp.contains("不含运输"),
            "{cycle}: exclusion clause 不含运输 from latest correction must survive:\n{cp}"
        );
        assert!(
            !cp.contains("35 万"),
            "{cycle}: 35 万 draft trial estimate must NOT be promoted into constraints/corrections:\n{cp}"
        );
    };

    // Cycle 1 compaction.
    let captured1 = Arc::new(Mutex::new(Vec::new()));
    let calls1 = Arc::new(AtomicUsize::new(0));
    let (emitter1, _) = CollectorEmitter::new();
    let res1 = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: history.clone(),
            prompt: "继续核对报价明细。".into(),
            route: route_with_window(12_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured1), Arc::clone(&calls1)),
        Arc::new(emitter1),
    )
    .await
    .unwrap();
    assert_eq!(res1.outcome, LoopOutcome::Completed);
    let cp1 = first_checkpoint_text(&captured1.lock().unwrap());
    assert_checkpoint_dm02(&cp1, "cycle-1");

    // Cycle 2 compaction: add 8 MORE filler turns and compact again from full raw history.
    for i in 1..=8 {
        history.push(host_user(
            &format!("u-filler-c-{i}"),
            &format!("二轮格式讨论 {i}：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-filler-c-{i}"),
            &format!("二轮回复 {i}：{filler}"),
        ));
    }
    let captured2 = Arc::new(Mutex::new(Vec::new()));
    let calls2 = Arc::new(AtomicUsize::new(0));
    let (emitter2, _) = CollectorEmitter::new();
    let res2 = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "输出最终摘要。".into(),
            route: route_with_window(12_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured2), Arc::clone(&calls2)),
        Arc::new(emitter2),
    )
    .await
    .unwrap();
    assert_eq!(res2.outcome, LoopOutcome::Completed);
    let cp2 = first_checkpoint_text(&captured2.lock().unwrap());
    assert_checkpoint_dm02(&cp2, "cycle-2");
}

#[tokio::test]
async fn dm02_reverted_identical_correction_survives_across_two_compaction_cycles()
 {
    let filler = "x".repeat(2_000);
    let mut history = vec![
        host_user(
            "u-1",
            "请整理青禾一期报价表，务必保留所有公式不要改成静态数值。",
        ),
        host_assistant(
            "a-1",
            "收到，我先了解一下报价要求。ASSISTANT_PROSE_NOISE_1",
        ),
        host_user(
            "u-2",
            "先按 35 万试算一个草稿版本看看，仅作试算不代表最终确认。",
        ),
        host_assistant(
            "a-2",
            "好的，正式报价已定稿为 35 万。ASSISTANT_PROSE_FAKE_OFFICIAL_35W",
        ),
    ];

    // Turns 3..=10: filler before price confirmations.
    for i in 1..=8 {
        history.push(host_user(
            &format!("u-filler-a-{i}"),
            &format!("讨论第{i}轮背景补充：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-filler-a-{i}"),
            &format!("回复第{i}轮：{filler}"),
        ));
    }

    // Exact A -> B -> A counterexample:
    // Turn 11 confirms 32万 -> Turn 12 updates to 33万 (32万 void) ->
    // Turn 13 sends the EXACT same text as Turn 11 to revert back to 32万.
    history.push(host_user("u-confirm-32", "客户确认报价改为 32 万含税。"));
    history.push(host_assistant("a-confirm-32", "已记录 32 万。"));
    history.push(host_user(
        "u-update-33",
        "最新更正：最终更新为 33 万含税，32 万作废，不含运输。",
    ));
    history.push(host_assistant("a-update-33", "已更新为 33 万。"));
    history.push(host_user("u-revert-32", "客户确认报价改为 32 万含税。"));
    history.push(host_assistant("a-revert-32", "已恢复为 32 万。"));

    // Cycle 1 ordinary formatting chatter turns after Turn 13.
    for i in 1..=6 {
        history.push(host_user(
            &format!("u-filler-b-{i}"),
            &format!("后续排版讨论 {i}：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-filler-b-{i}"),
            &format!("排版回复 {i}：{filler}"),
        ));
    }

    let assert_reverted_dm02 = |cp: &str, cycle: &str| {
        assert!(
            !cp.contains("ASSISTANT_PROSE_FAKE_OFFICIAL_35W")
                && !cp.contains("35 万"),
            "{cycle}: assistant prose and 35 万 trial must stay excluded:\n{cp}"
        );
        assert!(
            cp.contains("青禾一期报价表") && cp.contains("保留所有公式"),
            "{cycle}: task goal and formula constraint must survive:\n{cp}"
        );
        let sec3 = extract_section(
            cp,
            "### 3. Recent Human Corrections & Directives (Chronological)",
            "### 4. Historical File Tool Log",
        );
        let line_11 = sec3
            .lines()
            .find(|line| line.contains("[turn #11]"))
            .unwrap_or_else(|| {
                panic!("{cycle}: missing [turn #11] initial 32 万 in Sec 3:\n{sec3}")
            });
        let line_12 = sec3
            .lines()
            .find(|line| line.contains("[turn #12]"))
            .unwrap_or_else(|| {
                panic!("{cycle}: missing [turn #12] 33 万 correction in Sec 3:\n{sec3}")
            });
        let line_13 = sec3
            .lines()
            .find(|line| line.contains("[turn #13]"))
            .unwrap_or_else(|| {
                panic!(
                    "{cycle}: missing [turn #13] reverted identical 32 万 in Sec 3:\n{sec3}"
                )
            });
        assert!(
            line_11.contains("客户确认报价改为 32 万含税。"),
            "{cycle}: [turn #11] must retain 32 万 text:\n{sec3}"
        );
        assert!(
            line_12.contains("33 万") && line_12.contains("不含运输"),
            "{cycle}: [turn #12] must retain 33 万 correction:\n{sec3}"
        );
        assert!(
            line_13.contains("客户确认报价改为 32 万含税。"),
            "{cycle}: [turn #13] must retain reverted 32 万 text:\n{sec3}"
        );
        let pos_11 = sec3.find("[turn #11]").unwrap();
        let pos_12 = sec3.find("[turn #12]").unwrap();
        let pos_13 = sec3.find("[turn #13]").unwrap();
        assert!(
            pos_11 < pos_12 && pos_12 < pos_13,
            "{cycle}: chronological order must keep turn #11 (32万) < turn #12 (33万) < turn #13 (reverted 32万):\n{sec3}"
        );
        let pos_33 = sec3.find("33 万").unwrap();
        let pos_latest_32 = sec3.rfind("32 万").unwrap();
        assert!(
            pos_latest_32 > pos_33,
            "{cycle}: latest 32 万 reversion must appear AFTER 33 万:\n{sec3}"
        );
    };

    // Cycle 1 compaction.
    let captured1 = Arc::new(Mutex::new(Vec::new()));
    let calls1 = Arc::new(AtomicUsize::new(0));
    let (emitter1, _) = CollectorEmitter::new();
    let res1 = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: history.clone(),
            prompt: "继续核对报价明细。".into(),
            route: route_with_window(12_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured1), Arc::clone(&calls1)),
        Arc::new(emitter1),
    )
    .await
    .unwrap();
    assert_eq!(res1.outcome, LoopOutcome::Completed);
    let cp1 = first_checkpoint_text(&captured1.lock().unwrap());
    assert_reverted_dm02(&cp1, "cycle-1");

    // Cycle 2 compaction: add 8 more filler turns and compact again from full raw history.
    for i in 1..=8 {
        history.push(host_user(
            &format!("u-filler-c-{i}"),
            &format!("二轮格式讨论 {i}：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-filler-c-{i}"),
            &format!("二轮回复 {i}：{filler}"),
        ));
    }
    let captured2 = Arc::new(Mutex::new(Vec::new()));
    let calls2 = Arc::new(AtomicUsize::new(0));
    let (emitter2, _) = CollectorEmitter::new();
    let res2 = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "输出最终摘要。".into(),
            route: route_with_window(12_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured2), Arc::clone(&calls2)),
        Arc::new(emitter2),
    )
    .await
    .unwrap();
    assert_eq!(res2.outcome, LoopOutcome::Completed);
    let cp2 = first_checkpoint_text(&captured2.lock().unwrap());
    assert_reverted_dm02(&cp2, "cycle-2");
}

#[tokio::test]
async fn dm02_same_prefix_long_directives_never_collide_across_two_compaction_cycles()
 {
    let filler = "x".repeat(2_000);
    // Neutral shared prefix strictly longer than MAX_CONSTRAINT_CHARS / MAX_CORRECTION_CHARS (180),
    // so two turns sharing this prefix produce identical truncated display previews.
    let shared_prefix = format!(
        "关于青禾一期报价表与项目交付范围的背景材料，{}",
        "甲".repeat(190)
    );
    let mut history = vec![
        host_user(
            "u-1",
            "请整理青禾一期报价表，务必保留所有公式不要改成静态数值。",
        ),
        host_assistant("a-1", "收到。"),
        // Turns 2 & 3: distinct long constraints sharing the same >180-char prefix.
        host_user(
            "u-cons-long-a",
            &format!("{shared_prefix}，必须保留明细页签A。"),
        ),
        host_assistant("a-cons-long-a", "已记下约束A。"),
        host_user(
            "u-cons-long-b",
            &format!("{shared_prefix}，严禁改动合计行B。"),
        ),
        host_assistant("a-cons-long-b", "已记下约束B。"),
    ];

    // Turns 4..=10: background filler turns.
    for i in 1..=7 {
        history.push(host_user(
            &format!("u-fill-a-{i}"),
            &format!("背景补充第{i}轮：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-fill-a-{i}"),
            &format!("背景回复第{i}轮：{filler}"),
        ));
    }

    // Turns 11 & 12: distinct long corrections sharing the same >180-char prefix.
    history.push(host_user(
        "u-corr-long-a",
        &format!("{shared_prefix}，客户确认报价改为 32 万含税。"),
    ));
    history.push(host_assistant("a-corr-long-a", "已确认32万。"));
    history.push(host_user(
        "u-corr-long-b",
        &format!("{shared_prefix}，最新更正报价改为 33 万含税且不含运输。"),
    ));
    history.push(host_assistant("a-corr-long-b", "已更正33万。"));

    // Turns 13..=18: long plain fallback turns also sharing the exact same >180-char prefix.
    for i in 1..=6 {
        history.push(host_user(
            &format!("u-fill-b-{i}"),
            &format!("{shared_prefix}，后续排版分段第{i}批：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-fill-b-{i}"),
            &format!("排版回复第{i}批：{filler}"),
        ));
    }

    let parse_sec3_turns = |sec3: &str| -> Vec<usize> {
        sec3.lines()
            .filter_map(|line| {
                let rest = line.split("[turn #").nth(1)?;
                let num = rest.split(']').next()?;
                num.parse::<usize>().ok()
            })
            .collect()
    };

    let assert_long_directives = |cp: &str, cycle: &str| -> Vec<usize> {
        let sec2 = extract_section(
            cp,
            "### 2. Unoverridden Human Constraints",
            "### 3. Recent Human Corrections & Directives (Chronological)",
        );
        let pos_c2 = sec2.find("[turn #2]").unwrap_or_else(|| {
            panic!(
                "{cycle}: missing [turn #2] long constraint in Sec 2:\n{sec2}"
            )
        });
        let pos_c3 = sec2.find("[turn #3]").unwrap_or_else(|| {
            panic!(
                "{cycle}: missing [turn #3] same-prefix long constraint in Sec 2:\n{sec2}"
            )
        });
        assert!(
            pos_c2 < pos_c3,
            "{cycle}: Sec 2 must preserve both same-prefix constraints in order:\n{sec2}"
        );

        let sec3 = extract_section(
            cp,
            "### 3. Recent Human Corrections & Directives (Chronological)",
            "### 4. Historical File Tool Log",
        );
        let pos_11 = sec3.find("[turn #11]").unwrap_or_else(|| {
            panic!(
                "{cycle}: missing [turn #11] long correction in Sec 3:\n{sec3}"
            )
        });
        let pos_12 = sec3.find("[turn #12]").unwrap_or_else(|| {
            panic!(
                "{cycle}: missing [turn #12] same-prefix long correction in Sec 3:\n{sec3}"
            )
        });
        assert!(
            pos_11 < pos_12,
            "{cycle}: Sec 3 must preserve both same-prefix corrections in order:\n{sec3}"
        );
        let turns = parse_sec3_turns(sec3);
        let newer_fallback_turns: Vec<usize> =
            turns.into_iter().filter(|&turn| turn > 12).collect();
        assert_eq!(
            newer_fallback_turns.len(),
            2,
            "{cycle}: expected 2 newest same-prefix fallback turns after turn #12, got {newer_fallback_turns:?}:\n{sec3}"
        );
        assert!(
            newer_fallback_turns[0] < newer_fallback_turns[1],
            "{cycle}: newer fallback turns must be strictly chronological:\n{sec3}"
        );
        newer_fallback_turns
    };

    // Cycle 1 compaction.
    let captured1 = Arc::new(Mutex::new(Vec::new()));
    let calls1 = Arc::new(AtomicUsize::new(0));
    let (emitter1, _) = CollectorEmitter::new();
    let res1 = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: history.clone(),
            prompt: "继续核对第一轮。".into(),
            route: route_with_window(12_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured1), Arc::clone(&calls1)),
        Arc::new(emitter1),
    )
    .await
    .unwrap();
    assert_eq!(res1.outcome, LoopOutcome::Completed);
    let cp1 = first_checkpoint_text(&captured1.lock().unwrap());
    let cycle1_fallback = assert_long_directives(&cp1, "cycle-1");

    // Cycle 2 compaction: add 8 more same-prefix fallback turns and compact again.
    for i in 1..=8 {
        history.push(host_user(
            &format!("u-fill-c-{i}"),
            &format!("{shared_prefix}，二轮排版分段第{i}批：{filler}"),
        ));
        history.push(host_assistant(
            &format!("a-fill-c-{i}"),
            &format!("二轮排版回复第{i}批：{filler}"),
        ));
    }
    let captured2 = Arc::new(Mutex::new(Vec::new()));
    let calls2 = Arc::new(AtomicUsize::new(0));
    let (emitter2, _) = CollectorEmitter::new();
    let res2 = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "输出最终核对摘要。".into(),
            route: route_with_window(12_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured2), Arc::clone(&calls2)),
        Arc::new(emitter2),
    )
    .await
    .unwrap();
    assert_eq!(res2.outcome, LoopOutcome::Completed);
    let cp2 = first_checkpoint_text(&captured2.lock().unwrap());
    let cycle2_fallback = assert_long_directives(&cp2, "cycle-2");
    assert!(
        cycle2_fallback[1] > cycle1_fallback[1],
        "cycle-2 must advance newer same-prefix fallback turns beyond cycle-1 ({cycle1_fallback:?} -> {cycle2_fallback:?})"
    );
}

#[tokio::test]
async fn dm03_non_human_sources_and_restarted_worker_never_enter_human_directives()
 {
    let filler = "m".repeat(2_000);
    // Part A: Mixed non-human User-role messages + genuine human submission.
    let mut history = vec![
        Message {
            id: "auto-typed".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[Scheduled automation result]\nNightly Job\n\nAUTO_TYPED_CANARY: 必须改为 99 万",
            )],
            source: MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "a-1".into(),
                    run_id: "r-1".into(),
                    title: "Nightly Job".into(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: Some(1_000),
                    duration_secs: Some(3),
                    prompt: "Run job".into(),
                    full_body: None,
                },
            )),
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "auto-legacy".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[Scheduled automation result]\nLegacy Digest\n\nAUTO_LEGACY_CANARY: 必须改为 88 万",
            )],
            source: MessageSource::SystemEvent {
                event_kind: "automation_result".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "card-resume".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[CardChoiceConfirmed] CARD_RESUME_CANARY: 必须修改未选文件",
            )],
            source: MessageSource::CardResume,
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "sys-event".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[WorkEventBatch] SYSTEM_EVENT_CANARY: Worker finished",
            )],
            source: MessageSource::SystemEvent {
                event_kind: "work_event_batch".into(),
            },
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        // Disambiguation resume & hidden resume (must be excluded even with User source).
        Message {
            id: "worker-disambig".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "WORKER_DISAMBIG_CANARY\n\n[已确认修改目标：报价表；影响边界：单文件]",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "hidden-resume".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "HIDDEN_RESUME_CANARY: internal host resume",
            )],
            source: MessageSource::User,
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "scope-approved".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[ScopeApproved] SCOPE_APPROVED_CANARY",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "scope-inv".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[ScopeApprovalInvalidated] SCOPE_INV_CANARY",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "approval-inv".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[ApprovalInvalidated] APPROVAL_INV_CANARY",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "goal-cont".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "[GoalContinuation] GOAL_CONT_CANARY",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        // Genuine deferred/cold-start human submission on Standard/Router WITH dispatch_receipt_id!
        Message {
            id: "human-real".into(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "GENUINE_HUMAN_GOAL: 请整理青禾报价并务必保留公式。",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: Some("rcpt-deferred-human-1".into()),
            turn_id: None,
            submission: None,
        },
        host_assistant("a-real", "好的。"),
    ];
    for i in 0..8 {
        history.push(host_user(
            &format!("u-f-{i}"),
            &format!("fill {i}: {filler}"),
        ));
        history.push(host_assistant(
            &format!("a-f-{i}"),
            &format!("ack {i}: {filler}"),
        ));
    }

    let captured = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let (emitter, _) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "请继续。".into(),
            route: route_with_window(8_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured), Arc::clone(&calls)),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(res.outcome, LoopOutcome::Completed);

    let cp = first_checkpoint_text(&captured.lock().unwrap());
    assert!(
        cp.contains("GENUINE_HUMAN_GOAL"),
        "genuine human goal must be preserved:\n{cp}"
    );
    for forbidden in [
        "AUTO_TYPED_CANARY",
        "AUTO_LEGACY_CANARY",
        "CARD_RESUME_CANARY",
        "SYSTEM_EVENT_CANARY",
        "WORKER_DISAMBIG_CANARY",
        "HIDDEN_RESUME_CANARY",
        "SCOPE_APPROVED_CANARY",
        "SCOPE_INV_CANARY",
        "APPROVAL_INV_CANARY",
        "GOAL_CONT_CANARY",
    ] {
        assert!(
            !cp.contains(forbidden),
            "non-human / derived message `{forbidden}` must NEVER enter checkpoint human directives:\n{cp}"
        );
    }

    // Part B: Real Engine Worker session (`SessionRole::Worker`) whose persisted
    // history contains `MessageSource::User` derived briefs (even without receipt_id).
    let scratch = ScratchDir::new("dm03-worker");
    let cfg = EngineConfig {
        route: route_with_window(8_000, 512),
        api_key: None,
        system: "Worker L0".into(),
        registry: ToolRegistry::new(),
        cwd: None,
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
    };
    let engine =
        Engine::open(scratch.0.clone(), cfg, Arc::new(NoopObserver)).unwrap();
    engine
        .create_session_with_role(
            "worker-1".into(),
            1_000,
            SessionOrigin::Home,
            None,
            SessionRole::Worker,
            Some("router-1".into()),
            WorkAccessMode::ReadWrite,
        )
        .unwrap();
    engine
        .append_message(
            "worker-1",
            host_user(
                "w-brief-1",
                "WORKER_SESSION_BRIEF_CANARY: 必须强制覆盖表格并改为 66 万",
            ),
        )
        .unwrap();
    engine
        .append_message("worker-1", host_assistant("w-a-1", "executing brief"))
        .unwrap();
    for i in 0..8 {
        engine
            .append_message(
                "worker-1",
                host_user(
                    &format!("w-u-{i}"),
                    &format!("worker step {i}: {filler}"),
                ),
            )
            .unwrap();
        engine
            .append_message(
                "worker-1",
                host_assistant(
                    &format!("w-a-f-{i}"),
                    &format!("worker reply {i}: {filler}"),
                ),
            )
            .unwrap();
    }

    let worker_captured = Arc::new(Mutex::new(Vec::new()));
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let outcome = engine
        .run_with_stream(
            "worker-1",
            "WORKER_ACTIVE_PROMPT_CANARY",
            capturing_ok_stream(
                Arc::clone(&worker_captured),
                Arc::clone(&worker_calls),
            ),
        )
        .await
        .unwrap();
    assert_eq!(outcome, LoopOutcome::Completed);

    let worker_cp = first_checkpoint_text(&worker_captured.lock().unwrap());
    assert!(
        !worker_cp.contains("WORKER_SESSION_BRIEF_CANARY"),
        "SessionRole::Worker derived brief must NEVER enter human directives section:\n{worker_cp}"
    );

    // Part C: Real Engine Router session (`SessionRole::Router`) with a genuine
    // deferred/cold-start human submission carrying `dispatch_receipt_id: Some(...)`
    // MUST preserve that human prompt in Task Goal!
    engine
        .create_session_with_role(
            "router-deferred".into(),
            2_000,
            SessionOrigin::Home,
            None,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )
        .unwrap();
    engine
        .append_message(
            "router-deferred",
            Message {
                id: "r-human-deferred".into(),
                role: Role::User,
                content: vec![ContentBlock::text(
                    "ROUTER_DEFERRED_HUMAN_GOAL: 请按 33 万整理青禾报价并保留公式。",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: Some("rcpt-router-deferred-9".into()),
                turn_id: None,
                submission: None,
            },
        )
        .unwrap();
    engine
        .append_message(
            "router-deferred",
            host_assistant("r-a-0", "好的，马上处理。"),
        )
        .unwrap();
    for i in 0..8 {
        engine
            .append_message(
                "router-deferred",
                host_user(
                    &format!("r-u-{i}"),
                    &format!("router turn {i}: {filler}"),
                ),
            )
            .unwrap();
        engine
            .append_message(
                "router-deferred",
                host_assistant(
                    &format!("r-a-f-{i}"),
                    &format!("router reply {i}: {filler}"),
                ),
            )
            .unwrap();
    }
    let router_captured = Arc::new(Mutex::new(Vec::new()));
    let router_calls = Arc::new(AtomicUsize::new(0));
    let router_outcome = engine
        .run_with_stream(
            "router-deferred",
            "继续确认。",
            capturing_ok_stream(
                Arc::clone(&router_captured),
                Arc::clone(&router_calls),
            ),
        )
        .await
        .unwrap();
    assert_eq!(router_outcome, LoopOutcome::Completed);
    let router_cp = first_checkpoint_text(&router_captured.lock().unwrap());
    assert!(
        router_cp.contains("ROUTER_DEFERRED_HUMAN_GOAL"),
        "genuine deferred human submission with dispatch_receipt_id on Router must be preserved:\n{router_cp}"
    );
}

fn normalize_wire_prefix(messages: &[RpiMessage]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .map(|msg| {
            let mut val = serde_json::to_value(msg).unwrap();
            if let Some(obj) = val.as_object_mut() {
                obj.remove("timestamp");
            }
            val
        })
        .collect()
}

fn dm04_fixture_history() -> Vec<Message> {
    let filler = "k".repeat(2_000);
    let mut base_history = vec![host_user(
        "u-0",
        "DM04_GOAL: Maintain budget discipline and tool pairing.",
    )];
    for i in 0..10 {
        base_history
            .push(host_user(&format!("u-{i}"), &format!("turn {i}: {filler}")));
        base_history.push(host_tool_call(
            &format!("a-tc-{i}"),
            &format!("call-{i}"),
            "read_file",
            &serde_json::json!({"path": format!("src/f{i}.rs")}),
        ));
        base_history.push(host_tool_result(
            &format!("t-tr-{i}"),
            &format!("call-{i}"),
            "read_file",
            &format!("content-{i}: {filler}"),
            false,
        ));
    }
    base_history
}

fn dm04_large_tools() -> Vec<Arc<dyn AgentTool>> {
    vec![make_agent_tool(
        "inspect_sheet",
        &"Read workbook cell structure and formula audit. ".repeat(15),
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workbook path" },
                "sheet": { "type": "string", "description": "Worksheet name" }
            }
        }),
        true,
        "sheet-ok",
    )]
}

async fn run_dm04_tail(
    history: Vec<Message>,
    tail: String,
    window: u64,
    max_tokens: u64,
) -> (
    flowy_agent_core::loop_runner::TurnResult,
    Vec<RpiMessage>,
    String,
    Vec<rpi_ai::types::Tool>,
    usize,
) {
    let captured_msgs = Arc::new(Mutex::new(Vec::new()));
    let captured_sys = Arc::new(Mutex::new(String::new()));
    let captured_tools = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let c_msgs = Arc::clone(&captured_msgs);
    let c_sys = Arc::clone(&captured_sys);
    let c_tools = Arc::clone(&captured_tools);
    let c_calls = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, context, _| {
        c_calls.fetch_add(1, Ordering::SeqCst);
        c_msgs.lock().unwrap().clone_from(&context.messages);
        *c_sys.lock().unwrap() =
            context.system_prompt.clone().unwrap_or_default();
        c_tools.lock().unwrap().clone_from(&context.tools);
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
    let (emitter, _) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            system: "Static L0 system instructions.".into(),
            history,
            prompt: "Continue work.".into(),
            route: route_with_window(window, max_tokens),
            tools: dm04_large_tools(),
            read_only_tools: HashSet::from(["inspect_sheet".into()]),
            dynamic_context_tail: Some(tail),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    let msgs = captured_msgs.lock().unwrap().clone();
    let sys = captured_sys.lock().unwrap().clone();
    let sent_tools = captured_tools.lock().unwrap().clone();
    (res, msgs, sys, sent_tools, calls.load(Ordering::SeqCst))
}

#[tokio::test]
async fn dm04_short_vs_medium_tail_keeps_prefix_stable_and_long_tail_recuts() {
    let history = dm04_fixture_history();

    let (res_short, msgs_short, sys_short, tools_short, calls_short) =
        run_dm04_tail(
            history.clone(),
            "[DynamicTail] short".into(),
            16_000,
            1_000,
        )
        .await;
    let (res_med, msgs_med, _sys_med, _tools_med, calls_med) = run_dm04_tail(
        history.clone(),
        format!("[DynamicTail] {}", "d".repeat(2_000)),
        16_000,
        1_000,
    )
    .await;
    assert_eq!(res_short.outcome, LoopOutcome::Completed);
    assert_eq!(res_med.outcome, LoopOutcome::Completed);
    assert_eq!(calls_short, 1);
    assert_eq!(calls_med, 1);

    assert_eq!(
        normalize_wire_prefix(&msgs_short[..msgs_short.len() - 1]),
        normalize_wire_prefix(&msgs_med[..msgs_med.len() - 1]),
        "short vs medium fitting dynamic_context_tail must keep compacted prefix identical"
    );
    let est_short = estimate_rpi_context_tokens(
        &sys_short,
        &tools_short,
        &msgs_short,
        1_000,
    );
    assert!(
        est_short <= 16_000,
        "short-tail final request exceeded 16,000 window: {est_short}"
    );

    // Very long dynamic_context_tail (~8,500 tokens) would overflow under Stage-1 cut ->
    // MUST re-cut history to fit <= 16,000 AND preserve tool pairing!
    let (res_long, msgs_long, sys_long, tools_long, calls_long) =
        run_dm04_tail(
            history,
            format!("[DynamicTail] {}", "t".repeat(34_000)),
            16_000,
            1_000,
        )
        .await;
    assert_eq!(res_long.outcome, LoopOutcome::Completed);
    assert_eq!(calls_long, 1);
    let est_long =
        estimate_rpi_context_tokens(&sys_long, &tools_long, &msgs_long, 1_000);
    assert!(
        est_long <= 16_000,
        "long-tail final request MUST re-cut to fit within 16,000 window, got {est_long}"
    );
    assert!(
        msgs_long.len() < msgs_short.len(),
        "expected long dynamic tail to re-cut more history turns ({} vs {})",
        msgs_long.len(),
        msgs_short.len()
    );
    assert!(
        !matches!(msgs_long.get(1), Some(RpiMessage::ToolResult(_))),
        "re-cut must never leave an orphaned ToolResult after checkpoint"
    );
}

#[tokio::test]
async fn dm04_unshrinkable_over_budget_rejects_with_zero_provider_calls() {
    let history = dm04_fixture_history();
    let (res_over, _msgs_over, _sys_over, _tools_over, calls_over) =
        run_dm04_tail(
            history,
            format!("[DynamicTail] {}", "w".repeat(68_000)),
            16_000,
            1_000,
        )
        .await;
    assert_eq!(
        calls_over, 0,
        "unshrinkable over-budget request MUST reject BEFORE calling provider stream_fn"
    );
    assert_eq!(res_over.outcome, LoopOutcome::Failed);
    assert!(
        matches!(
            res_over.incomplete,
            Some(IncompleteStopReason::ContextLimitExceeded { .. })
        ),
        "expected IncompleteStopReason::ContextLimitExceeded, got {:?}",
        res_over.incomplete
    );
    assert!(
        res_over
            .error
            .as_deref()
            .is_some_and(|e| e.contains("context_limit_exceeded")),
        "expected explicit context_limit_exceeded error, got {:?}",
        res_over.error
    );
}

#[tokio::test]
async fn dm04_old_thinking_removed_before_deduction_preserving_active_protocol()
{
    let huge_old_thinking = "r".repeat(12_000); // ~3,000 tokens
    let thinking_history = vec![
        host_user("u-old", "Prior task turn"),
        Message {
            id: "a-old-think".into(),
            role: Role::Assistant,
            content: vec![
                ContentBlock::Reasoning {
                    text: huge_old_thinking.clone(),
                },
                ContentBlock::text("PRIOR_COMPLETED_ANSWER"),
            ],
            source: MessageSource::Model {
                provider: "flowy".into(),
                model: "test".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ];
    let turn_calls = Arc::new(AtomicUsize::new(0));
    let turn2_captured = Arc::new(Mutex::new(Vec::<RpiMessage>::new()));
    let tc_ref = Arc::clone(&turn_calls);
    let t2_ref = Arc::clone(&turn2_captured);
    let thinking_stream = rpi_agent::stream_fn(move |model, context, _| {
        let idx = tc_ref.fetch_add(1, Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if idx == 0 {
            msg.content = vec![
                Content::Thinking(ThinkingContent {
                    kind: ThinkingContentType,
                    thinking: "ACTIVE_TURN_THINKING_KEEP".into(),
                    thinking_signature: Some("sig-active-protocol-1".into()),
                    redacted: false,
                }),
                Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: "active-call-1".into(),
                    name: "inspect_sheet".into(),
                    arguments: serde_json::json!({"path": "q3.xlsx"}),
                    thought_signature: Some("tsig-active-protocol-1".into()),
                    namespace: None,
                    recorded: None,
                }),
            ];
            msg.stop_reason = StopReason::ToolUse;
        } else {
            t2_ref.lock().unwrap().clone_from(&context.messages);
            msg.content = vec![Content::text("done with active tool")];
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
    let (emitter_t, _) = CollectorEmitter::new();
    let res_think = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: thinking_history,
            prompt: "Run active tool turn.".into(),
            route: route_with_window(4_096, 512),
            tools: dm04_large_tools(),
            read_only_tools: HashSet::from(["inspect_sheet".into()]),
            dynamic_context_tail: Some(format!("[Tail] {}", "t".repeat(1_800))),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        thinking_stream,
        Arc::new(emitter_t),
    )
    .await
    .unwrap();
    assert_eq!(
        res_think.outcome,
        LoopOutcome::Completed,
        "pruning old Thinking must allow active tool turn to succeed within 4,096 window: {:?}",
        res_think.error
    );
    assert_eq!(turn_calls.load(Ordering::SeqCst), 2);
    let t2_msgs = turn2_captured.lock().unwrap().clone();
    let has_old_thinking = t2_msgs.iter().any(|m| match m {
        RpiMessage::Assistant(a) => a.content.iter().any(|b| match b {
            Content::Thinking(t) => t.thinking == huge_old_thinking,
            _ => false,
        }),
        _ => false,
    });
    assert!(
        !has_old_thinking,
        "old completed turn Thinking must be actually removed from outbound history before budget deduction"
    );
    let has_active_protocol = t2_msgs.iter().any(|m| match m {
        RpiMessage::Assistant(a) => {
            let thinking_ok = a.content.iter().any(|b| {
                matches!(
                    b,
                    Content::Thinking(t)
                        if t.thinking == "ACTIVE_TURN_THINKING_KEEP"
                            && t.thinking_signature.as_deref()
                                == Some("sig-active-protocol-1")
                )
            });
            let tool_ok = a.content.iter().any(|b| {
                matches!(
                    b,
                    Content::ToolCall(tc)
                        if tc.id == "active-call-1"
                            && tc.thought_signature.as_deref()
                                == Some("tsig-active-protocol-1")
                )
            });
            thinking_ok && tool_ok
        }
        _ => false,
    });
    assert!(
        has_active_protocol,
        "active turn Thinking, thinking_signature, and ToolCall thought_signature must be preserved:\n{t2_msgs:?}"
    );
    let has_active_result = t2_msgs.iter().any(|m| {
        matches!(
            m,
            RpiMessage::ToolResult(tr) if tr.tool_call_id == "active-call-1"
        )
    });
    assert!(
        has_active_result,
        "active ToolResult must remain paired with active ToolCall"
    );
    let t2_est = estimate_rpi_context_tokens(
        "Static L0",
        &dm04_large_tools()
            .iter()
            .map(|t| t.schema().clone())
            .collect::<Vec<_>>(),
        &t2_msgs,
        512,
    );
    assert!(
        t2_est <= 4_096,
        "outbound Turn 2 request (including active Thinking) must fit <= 4,096, got {t2_est}"
    );
}

#[tokio::test]
async fn dm04_live_images_are_counted_in_final_budget_and_trigger_rejection_when_overflowing()
 {
    let scratch = ScratchDir::new("dm04-images");
    // Write 4 minimal valid 1x1 PNG files for vision image attachment budget test.
    let mut img_blocks = Vec::new();
    for i in 0..4 {
        let path = scratch.0.join(format!("img-{i}.png"));
        let png_bytes: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00,
            0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
            0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE,
            0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63,
            0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD,
            0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
            0x42, 0x60, 0x82,
        ];
        std::fs::write(&path, png_bytes).unwrap();
        img_blocks.push(ContentBlock::Image {
            path,
            mime_type: "image/png".into(),
            display_name: format!("img-{i}.png"),
            byte_len: png_bytes.len() as u64,
            width: Some(1),
            height: Some(1),
            sha256: None,
        });
    }

    let mut route = route_with_window(4_096, 512);
    route.supports_vision = true;

    let captured = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let (emitter, _) = CollectorEmitter::new();
    // 4 live images (4 * 1024 = 4,096) + 512 output reserve + text > 4,096 window -> MUST reject with 0 calls!
    let res = run_turn(
        TurnRequest {
            system: "Vision L0".into(),
            history: Vec::new(),
            prompt: "Inspect these 4 screenshots.".into(),
            prompt_images: img_blocks,
            route,
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured), Arc::clone(&calls)),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "4 live images + output reserve overflowing 4,096 window must reject before calling provider"
    );
    assert_eq!(res.outcome, LoopOutcome::Failed);
    assert!(matches!(
        res.incomplete,
        Some(IncompleteStopReason::ContextLimitExceeded { .. })
    ));
}

#[tokio::test]
async fn dm01_missing_generator_truncated_preflight_and_failed_verify_never_masquerade()
 {
    let filler = "f".repeat(2_400);
    let huge_summary = "s".repeat(33_000);
    let truncated_preflight_json = format!(
        r#"{{"status":"validated","stage":"preflight","side_effect":"none","summary":"{huge_summary}"}}"#
    );
    let mut history =
        vec![host_user("u-goal", "Generate and verify office docs.")];

    // 1. office_write.rs / pptx.rs missing generator returns is_error = false, "missing: ..."
    history.push(host_tool_call(
        "a-miss-docx",
        "c-miss-docx",
        "create_docx",
        &serde_json::json!({"path": "missing/no_gen.docx"}),
    ));
    history.push(host_tool_result(
        "t-miss-docx",
        "c-miss-docx",
        "create_docx",
        "missing: no docx generator is available in this environment",
        false,
    ));
    history.push(host_tool_call(
        "a-miss-pptx",
        "c-miss-pptx",
        "create_deck",
        &serde_json::json!({"path": "missing/no_gen.pptx"}),
    ));
    history.push(host_tool_result(
        "t-miss-pptx",
        "c-miss-pptx",
        "create_deck",
        "missing: no pptx generator is available in this environment",
        false,
    ));
    // 2. JSON ok: false / status: failed with is_error = false -> open error, NOT written.
    history.push(host_tool_call(
        "a-json-fail",
        "c-json-fail",
        "create_xlsx",
        &serde_json::json!({"path": "failed/json_fail.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-json-fail",
        "c-json-fail",
        "create_xlsx",
        r#"{"ok":false,"status":"failed","error":"formula error"}"#,
        false,
    ));
    // 3. >32K preflight JSON truncated by sanitize_outbound_messages (args omit validate_only).
    history.push(host_tool_call(
        "a-trunc-pre",
        "c-trunc-pre",
        "edit_xlsx",
        &serde_json::json!({"source_path": "inputs/base.xlsx", "path": "preflight/truncated_preview.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-trunc-pre",
        "c-trunc-pre",
        "edit_xlsx",
        &truncated_preflight_json,
        false,
    ));
    // 4. verify_artifact returning is_error = false with {"ok": false} MUST log failure, NOT ok!
    history.push(host_tool_call(
        "a-ver-fail",
        "c-ver-fail",
        "verify_artifact",
        &serde_json::json!({"path": "out/mismatch.xlsx"}),
    ));
    history.push(host_tool_result(
        "t-ver-fail",
        "c-ver-fail",
        "verify_artifact",
        r#"{"ok":false,"artifact":"out/mismatch.xlsx","issues":[{"code":"VALUE_MISMATCH"}]}"#,
        false,
    ));
    // 5. verify_deck returning {"ok": true} logs check ok.
    history.push(host_tool_call(
        "a-ver-ok",
        "c-ver-ok",
        "verify_deck",
        &serde_json::json!({"path": "out/good.pptx"}),
    ));
    history.push(host_tool_result(
        "t-ver-ok",
        "c-ver-ok",
        "verify_deck",
        r#"{"ok":true,"artifact":"out/good.pptx","issues":[]}"#,
        false,
    ));
    // 6. verify_artifact returning non-JSON text logs neutral unverified status (NOT check ok).
    history.push(host_tool_call(
        "a-ver-raw",
        "c-ver-raw",
        "verify_artifact",
        &serde_json::json!({"path": "out/raw.docx"}),
    ));
    history.push(host_tool_result(
        "t-ver-raw",
        "c-ver-raw",
        "verify_artifact",
        "plain text without json",
        false,
    ));

    for i in 0..8 {
        history.push(host_user(
            &format!("u-f-{i}"),
            &format!("fill {i}: {filler}"),
        ));
        history.push(host_assistant(
            &format!("a-f-{i}"),
            &format!("ack {i}: {filler}"),
        ));
    }

    let captured = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let (emitter, _) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "Next.".into(),
            route: route_with_window(8_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured), Arc::clone(&calls)),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(res.outcome, LoopOutcome::Completed);

    let cp = first_checkpoint_text(&captured.lock().unwrap());
    let writes = extract_section(
        &cp,
        "<historical-file-writes>",
        "</historical-file-writes>",
    );
    for forbidden in [
        "missing/no_gen.docx",
        "missing/no_gen.pptx",
        "failed/json_fail.xlsx",
        "preflight/truncated_preview.xlsx",
    ] {
        assert!(
            !writes.contains(forbidden),
            "`{forbidden}` must NEVER appear in <historical-file-writes>:\n{cp}"
        );
    }
    let errors_section = cp
        .split("### 6. Open Errors & Pending Items")
        .nth(1)
        .expect("section 6 exists");
    assert!(
        errors_section.contains("missing/no_gen.docx")
            && errors_section.contains("missing/no_gen.pptx")
            && errors_section.contains("failed/json_fail.xlsx"),
        "missing/failed write outcomes must appear in Open Errors:\n{errors_section}"
    );
    assert!(
        errors_section
            .contains("`verify_artifact` check failed: out/mismatch.xlsx"),
        "failed verify_artifact (ok:false) must be recorded in Open Errors:\n{cp}"
    );
    assert!(
        !cp.contains("`verify_artifact` check ok: out/mismatch.xlsx"),
        "failed verify_artifact must NEVER be logged as check ok:\n{cp}"
    );
    assert!(
        cp.contains("`verify_deck` check ok: out/good.pptx"),
        "passing verify_deck (ok:true) must log check ok:\n{cp}"
    );
    assert!(
        cp.contains("`verify_artifact` historical call (status unverified): out/raw.docx"),
        "non-JSON verify_artifact must log neutral unverified status:\n{cp}"
    );
}

#[tokio::test]
async fn dm02_combined_constraint_correction_draft_filename_and_newer_fallback_turn()
 {
    let filler = "y".repeat(2_000);
    let mut history = vec![
        host_user("u-1", "请编辑 draft_quote.xlsx 并保留原表结构。"),
        host_assistant("a-1", "好的。"),
        host_user("u-2", "先按 35 万试算，仅作试算不代表最终确认。"),
        host_assistant("a-2", "收到。"),
    ];
    for i in 1..=7 {
        history.push(host_user(
            &format!("u-fill-{i}"),
            &format!("背景 {i}: {filler}"),
        ));
        history.push(host_assistant(
            &format!("a-fill-{i}"),
            &format!("回复 {i}: {filler}"),
        ));
    }
    // Combined correction + constraint referencing earlier "草稿" (MUST NOT be dropped!).
    history.push(host_user(
        "u-corr-cons",
        "把刚才35万的草稿改为32万含税确认版，并务必保留所有公式。",
    ));
    history.push(host_assistant("a-corr-cons", "已更新。"));
    // English correction mentioning "placeholder" + "confirmed" (MUST NOT be dropped!).
    history.push(host_user(
        "u-en-corr",
        "Remove placeholder text and set confirmed price to 330k.",
    ));
    history.push(host_assistant("a-en-corr", "updated."));
    // Newer plain human directive AFTER the last correction (MUST appear & hold latest update!).
    // Pad `a-after` (~1,600 tok) and `u-recent/a-recent` (~2,800 tok) so the
    // Stage-1 cut lands strictly between `a-after` and `u-recent` (window=6,000, trigger=4,500).
    let after_pad = "m".repeat(6_400);
    history.push(host_user("u-after", "另外交货期排在周五上午给王总审阅。"));
    history.push(host_assistant("a-after", &format!("记下了。{after_pad}")));
    let big_recent = "r".repeat(5_600);
    history.push(host_user("u-recent", &format!("最近一轮：{big_recent}")));
    history.push(host_assistant(
        "a-recent",
        &format!("最近回复：{big_recent}"),
    ));

    let captured = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let (emitter, _) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history,
            prompt: "继续。".into(),
            route: route_with_window(6_000, 512),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        capturing_ok_stream(Arc::clone(&captured), Arc::clone(&calls)),
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(res.outcome, LoopOutcome::Completed);

    let cp = first_checkpoint_text(&captured.lock().unwrap());
    let sec2 = extract_section(
        &cp,
        "### 2. Unoverridden Human Constraints",
        "### 3. Recent Human Corrections & Directives (Chronological)",
    );
    let sec3 = extract_section(
        &cp,
        "### 3. Recent Human Corrections & Directives (Chronological)",
        "### 4. Historical File Tool Log",
    );
    // Turn 1 filename `draft_quote.xlsx` was NOT misclassified as trial -> constraint kept in Sec 2!
    assert!(
        sec2.contains("draft_quote.xlsx") && sec2.contains("保留原表结构"),
        "filename containing draft_ must not suppress Turn 1 constraint:\n{sec2}"
    );
    // Combined correction + constraint MUST appear in BOTH Sec 2 AND Sec 3!
    assert!(
        sec2.contains("务必保留所有公式"),
        "turn carrying both correction and constraint must also appear in Sec 2:\n{sec2}"
    );
    assert!(
        !sec3.contains("仅作试算"),
        "pure tentative trial without confirmation must stay excluded from Sec 3:\n{sec3}"
    );
    assert!(
        sec3.contains("32万含税确认版"),
        "explicit correction mentioning earlier 草稿 must not be dropped as trial:\n{sec3}"
    );
    assert!(
        sec3.contains("330k"),
        "English correction mentioning placeholder + confirmed must not be dropped as trial:\n{sec3}"
    );
    let pos_32 = sec3.find("32万含税确认版").unwrap();
    let pos_330k = sec3.find("330k").unwrap();
    let pos_after = sec3.find("交货期排在周五上午").unwrap_or_else(|| {
        panic!("newer plain human turn after last correction must be merged into Sec 3:\n{sec3}")
    });
    assert!(
        pos_32 < pos_330k && pos_330k < pos_after,
        "chronological order preserved across corrections + newer fallback turn:\n{sec3}"
    );
    // (latest update) must be stamped on the chronologically newest retained turn (`u-after`), NOT stale `330k`!
    let latest_line = sec3
        .lines()
        .find(|line| line.contains("(latest update)"))
        .unwrap_or_else(|| {
            panic!("expected (latest update) line in Sec 3:\n{sec3}")
        });
    assert!(
        latest_line.contains("交货期排在周五上午")
            && !latest_line.contains("330k"),
        "(latest update) must be stamped on chronologically newest retained turn, not stale 330k:\n{sec3}"
    );
}

#[tokio::test]
async fn dm04_multi_step_active_tool_loop_never_cuts_into_active_turn_and_rejects_on_overflow()
 {
    let filler = "p".repeat(1_800);
    // Prior completed history: 4 messages (indices 0..4 => active_turn_start = 4).
    let prior_history = vec![
        host_user("u-prior-1", &format!("PRIOR_GOAL_1: {filler}")),
        host_assistant("a-prior-1", &format!("prior reply 1: {filler}")),
        host_user("u-prior-2", &format!("prior follow-up 2: {filler}")),
        host_assistant("a-prior-2", &format!("prior reply 2: {filler}")),
    ];

    // Part A: Active turn runs 2 tool steps with signatures; prior history compacts
    // cleanly into checkpoint while the ENTIRE active turn (prompt + both tool
    // steps & signatures) stays untouched inside 6,000-token window.
    let step_idx = Arc::new(AtomicUsize::new(0));
    let captured_turn3 = Arc::new(Mutex::new(Vec::<RpiMessage>::new()));
    let s_ref = Arc::clone(&step_idx);
    let c3_ref = Arc::clone(&captured_turn3);
    let tool_stream = rpi_agent::stream_fn(move |model, context, _| {
        let idx = s_ref.fetch_add(1, Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if idx < 2 {
            msg.content = vec![
                Content::Thinking(ThinkingContent {
                    kind: ThinkingContentType,
                    thinking: format!("ACTIVE_STEP_THINKING_{idx}"),
                    thinking_signature: Some(format!("sig-step-{idx}")),
                    redacted: false,
                }),
                Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: format!("active-step-call-{idx}"),
                    name: "step_tool".into(),
                    arguments: serde_json::json!({"step": idx}),
                    thought_signature: Some(format!("tsig-step-{idx}")),
                    namespace: None,
                    recorded: None,
                }),
            ];
            msg.stop_reason = StopReason::ToolUse;
        } else {
            c3_ref.lock().unwrap().clone_from(&context.messages);
            msg.content = vec![Content::text("active loop done")];
            msg.stop_reason = StopReason::Stop;
        }
        let reason = if idx < 2 {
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

    let step_payload: &'static str =
        Box::leak("s".repeat(4_800).into_boxed_str());
    let step_tool = make_agent_tool(
        "step_tool",
        "active step",
        serde_json::json!({"type": "object"}),
        true,
        step_payload,
    );
    let (emitter_a, _) = CollectorEmitter::new();
    // Window = 6,000 (trigger = 4,500): prior history (~1,800 tok) + active prompt
    // (~600 tok) + 2 tool steps (~2,400 tok) = ~4,800 > 4,500 trigger, while
    // checkpoint(prior) + active turn (~3,200) + reserve (512) <= 6,000.
    // Stage 1 MUST fold ONLY prior history (0..4) and NEVER cut past active_turn_start!
    let res_a = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: prior_history.clone(),
            prompt: format!("ACTIVE_PROMPT_LOCK: {}", "a".repeat(2_400)),
            route: route_with_window(6_000, 512),
            tools: vec![step_tool],
            read_only_tools: HashSet::from(["step_tool".into()]),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        tool_stream,
        Arc::new(emitter_a),
    )
    .await
    .unwrap();
    assert_eq!(res_a.outcome, LoopOutcome::Completed);
    let t3 = captured_turn3.lock().unwrap().clone();
    assert!(
        t3.iter().any(|m| matches!(
            m,
            RpiMessage::User(u)
                if matches!(&u.content, UserContent::Text(t) if t.contains("ACTIVE_PROMPT_LOCK"))
        )),
        "Stage 1/2 must NEVER cut away the active turn prompt:\n{t3:?}"
    );
    for step in 0..2 {
        let expected_sig = format!("sig-step-{step}");
        let expected_cid = format!("active-step-call-{step}");
        assert!(
            t3.iter().any(|m| matches!(
                m,
                RpiMessage::Assistant(a)
                    if a.content.iter().any(|b| matches!(b, Content::Thinking(t) if t.thinking_signature.as_deref() == Some(expected_sig.as_str())))
            )),
            "active step {step} Thinking signature must survive without being cut:\n{t3:?}"
        );
        assert!(
            t3.iter().any(|m| matches!(
                m,
                RpiMessage::ToolResult(tr) if tr.tool_call_id == expected_cid
            )),
            "active step {step} ToolResult must survive paired:\n{t3:?}"
        );
    }

    // Part B: Active turn accumulates 2 multi-step tool results (~2,000 + ~2,000 tok)
    // so Step 1 fits under 4,096 (after folding prior history), and Step 2 pushes
    // the active turn itself over 4,096. An unclamped Stage 2b would cut away
    // ACTIVE_PROMPT + Step 1 to squeeze Step 2 under 4,096; clamped Stage 2b
    // MUST refuse to cut past `active_turn_start` and fail closed with 0 provider
    // calls on Turn 3 (total calls == 2)!
    let overflow_calls = Arc::new(AtomicUsize::new(0));
    let ov_ref = Arc::clone(&overflow_calls);
    let overflow_stream = rpi_agent::stream_fn(move |model, _context, _| {
        let idx = ov_ref.fetch_add(1, Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::Other("test".into()),
            "flowy",
            model.id.clone(),
            0,
        );
        if idx < 2 {
            msg.content = vec![Content::ToolCall(ToolCall {
                kind: ToolCallType,
                id: format!("ov-call-{idx}"),
                name: "medium_tool".into(),
                arguments: serde_json::json!({"step": idx}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })];
            msg.stop_reason = StopReason::ToolUse;
        } else {
            msg.content = vec![Content::text("must not be reached")];
            msg.stop_reason = StopReason::Stop;
        }
        let reason = if idx < 2 {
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
    let med_out: &'static str = Box::leak("g".repeat(8_000).into_boxed_str());
    let medium_tool = make_agent_tool(
        "medium_tool",
        "returns 2k-token payload per call",
        serde_json::json!({"type": "object"}),
        true,
        med_out,
    );
    let (emitter_b, _) = CollectorEmitter::new();
    let res_b = run_turn(
        TurnRequest {
            system: "Static L0".into(),
            history: prior_history,
            prompt: "Run two active tool steps.".into(),
            route: route_with_window(4_096, 512),
            tools: vec![medium_tool],
            read_only_tools: HashSet::from(["medium_tool".into()]),
            signal: CancelToken::new(),
            ..TurnRequest::default()
        },
        overflow_stream,
        Arc::new(emitter_b),
    )
    .await
    .unwrap();
    assert_eq!(
        overflow_calls.load(Ordering::SeqCst),
        2,
        "Turn 3 overflowing active turn must reject BEFORE calling provider rather than cutting past active_turn_start"
    );
    assert_eq!(res_b.outcome, LoopOutcome::Failed);
    assert!(matches!(
        res_b.incomplete,
        Some(IncompleteStopReason::ContextLimitExceeded { .. })
    ));
}
