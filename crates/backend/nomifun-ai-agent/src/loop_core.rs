//! Shared agent-loop core: the budget constants, the `LoopEventSink` seam and
//! the parameterized tool loop that `learning_graph_loop`, `course_outline_loop`
//! and `lesson_content_loop` all run on.
//!
//! Extracted from `learning_graph_loop.rs` so each domain loop keeps only its
//! prompts, tool set and draft/publish context. The fail-closed whitelist
//! execution (an unknown tool name gets an error result and never reaches any
//! other surface) is the security contract of this module — keep it intact.

use std::sync::Arc;
use std::time::Duration;

use nomi_providers::{LlmProvider, ProviderError};
use nomi_types::llm::{LlmEvent, LlmRequest, ThinkingConfig};
use nomi_types::message::{ContentBlock, Message, Role, StopReason};
use nomi_types::tool::ToolDef;
use nomifun_common::AppError;
use tokio::sync::mpsc::Receiver;

use crate::one_shot::OneShotTool;

/// Upper bound on model rounds inside the generation loop.
pub(crate) const GENERATE_MAX_ROUNDS: usize = 50;
/// Upper bound on model rounds inside ONE repair loop.
pub(crate) const REPAIR_MAX_ROUNDS: usize = 20;
/// How many complete repair loops run before the gate verdict is final.
pub(crate) const REPAIR_LOOP_LIMIT: usize = 3;
/// Wall-clock budget for the WHOLE pipeline (generation + repairs + audit
/// gates) — same order of magnitude as the legacy call timeout.
pub(crate) const TOTAL_TIMEOUT_SECS: u64 = 600;
/// Token budget per model round. Generous because a round often carries
/// planning prose AND a large patch JSON; 4096 was observed cut off
/// mid-arguments (EOF in a tool-call JSON → whole pipeline aborts). 8192
/// matches the scope-analysis budget. A loop that needs more headroom, or
/// wants thinking, declares its OWN budget locally (see the learning-graph
/// loop's `ROUND_TOKEN_BUDGET`) instead of raising this shared constant.
pub(crate) const AGENT_MAX_TOKENS: u32 = 8192;

/// 修复循环的推理档位（learnhub「修复轮升思考档」的等价物）：修复轮面对
/// 的是带定位的审计报告，错误的代价是整个草稿报废——比生成轮更值得花推
/// 理预算。生成轮保持 None（provider 默认档）。OpenAI 兼容层把该值原样
/// 序列化为 `reasoning_effort`；不支持的网关要么忽略要么忽略该字段语义，
/// 不改变请求形状。
pub(crate) const GENERATE_REASONING_EFFORT: Option<&str> = None;
pub(crate) const REPAIR_REASONING_EFFORT: Option<&str> = Some("high");

/// 坏工具参数 JSON 的轮内反馈上限：每次损坏轮零副作用（fail-closed 解析，
/// 历史未污染），跳过会 100% 撞服务端缓存的原样同轮重试，直接把纠偏提示作
/// 为用户反馈注入对话以破缓存并让模型重发/拆小批次（ac3 Step 2）。连续超过
/// 该次数说明网关或模型系统性损坏，以原错误失败（轮次上限是另一道兜底）。
const CORRUPT_FEEDBACK_LIMIT: usize = 5;

/// Whether a mid-stream `LlmEvent::Error` is a fail-closed malformed tool-call
/// arguments error that can be recovered via an in-loop `round_feedback` user
/// turn (busting exact-match provider response caches instead of replaying the
/// identical broken request). Transport-level stream failures stay fatal —
/// replaying those is deliberately outside the contract
/// (`ProviderError::StreamTruncated`).
fn is_malformed_tool_arguments_stream_error(message: &str) -> bool {
    nomi_providers::is_malformed_tool_arguments_text(message)
}

/// One open-phase retry for transient provider faults — the loop sibling of
/// the legacy single-call pipeline's one retry (`image_analyze` applies the
/// same policy to `BadGateway`). A dropped connect (`error sending request`)
/// or a 429 at the very last round would otherwise kill a multi-minute
/// generation. Only the stream OPEN is retried here: an open that already
/// produced events is never replayed and transport-level stream failures
/// stay fatal (replay safety — see `ProviderError::StreamTruncated`'s
/// contract). The one mid-stream exception is a corrupted tool-call
/// arguments JSON — see [`is_malformed_tool_arguments_stream_error`].
const STREAM_OPEN_RETRY_DELAY_MS: u64 = 2_000;
const STREAM_OPEN_RETRY_MAX_DELAY_MS: u64 = 30_000;

/// Backoff for one retryable stream-open failure; `None` marks the error as
/// terminal at this boundary.
fn stream_open_retry_delay(error: &ProviderError) -> Option<Duration> {
    // `is_retryable` covers 429 / connect / 5xx-API / truncation; plain
    // send-phase transport failures (`Http`, e.g. "error sending request")
    // are equally transient at the open boundary but absent from that set.
    if !error.is_retryable() && !matches!(error, ProviderError::Http(_)) {
        return None;
    }
    let delay_ms = match error {
        ProviderError::RateLimited { retry_after_ms, .. } => {
            (*retry_after_ms).clamp(STREAM_OPEN_RETRY_DELAY_MS, STREAM_OPEN_RETRY_MAX_DELAY_MS)
        }
        _ => STREAM_OPEN_RETRY_DELAY_MS,
    };
    Some(Duration::from_millis(delay_ms))
}

/// [`LlmProvider::stream`] with one retry for transient open failures.
/// la2 起对同 crate 的探针循环（coach_loop_replay）可见——可见性放宽，
/// 重试语义单源不变。
pub(crate) async fn open_stream_with_retry(
    provider: &dyn LlmProvider,
    request: &LlmRequest,
    sink: Option<&dyn LoopEventSink>,
) -> Result<Receiver<LlmEvent>, AppError> {
    let mut retried = false;
    loop {
        match provider.stream(request).await {
            Ok(rx) => return Ok(rx),
            Err(error) => {
                let delay = if retried { None } else { stream_open_retry_delay(&error) };
                let Some(delay) = delay else {
                    return Err(AppError::BadGateway(format!("LLM provider error: {error}")));
                };
                retried = true;
                if let Some(sink) = sink {
                    sink.log("stream_open_retry", serde_json::json!({
                        "error": error.to_string(),
                        "retry_in_ms": delay.as_millis() as u64,
                    }));
                }
                tokio::time::sleep(delay).await;
            }
        }
    }
}

/// Where loop events go. The learning-graph loop appends them to the shared
/// JSONL log file; richer hosts may also mirror them onto the WebSocket so
/// the UI can render the generation live. `Send + Sync` so the loop future
/// stays `Send` (the engines run behind `async_trait`, which demands it).
pub(crate) trait LoopEventSink: Send + Sync {
    fn log(&self, event: &str, fields: serde_json::Value);
}

/// Compact JSON without \uXXXX escapes (the default serializer already
/// keeps non-ASCII; this is the single formatting seam for tool replies).
pub(crate) fn json_compact<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|error| format!("序列化失败: {error}"))
}

/// u06 历史压缩钩子：每轮工具结果回灌后对消息历史做**原地改写**（把已落
/// 库正文换成摘要占位符，腾掉每轮重发的全量正文）。缺省 `None` = 历史
/// 逐字节全量重发（基线）。仅课时内容循环在开关
/// `NOMI_LEARNING_LESSON_HISTORY_COMPACT` on 时经 [`crate::learning_loop::
/// FlowCycle::history_compaction`] 传入——课程大纲循环与学习循环零变化
/// （缺省 None，单测钉住）。钩子必须幂等且不改写未落库/最近写入的正文
/// （语义契约见课时循环的钩子构造处）。
pub(crate) type HistoryCompaction = dyn Fn(&mut [Message]) + Send + Sync;

/// Optional post-round early-handoff check (ac3 Step 2): invoked after each
/// completed tool round (`agent_round` logged and compaction applied). Returning
/// `Some(reason)` cleanly exits `run_agent_loop` with `Ok(reason)` and logs
/// `agent_loop_end` (`exit: "early_handoff_repair"`), handing off a stalled
/// generate-loop draft to the fresh-context repair loop. Default `None` —
/// `course_outline_loop` and `repair` loops never opt in.
pub(crate) type EarlyHandoffCheck = dyn Fn() -> Option<String> + Send + Sync;

/// Truncate model text for log events (the full text stays in the message
/// window; logs only need a fingerprint of what the model said).
pub(crate) fn log_text(text: &str) -> String {
    const CAP: usize = 200;
    let chars = text.chars();
    if chars.clone().count() <= CAP {
        return text.to_owned();
    }
    let truncated: String = chars.take(CAP).collect();
    format!("{truncated}…")
}

/// 轮次元数据观测（ac3 Step 1）的单条工具/流错误最大字符数（`loop_core` 与
/// `lesson_content_loop` 单源共用）。控制在短诊断头体量内，避免长段正文或
/// 提示词片段渗入 `lesson-rounds.jsonl`。
pub(crate) const ROUND_TOOL_ERROR_MAX_CHARS: usize = 160;

/// Truncate metadata error strings to strictly `<= cap` Unicode scalar values
/// (UTF-8 safe, appending `…` when truncated).
pub(crate) fn truncate_metadata(text: &str, cap: usize) -> String {
    if cap == 0 {
        return String::new();
    }
    if text.chars().count() <= cap {
        return text.to_owned();
    }
    if cap == 1 {
        return "…".to_owned();
    }
    let truncated: String = text.chars().take(cap - 1).collect();
    format!("{truncated}…")
}

/// Sanitize a tool/stream error for lightweight `lesson-rounds.jsonl` metadata
/// (ac3 Step 1): keep only the first non-empty diagnostic header line, collapse
/// whitespace so no newlines/raw prose blocks leak, and cap to
/// [`ROUND_TOOL_ERROR_MAX_CHARS`].
pub(crate) fn sanitize_round_tool_error(text: &str) -> String {
    let header = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let compact = header.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_metadata(&compact, ROUND_TOOL_ERROR_MAX_CHARS)
}

/// 请求侧的字符量（e1 相位耗时读数与 ac3 轮次观测共用口径）：system + 全部
/// 消息的文本面（文本块逐块 + 工具调用参数序列化 + 工具结果正文）。体量代理，
/// 不是 token 计量。
pub(crate) fn request_char_volume(request: &LlmRequest) -> u64 {
    let mut chars = request.system.chars().count() as u64;
    for message in &request.messages {
        for block in &message.content {
            chars += match block {
                ContentBlock::Text { text } => text.chars().count() as u64,
                ContentBlock::ToolUse { input, .. } => input.to_string().chars().count() as u64,
                ContentBlock::ToolResult { content, .. } => content.chars().count() as u64,
                _ => 0,
            };
        }
    }
    chars
}

/// 流事件的输出字符量（e1 与 ac3 共用口径）：文本增量 + 完整工具调用参数的
/// 序列化长度。中途 Error/截断事件不计——没走完的输出不算产出。
pub(crate) fn event_output_chars(event: &LlmEvent) -> u64 {
    match event {
        LlmEvent::TextDelta(text) => text.chars().count() as u64,
        LlmEvent::ToolUse { input, .. } => input.to_string().chars().count() as u64,
        _ => 0,
    }
}

/// Human-readable stop reason for log events (distinguishes a model that
/// finished naturally from one that hit the token cap mid-generation).
pub(crate) fn stop_reason_name(reason: Option<StopReason>) -> String {
    match reason {
        Some(StopReason::EndTurn) => "end_turn",
        Some(StopReason::ToolUse) => "tool_use",
        Some(StopReason::MaxTokens) => "max_tokens",
        Some(StopReason::MaxTurns) => "max_turns",
        Some(StopReason::Refusal) => "refusal",
        None => "none",
    }
    .to_owned()
}

/// Run one isolated agent loop: model tool calls execute strictly against
/// the given whitelist, results feed back, until the model stops without
/// pending calls or `max_rounds` is exhausted. This is
/// `one_shot::tool_loop` with the round cap, token budget and window
/// parameterized — the one-shot entry's 8-round cap is too tight for a
/// 30-round generation. `loop_label` names the loop and `sink` (when given)
/// streams one `agent_round` event per round into the host's event channel
/// so a failed run stays diagnosable offline. Transient provider faults at
/// the stream open get one retry (see [`open_stream_with_retry`]). A
/// corrupted tool-call arguments JSON is shared-loop resilience, applied
/// uniformly to every consumer: it skips cache-hitting verbatim replay and
/// injects an in-loop `round_feedback` user message immediately so the
/// provider cache is busted and the model can re-emit (see
/// [`CORRUPT_FEEDBACK_LIMIT`]).
///
/// # Exit-reason channel convention (ac3 Step 2)
///
/// `Ok(String)` is a deliberately overloaded reply channel: it carries
/// EITHER the model's final answer (normal `end_turn` exit) OR — when an
/// [`EarlyHandoffCheck`] fired — the handoff reason note
/// (`agent_loop_end` sink event with `exit: "early_handoff_repair"`). The
/// two are deliberately NOT distinguished in the type: the only caller that
/// mounts an early handoff (`learning_loop::run_loops` for the lesson
/// generate loop) never treats the string as an answer — it takes the draft
/// from the draft slot and flows straight into the finish gate / repair
/// loops, surfacing the note only as trace text. The observable distinction
/// lives in the sink's `agent_loop_end` `exit` field, not in the reply.
/// Callers without an early-handoff check always receive a final answer.
pub(crate) async fn run_agent_loop(
    provider: Arc<dyn LlmProvider>,
    model: &str,
    system: &str,
    user_text: &str,
    tools: &[OneShotTool],
    max_rounds: usize,
    max_tokens: u32,
    thinking: ThinkingConfig,
    reasoning_effort: Option<&str>,
    loop_label: &str,
    sink: Option<&dyn LoopEventSink>,
    compaction: Option<&HistoryCompaction>,
    early_handoff: Option<&EarlyHandoffCheck>,
) -> Result<String, AppError> {
    // The tool defs sent to the model and the handler table derive from the
    // SAME whitelist; there is no other tool source in this code path.
    let tool_defs: Vec<ToolDef> = tools
        .iter()
        .map(|tool| ToolDef {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: tool.input_schema.clone(),
            deferred: false,
        })
        .collect();

    let mut messages = vec![Message::new(
        Role::User,
        vec![ContentBlock::Text { text: user_text.to_owned() }],
    )];

    let mut round = 0usize;
    let mut corrupt_feedbacks: usize = 0;
    while round < max_rounds {
        let round_started = std::time::Instant::now();
        let request = LlmRequest {
            model: model.to_owned(),
            system: system.to_owned(),
            messages: messages.clone(),
            tools: tool_defs.clone(),
            max_tokens: Some(max_tokens),
            // DeepSeek-style gateways default to chain-of-thought and only
            // emit `content` after thinking is disabled; without this field
            // the whole token budget is silently consumed by reasoning and
            // rounds end with an empty `max_tokens` cut-off (mirrors
            // `one_shot_completion` / `llm_chat.rs`). The value is per-loop
            // policy, cloned per round.
            thinking: Some(thinking.clone()),
            // 修复循环的推理档位升级（见 `REPAIR_REASONING_EFFORT`）。
            reasoning_effort: reasoning_effort.map(str::to_owned),
            temperature: None,
            retain_provider_round: false,
            isolate_malformed_tool_calls: false,
            json_object: false,
        };
        let input_chars = request_char_volume(&request);
        let mut output_chars: u64 = 0;
        if let Some(sink) = sink {
            sink.log("agent_round_start", serde_json::json!({
                "loop": loop_label,
                "round": round + 1,
            }));
        }
        let mut rx = open_stream_with_retry(provider.as_ref(), &request, sink).await?;

        let mut text = String::new();
        let mut tool_uses: Vec<(String, String, serde_json::Value, Option<serde_json::Value>)> =
            Vec::new();
        let mut stop_reason: Option<StopReason> = None;
        let mut done = false;
        let mut feedback_round = false;
        while let Some(event) = rx.recv().await {
            output_chars += event_output_chars(&event);
            match event {
                LlmEvent::TextDelta(delta) => text.push_str(&delta),
                LlmEvent::ToolUse { id, name, input, extra } => {
                    tool_uses.push((id, name, input, extra));
                }
                LlmEvent::Done { stop_reason: reason, .. } => {
                    // Record WHY the model stopped (end_turn vs max_tokens
                    // matters for diagnostics) and fall through to the
                    // shared paths below — a non-tool stop with no pending
                    // calls ends the loop there, keeping the per-round
                    // logging on one code path.
                    done = true;
                    stop_reason = Some(reason);
                    break;
                }
                LlmEvent::Error(message) => {
                    let elapsed_ms = round_started.elapsed().as_millis() as u64;
                    // 坏工具参数 JSON 跳过原样同轮重试（ac3 Step 2：原样重发会
                    // 100% 撞服务端缓存并复现同一坏 call_id），直接把纠偏提示
                    // 作为用户反馈注入对话——既破缓存又给模型纠偏上下文（损坏
                    // 轮 fail-closed 解析零副作用，历史未污染）。独立上限防止
                    // 系统性损坏时无限烧钱。
                    if corrupt_feedbacks < CORRUPT_FEEDBACK_LIMIT
                        && is_malformed_tool_arguments_stream_error(&message)
                    {
                        corrupt_feedbacks += 1;
                        messages.push(Message::new(
                            Role::User,
                            vec![ContentBlock::Text {
                                text: format!(
                                    "系统提示：上一轮的工具调用参数格式有误（第 {corrupt_feedbacks} 次），该轮操作全部未执行。请重新提交这批操作；若单次提交内容较大，拆分成多次较小的提交。"
                                ),
                            }],
                        ));
                        if let Some(sink) = sink {
                            sink.log("round_feedback", serde_json::json!({
                                "loop": loop_label,
                                "round": round + 1,
                                "feedbacks_used": corrupt_feedbacks,
                                "error": message,
                                "input_chars": input_chars,
                                "output_chars": output_chars,
                                "elapsed_ms": elapsed_ms,
                            }));
                        }
                        feedback_round = true;
                        break;
                    }
                    if let Some(sink) = sink {
                        // `round` is the single-source field name for the
                        // 1-based round reached on EVERY `agent_loop_end`
                        // payload — the round-observer trace reads it and a
                        // missing field renders as `Rundefined` downstream.
                        sink.log("agent_loop_end", serde_json::json!({
                            "loop": loop_label,
                            "round": round + 1,
                            "exit": "stream_error",
                            "error": message,
                            "input_chars": input_chars,
                            "output_chars": output_chars,
                            "elapsed_ms": elapsed_ms,
                        }));
                    }
                    return Err(AppError::BadGateway(format!("LLM stream error: {message}")));
                }
                _ => {}
            }
        }
        if feedback_round {
            // 反馈轮是一次真实的模型交互：推进轮次预算，模型基于反馈重新
            // 规划（损坏轮没有产生任何 tool call，跳过空结果处理）。
            round += 1;
            continue;
        }
        if tool_uses.is_empty() {
            // No tool calls this round: log what the model said and why the
            // loop ended (the repair loop's idle replies were invisible
            // before — this is how we see a model refusing to work).
            let elapsed_ms = round_started.elapsed().as_millis() as u64;
            if let Some(sink) = sink {
                sink.log("agent_round", serde_json::json!({
                    "loop": loop_label,
                    "round": round + 1,
                    "text": log_text(&text),
                    "stop_reason": stop_reason_name(stop_reason),
                    "tool_calls": Vec::<serde_json::Value>::new(),
                    "tool_errors": Vec::<String>::new(),
                    "input_chars": input_chars,
                    "output_chars": output_chars,
                    "elapsed_ms": elapsed_ms,
                }));
                sink.log("agent_loop_end", serde_json::json!({
                    "loop": loop_label,
                    "round": round + 1,
                    "exit": "end_turn",
                    "stop_reason": stop_reason_name(stop_reason),
                    "text": log_text(&text),
                }));
            }
            if !done && text.is_empty() {
                return Err(AppError::BadGateway(
                    "LLM stream ended without producing a response".into(),
                ));
            }
            return Ok(text);
        }

        // Assistant message replaying the model's tool calls (and any text).
        let mut assistant_blocks: Vec<ContentBlock> = Vec::new();
        if !text.is_empty() {
            assistant_blocks.push(ContentBlock::Text { text: text.clone() });
        }
        for (id, name, input, extra) in &tool_uses {
            assistant_blocks.push(ContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
                extra: extra.clone(),
            });
        }
        messages.push(Message::new(Role::Assistant, assistant_blocks));

        // Execute strictly against the whitelist: an unknown name gets an
        // error result and NEVER reaches any other execution surface.
        let mut result_blocks: Vec<ContentBlock> = Vec::new();
        let mut outcomes: Vec<(String, bool)> = Vec::new();
        let mut tool_errors: Vec<String> = Vec::new();
        for (id, name, input, _extra) in tool_uses {
            let outcome = match tools.iter().find(|tool| tool.name == name) {
                Some(tool) => (tool.handler)(input).await,
                None => Err(format!("tool '{name}' is not available in this session")),
            };
            let (content, is_error) = match outcome {
                Ok(content) => (content, false),
                Err(message) => {
                    tool_errors.push(sanitize_round_tool_error(&format!("{name}: {message}")));
                    (message, true)
                }
            };
            outcomes.push((name.clone(), is_error));
            result_blocks.push(ContentBlock::ToolResult {
                tool_use_id: id,
                content,
                is_error,
                images: Vec::new(),
            });
        }
        if let Some(sink) = sink {
            let elapsed_ms = round_started.elapsed().as_millis() as u64;
            let calls: Vec<serde_json::Value> = outcomes
                .iter()
                .map(|(name, is_error)| serde_json::json!({ "name": name, "is_error": is_error }))
                .collect();
            sink.log("agent_round", serde_json::json!({
                "loop": loop_label,
                "round": round + 1,
                "text": log_text(&text),
                "stop_reason": stop_reason_name(stop_reason),
                "tool_calls": calls,
                "tool_errors": tool_errors,
                "input_chars": input_chars,
                "output_chars": output_chars,
                "elapsed_ms": elapsed_ms,
            }));
        }
        messages.push(Message::new(Role::User, result_blocks));
        // u06：历史压缩钩子（可选，缺省 None）。此刻工具结果已回灌、下一
        // 轮请求尚未装配——钩子改写历史，模型下一轮看到的即压缩后形状。
        // None = 逐字节基线（全量重发）。
        if let Some(compaction) = compaction {
            compaction(&mut messages);
        }
        // ac3 Step 2: optional early-handoff check (e.g. lesson generate loop
        // stalling for 3 consecutive rounds with no revision advance) exits
        // cleanly so `run_loops` hands off the surviving draft to `repair`.
        if let Some(reason) = early_handoff.and_then(|check| check()) {
            if let Some(sink) = sink {
                sink.log("agent_loop_end", serde_json::json!({
                    "loop": loop_label,
                    "round": round + 1,
                    "exit": "early_handoff_repair",
                    "reason": reason,
                }));
            }
            return Ok(reason);
        }
        round += 1;
    }

    if let Some(sink) = sink {
        sink.log("agent_loop_end", serde_json::json!({
            "loop": loop_label,
            "round": max_rounds,
            "exit": "max_rounds",
        }));
    }
    Err(AppError::BadGateway(format!(
        "agent loop exceeded {max_rounds} tool rounds without a final answer"
    )))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use nomi_types::llm::{LlmEvent, ThinkingConfig};
    use nomi_types::message::{ContentBlock, Role, StopReason};

    use super::{EarlyHandoffCheck, LoopEventSink, run_agent_loop};
    use crate::learning_loop::test_support::{ScriptedProvider, done, tool_use};

    #[derive(Default)]
    struct EventRecorder(Mutex<Vec<(String, serde_json::Value)>>);

    impl EventRecorder {
        fn events(&self) -> Vec<(String, serde_json::Value)> {
            self.0.lock().unwrap().clone()
        }
    }

    impl LoopEventSink for EventRecorder {
        fn log(&self, event: &str, fields: serde_json::Value) {
            self.0.lock().unwrap().push((event.to_owned(), fields));
        }
    }

    /// ac3 Step 2 (Fix 3): malformed tool-call JSON arguments must skip
    /// cache-hitting verbatim `round_retry` and go straight to `round_feedback`
    /// (appending a corrective user message to bust provider response cache).
    #[tokio::test]
    async fn malformed_tool_arguments_skips_verbatim_round_retry_and_goes_straight_to_feedback() {
        let malformed = "OpenAI-compatible provider returned malformed JSON arguments for tool `ls_patch_activities` (call `c1`): key must be a string at line 1 column 4272";
        let provider = ScriptedProvider::new(vec![
            vec![LlmEvent::Error(malformed.into())],
            vec![LlmEvent::TextDelta("recovered".into()), done(StopReason::EndTurn)],
        ]);
        let sink = EventRecorder::default();

        let reply = run_agent_loop(
            provider.clone(),
            "test-model",
            "sys",
            "initial prompt",
            &[],
            10,
            1024,
            ThinkingConfig::Disabled,
            None,
            "generate",
            Some(&sink),
            None,
            None,
        )
        .await
        .expect("loop must recover immediately via round_feedback");
        assert_eq!(reply, "recovered");

        let events = sink.events();
        let retry_count = events.iter().filter(|(name, _)| name == "round_retry").count();
        let feedback_events: Vec<&serde_json::Value> = events
            .iter()
            .filter(|(name, _)| name == "round_feedback")
            .map(|(_, fields)| fields)
            .collect();
        assert_eq!(
            retry_count, 0,
            "malformed JSON must NOT emit cache-hitting verbatim round_retry: {events:?}"
        );
        assert_eq!(
            feedback_events.len(),
            1,
            "malformed JSON must emit immediate round_feedback: {events:?}"
        );
        assert_eq!(feedback_events[0]["round"], 1);
        assert_eq!(feedback_events[0]["feedbacks_used"], 1);

        // Second request must carry the injected user feedback message so the
        // provider cache key changes immediately.
        let seen_messages = provider.seen_messages.lock().unwrap();
        assert_eq!(seen_messages.len(), 2, "exactly 2 provider calls (no wasted retry)");
        assert_eq!(seen_messages[0].len(), 1);
        assert_eq!(seen_messages[1].len(), 2);
        assert_eq!(seen_messages[1][1].role, Role::User);
        assert!(matches!(
            &seen_messages[1][1].content[0],
            ContentBlock::Text { text } if text.contains("工具调用参数格式有误")
        ));
    }

    /// Every `agent_loop_end` sink payload must carry a numeric 1-based
    /// `round` — the round-observer trace (`emit_round_trace`) reads it for
    /// the trace line, and a missing field surfaced as `[agent_loop_end]
    /// Rundefined` in the live repro for both the `early_handoff_repair`
    /// and `max_rounds` exits.
    #[tokio::test]
    async fn agent_loop_end_carries_numeric_round_for_handoff_and_budget_exits() {
        // Early-handoff exit: one completed tool round, then the check fires.
        let provider = ScriptedProvider::new(vec![vec![
            tool_use("ls_noop", serde_json::json!({})),
            done(StopReason::ToolUse),
        ]]);
        let sink = EventRecorder::default();
        let check = || Some("stalled: no revision advance".to_owned());
        let early_handoff: Option<&EarlyHandoffCheck> = Some(&check);

        let reply = run_agent_loop(
            provider.clone(),
            "test-model",
            "sys",
            "initial prompt",
            &[],
            10,
            1024,
            ThinkingConfig::Disabled,
            None,
            "generate",
            Some(&sink),
            None,
            early_handoff,
        )
        .await
        .expect("early handoff must exit cleanly with Ok(reason)");
        assert_eq!(reply, "stalled: no revision advance");

        let events = sink.events();
        let handoff = events
            .iter()
            .find(|(name, _)| name == "agent_loop_end")
            .map(|(_, fields)| fields)
            .expect("early handoff must log agent_loop_end");
        assert_eq!(handoff["exit"], "early_handoff_repair");
        assert_eq!(
            handoff["round"].as_u64(),
            Some(1),
            "1-based round reached: {handoff:?}"
        );

        // Round-budget-exhausted exit: every round makes a (whitelist-
        // rejected) tool call, the cap is hit, and the final payload still
        // names the round reached.
        let provider = ScriptedProvider::new(vec![
            vec![tool_use("ls_noop", serde_json::json!({})), done(StopReason::ToolUse)],
            vec![tool_use("ls_noop", serde_json::json!({})), done(StopReason::ToolUse)],
        ]);
        let sink = EventRecorder::default();
        let result = run_agent_loop(
            provider.clone(),
            "test-model",
            "sys",
            "initial prompt",
            &[],
            2,
            1024,
            ThinkingConfig::Disabled,
            None,
            "generate",
            Some(&sink),
            None,
            None,
        )
        .await;
        assert!(result.is_err(), "round budget exhaustion must fail the loop");

        let events = sink.events();
        let exhausted = events
            .iter()
            .find(|(name, fields)| name == "agent_loop_end" && fields["exit"] == "max_rounds")
            .map(|(_, fields)| fields)
            .expect("budget exhaustion must log agent_loop_end");
        assert_eq!(
            exhausted["round"].as_u64(),
            Some(2),
            "1-based round reached: {exhausted:?}"
        );
    }
}
