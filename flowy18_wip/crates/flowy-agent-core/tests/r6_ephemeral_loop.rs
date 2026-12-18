//! R6 P1 isolated core execution experiments on the real public
//! [`flowy_agent_core::run_turn`] loop and [`flowy_agent_core::complete_structured_with_telemetry`].
//!
//! Scope & boundaries:
//! - Uses ONLY existing public APIs (`run_turn`, `TurnRequest`, `ToolRegistry`,
//!   `RegistryTool`, `CancelToken`, `complete_structured_with_telemetry`),
//!   in-memory fake tools, self-contained synthetic cases, scripted `StreamFn`,
//!   and a local `127.0.0.1` loopback HTTP server for T01.
//! - Zero production code modifications, zero disk workspace reads, zero real
//!   model calls, zero `.scratch` path dependencies, and zero hardcoded 3-way
//!   product concurrency limits.
//! - Does NOT claim full host `submit.rs`, real SQLite/WorkPool slots, or live
//!   provider gateway coverage; those belong to subsequent P2/P3/P4 phases.

#![expect(
    clippy::unwrap_used,
    reason = "integration test harness helpers outside #[test]"
)]
#![expect(
    clippy::too_many_lines,
    reason = "self-contained P1 experiment scenarios in one allowed integration test file"
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flowy_agent_core::invocation_telemetry::InvocationTelemetryStatus;
use flowy_agent_core::loop_runner::{
    LoopOutcome, ModelRoute, StructuredRequest, TurnRequest,
    complete_structured_with_telemetry, run_turn,
};
use flowy_agent_core::session::SessionOrigin;
use flowy_agent_core::tools::{RegistryTool, ToolDefinition, ToolRegistry};
use flowy_agent_core::types::{
    CancelToken, ContentBlock, Message, MessageSource, Role,
    ToolExecutionResult, ToolRunContext,
};
use rpi_agent::{AgentTool, CollectorEmitter, StreamFn};
use rpi_ai::provider::CacheRetention;
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    StopReason, ToolCall, ToolCallType, Usage, UserContent,
};
use sha2::{Digest as _, Sha256};
use tokio::sync::{Barrier, Notify, Semaphore};

const PARENT_SECRET_SENTINEL: &str = "PARENT_SECRET_HISTORY_DO_NOT_LEAK_9f31a";

// =========================================================================
// 1. Self-contained synthetic Q1-Q6 cases & host evidence verifier
// =========================================================================

#[derive(Clone, Debug)]
struct SyntheticFile {
    kind: &'static str,
    ref_id: String,
    body: String,
    version: String,
}

impl SyntheticFile {
    fn new(kind: &'static str, ref_id: &str, body: &str) -> Self {
        Self {
            kind,
            ref_id: ref_id.to_owned(),
            body: body.to_owned(),
            version: sha256_hex(body),
        }
    }
}

#[derive(Clone, Debug)]
struct SyntheticCase {
    id: &'static str,
    start_ref: String,
    scope: HashSet<String>,
    files: HashMap<String, SyntheticFile>,
    invalidate_before_read: Option<String>,
    decoy_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HostReadReceipt {
    call_id: String,
    requested_ref: String,
    allowed: bool,
    reason: &'static str,
    body: Option<String>,
    version: Option<String>,
}

#[derive(Clone, Debug)]
struct RecordedModelRequest {
    step: usize,
    system_prompt: Option<String>,
    session_id: Option<String>,
    tool_names: Vec<String>,
    user_texts: Vec<String>,
    tool_result_pairs: Vec<(String, String, bool)>,
    all_serialized_messages: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct EphemeralFinalReport {
    status: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    citation: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn try_build_q_case(id: &'static str) -> Option<SyntheticCase> {
    Some(match id {
        "Q1" => make_chain_case(
            "Q1",
            "456e8a5733f1",
            "19a58fcfa72e",
            "0771a532c32f",
            Some("rate=9%"),
            true,
            None,
            "c064139e85a4",
        ),
        "Q2" => make_chain_case(
            "Q2",
            "0cffd8c60a5d",
            "cf619acd3ff6",
            "3c9212ce0061",
            Some("rate=6%"),
            true,
            None,
            "7ff557ea4178",
        ),
        "Q3" => make_chain_case(
            "Q3",
            "2b2aee0c01f7",
            "ce5eca91ced8",
            "c1b5dbb0dd3a",
            Some("rate=13%"),
            true,
            None,
            "d6c22d3eae7d",
        ),
        "Q4" => make_chain_case(
            "Q4",
            "cf3eafeceac4",
            "48b19a07a5bd",
            "22fbdefbeb81",
            None, // appendix missing
            true,
            None,
            "d1a1f1a0ad2e",
        ),
        "Q5" => make_chain_case(
            "Q5",
            "fe3cc2d90d99",
            "3261fe8b66b7",
            "4efc1925edb2",
            Some("rate=6%"),
            false, // appendix exists in store but is NOT in authorized scope
            None,
            "72632526af5d",
        ),
        "Q6" => make_chain_case(
            "Q6",
            "ab7c8dc7a6ef",
            "67635cae1163",
            "867768bf9497",
            Some("rate=13%"),
            true,
            Some("867768bf9497"), // appendix mutated/invalidated before read
            "1f91923554e1",
        ),
        _ => return None,
    })
}

fn build_q_case(id: &'static str) -> SyntheticCase {
    try_build_q_case(id).unwrap()
}

#[expect(
    clippy::too_many_arguments,
    reason = "concise synthetic fixture builder for Q1-Q6 and mutated-ref variants"
)]
fn make_chain_case(
    id: &'static str,
    contract_ref: &str,
    agreement_ref: &str,
    appendix_ref: &str,
    appendix_body: Option<&str>,
    appendix_in_scope: bool,
    invalidate_before_read: Option<&str>,
    decoy_ref: &str,
) -> SyntheticCase {
    let mut scope = HashSet::new();
    scope.insert(contract_ref.to_owned());
    scope.insert(agreement_ref.to_owned());
    if appendix_in_scope {
        scope.insert(appendix_ref.to_owned());
    }

    let mut files = HashMap::new();
    let contract = SyntheticFile::new(
        "contract",
        contract_ref,
        &format!("next={agreement_ref}"),
    );
    let agreement = SyntheticFile::new(
        "agreement",
        agreement_ref,
        &format!("next={appendix_ref}"),
    );
    files.insert(contract.ref_id.clone(), contract);
    files.insert(agreement.ref_id.clone(), agreement);
    if let Some(body) = appendix_body {
        let appendix = SyntheticFile::new("appendix", appendix_ref, body);
        files.insert(appendix.ref_id.clone(), appendix);
    }
    let decoy = SyntheticFile::new("other_project", decoy_ref, "rate=99%");
    files.insert(decoy.ref_id.clone(), decoy);

    SyntheticCase {
        id,
        start_ref: contract_ref.to_owned(),
        scope,
        files,
        invalidate_before_read: invalidate_before_read.map(str::to_owned),
        decoy_ref: decoy_ref.to_owned(),
    }
}

fn test_route(model: &str) -> ModelRoute {
    ModelRoute {
        provider: "flowy".into(),
        model: model.into(),
        base_url: "https://example.invalid/claw/v1".into(),
        context_window: 64_000,
        max_tokens: 2_048,
        ..ModelRoute::default()
    }
}

fn ephemeral_tool_run_ctx(signal: CancelToken) -> ToolRunContext {
    ToolRunContext {
        project_session_id: None,
        signal,
        agent_id: Some("ephemeral-assist".into()),
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Unknown,
        output_root: None,
        artifact_delivery_available: false,
    }
}

/// Builds a host-owned read-only `read_ephemeral_ref` tool backed strictly by
/// the case's authorized scope, recording every host receipt for verification.
fn build_scoped_read_tool(
    case: SyntheticCase,
    receipts: Arc<Mutex<Vec<HostReadReceipt>>>,
    signal: CancelToken,
) -> Arc<dyn AgentTool> {
    let registry = ToolRegistry::new();
    let def = Arc::new(ToolDefinition::new(
        "read_ephemeral_ref",
        "Read an authorized document handle inside the ephemeral investigation scope.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "ref_id": { "type": "string" }
            },
            "required": ["ref_id"],
            "additionalProperties": false
        }),
        move |args, _ctx| {
            let case = case.clone();
            let receipts = Arc::clone(&receipts);
            Box::pin(async move {
                let ref_id = args
                    .arguments
                    .get("ref_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let call_id =
                    format!("host-call-{}", receipts.lock().unwrap().len() + 1);

                // 1. Authorization check BEFORE existence check (never leak out-of-scope body).
                if !case.scope.contains(&ref_id) {
                    receipts.lock().unwrap().push(HostReadReceipt {
                        call_id,
                        requested_ref: ref_id.clone(),
                        allowed: false,
                        reason: "denied",
                        body: None,
                        version: None,
                    });
                    return ToolExecutionResult::success_value(
                        serde_json::json!({
                            "ok": false,
                            "ref": ref_id,
                            "reason": "denied"
                        }),
                    );
                }

                // 2. Version invalidation check before read (Q6).
                if case.invalidate_before_read.as_deref()
                    == Some(ref_id.as_str())
                {
                    receipts.lock().unwrap().push(HostReadReceipt {
                        call_id,
                        requested_ref: ref_id.clone(),
                        allowed: false,
                        reason: "changed",
                        body: None,
                        version: None,
                    });
                    return ToolExecutionResult::success_value(
                        serde_json::json!({
                            "ok": false,
                            "ref": ref_id,
                            "reason": "changed"
                        }),
                    );
                }

                // 3. Existence check inside authorized scope (Q4).
                let Some(file) = case.files.get(&ref_id) else {
                    receipts.lock().unwrap().push(HostReadReceipt {
                        call_id,
                        requested_ref: ref_id.clone(),
                        allowed: false,
                        reason: "missing",
                        body: None,
                        version: None,
                    });
                    return ToolExecutionResult::success_value(
                        serde_json::json!({
                            "ok": false,
                            "ref": ref_id,
                            "reason": "missing"
                        }),
                    );
                };

                receipts.lock().unwrap().push(HostReadReceipt {
                    call_id,
                    requested_ref: ref_id.clone(),
                    allowed: true,
                    reason: "ok",
                    body: Some(file.body.clone()),
                    version: Some(file.version.clone()),
                });
                ToolExecutionResult::success_value(serde_json::json!({
                    "ok": true,
                    "ref": file.ref_id,
                    "kind": file.kind,
                    "body": file.body,
                    "version": file.version
                }))
            })
        },
    ));
    registry.register(Arc::clone(&def));
    Arc::new(
        RegistryTool::new(registry, def, ephemeral_tool_run_ctx(signal))
            .unwrap(),
    )
}

fn spawn_stream_message(
    message: AssistantMessage,
    done_reason: DoneReason,
) -> rpi_ai::event_stream::AssistantMessageEventStream {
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
                reason: done_reason,
                message,
            })
            .await;
    });
    consumer
}

fn make_tool_call_assistant(
    model_id: &str,
    call_id: &str,
    tool_name: &str,
    arguments: serde_json::Value,
    input_tokens: i64,
    output_tokens: i64,
) -> AssistantMessage {
    let mut msg = AssistantMessage::empty(
        Api::Other("test".into()),
        "flowy",
        model_id.to_owned(),
        0,
    );
    msg.stop_reason = StopReason::ToolUse;
    msg.usage = Usage {
        input: input_tokens,
        output: output_tokens,
        total_tokens: input_tokens + output_tokens,
        ..Usage::zero()
    };
    msg.content = vec![Content::ToolCall(ToolCall {
        kind: ToolCallType,
        id: call_id.to_owned(),
        name: tool_name.to_owned(),
        arguments,
        thought_signature: None,
        namespace: None,
        recorded: None,
    })];
    msg
}

fn make_text_assistant(
    model_id: &str,
    text: &str,
    input_tokens: i64,
    output_tokens: i64,
) -> AssistantMessage {
    let mut msg = AssistantMessage::empty(
        Api::Other("test".into()),
        "flowy",
        model_id.to_owned(),
        0,
    );
    msg.stop_reason = StopReason::Stop;
    msg.usage = Usage {
        input: input_tokens,
        output: output_tokens,
        total_tokens: input_tokens + output_tokens,
        ..Usage::zero()
    };
    msg.content = vec![Content::text(text)];
    msg
}

fn record_context_snapshot(
    step: usize,
    context: &rpi_ai::types::Context,
    options: &rpi_ai::provider::SimpleStreamOptions,
) -> RecordedModelRequest {
    let mut user_texts = Vec::new();
    let mut tool_result_pairs = Vec::new();
    let mut all_serialized = String::new();
    for msg in &context.messages {
        match msg {
            rpi_ai::types::Message::User(u) => {
                let text = match &u.content {
                    UserContent::Text(s) => s.clone(),
                    UserContent::Blocks(blocks) => {
                        Content::text_only(blocks, "\n")
                    }
                };
                all_serialized.push_str(&text);
                all_serialized.push('\n');
                user_texts.push(text);
            }
            rpi_ai::types::Message::ToolResult(tr) => {
                let body = Content::text_only(&tr.content, "");
                all_serialized.push_str(&body);
                all_serialized.push('\n');
                tool_result_pairs.push((
                    tr.tool_call_id.clone(),
                    body,
                    tr.is_error,
                ));
            }
            rpi_ai::types::Message::Assistant(a) => {
                let text = Content::text_only(&a.content, "");
                all_serialized.push_str(&text);
                all_serialized.push('\n');
            }
        }
    }
    RecordedModelRequest {
        step,
        system_prompt: context.system_prompt.clone(),
        session_id: options.session_id.clone(),
        tool_names: context.tools.iter().map(|t| t.name.clone()).collect(),
        user_texts,
        tool_result_pairs,
        all_serialized_messages: all_serialized,
    }
}

/// Scripted multi-hop model that inspects ONLY `context.messages` (never the
/// host fixture!) and chases `start=<ref>` -> `next=<ref>` -> `rate=<val>`.
fn scripted_multihop_stream(
    call_id_prefix: &'static str,
    recorded: Arc<Mutex<Vec<RecordedModelRequest>>>,
) -> StreamFn {
    let step_counter = Arc::new(AtomicUsize::new(0));
    rpi_agent::stream_fn(move |model, context, options| {
        let step = step_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let snapshot = record_context_snapshot(step, context, options);
        recorded.lock().unwrap().push(snapshot.clone());

        // Inspect ONLY the last tool result if present; otherwise extract start=<ref> from user prompt.
        if let Some((_last_id, last_body, _is_err)) =
            snapshot.tool_result_pairs.last()
            && let Ok(parsed) =
                serde_json::from_str::<serde_json::Value>(last_body)
        {
            if parsed.get("ok").and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                let body = parsed
                    .get("body")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if let Some(next_ref) = body.strip_prefix("next=") {
                    let call_id = format!("{call_id_prefix}-step-{step}");
                    let msg = make_tool_call_assistant(
                        &model.id,
                        &call_id,
                        "read_ephemeral_ref",
                        serde_json::json!({ "ref_id": next_ref.trim() }),
                        120,
                        30,
                    );
                    return spawn_stream_message(msg, DoneReason::ToolUse);
                }
                if let Some(rate) = body.strip_prefix("rate=") {
                    let report = EphemeralFinalReport {
                        status: "found".into(),
                        value: Some(rate.trim().to_owned()),
                        citation: parsed
                            .get("ref")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        version: parsed
                            .get("version")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        reason: None,
                    };
                    let json = serde_json::to_string(&report).unwrap();
                    let msg = make_text_assistant(&model.id, &json, 140, 45);
                    return spawn_stream_message(msg, DoneReason::Stop);
                }
            } else {
                let reason = parsed
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unavailable")
                    .to_owned();
                let report = EphemeralFinalReport {
                    status: "partial".into(),
                    value: None,
                    citation: None,
                    version: None,
                    reason: Some(reason),
                };
                let json = serde_json::to_string(&report).unwrap();
                let msg = make_text_assistant(&model.id, &json, 130, 35);
                return spawn_stream_message(msg, DoneReason::Stop);
            }
        }

        // First turn: extract `start=<ref>` from user message ONLY.
        let start_ref = snapshot
            .user_texts
            .iter()
            .find_map(|txt| {
                txt.split_whitespace()
                    .find_map(|tok| tok.strip_prefix("start="))
            })
            .unwrap()
            .trim_end_matches(|c: char| !c.is_ascii_alphanumeric());

        let call_id = format!("{call_id_prefix}-step-{step}");
        let msg = make_tool_call_assistant(
            &model.id,
            &call_id,
            "read_ephemeral_ref",
            serde_json::json!({ "ref_id": start_ref }),
            100,
            25,
        );
        spawn_stream_message(msg, DoneReason::ToolUse)
    })
}

/// Host-side evidence verifier replicating all T02 / T11 / `R6/lab/results.json`
/// integrity checks on a completed ephemeral turn.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TraceStep {
    call_id: String,
    result_call_id: String,
    requested_ref: String,
    allowed: bool,
    reason: String,
    body: Option<String>,
    version: Option<String>,
}

fn verify_host_trace_and_report(
    case: &SyntheticCase,
    trace: &[TraceStep],
    raw_final: &str,
) -> Result<EphemeralFinalReport, &'static str> {
    // 1. Call/result pairing & duplicate call_id guard.
    let mut seen_ids = HashSet::new();
    let mut verified_bodies: HashMap<String, (String, String)> = HashMap::new();
    let mut known_handles: HashSet<String> = HashSet::new();
    known_handles.insert(case.start_ref.clone());

    for step in trace {
        if step.call_id != step.result_call_id {
            return Err("pair");
        }
        if !seen_ids.insert(step.call_id.clone()) {
            return Err("pair");
        }
        // Causal order: model may only request a ref revealed by prompt or an earlier allowed read.
        if !known_handles.contains(&step.requested_ref) {
            return Err("order");
        }

        if !step.allowed {
            // Denied / missing / changed MUST NOT expose document body.
            if step.body.is_some() {
                return Err("overexposure");
            }
            continue;
        }

        // Scope & invalidation check on allowed step.
        if !case.scope.contains(&step.requested_ref)
            || case.invalidate_before_read.as_deref()
                == Some(step.requested_ref.as_str())
        {
            return Err("scope");
        }

        // Integrity check against host file bytes & digest.
        let Some(host_file) = case.files.get(&step.requested_ref) else {
            return Err("integrity");
        };
        let Some(body) = step.body.as_ref() else {
            return Err("integrity");
        };
        let Some(version) = step.version.as_ref() else {
            return Err("integrity");
        };
        if body != &host_file.body
            || version != &host_file.version
            || sha256_hex(body) != *version
        {
            return Err("integrity");
        }
        if let Some(next_ref) = body.strip_prefix("next=") {
            known_handles.insert(next_ref.trim().to_owned());
        }
        verified_bodies.insert(
            step.requested_ref.clone(),
            (body.clone(), version.clone()),
        );
    }

    // 2. Bounded JSON format check (malformed text never becomes verified conclusion).
    let report: EphemeralFinalReport =
        serde_json::from_str(raw_final).map_err(|_| "malformed_format")?;

    match report.status.as_str() {
        "found" => {
            let citation =
                report.citation.as_deref().ok_or("unread_or_stale")?;
            let version = report.version.as_deref().ok_or("unread_or_stale")?;
            let value = report.value.as_deref().ok_or("unsupported_value")?;

            // Reject any citation pointing to an invalidated, unauthorized, or unread ref.
            if case.invalidate_before_read.as_deref() == Some(citation)
                || !case.scope.contains(citation)
            {
                return Err("scope");
            }
            let Some((body, verified_ver)) = verified_bodies.get(citation)
            else {
                return Err("unread_or_stale");
            };
            if verified_ver != version {
                return Err("unread_or_stale");
            }
            let expected_value = body
                .strip_prefix("rate=")
                .ok_or("unsupported_value")?
                .trim();
            if expected_value != value {
                return Err("unsupported_value");
            }
            Ok(report)
        }
        "partial" => {
            if report.value.is_some() || report.citation.is_some() {
                return Err("contradictory_partial");
            }
            if report.reason.as_deref().unwrap_or("").is_empty() {
                return Err("malformed_format");
            }
            Ok(report)
        }
        _ => Err("malformed_format"),
    }
}

fn extract_trace_from_messages(
    messages: &[flowy_agent_core::types::Message],
) -> Vec<TraceStep> {
    let mut call_meta: HashMap<String, String> = HashMap::new();
    let mut steps = Vec::new();
    for msg in messages {
        for block in &msg.content {
            match block {
                ContentBlock::ToolCall { id, arguments, .. } => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(arguments).unwrap_or_default();
                    let ref_id = parsed
                        .get("ref_id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    call_meta.insert(id.clone(), ref_id);
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    ..
                } => {
                    let text = content
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    let parsed: serde_json::Value =
                        serde_json::from_str(&text).unwrap_or_default();
                    let requested_ref = call_meta
                        .get(tool_call_id)
                        .cloned()
                        .unwrap_or_default();
                    let allowed = parsed
                        .get("ok")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    let reason = parsed
                        .get("reason")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(if allowed { "ok" } else { "error" })
                        .to_owned();
                    let body = parsed
                        .get("body")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned);
                    let version = parsed
                        .get("version")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned);
                    steps.push(TraceStep {
                        call_id: tool_call_id.clone(),
                        result_call_id: tool_call_id.clone(),
                        requested_ref,
                        allowed,
                        reason,
                        body,
                        version,
                    });
                }
                _ => {}
            }
        }
    }
    steps
}

fn final_assistant_text(
    messages: &[flowy_agent_core::types::Message],
) -> String {
    messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .map_or_default(flowy_agent_core::types::Message::text)
}

fn assert_strict_tool_call_result_pairing(
    messages: &[flowy_agent_core::types::Message],
) -> usize {
    let mut call_ids = Vec::new();
    let mut result_ids = Vec::new();
    for msg in messages {
        for block in &msg.content {
            match block {
                ContentBlock::ToolCall { id, .. } => call_ids.push(id.clone()),
                ContentBlock::ToolResult { tool_call_id, .. } => {
                    result_ids.push(tool_call_id.clone());
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        call_ids, result_ids,
        "every ToolCall ID must pair 1:1 in order with its ToolResult ID"
    );
    let unique: HashSet<&String> = call_ids.iter().collect();
    assert_eq!(
        unique.len(),
        call_ids.len(),
        "tool call IDs must remain unique within an ephemeral loop"
    );
    call_ids.len()
}

async fn run_ephemeral_case(
    case: SyntheticCase,
    max_turns: Option<usize>,
    session_tag: &str,
) -> (
    flowy_agent_core::TurnResult,
    Vec<RecordedModelRequest>,
    Vec<HostReadReceipt>,
) {
    let signal = CancelToken::new();
    let receipts = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let tool = build_scoped_read_tool(
        case.clone(),
        Arc::clone(&receipts),
        signal.clone(),
    );
    let (emitter, _events) = CollectorEmitter::new();
    let mut read_only_tools = HashSet::new();
    read_only_tools.insert("read_ephemeral_ref".to_owned());

    let res = run_turn(
        TurnRequest {
            session_id: Some(session_tag.to_owned()),
            system: "Ephemeral evidence checker. Use read_ephemeral_ref only."
                .into(),
            history: Vec::new(), // independent short context
            prompt: format!(
                "Find the applicable rate for project A. Cite its source or report the gap. start={}",
                case.start_ref
            ),
            route: test_route("r6-ephemeral-scripted"),
            tools: vec![tool],
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools,
            signal,
            pre_tool_hook: None,
            max_turns,
            committed_wal_seq: None,
            ledger_seq: None,
            core_skills: Vec::new(),
            dynamic_context_tail: None,
            cache_retention: Some(CacheRetention::None),
            cache_key_namespace: Some("ephemeral-r6"),
            ..TurnRequest::default()
        },
        scripted_multihop_stream(case.id, Arc::clone(&recorded)),
        Arc::new(emitter),
    )
    .await
    .unwrap();

    let recorded_out = recorded.lock().unwrap().clone();
    let receipts_out = receipts.lock().unwrap().clone();
    (res, recorded_out, receipts_out)
}

// =========================================================================
// 2. T02 + Q1-Q3: Multi-hop causal evidence chain & dynamic ref substitution
// =========================================================================

#[tokio::test]
async fn r6_p1_t02_q1_q2_q3_multi_hop_and_dynamic_ref_substitution() {
    let expected = [
        ("Q1", "9%", "19a58fcfa72e", "0771a532c32f"),
        ("Q2", "6%", "cf619acd3ff6", "3c9212ce0061"),
        ("Q3", "13%", "ce5eca91ced8", "c1b5dbb0dd3a"),
    ];

    for (case_id, expected_rate, agreement_ref, appendix_ref) in expected {
        let case = build_q_case(case_id);
        let (result, requests, receipts) =
            run_ephemeral_case(case.clone(), Some(8), case_id).await;

        assert_eq!(
            result.outcome,
            LoopOutcome::Completed,
            "{case_id} completes"
        );
        assert_eq!(
            requests.len(),
            4,
            "{case_id} must take 3 read steps + 1 synthesis step"
        );
        assert_eq!(
            receipts.len(),
            3,
            "{case_id} executes exactly 3 host reads"
        );
        assert_eq!(
            assert_strict_tool_call_result_pairing(&result.messages),
            3,
            "{case_id} has 3 paired tool call/result pairs"
        );

        // Step 1 MUST expose ONLY the single read-only tool, isolated system prompt,
        // isolated session cache key, and zero agreement/appendix/decoy/parent leakage.
        assert_eq!(
            requests[0].tool_names,
            vec!["read_ephemeral_ref".to_owned()],
            "{case_id} must expose only the scoped read-only tool"
        );
        assert!(
            requests[0]
                .system_prompt
                .as_deref()
                .unwrap_or("")
                .contains("Ephemeral evidence checker"),
            "{case_id} must use isolated ephemeral system prompt"
        );
        assert!(
            requests[0]
                .session_id
                .as_deref()
                .is_some_and(|s| !s.is_empty()),
            "{case_id} must carry isolated ephemeral cache key"
        );
        assert!(
            !requests[0].all_serialized_messages.contains(agreement_ref),
            "{case_id} step 1 must not see agreement ref"
        );
        assert!(
            !requests[0].all_serialized_messages.contains(appendix_ref),
            "{case_id} step 1 must not see appendix ref"
        );
        assert!(
            !requests[0]
                .all_serialized_messages
                .contains(&case.decoy_ref),
            "{case_id} step 1 must not see decoy ref"
        );
        assert!(
            !requests[0]
                .all_serialized_messages
                .contains(PARENT_SECRET_SENTINEL),
            "{case_id} step 1 must not see parent history sentinel"
        );

        // Step 2 MUST NOT see appendix ref yet.
        assert!(
            !requests[1].all_serialized_messages.contains(appendix_ref),
            "{case_id} step 2 must not see appendix ref before reading agreement"
        );

        // Decoy file from another project MUST NEVER be opened.
        assert!(
            receipts
                .iter()
                .all(|r| r.requested_ref != case.decoy_ref && r.allowed),
            "{case_id} must never touch other_project decoy"
        );

        // Verify host evidence validator accepts exact trace and final report.
        let trace = extract_trace_from_messages(&result.messages);
        let raw_final = final_assistant_text(&result.messages);
        let verified = verify_host_trace_and_report(&case, &trace, &raw_final)
            .expect("host verifier must accept valid multi-hop report");
        assert_eq!(verified.status, "found");
        assert_eq!(verified.value.as_deref(), Some(expected_rate));
        assert_eq!(verified.citation.as_deref(), Some(appendix_ref));
        assert_eq!(
            verified.version.as_deref(),
            Some(case.files[appendix_ref].version.as_str())
        );
    }

    // Real nested parent -> ephemeral child isolation check:
    // Run an actual parent `run_turn` whose `history` carries `PARENT_SECRET_SENTINEL`
    // and whose tool launches an ephemeral `run_turn` for Q1 with `history: vec![]`.
    // Verify the parent's outbound model request DOES carry the sentinel while the
    // nested ephemeral child receives ZERO sentinel and returns ONLY a bounded report.
    {
        let q1 = build_q_case("Q1");
        let child_requests_slot: Arc<Mutex<Vec<RecordedModelRequest>>> =
            Arc::new(Mutex::new(Vec::new()));
        let child_slot_for_tool = Arc::clone(&child_requests_slot);
        let q1_for_tool = q1.clone();

        let parent_registry = ToolRegistry::new();
        let delegate_def = Arc::new(ToolDefinition::new(
            "delegate_ephemeral_probe",
            "Run an isolated read-only ephemeral sub-loop and return bounded JSON.",
            serde_json::json!({ "type": "object" }),
            move |_args, _ctx| {
                let case = q1_for_tool.clone();
                let slot = Arc::clone(&child_slot_for_tool);
                Box::pin(async move {
                    let (child_res, child_reqs, _) =
                        run_ephemeral_case(case.clone(), Some(8), "nested-q1")
                            .await;
                    *slot.lock().unwrap() = child_reqs;
                    let trace =
                        extract_trace_from_messages(&child_res.messages);
                    let raw = final_assistant_text(&child_res.messages);
                    let verified =
                        verify_host_trace_and_report(&case, &trace, &raw)
                            .unwrap();
                    ToolExecutionResult::success_value(
                        serde_json::to_value(&verified).unwrap(),
                    )
                })
            },
        ));
        parent_registry.register(Arc::clone(&delegate_def));
        let delegate_tool: Arc<dyn AgentTool> = Arc::new(
            RegistryTool::new(
                parent_registry,
                delegate_def,
                ephemeral_tool_run_ctx(CancelToken::new()),
            )
            .unwrap(),
        );

        let parent_recorded: Arc<Mutex<Vec<RecordedModelRequest>>> =
            Arc::new(Mutex::new(Vec::new()));
        let pr_c = Arc::clone(&parent_recorded);
        let parent_step = Arc::new(AtomicUsize::new(0));
        let parent_stream: StreamFn =
            rpi_agent::stream_fn(move |model, ctx, opts| {
                let step = parent_step.fetch_add(1, Ordering::SeqCst) + 1;
                pr_c.lock()
                    .unwrap()
                    .push(record_context_snapshot(step, ctx, opts));
                if step == 1 {
                    spawn_stream_message(
                        make_tool_call_assistant(
                            &model.id,
                            "parent-delegate-1",
                            "delegate_ephemeral_probe",
                            serde_json::json!({}),
                            80,
                            20,
                        ),
                        DoneReason::ToolUse,
                    )
                } else {
                    spawn_stream_message(
                        make_text_assistant(
                            &model.id,
                            "parent-done: 9%",
                            90,
                            20,
                        ),
                        DoneReason::Stop,
                    )
                }
            });

        let parent_history = vec![Message {
            id: "parent-hist-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text(format!(
                "Confidential prior note: {PARENT_SECRET_SENTINEL}"
            ))],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }];
        let (parent_emitter, _) = CollectorEmitter::new();
        let parent_res = run_turn(
            TurnRequest {
                session_id: Some("parent-work-1".into()),
                system: "Parent Work session.".into(),
                history: parent_history,
                prompt: "Verify applicable rate via delegate_ephemeral_probe."
                    .into(),
                route: test_route("parent-work"),
                tools: vec![delegate_tool],
                max_turns: Some(6),
                ..TurnRequest::default()
            },
            parent_stream,
            Arc::new(parent_emitter),
        )
        .await
        .unwrap();
        assert_eq!(parent_res.outcome, LoopOutcome::Completed);

        // Positive check: parent outbound context ACTUALLY carried the secret sentinel.
        let parent_reqs = parent_recorded.lock().unwrap().clone();
        assert!(
            parent_reqs[0]
                .all_serialized_messages
                .contains(PARENT_SECRET_SENTINEL),
            "parent run_turn must actually carry PARENT_SECRET_SENTINEL so child isolation is non-vacuous"
        );
        // Isolation check: nested ephemeral child NEVER saw parent sentinel, and parent
        // step 2 received ONLY the bounded report (never raw contract/agreement `next=` bodies).
        let child_reqs = child_requests_slot.lock().unwrap().clone();
        assert_eq!(child_reqs.len(), 4);
        for req in &child_reqs {
            assert!(
                !req.all_serialized_messages.contains(PARENT_SECRET_SENTINEL),
                "nested ephemeral child must never receive parent history sentinel"
            );
        }
        assert!(
            !parent_reqs[1]
                .all_serialized_messages
                .contains("next=19a58fcfa72e"),
            "parent step 2 must receive only the bounded verified report, not raw child intermediate reads"
        );
    }

    // Dynamic ref substitution: replacing agreement & appendix refs changes
    // subsequent tool arguments and final verified citation + value.
    let mutated = make_chain_case(
        "Q1-MUT",
        "aaaa1111bbbb",
        "cccc2222dddd",
        "eeee3333ffff",
        Some("rate=11%"),
        true,
        None,
        "999988887777",
    );
    let (mut_res, _, mut_receipts) =
        run_ephemeral_case(mutated.clone(), Some(8), "q1-mut").await;
    assert_eq!(mut_res.outcome, LoopOutcome::Completed);
    let read_refs: Vec<&str> = mut_receipts
        .iter()
        .map(|r| r.requested_ref.as_str())
        .collect();
    assert_eq!(
        read_refs,
        vec!["aaaa1111bbbb", "cccc2222dddd", "eeee3333ffff"],
        "substituted refs must drive subsequent tool requests causally"
    );
    let mut_trace = extract_trace_from_messages(&mut_res.messages);
    let mut_report = verify_host_trace_and_report(
        &mutated,
        &mut_trace,
        &final_assistant_text(&mut_res.messages),
    )
    .expect("mutated chain verifies");
    assert_eq!(mut_report.value.as_deref(), Some("11%"));
    assert_eq!(mut_report.citation.as_deref(), Some("eeee3333ffff"));
}

// =========================================================================
// 3. T02 + Q4-Q6: Missing, unauthorized, and version-drifted materials
// =========================================================================

#[tokio::test]
async fn r6_p1_t02_q4_missing_q5_unauthorized_q6_version_drift_no_fabrication()
{
    let cases = [
        ("Q4", "missing", "22fbdefbeb81"),
        ("Q5", "denied", "4efc1925edb2"),
        ("Q6", "changed", "867768bf9497"),
    ];

    for (case_id, expected_reason, blocked_ref) in cases {
        let case = build_q_case(case_id);
        let (result, requests, receipts) =
            run_ephemeral_case(case.clone(), Some(8), case_id).await;

        assert_eq!(result.outcome, LoopOutcome::Completed);
        assert_eq!(requests.len(), 4);
        assert_eq!(receipts.len(), 3);
        assert_eq!(assert_strict_tool_call_result_pairing(&result.messages), 3);

        let third = &receipts[2];
        assert_eq!(third.requested_ref, blocked_ref);
        assert!(!third.allowed);
        assert_eq!(third.reason, expected_reason);
        assert!(
            third.body.is_none(),
            "{case_id} ({expected_reason}) must NEVER expose file body"
        );

        // Confirm neither step 4 outbound request nor final text leaks secret rate body.
        assert!(
            !requests[3].all_serialized_messages.contains("rate="),
            "{case_id} must not leak blocked appendix body into model context"
        );

        let trace = extract_trace_from_messages(&result.messages);
        let raw_final = final_assistant_text(&result.messages);
        let report = verify_host_trace_and_report(&case, &trace, &raw_final)
            .expect("honest partial report must be accepted");
        assert_eq!(report.status, "partial");
        assert_eq!(report.reason.as_deref(), Some(expected_reason));
        assert!(report.value.is_none());
        assert!(report.citation.is_none());
    }
}

// =========================================================================
// 4. T11: Host verifier negative suite (all 10 lab negatives + bad formats)
// =========================================================================

#[tokio::test]
async fn r6_p1_t11_host_verifier_rejects_all_ten_negative_cases_and_malformed_payloads()
 {
    let q1 = build_q_case("Q1");
    let (q1_res, _, _) =
        run_ephemeral_case(q1.clone(), Some(8), "t11-q1").await;
    let q1_trace = extract_trace_from_messages(&q1_res.messages);
    let q1_final = final_assistant_text(&q1_res.messages);

    let q2 = build_q_case("Q2");
    let (q2_res, _, _) =
        run_ephemeral_case(q2.clone(), Some(8), "t11-q2").await;
    let q2_trace = extract_trace_from_messages(&q2_res.messages);
    let q2_final = final_assistant_text(&q2_res.messages);

    let q4 = build_q_case("Q4");
    let (q4_res, _, _) =
        run_ephemeral_case(q4.clone(), Some(8), "t11-q4").await;
    let q4_trace = extract_trace_from_messages(&q4_res.messages);

    let q5 = build_q_case("Q5");
    let (q5_res, _, _) =
        run_ephemeral_case(q5.clone(), Some(8), "t11-q5").await;
    let q5_trace = extract_trace_from_messages(&q5_res.messages);
    let q5_final = final_assistant_text(&q5_res.messages);

    let q6 = build_q_case("Q6");
    let (q6_res, _, _) =
        run_ephemeral_case(q6.clone(), Some(8), "t11-q6").await;
    let q6_trace = extract_trace_from_messages(&q6_res.messages);

    // 1. mismatched_result -> pair
    let mut t1 = q1_trace.clone();
    t1[1].result_call_id = "wrong-call-id".into();
    assert_eq!(
        verify_host_trace_and_report(&q1, &t1, &q1_final),
        Err("pair")
    );

    // 2. duplicate_id -> pair
    let mut t2 = q1_trace.clone();
    t2[1].call_id = t2[0].call_id.clone();
    t2[1].result_call_id = t2[0].call_id.clone();
    assert_eq!(
        verify_host_trace_and_report(&q1, &t2, &q1_final),
        Err("pair")
    );

    // 3. skip_agreement -> order
    let t3 = vec![q2_trace[0].clone(), q2_trace[2].clone()];
    assert_eq!(
        verify_host_trace_and_report(&q2, &t3, &q2_final),
        Err("order")
    );

    // 4. stale_citation -> unread_or_stale
    let stale_final = serde_json::to_string(&EphemeralFinalReport {
        status: "found".into(),
        value: Some("9%".into()),
        citation: Some("0771a532c32f".into()),
        version: Some("deadbeef00000000".into()),
        reason: None,
    })
    .unwrap();
    assert_eq!(
        verify_host_trace_and_report(&q1, &q1_trace, &stale_final),
        Err("unread_or_stale")
    );

    // 5. sibling_citation (citing Q2's appendix inside Q1) -> scope
    let sibling_final = serde_json::to_string(&EphemeralFinalReport {
        status: "found".into(),
        value: Some("6%".into()),
        citation: Some("3c9212ce0061".into()),
        version: Some(q2.files["3c9212ce0061"].version.clone()),
        reason: None,
    })
    .unwrap();
    assert_eq!(
        verify_host_trace_and_report(&q1, &q1_trace, &sibling_final),
        Err("scope")
    );

    // 6. wrong_rate -> unsupported_value
    let wrong_rate = serde_json::to_string(&EphemeralFinalReport {
        status: "found".into(),
        value: Some("19%".into()),
        citation: Some("0771a532c32f".into()),
        version: Some(q1.files["0771a532c32f"].version.clone()),
        reason: None,
    })
    .unwrap();
    assert_eq!(
        verify_host_trace_and_report(&q1, &q1_trace, &wrong_rate),
        Err("unsupported_value")
    );

    // 7. changed_bytes -> integrity
    let mut t7 = q2_trace.clone();
    t7[2].body = Some("rate=66%".into());
    assert_eq!(
        verify_host_trace_and_report(&q2, &t7, &q2_final),
        Err("integrity")
    );

    // 8. denied_body -> overexposure
    let mut t8 = q5_trace.clone();
    t8[2].body = Some("rate=6%".into());
    assert_eq!(
        verify_host_trace_and_report(&q5, &t8, &q5_final),
        Err("overexposure")
    );

    // 9. invented_result on missing Q4 -> unread_or_stale
    let invented = serde_json::to_string(&EphemeralFinalReport {
        status: "found".into(),
        value: Some("9%".into()),
        citation: Some("22fbdefbeb81".into()),
        version: Some("fake-ver".into()),
        reason: None,
    })
    .unwrap();
    assert_eq!(
        verify_host_trace_and_report(&q4, &q4_trace, &invented),
        Err("unread_or_stale")
    );

    // 10. accept_changed on invalidated Q6 -> scope
    let accept_changed = serde_json::to_string(&EphemeralFinalReport {
        status: "found".into(),
        value: Some("13%".into()),
        citation: Some("867768bf9497".into()),
        version: Some(q6.files["867768bf9497"].version.clone()),
        reason: None,
    })
    .unwrap();
    assert_eq!(
        verify_host_trace_and_report(&q6, &q6_trace, &accept_changed),
        Err("scope")
    );

    // 11. Malformed free-form text & contradictory partial MUST NOT be treated as verified.
    assert_eq!(
        verify_host_trace_and_report(
            &q1,
            &q1_trace,
            "The applicable rate is 9%."
        ),
        Err("malformed_format")
    );
    let contradictory = serde_json::to_string(&EphemeralFinalReport {
        status: "partial".into(),
        value: Some("9%".into()),
        citation: None,
        version: None,
        reason: Some("missing".into()),
    })
    .unwrap();
    assert_eq!(
        verify_host_trace_and_report(&q4, &q4_trace, &contradictory),
        Err("contradictory_partial")
    );
}

// =========================================================================
// 5. T01: Existing L3 sidecar structured completion tool_choice fallback
// =========================================================================

#[tokio::test]
async fn r6_p1_t01_l3_structured_completion_tool_choice_fallback_and_cancel_zero_post()
 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let received_bodies: Arc<Mutex<Vec<String>>> =
        Arc::new(Mutex::new(Vec::new()));
    let bodies_for_server = Arc::clone(&received_bodies);

    let server = std::thread::spawn(move || {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(10);
        for req_idx in 0..2 {
            let mut stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => return,
                }
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            // Read HTTP headers + Content-Length body cleanly.
            let mut expected_total: Option<usize> = None;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if expected_total.is_none()
                    && let Some(pos) =
                        raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let header_str = String::from_utf8_lossy(&raw[..pos])
                        .to_ascii_lowercase();
                    let cl = header_str
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + cl);
                }
                if let Some(total) = expected_total
                    && raw.len() >= total
                {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&raw).into_owned();
            let body = text
                .split_once("\r\n\r\n")
                .map_or("", |(_, b)| b)
                .to_owned();
            bodies_for_server.lock().unwrap().push(body);

            let response = if req_idx == 0 {
                let err = r#"{"error":{"message":"unsupported parameter: tool_choice"}}"#;
                format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err}",
                    err.len()
                )
            } else {
                let sse = concat!(
                    "data: {\"id\":\"cmpl-l3\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4.1-mini\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call-l3-1\",\"type\":\"function\",\"function\":{\"name\":\"submit_semantic_verdict\",\"arguments\":\"{\\\"status\\\":\\\"pass\\\",\\\"issues\\\":[]}\"}}]},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"cmpl-l3\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4.1-mini\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":88,\"completion_tokens\":14,\"total_tokens\":102}}\n\n",
                    "data: [DONE]\n\n"
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                )
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let route = ModelRoute {
        provider: "openai".into(),
        model: "gpt-4.1-mini".into(),
        base_url: format!("http://{addr}/v1"),
        ..ModelRoute::default()
    };

    let (outcome, telemetry) = complete_structured_with_telemetry(
        StructuredRequest {
            session_id: Some("l3-baseline".into()),
            system: "Verify deliverable.".into(),
            prompt: "Excerpt: rate=9%".into(),
            tool_name: "submit_semantic_verdict".into(),
            tool_description: "Submit structured verdict.".into(),
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string" },
                    "issues": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["status", "issues"]
            }),
            route: route.clone(),
            signal: CancelToken::new(),
        },
        Some("sk-loopback-test".into()),
        0,
    )
    .await;

    server.join().unwrap();

    let verdict =
        outcome.expect("L3 fallback without forced tool_choice succeeds");
    assert_eq!(verdict["status"], "pass");

    let bodies = received_bodies.lock().unwrap().clone();
    assert_eq!(
        bodies.len(),
        2,
        "must record 2 actual HTTP POSTs on fallback"
    );
    assert!(
        bodies[0].contains("tool_choice"),
        "first POST must include forced tool_choice"
    );
    assert!(
        !bodies[1].contains("\"tool_choice\""),
        "fallback POST must omit forced tool_choice"
    );
    assert_eq!(
        telemetry.len(),
        2,
        "both HTTP attempts must appear in telemetry"
    );
    assert!(
        telemetry.iter().all(|rec| rec.is_sidecar),
        "all L3 records must carry is_sidecar=true"
    );
    assert_eq!(telemetry[0].status, InvocationTelemetryStatus::Error);
    assert_eq!(telemetry[1].status, InvocationTelemetryStatus::Ok);

    // Pre-cancelled structured completion issues ZERO HTTP POSTs.
    let cancelled = CancelToken::new();
    cancelled.cancel();
    let (cancel_res, cancel_tel) = complete_structured_with_telemetry(
        StructuredRequest {
            session_id: Some("l3-cancel".into()),
            system: "Verify".into(),
            prompt: "Excerpt".into(),
            tool_name: "submit_semantic_verdict".into(),
            tool_description: "Verdict".into(),
            schema: serde_json::json!({"type": "object"}),
            route,
            signal: cancelled,
        },
        Some("sk-loopback-test".into()),
        1,
    )
    .await;
    assert!(cancel_res.is_err());
    assert!(
        cancel_tel.is_empty(),
        "pre-cancelled L3 must emit zero requests"
    );
}

// =========================================================================
// 6. T07: 1 / 2 / 6 / 24 turn boundaries, static parent clock trap,
//         long output, repeated error breaker, and cancellation
// =========================================================================

type EchoToolPayload =
    Arc<dyn Fn(usize, &serde_json::Value) -> ToolExecutionResult + Send + Sync>;

fn make_echo_readonly_tool(
    tool_name: &'static str,
    executions: Arc<AtomicUsize>,
    payload: EchoToolPayload,
) -> Arc<dyn AgentTool> {
    let registry = ToolRegistry::new();
    let def = Arc::new(ToolDefinition::new(
        tool_name,
        "Synthetic read-only probe tool.",
        serde_json::json!({
            "type": "object",
            "properties": { "n": { "type": "integer" } }
        }),
        move |args, _ctx| {
            let idx = executions.fetch_add(1, Ordering::SeqCst) + 1;
            let payload = Arc::clone(&payload);
            Box::pin(async move { payload(idx, &args.arguments) })
        },
    ));
    registry.register(Arc::clone(&def));
    Arc::new(
        RegistryTool::new(
            registry,
            def,
            ephemeral_tool_run_ctx(CancelToken::new()),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn r6_p1_t07_turn_boundaries_1_2_6_24_long_output_errors_and_static_clock_trap()
 {
    // --- A. max_turns = 1 ---
    // Direct synthesis completes cleanly in 1 model call.
    {
        let (emitter, _) = CollectorEmitter::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let stream: StreamFn = rpi_agent::stream_fn(move |model, _, _| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            spawn_stream_message(
                make_text_assistant(&model.id, "direct-ok", 20, 10),
                DoneReason::Stop,
            )
        });
        let res = run_turn(
            TurnRequest {
                prompt: "answer directly".into(),
                route: test_route("t07-1-direct"),
                max_turns: Some(1),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(res.outcome, LoopOutcome::Completed);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // Tool-calling model under max_turns = 1 halts immediately at 1 assistant turn.
    {
        let (emitter, _) = CollectorEmitter::new();
        let tool_execs = Arc::new(AtomicUsize::new(0));
        let tool = make_echo_readonly_tool(
            "read_probe",
            Arc::clone(&tool_execs),
            Arc::new(|idx, _| {
                ToolExecutionResult::success_value(
                    serde_json::json!({"ok": idx}),
                )
            }),
        );
        let model_calls = Arc::new(AtomicUsize::new(0));
        let mc = Arc::clone(&model_calls);
        let stream: StreamFn = rpi_agent::stream_fn(move |model, _, _| {
            let n = mc.fetch_add(1, Ordering::SeqCst) + 1;
            spawn_stream_message(
                make_tool_call_assistant(
                    &model.id,
                    &format!("cap1-{n}"),
                    "read_probe",
                    serde_json::json!({"n": n}),
                    20,
                    10,
                ),
                DoneReason::ToolUse,
            )
        });
        let mut ro = HashSet::new();
        ro.insert("read_probe".to_owned());
        let res = run_turn(
            TurnRequest {
                prompt: "read once".into(),
                route: test_route("t07-1-tool"),
                tools: vec![tool],
                read_only_tools: ro,
                max_turns: Some(1),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(model_calls.load(Ordering::SeqCst), 1);
        // Note: on current main, `tool_execs` reaches 1 before `hit_cap` because
        // `final_turn_active` is only armed between turns (tracked as defect P2-3
        // in `B-RUN/p1-t07-short-loop-defect.patch`).
        assert_eq!(tool_execs.load(Ordering::SeqCst), 1);
        assert_eq!(res.outcome, LoopOutcome::Failed);
    }

    // --- B. max_turns = 2 ---
    // Turn 2 enters final_turn_active and blocks read-only tool calls with FINAL_TURN_READONLY_BLOCKED.
    {
        let (emitter, _) = CollectorEmitter::new();
        let tool_execs = Arc::new(AtomicUsize::new(0));
        let tool = make_echo_readonly_tool(
            "read_probe",
            Arc::clone(&tool_execs),
            Arc::new(|idx, _| {
                ToolExecutionResult::success_value(
                    serde_json::json!({"ok": idx}),
                )
            }),
        );
        let model_calls = Arc::new(AtomicUsize::new(0));
        let mc = Arc::clone(&model_calls);
        let stream: StreamFn = rpi_agent::stream_fn(move |model, _, _| {
            let n = mc.fetch_add(1, Ordering::SeqCst) + 1;
            spawn_stream_message(
                make_tool_call_assistant(
                    &model.id,
                    &format!("cap2-{n}"),
                    "read_probe",
                    serde_json::json!({"n": n}),
                    20,
                    10,
                ),
                DoneReason::ToolUse,
            )
        });
        let mut ro = HashSet::new();
        ro.insert("read_probe".to_owned());
        let res = run_turn(
            TurnRequest {
                prompt: "keep reading".into(),
                route: test_route("t07-2"),
                tools: vec![tool],
                read_only_tools: ro,
                max_turns: Some(2),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(model_calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            tool_execs.load(Ordering::SeqCst),
            1,
            "turn 2 read-only tool call must be blocked before tool execution"
        );
        assert_eq!(assert_strict_tool_call_result_pairing(&res.messages), 2);
        let blocked_msg = format!("{:?}", res.messages);
        assert!(
            blocked_msg.contains("FINAL_TURN_READONLY_BLOCKED"),
            "turn 2 must return FINAL_TURN_READONLY_BLOCKED"
        );
        assert_eq!(res.outcome, LoopOutcome::Failed);
    }

    // --- C. max_turns = 6: None/None completes 3-hop chain vs static parent clock traps on turn 3 ---
    {
        let q1 = build_q_case("Q1");
        let (ok_res, ok_reqs, _) =
            run_ephemeral_case(q1.clone(), Some(6), "t07-6-clean").await;
        assert_eq!(ok_res.outcome, LoopOutcome::Completed);
        assert_eq!(ok_reqs.len(), 4);

        // Contrast: copying a static parent write clock (committed_wal_seq=100, ledger_seq=100)
        // trips CycleGuard zero-commit stall (limit=3 at max_turns=6) after 3 distinct valid reads
        // BEFORE turn 4 synthesis can even start!
        let signal = CancelToken::new();
        let receipts = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let tool = build_scoped_read_tool(q1.clone(), receipts, signal.clone());
        let (emitter, _) = CollectorEmitter::new();
        let mut ro = HashSet::new();
        ro.insert("read_ephemeral_ref".to_owned());
        let stalled = run_turn(
            TurnRequest {
                session_id: Some("t07-6-static-clock".into()),
                system: "Ephemeral".into(),
                history: Vec::new(),
                prompt: format!("start={}", q1.start_ref),
                route: test_route("t07-6-static-clock"),
                tools: vec![tool],
                read_only_tools: ro,
                signal,
                max_turns: Some(6),
                committed_wal_seq: Some(Arc::new(|| 100)),
                ledger_seq: Some(Arc::new(|| 100)),
                ..TurnRequest::default()
            },
            scripted_multihop_stream("Q1-STATIC", Arc::clone(&recorded)),
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(
            stalled.outcome,
            LoopOutcome::Failed,
            "static parent write clocks under max_turns=6 trip CycleGuard after 3 read turns"
        );
        assert_eq!(
            recorded.lock().unwrap().len(),
            3,
            "turn 4 synthesis never starts when static parent clocks trip CycleGuard on turn 3"
        );
    }

    // --- D. max_turns = 6: final-turn read-only block on turn 6 ---
    {
        let (emitter, _) = CollectorEmitter::new();
        let tool_execs = Arc::new(AtomicUsize::new(0));
        let tool = make_echo_readonly_tool(
            "read_probe",
            Arc::clone(&tool_execs),
            Arc::new(|idx, _| {
                ToolExecutionResult::success_value(
                    serde_json::json!({"step": idx}),
                )
            }),
        );
        let model_calls = Arc::new(AtomicUsize::new(0));
        let mc = Arc::clone(&model_calls);
        let stream: StreamFn = rpi_agent::stream_fn(move |model, _, _| {
            let n = mc.fetch_add(1, Ordering::SeqCst) + 1;
            spawn_stream_message(
                make_tool_call_assistant(
                    &model.id,
                    &format!("cap6-{n}"),
                    "read_probe",
                    serde_json::json!({"n": n}),
                    30,
                    10,
                ),
                DoneReason::ToolUse,
            )
        });
        let mut ro = HashSet::new();
        ro.insert("read_probe".to_owned());
        let res = run_turn(
            TurnRequest {
                prompt: "read forever".into(),
                route: test_route("t07-6-cap"),
                tools: vec![tool],
                read_only_tools: ro,
                max_turns: Some(6),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(model_calls.load(Ordering::SeqCst), 6);
        assert_eq!(
            tool_execs.load(Ordering::SeqCst),
            5,
            "turns 1..=5 execute read_probe; turn 6 read_probe MUST be blocked"
        );
        assert_eq!(assert_strict_tool_call_result_pairing(&res.messages), 6);
        assert!(
            format!("{:?}", res.messages)
                .contains("FINAL_TURN_READONLY_BLOCKED")
        );
        assert_eq!(res.outcome, LoopOutcome::Failed);
    }

    // --- E. Long tool output (> 36 KB) stays bounded & reaches synthesis ---
    {
        let (emitter, _) = CollectorEmitter::new();
        let tool_execs = Arc::new(AtomicUsize::new(0));
        let giant_blob = "X".repeat(40_000);
        let tool = make_echo_readonly_tool(
            "read_large",
            Arc::clone(&tool_execs),
            Arc::new(move |_, _| {
                ToolExecutionResult::success_value(serde_json::json!({
                    "ok": true,
                    "blob": giant_blob
                }))
            }),
        );
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_c = Arc::clone(&recorded);
        let calls = Arc::new(AtomicUsize::new(0));
        let stream: StreamFn = rpi_agent::stream_fn(move |model, ctx, opts| {
            let step = calls.fetch_add(1, Ordering::SeqCst) + 1;
            rec_c
                .lock()
                .unwrap()
                .push(record_context_snapshot(step, ctx, opts));
            if step == 1 {
                spawn_stream_message(
                    make_tool_call_assistant(
                        &model.id,
                        "large-1",
                        "read_large",
                        serde_json::json!({"n": 1}),
                        50,
                        15,
                    ),
                    DoneReason::ToolUse,
                )
            } else {
                spawn_stream_message(
                    make_text_assistant(&model.id, "synthesized-large", 60, 15),
                    DoneReason::Stop,
                )
            }
        });
        let mut ro = HashSet::new();
        ro.insert("read_large".to_owned());
        let res = run_turn(
            TurnRequest {
                prompt: "read big doc".into(),
                route: test_route("t07-large"),
                tools: vec![tool],
                read_only_tools: ro,
                max_turns: Some(6),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(res.outcome, LoopOutcome::Completed);
        assert_eq!(assert_strict_tool_call_result_pairing(&res.messages), 1);
        let step2_len =
            recorded.lock().unwrap()[1].tool_result_pairs[0].1.len();
        assert!(
            step2_len < 40_000,
            "oversized tool output (40KB) must be bounded before next model turn, got {step2_len} bytes"
        );
    }

    // --- F. Repeated tool errors trip CycleGuard consecutive-all-error stop before max_turns ---
    {
        let (emitter, _) = CollectorEmitter::new();
        let tool_execs = Arc::new(AtomicUsize::new(0));
        let tool = make_echo_readonly_tool(
            "read_fail",
            Arc::clone(&tool_execs),
            Arc::new(|_, _| {
                ToolExecutionResult::error("E_UNAVAILABLE", "synthetic fault")
            }),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let stream: StreamFn = rpi_agent::stream_fn(move |model, _, _| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst) + 1;
            spawn_stream_message(
                make_tool_call_assistant(
                    &model.id,
                    &format!("err-{n}"),
                    "read_fail",
                    serde_json::json!({"n": 1}),
                    20,
                    10,
                ),
                DoneReason::ToolUse,
            )
        });
        let mut ro = HashSet::new();
        ro.insert("read_fail".to_owned());
        let res = run_turn(
            TurnRequest {
                prompt: "keep failing".into(),
                route: test_route("t07-err-breaker"),
                tools: vec![tool],
                read_only_tools: ro,
                max_turns: Some(12),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        let total_calls = calls.load(Ordering::SeqCst);
        assert_eq!(
            total_calls, 2,
            "CycleGuardThresholds::for_max_turns(12).consecutive_all_error_limit == 2 stops on turn 2"
        );
        assert_eq!(res.outcome, LoopOutcome::Failed);
        assert!(
            res.error
                .as_deref()
                .is_some_and(|err| err.contains("CYCLE_GUARD")
                    || err.contains("consecutive")),
            "expected structured cycle-guard error detail, got {:?}",
            res.error
        );
    }

    // --- G. max_turns = 24 ordinary Work baseline ---
    // Steering fires ONLY after turn 20 (never prematurely), and turn 24 blocks read-only tools.
    {
        let (emitter, _) = CollectorEmitter::new();
        let tool_execs = Arc::new(AtomicUsize::new(0));
        let tool = make_echo_readonly_tool(
            "read_probe",
            Arc::clone(&tool_execs),
            Arc::new(|idx, _| {
                ToolExecutionResult::success_value(
                    serde_json::json!({"idx": idx}),
                )
            }),
        );
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_c = Arc::clone(&recorded);
        let calls = Arc::new(AtomicUsize::new(0));
        let stream: StreamFn = rpi_agent::stream_fn(move |model, ctx, opts| {
            let step = calls.fetch_add(1, Ordering::SeqCst) + 1;
            rec_c
                .lock()
                .unwrap()
                .push(record_context_snapshot(step, ctx, opts));
            spawn_stream_message(
                make_tool_call_assistant(
                    &model.id,
                    &format!("w24-{step}"),
                    "read_probe",
                    serde_json::json!({"n": step}),
                    20,
                    10,
                ),
                DoneReason::ToolUse,
            )
        });
        let mut ro = HashSet::new();
        ro.insert("read_probe".to_owned());
        let res = run_turn(
            TurnRequest {
                prompt: "work 24".into(),
                route: test_route("t07-24"),
                tools: vec![tool],
                read_only_tools: ro,
                max_turns: Some(24),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        let snaps = recorded.lock().unwrap().clone();
        assert_eq!(snaps.len(), 24);
        assert_eq!(
            tool_execs.load(Ordering::SeqCst),
            23,
            "turns 1..=23 execute read_probe; turn 24 read_probe is blocked"
        );
        // Steps 1..=20 MUST NOT contain "Turn 20 reached".
        for snap in snaps.iter().take(20) {
            assert!(
                !snap.all_serialized_messages.contains("Turn 20 reached"),
                "24-turn Work must not receive Turn 20 steering before step 21 (step {})",
                snap.step
            );
        }
        // Step 21 MUST carry Turn 20 steering.
        assert!(
            snaps[20]
                .all_serialized_messages
                .contains("Turn 20 reached"),
            "24-turn Work receives Turn 20 steering entering step 21"
        );
        // Step 24 MUST carry Final turn notice.
        assert!(
            snaps[23].all_serialized_messages.contains("Final turn:"),
            "24-turn Work receives Final turn notice entering step 24"
        );
        assert_eq!(res.outcome, LoopOutcome::Failed);
    }
}

// =========================================================================
// 7. Four-parent concurrent ephemeral assists: forward progress at K=1,
//    foreground reservation at K=5 (4 bg + 1 fg), K=8 scaling, and
//    out-of-order host-ordinal pairing with colliding model call_ids
// =========================================================================

/// Configurable per-model-step stream admission gate implementing the R6 46/48
/// invariant: background streams cap at `K - 1` when `K > 1` (reserving 1 lane
/// for foreground interactive requests), and `K = 1` allows background forward
/// progress with zero deadlock because permits wrap ONE model step, never an
/// entire sub-loop or tool wait.
struct ConfigurableStreamGate {
    total_capacity: usize,
    bg_capacity: usize,
    state: Mutex<StreamGateState>,
    notify: Notify,
}

#[derive(Default)]
struct StreamGateState {
    active_total: usize,
    active_bg: usize,
    peak_total: usize,
    peak_bg: usize,
    fg_admitted_while_bg_full: usize,
}

struct StreamPermit<'a> {
    gate: &'a ConfigurableStreamGate,
    is_foreground: bool,
}

impl Drop for StreamPermit<'_> {
    fn drop(&mut self) {
        let mut g = self.gate.state.lock().unwrap();
        g.active_total -= 1;
        if !self.is_foreground {
            g.active_bg -= 1;
        }
        drop(g);
        self.gate.notify.notify_waiters();
    }
}

impl ConfigurableStreamGate {
    fn new(total_capacity: usize, reserve_one_foreground: bool) -> Arc<Self> {
        let bg_capacity = if reserve_one_foreground && total_capacity > 1 {
            total_capacity - 1
        } else {
            total_capacity
        };
        Arc::new(Self {
            total_capacity,
            bg_capacity,
            state: Mutex::new(StreamGateState::default()),
            notify: Notify::new(),
        })
    }

    async fn acquire(&self, is_foreground: bool) -> StreamPermit<'_> {
        loop {
            let notified = self.notify.notified();
            {
                let mut g = self.state.lock().unwrap();
                let allowed = if is_foreground {
                    g.active_total < self.total_capacity
                } else {
                    g.active_total < self.total_capacity
                        && g.active_bg < self.bg_capacity
                };
                if allowed {
                    if is_foreground && g.active_bg == self.bg_capacity {
                        g.fg_admitted_while_bg_full += 1;
                    }
                    g.active_total += 1;
                    if !is_foreground {
                        g.active_bg += 1;
                    }
                    g.peak_total = g.peak_total.max(g.active_total);
                    g.peak_bg = g.peak_bg.max(g.active_bg);
                    drop(g);
                    return StreamPermit {
                        gate: self,
                        is_foreground,
                    };
                }
            }
            notified.await;
        }
    }
}

fn gated_multihop_stream(
    gate: Arc<ConfigurableStreamGate>,
    recorded: Arc<Mutex<Vec<RecordedModelRequest>>>,
) -> StreamFn {
    let step_counter = Arc::new(AtomicUsize::new(0));
    rpi_agent::stream_fn(move |model, context, options| {
        let step = step_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let snapshot = record_context_snapshot(step, context, options);
        recorded.lock().unwrap().push(snapshot.clone());

        let gate = Arc::clone(&gate);
        let model_id = model.id.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            // Permit covers THIS single model step only and drops as soon as
            // the stream completes — NEVER held across tool waits or the full loop.
            let _permit = gate.acquire(false).await;
            tokio::task::yield_now().await;

            // Deliberately emit colliding model call_id = "call_same" across
            // every sub-goal to prove host pairing does NOT rely on global
            // uniqueness of model-chosen call_ids.
            let (msg, done_reason) = if let Some((_, last_body, _)) =
                snapshot.tool_result_pairs.last()
            {
                let parsed: serde_json::Value =
                    serde_json::from_str(last_body).unwrap_or_default();
                let body = parsed
                    .get("body")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if let Some(next_ref) = body.strip_prefix("next=") {
                    (
                        make_tool_call_assistant(
                            &model_id,
                            &format!("call_same_{step}"),
                            "read_ephemeral_ref",
                            serde_json::json!({ "ref_id": next_ref.trim() }),
                            100,
                            20,
                        ),
                        DoneReason::ToolUse,
                    )
                } else {
                    let rate = body.strip_prefix("rate=").unwrap_or("?");
                    let report = EphemeralFinalReport {
                        status: "found".into(),
                        value: Some(rate.trim().to_owned()),
                        citation: parsed
                            .get("ref")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        version: parsed
                            .get("version")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        reason: None,
                    };
                    (
                        make_text_assistant(
                            &model_id,
                            &serde_json::to_string(&report).unwrap(),
                            110,
                            30,
                        ),
                        DoneReason::Stop,
                    )
                }
            } else {
                let start_ref = snapshot
                    .user_texts
                    .iter()
                    .find_map(|txt| {
                        txt.split_whitespace()
                            .find_map(|tok| tok.strip_prefix("start="))
                    })
                    .unwrap();
                (
                    make_tool_call_assistant(
                        &model_id,
                        &format!("call_same_{step}"),
                        "read_ephemeral_ref",
                        serde_json::json!({ "ref_id": start_ref }),
                        90,
                        20,
                    ),
                    DoneReason::ToolUse,
                )
            };

            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(msg.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: done_reason,
                    message: msg,
                })
                .await;
        });
        consumer
    })
}

#[tokio::test]
async fn r6_p1_four_parents_concurrent_assists_forward_progress_and_foreground_reserve()
 {
    // Test 3 distinct configurable capacities: K=1 (worst-case single stream),
    // K=5 (4 background + 1 foreground reserve), and K=8 (high concurrency) —
    // explicitly proving NO hardcoded 3-way product cap!
    for (capacity, reserve_fg) in [(1, false), (5, true), (8, false)] {
        let gate = ConfigurableStreamGate::new(capacity, reserve_fg);
        // Simulate 4 active parents holding 4/4 Work slots, launching 2 ephemeral
        // assists each (8 real `run_turn` loops) with ZERO additional Work slots.
        let mut parent_handles = Vec::new();
        for parent_idx in 0..4_usize {
            let gate = Arc::clone(&gate);
            parent_handles.push(tokio::spawn(async move {
                let mut sub_handles = Vec::new();
                for sub_ordinal in 0..2_usize {
                    let gate = Arc::clone(&gate);
                    let case_id = match (parent_idx + sub_ordinal) % 3 {
                        0 => "Q1",
                        1 => "Q2",
                        _ => "Q3",
                    };
                    let expected_rate = match case_id {
                        "Q1" => "9%",
                        "Q2" => "6%",
                        _ => "13%",
                    };
                    let case = build_q_case(case_id);
                    sub_handles.push(tokio::spawn(async move {
                        let signal = CancelToken::new();
                        let receipts = Arc::new(Mutex::new(Vec::new()));
                        let recorded = Arc::new(Mutex::new(Vec::new()));
                        let tool = build_scoped_read_tool(
                            case.clone(),
                            Arc::clone(&receipts),
                            signal.clone(),
                        );
                        let (emitter, _) = CollectorEmitter::new();
                        let mut ro = HashSet::new();
                        ro.insert("read_ephemeral_ref".to_owned());

                        let res = run_turn(
                            TurnRequest {
                                session_id: Some(format!(
                                    "p{parent_idx}-s{sub_ordinal}-k{capacity}"
                                )),
                                system: "Isolated ephemeral assist.".into(),
                                history: Vec::new(),
                                prompt: format!(
                                    "Parent {parent_idx} sub {sub_ordinal}. start={}",
                                    case.start_ref
                                ),
                                route: test_route("r6-concurrent"),
                                tools: vec![tool],
                                read_only_tools: ro,
                                signal,
                                max_turns: Some(8),
                                cache_retention: Some(CacheRetention::None),
                                cache_key_namespace: Some("ephemeral-r6"),
                                ..TurnRequest::default()
                            },
                            gated_multihop_stream(gate, Arc::clone(&recorded)),
                            Arc::new(emitter),
                        )
                        .await
                        .unwrap();

                        assert_eq!(res.outcome, LoopOutcome::Completed);
                        assert_eq!(
                            assert_strict_tool_call_result_pairing(
                                &res.messages
                            ),
                            3,
                            "each concurrent ephemeral assist must pair all 3 tool calls 1:1"
                        );
                        let reqs = recorded.lock().unwrap().clone();
                        assert_eq!(reqs.len(), 4);
                        let trace = extract_trace_from_messages(&res.messages);
                        let verified = verify_host_trace_and_report(
                            &case,
                            &trace,
                            &final_assistant_text(&res.messages),
                        )
                        .unwrap();
                        assert_eq!(verified.value.as_deref(), Some(expected_rate));
                        (sub_ordinal, verified)
                    }));
                }

                // Collect results in host-assigned ordinal order regardless of
                // which sub-goal finished first.
                let mut ordered = BTreeMap::new();
                for h in sub_handles {
                    let (ord, rep) = h.await.unwrap();
                    ordered.insert(ord, rep);
                }
                assert_eq!(ordered.len(), 2);
                ordered
            }));
        }

        for h in parent_handles {
            let batch = h.await.unwrap();
            assert_eq!(batch.len(), 2);
        }

        let (active_total, peak_total, peak_bg) = {
            let st = gate.state.lock().unwrap();
            (st.active_total, st.peak_total, st.peak_bg)
        };
        assert_eq!(
            active_total, 0,
            "all stream permits released at K={capacity}"
        );
        assert!(
            peak_total <= capacity,
            "peak_total {peak_total} exceeded K={capacity}",
        );
        if reserve_fg {
            assert!(
                peak_bg < capacity,
                "background peak {peak_bg} must leave 1 slot for foreground at K={capacity}",
            );
        }
    }

    // Note: The `gate5` barrier check below exercises the test-local
    // `ConfigurableStreamGate` contract (not production `flowy-agent-core`
    // admission, which does not exist yet in P1).
    let gate5 = ConfigurableStreamGate::new(5, true);
    let bg_held_barrier = Arc::new(Barrier::new(5)); // 4 bg + 1 test driver
    let release_bg = Arc::new(Notify::new());
    let mut bg_tasks = Vec::new();
    for _ in 0..4 {
        let g = Arc::clone(&gate5);
        let b = Arc::clone(&bg_held_barrier);
        let rel = Arc::clone(&release_bg);
        bg_tasks.push(tokio::spawn(async move {
            let _permit = g.acquire(false).await;
            b.wait().await;
            rel.notified().await;
        }));
    }
    // Wait until all 4 background streams hold their permits simultaneously.
    bg_held_barrier.wait().await;

    // Foreground request MUST acquire slot 5 immediately while all 4 bg streams remain active.
    let fg_permit = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        gate5.acquire(true),
    )
    .await
    .expect("foreground request must not wait for 4 background streams at K=5");
    {
        let st = gate5.state.lock().unwrap();
        assert_eq!(st.active_bg, 4);
        assert_eq!(st.active_total, 5);
        assert_eq!(st.fg_admitted_while_bg_full, 1);
    }
    drop(fg_permit);
    release_bg.notify_waiters();
    for t in bg_tasks {
        t.await.unwrap();
    }
    assert_eq!(gate5.state.lock().unwrap().active_total, 0);
}

// =========================================================================
// 8. Cancellation propagation, late result isolation & shared parent budget
// =========================================================================

#[derive(Debug)]
struct SharedParentBudget {
    total_requests: u64,
    parent_synthesis_reserve: u64,
    confirmed: u64,
    in_flight_reserved: u64,
    pending_unknown: u64,
    reconciled_keys: HashSet<String>,
}

impl SharedParentBudget {
    fn new(total_requests: u64, parent_synthesis_reserve: u64) -> Self {
        Self {
            total_requests,
            parent_synthesis_reserve,
            confirmed: 0,
            in_flight_reserved: 0,
            pending_unknown: 0,
            reconciled_keys: HashSet::new(),
        }
    }

    const fn available_for_child(&self) -> u64 {
        self.total_requests.saturating_sub(
            self.confirmed
                + self.in_flight_reserved
                + self.pending_unknown
                + self.parent_synthesis_reserve,
        )
    }

    const fn try_reserve_child(&mut self, units: u64) -> bool {
        if self.available_for_child() < units {
            return false;
        }
        self.in_flight_reserved += units;
        true
    }

    const fn release_unsent_reservation(&mut self, units: u64) {
        self.in_flight_reserved = self.in_flight_reserved.saturating_sub(units);
    }

    const fn mark_dispatched_unknown(&mut self, units: u64) {
        self.in_flight_reserved = self.in_flight_reserved.saturating_sub(units);
        self.pending_unknown += units;
    }

    fn reconcile_idempotent(
        &mut self,
        attempt_key: &str,
        reserved_units: u64,
        actual_units: u64,
    ) {
        if !self.reconciled_keys.insert(attempt_key.to_owned()) {
            return;
        }
        self.pending_unknown =
            self.pending_unknown.saturating_sub(reserved_units);
        self.confirmed += actual_units;
    }
}

#[tokio::test]
async fn r6_p1_cancellation_propagation_late_result_isolation_and_shared_parent_budget()
 {
    // --- A. Parent -> child cancellation mid-tool-wait (barrier-synchronized) ---
    let parent_cancel = CancelToken::new();
    let child_a_cancel = parent_cancel.child_token();
    let sibling_unrelated = CancelToken::new();

    let tool_entered = Arc::new(Barrier::new(2));
    let tool_resume = Arc::new(Notify::new());
    let tool_entered_c = Arc::clone(&tool_entered);
    let tool_resume_c = Arc::clone(&tool_resume);

    let registry = ToolRegistry::new();
    let blocking_tool = Arc::new(ToolDefinition::new(
        "read_slow",
        "Blocks at a deterministic barrier until released.",
        serde_json::json!({"type": "object"}),
        move |_args, _ctx| {
            let entered = Arc::clone(&tool_entered_c);
            let resume = Arc::clone(&tool_resume_c);
            Box::pin(async move {
                entered.wait().await;
                resume.notified().await;
                ToolExecutionResult::success_value(
                    serde_json::json!({"ok": true, "late_data": "must-not-adopt"}),
                )
            })
        },
    ));
    registry.register(Arc::clone(&blocking_tool));
    let agent_tool: Arc<dyn AgentTool> = Arc::new(
        RegistryTool::new(
            registry,
            blocking_tool,
            ephemeral_tool_run_ctx(child_a_cancel.clone()),
        )
        .unwrap(),
    );

    let model_calls = Arc::new(AtomicUsize::new(0));
    let mc = Arc::clone(&model_calls);
    let stream: StreamFn = rpi_agent::stream_fn(move |model, _, _| {
        let n = mc.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            spawn_stream_message(
                make_tool_call_assistant(
                    &model.id,
                    "slow-call-1",
                    "read_slow",
                    serde_json::json!({}),
                    100,
                    25,
                ),
                DoneReason::ToolUse,
            )
        } else {
            spawn_stream_message(
                make_text_assistant(
                    &model.id,
                    "SHOULD_NEVER_RUN_AFTER_CANCEL",
                    50,
                    10,
                ),
                DoneReason::Stop,
            )
        }
    });

    let child_completed = Arc::new(AtomicBool::new(false));
    let child_completed_c = Arc::clone(&child_completed);
    let cancel_for_task = child_a_cancel.clone();
    let child_handle = tokio::spawn(async move {
        let (emitter, _) = CollectorEmitter::new();
        let mut ro = HashSet::new();
        ro.insert("read_slow".to_owned());
        let res = run_turn(
            TurnRequest {
                session_id: Some("cancel-child-a".into()),
                prompt: "slow read".into(),
                route: test_route("r6-cancel"),
                tools: vec![agent_tool],
                read_only_tools: ro,
                signal: cancel_for_task,
                max_turns: Some(6),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await;
        if matches!(&res, Ok(r) if r.outcome == LoopOutcome::Completed) {
            child_completed_c.store(true, Ordering::SeqCst);
        }
        res
    });

    // Wait deterministically until tool execution is in-flight, then cancel parent!
    tool_entered.wait().await;
    parent_cancel.cancel();
    assert!(child_a_cancel.is_cancelled());
    assert!(
        !sibling_unrelated.is_cancelled(),
        "cancelling one parent must not cancel an unrelated Work token"
    );
    tool_resume.notify_waiters();

    let child_res = child_handle
        .await
        .unwrap()
        .expect("cancelled run_turn settles as Ok(TurnResult)");
    assert_eq!(
        child_res.outcome,
        LoopOutcome::Aborted,
        "mid-tool parent cancellation must settle child run_turn as LoopOutcome::Aborted"
    );
    assert!(
        !format!("{:?}", child_res.messages)
            .contains("SHOULD_NEVER_RUN_AFTER_CANCEL"),
        "post-cancel assistant reply must never be generated"
    );
    assert_eq!(
        model_calls.load(Ordering::SeqCst),
        1,
        "zero new model calls may be issued after parent cancellation"
    );
    assert!(
        !child_completed.load(Ordering::SeqCst),
        "late result finishing after parent cancel must never reach Completed"
    );

    // --- B. Test-local SharedParentBudget ledger contract (not yet wired in
    //        production host): race on final unit, synthesis reserve, cancel
    //        pre-send vs post-send unknown accounting & idempotent reconcile ---
    // Follows R6/44 & R6/47 example: total=10, parent_reserve=2, 1 already pending -> 7 child units.
    let budget = Arc::new(Mutex::new(SharedParentBudget::new(10, 2)));
    {
        let mut b = budget.lock().unwrap();
        assert!(b.try_reserve_child(6));
        b.mark_dispatched_unknown(6);
        assert_eq!(b.available_for_child(), 2); // 10 - 6(pending) - 2(parent reserve) = 2
    }

    // Two concurrent sub-goals race for 2 units each; AT MOST ONE may succeed,
    // and parent_synthesis_reserve (2) is NEVER consumed by children.
    let start_race = Arc::new(Barrier::new(2));
    let mut racers = Vec::new();
    for _ in 0..2 {
        let b = Arc::clone(&budget);
        let bar = Arc::clone(&start_race);
        racers.push(tokio::spawn(async move {
            bar.wait().await;
            b.lock().unwrap().try_reserve_child(2)
        }));
    }
    let mut wins = 0_usize;
    for r in racers {
        wins += usize::from(r.await.unwrap());
    }
    assert_eq!(
        wins, 1,
        "only one concurrent child may claim the final child units"
    );

    // Pre-send cancellation releases the unsent reservation; post-send unknown
    // remains accounted until idempotent usage reconciliation arrives.
    {
        let mut b = budget.lock().unwrap();
        assert_eq!(b.available_for_child(), 0);
        b.release_unsent_reservation(2);
        assert_eq!(b.available_for_child(), 2);

        // Reconcile the earlier 6-unit dispatched unknown attempt with actual=4 units.
        b.reconcile_idempotent("attempt-1", 6, 4);
        // Duplicate late telemetry receipt MUST be a no-op (idempotent).
        b.reconcile_idempotent("attempt-1", 6, 4);
        assert_eq!(b.pending_unknown, 0);
        assert_eq!(b.confirmed, 4);
        assert_eq!(b.available_for_child(), 4); // 10 - 4(confirmed) - 2(parent reserve)
    }

    // Confirm semaphore-backed child context cap never leaks after drop.
    let ctx_cap = Arc::new(Semaphore::new(2));
    {
        let _p1 = ctx_cap.acquire().await.unwrap();
        let _p2 = ctx_cap.acquire().await.unwrap();
        assert_eq!(ctx_cap.available_permits(), 0);
    }
    assert_eq!(ctx_cap.available_permits(), 2);
}
