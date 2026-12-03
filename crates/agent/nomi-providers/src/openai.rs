use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use nomi_config::compat::{self, ProviderCompat};
use nomi_types::llm::{LlmEvent, LlmRequest, ThinkingConfig};
use nomi_types::message::{ContentBlock, Message, Role, StopReason, TokenUsage};
use nomi_types::tool::{ToolDef, truncate_deferred_description};

use crate::anthropic_shared::StreamOutcome;
use crate::failed_sse_capture::{FailedSseCapture, FailedSseCaptureContext, MalformedArgsExcerpt};
use crate::{LlmProvider, ProviderError, WireFacts};

/// Bound sparse provider indices before they reach `Vec` growth. A malformed
/// OpenAI-compatible stream can otherwise request an enormous index in a tiny
/// payload and exhaust the process before terminal validation runs.
const MAX_STRUCTURED_TOOL_CALLS_PER_TURN: usize = 128;

/// Private key that tags the wire `user` message built from the internal
/// message that opens the current user turn. Set by `build_messages` and
/// stripped before the body is sent, so it never reaches the provider.
const TURN_START_MARKER: &str = "__nomi_turn_start";

/// Non-empty stand-in used when a thinking-mode gateway requires
/// `reasoning_content` but the turn did not produce any. A single space is
/// intentional: unlike `""`, OpenCode's DeepSeek endpoint accepts it.
const REASONING_CONTENT_PLACEHOLDER: &str = " ";

/// How missing `reasoning_content` is repaired on the Chat Completions wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReasoningPassback {
    /// Fill a current-turn tool-call assistant only when that turn already
    /// echoed real reasoning. Ordinary tool calls stay untouched.
    Observed,
    /// Every current-turn tool-call assistant gets `reasoning_content`.
    CurrentTurnTools,
    /// Every assistant message gets `reasoning_content`. Used after a gateway
    /// rejected the history for omitting the field.
    AllAssistants,
}

pub struct OpenAIProvider {
    api_keys: Vec<String>,
    current_api_key: AtomicUsize,
    base_url: String,
    compat: ProviderCompat,
    sanitize_tool_schemas: AtomicBool,
    /// Models whose tool-bearing requests must send `reasoning_effort: "none"`.
    /// Learned from an explicit gateway rejection (Flowy Cloud: "Function tools
    /// with reasoning_effort are not supported ... set reasoning_effort to
    /// 'none'"). Tool-free requests never consult this set.
    learned_effort_none: Mutex<HashSet<String>>,
    /// Per-model output ceilings learned from `supported range` rejections.
    /// Later requests send `min(requested, learned)`.
    learned_output_caps: Mutex<HashMap<String, u32>>,
    /// Models whose thinking-mode history was rejected until every assistant
    /// message carried `reasoning_content`. Later requests send the placeholder
    /// up front instead of failing the turn once per request.
    learned_reasoning_passback: Mutex<HashSet<String>>,
}

impl OpenAIProvider {
    pub fn new(api_key: &str, base_url: &str, compat: ProviderCompat) -> Self {
        Self {
            api_keys: crate::parse_api_keys(api_key),
            current_api_key: AtomicUsize::new(0),
            base_url: base_url.to_string(),
            compat,
            sanitize_tool_schemas: AtomicBool::new(false),
            learned_effort_none: Mutex::new(HashSet::new()),
            learned_output_caps: Mutex::new(HashMap::new()),
            learned_reasoning_passback: Mutex::new(HashSet::new()),
        }
    }

    fn should_sanitize_tool_schemas(&self) -> bool {
        self.compat.sanitize_schema() || self.sanitize_tool_schemas.load(Ordering::Acquire)
    }

    fn requires_effort_none_with_tools(&self, model: &str) -> bool {
        self.learned_effort_none
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(model)
    }

    fn remember_effort_none_for_tools(&self, model: &str) {
        self.learned_effort_none
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(model.to_owned());
    }

    fn learned_output_cap(&self, model: &str) -> Option<u32> {
        self.learned_output_caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(model)
            .copied()
    }

    fn remember_output_cap(&self, model: &str, cap: u32) {
        self.learned_output_caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(model.to_owned(), cap);
    }

    fn requires_reasoning_passback(&self, model: &str) -> bool {
        self.learned_reasoning_passback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(model)
    }

    fn remember_reasoning_passback(&self, model: &str) {
        self.learned_reasoning_passback
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(model.to_owned());
    }

    fn reasoning_passback(&self, request: &LlmRequest, force_all: bool) -> ReasoningPassback {
        if force_all || self.requires_reasoning_passback(&request.model) {
            ReasoningPassback::AllAssistants
        } else if matches!(request.thinking, Some(ThinkingConfig::Enabled { .. })) {
            ReasoningPassback::CurrentTurnTools
        } else {
            ReasoningPassback::Observed
        }
    }

    fn build_headers(&self, api_key: &str) -> Result<HeaderMap, ProviderError> {
        let mut headers = HeaderMap::new();
        let bearer = format!("Bearer {api_key}");
        let auth = HeaderValue::from_str(&bearer).map_err(|e| {
            ProviderError::Connection(format!("Invalid authorization header: {}", e))
        })?;
        headers.insert(AUTHORIZATION, auth);
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        crate::apply_flowy_proxy_headers(&mut headers, &self.compat, api_key)?;

        Ok(headers)
    }

    #[cfg(test)]
    fn build_messages(
        messages: &[Message],
        system: &str,
        compat: &ProviderCompat,
        require_reasoning_content: bool,
    ) -> Vec<Value> {
        Self::build_messages_with_passback(
            messages,
            system,
            compat,
            require_reasoning_content,
            ReasoningPassback::Observed,
        )
    }

    fn build_messages_with_passback(
        messages: &[Message],
        system: &str,
        compat: &ProviderCompat,
        require_reasoning_content: bool,
        passback: ReasoningPassback,
    ) -> Vec<Value> {
        let mut result: Vec<Value> = Vec::new();

        // System message first
        if !system.is_empty() {
            result.push(json!({
                "role": "system",
                "content": system
            }));
        }

        // Always marked, including when prior-turn reasoning is kept. The
        // passback repair below needs the same boundary, and the marker is
        // removed before the body leaves this function.
        let turn_start = messages.iter().rposition(Message::starts_user_turn);

        for (index, msg) in messages.iter().enumerate() {
            let wire_start = result.len();
            match msg.role {
                Role::User => {
                    // Check if this contains tool results
                    let has_tool_results = msg
                        .content
                        .iter()
                        .any(|b| matches!(b, ContentBlock::ToolResult { .. }));

                    if has_tool_results {
                        // Each tool result becomes a separate "tool" role message.
                        // The OpenAI wire format has no is_error flag, so failed
                        // results are prefixed textually — otherwise the model
                        // can't tell a tool error from successful output.
                        for block in &msg.content {
                            if let ContentBlock::ToolResult {
                                tool_use_id,
                                content,
                                is_error,
                                images,
                            } = block
                            {
                                let mut content = if *is_error {
                                    format!("[tool error] {content}")
                                } else {
                                    content.clone()
                                };
                                if !images.is_empty() && !compat.supports_image() {
                                    content.push_str(&format!(
                                        "\n[{} tool image(s) omitted: this model does not support image input]",
                                        images.len()
                                    ));
                                }
                                result.push(json!({
                                    "role": "tool",
                                    "tool_call_id": tool_use_id,
                                    "content": content
                                }));
                                if let Some(img_msg) = tool_images_user_message(
                                    tool_use_id,
                                    images,
                                    compat.supports_image(),
                                ) {
                                    result.push(img_msg);
                                }
                            }
                        }
                        // The engine rides out-of-band guidance (loop-guard
                        // nudge, drained steering) on the same message as the
                        // tool results. The OpenAI wire format has no slot for
                        // it inside a `tool` message, so it follows as its own
                        // user message instead of being discarded.
                        let trailing: String = msg
                            .content
                            .iter()
                            .filter_map(|b| match b {
                                ContentBlock::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        let trailing = strip_patterns_from_text(&trailing, compat);
                        if !trailing.is_empty() {
                            result.push(json!({
                                "role": "user",
                                "content": trailing
                            }));
                        }
                    } else {
                        // Check if the message contains any image blocks
                        let has_images = msg
                            .content
                            .iter()
                            .any(|b| matches!(b, ContentBlock::Image { .. }));

                        if has_images {
                            // Multimodal user message: build content array with
                            // text and image_url parts.
                            let mut parts: Vec<Value> = Vec::new();
                            let mut stripped_images = 0usize;
                            for block in &msg.content {
                                match block {
                                    ContentBlock::Text { text } => {
                                        let text = strip_patterns_from_text(text, compat);
                                        if !text.is_empty() {
                                            parts.push(json!({
                                                "type": "text",
                                                "text": text
                                            }));
                                        }
                                    }
                                    ContentBlock::Image { media_type, data } => {
                                        if compat.supports_image() {
                                            parts.push(json!({
                                                "type": "image_url",
                                                "image_url": {
                                                    "url": format!("data:{media_type};base64,{data}")
                                                }
                                            }));
                                        } else {
                                            stripped_images += 1;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            if stripped_images > 0 {
                                parts.push(json!({
                                    "type": "text",
                                    "text": "[图片已省略：当前模型不支持图片输入]"
                                }));
                            }
                            result.push(json!({
                                "role": "user",
                                "content": parts
                            }));
                        } else {
                            let text: String = msg
                                .content
                                .iter()
                                .filter_map(|b| {
                                    if let ContentBlock::Text { text } = b {
                                        Some(text.as_str())
                                    } else {
                                        None
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            let text = strip_patterns_from_text(&text, compat);
                            result.push(json!({
                                "role": "user",
                                "content": text
                            }));
                        }
                    }
                }
                Role::Assistant => {
                    let mut msg_json = json!({ "role": "assistant" });

                    // Include reasoning_content only for this message (or when
                    // the provider requires a placeholder on every assistant).
                    // Conversation-wide backfill would rewrite earlier assistant
                    // JSON and bust the prefix cache from the first assistant.
                    let thinking: String = msg
                        .content
                        .iter()
                        .filter_map(|b| {
                            if let ContentBlock::Thinking { thinking, .. } = b {
                                Some(thinking.as_str())
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("");

                    if !thinking.is_empty() || require_reasoning_content {
                        // OpenCode's DeepSeek free endpoint rejects some
                        // multi-turn tool histories when an assistant turn has
                        // no reasoning_content. A single space is intentional:
                        // unlike "", it is accepted as a non-empty placeholder
                        // when persisted/compacted history lost the original
                        // thinking block.
                        let reasoning_content = if require_reasoning_content && thinking.is_empty() {
                            REASONING_CONTENT_PLACEHOLDER.to_owned()
                        } else {
                            thinking
                        };
                        msg_json["reasoning_content"] = json!(reasoning_content);
                    }

                    let text: String = msg
                        .content
                        .iter()
                        .filter_map(|b| {
                            if let ContentBlock::Text { text } = b {
                                Some(text.as_str())
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    let text = strip_patterns_from_text(&text, compat);

                    let tool_calls: Vec<Value> = msg
                        .content
                        .iter()
                        .filter_map(|b| {
                            if let ContentBlock::ToolUse {
                                id,
                                name,
                                input,
                                extra,
                            } = b
                            {
                                let mut tc_json = json!({
                                    "id": id,
                                    "type": "function",
                                    "function": {
                                        "name": name,
                                        "arguments": serde_json::to_string(input).unwrap_or_default()
                                    }
                                });
                                if let Some(extra_val) = extra {
                                    tc_json["extra_content"] = extra_val.clone();
                                }
                                Some(tc_json)
                            } else {
                                None
                            }
                        })
                        .collect();

                    if !text.is_empty() {
                        msg_json["content"] = json!(text);
                    } else if tool_calls.is_empty() {
                        msg_json["content"] = json!("");
                    }

                    if !tool_calls.is_empty() {
                        msg_json["tool_calls"] = json!(tool_calls);
                    }

                    result.push(msg_json);
                }
                Role::System => {
                    // Already handled above
                }
                Role::Tool => {
                    for block in &msg.content {
                        if let ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                            images,
                        } = block
                        {
                            let content = if *is_error {
                                format!("[tool error] {content}")
                            } else {
                                content.clone()
                            };
                            result.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_use_id,
                                "content": content
                            }));
                            if let Some(img_msg) = tool_images_user_message(
                                tool_use_id,
                                images,
                                compat.supports_image(),
                            ) {
                                result.push(img_msg);
                            }
                        }
                    }
                }
            }
            if turn_start == Some(index) && result.len() > wire_start {
                result[wire_start][TURN_START_MARKER] = json!(true);
            }
        }

        // Dedup tool results: keep last occurrence of each tool_call_id
        if compat.dedup_tool_results() {
            dedup_tool_results(&mut result);
        }

        // Merge consecutive assistant messages
        if compat.merge_assistant_messages() {
            merge_consecutive_assistant(&mut result);
        }

        // OpenAI Chat Completions requires every assistant `tool_calls`
        // message to be followed immediately by one `tool` message per id.
        // Global orphan stripping (and doing it *before* merge) still leaves
        // a 500 when a user/image message sits between the calls and their
        // results, or when merge folds extra `tool_calls` onto an earlier
        // assistant. Repair after merge so the wire shape matches the contract.
        if compat.clean_orphan_tool_calls() {
            repair_openai_chat_tool_pairing(&mut result);
        }

        let turn_start = if compat.drop_prior_turn_reasoning() {
            drop_prior_turn_reasoning(&mut result, require_reasoning_content)
        } else {
            take_turn_start(&mut result)
        };
        apply_reasoning_passback(&mut result, turn_start, passback);

        result
    }

    fn build_tools(tools: &[ToolDef], sanitize: bool) -> Vec<Value> {
        tools
            .iter()
            .map(|t| {
                if t.deferred {
                    let short_desc = truncate_deferred_description(&t.description);
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": format!(
                                "(Deferred) {short_desc} — Use ToolSearch to load full schema before calling."
                            ),
                            "parameters": {
                                "type": "object",
                                "properties": {}
                            }
                        }
                    })
                } else {
                    let parameters = if sanitize {
                        compat::sanitize_json_schema(&t.input_schema)
                    } else {
                        t.input_schema.clone()
                    };
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": parameters
                        }
                    })
                }
            })
            .collect()
    }

    fn build_request_body(
        &self,
        request: &LlmRequest,
        sanitize_tool_schemas: bool,
        include_stream_usage: bool,
        force_effort_none: bool,
        force_reasoning_passback: bool,
        output_cap: Option<u32>,
    ) -> Value {
        let max_tokens_field = self
            .compat
            .max_tokens_field
            .as_deref()
            .unwrap_or("max_tokens");

        let mut body = json!({
            "model": request.model,
            "messages": Self::build_messages_with_passback(
                &request.messages,
                &request.system,
                &self.compat,
                self.compat.require_reasoning_content(),
                self.reasoning_passback(request, force_reasoning_passback),
            ),
            "stream": true
        });
        if include_stream_usage {
            body["stream_options"] = json!({ "include_usage": true });
        }
        if let Some(limit) = request.max_tokens {
            let limit = output_cap.map_or(limit, |cap| limit.min(cap));
            body[max_tokens_field] = json!(limit);
        }

        if let Some(t) = request.temperature {
            body["temperature"] = json!(t);
        }

        if !request.tools.is_empty() {
            body["tools"] = json!(Self::build_tools(
                &request.tools,
                sanitize_tool_schemas,
            ));
        }

        if force_effort_none {
            // The gateway requires an explicit `none` once it rejected the
            // tools + effort combination, even when the caller never
            // configured an effort for this model.
            body["reasoning_effort"] = json!("none");
        } else if let Some(effort) = &request.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }

        if let Some(thinking) = &request.thinking {
            // DeepSeek / Minimax-style gateways default to chain-of-thought and
            // only emit `content` after thinking is disabled; without this field
            // the request silently leaves thinking ON and the answer may never
            // land in `content` (empty completions). Mirrors `llm_chat.rs`.
            body["thinking"] = json!(match thinking {
                ThinkingConfig::Enabled { budget_tokens } => {
                    json!({ "type": "enabled", "budget_tokens": budget_tokens })
                }
                ThinkingConfig::Disabled => json!({ "type": "disabled" }),
            });
        }

        if request.json_object {
            body["response_format"] = json!({ "type": "json_object" });
        }

        body
    }

    async fn send_initial_with_key_rotation(
        &self,
        client: &reqwest::Client,
        url: &str,
        body: &Value,
    ) -> Result<(reqwest::Response, HeaderMap), ProviderError> {
        crate::send_initial_with_key_rotation(
            client,
            url,
            body,
            &self.api_keys,
            &self.current_api_key,
            "openai",
            |api_key| self.build_headers(api_key),
        )
        .await
    }
}

/// Generate a unique tool call ID in OpenAI `call_xxx` format. UUIDv7
/// (time-ordered + random) is collision-free even within the same instant.
fn generate_call_id() -> String {
    format!("call_{}", uuid::Uuid::now_v7().simple())
}

/// Build a follow-up user message carrying a tool result's images.
///
/// The OpenAI wire format only allows string content in `tool` role
/// messages, so images ride in a separate user message right after the
/// tool result, labelled with the originating call id.
fn tool_images_user_message(
    tool_use_id: &str,
    images: &[nomi_types::tool::ToolImage],
    supports_image: bool,
) -> Option<Value> {
    if images.is_empty() || !supports_image {
        return None;
    }
    let mut parts: Vec<Value> = vec![json!({
        "type": "text",
        "text": format!("[images from tool call {tool_use_id}]")
    })];
    parts.extend(images.iter().map(|img| {
        json!({
            "type": "image_url",
            "image_url": { "url": format!("data:{};base64,{}", img.media_type, img.data) }
        })
    }));
    Some(json!({ "role": "user", "content": parts }))
}

/// Strip configured patterns from text content
fn strip_patterns_from_text(text: &str, compat: &ProviderCompat) -> String {
    match &compat.strip_patterns {
        Some(patterns) if !patterns.is_empty() => {
            let mut result = text.to_string();
            for pattern in patterns {
                result = result.replace(pattern, "");
            }
            result
        }
        _ => text.to_string(),
    }
}

/// Deduplicate tool results: keep last occurrence of each tool_call_id
fn dedup_tool_results(messages: &mut Vec<Value>) {
    use std::collections::HashMap;

    // Find the last index of each tool_call_id
    let mut last_index: HashMap<String, usize> = HashMap::new();
    for (i, msg) in messages.iter().enumerate() {
        if msg["role"].as_str() == Some("tool")
            && let Some(id) = msg["tool_call_id"].as_str()
        {
            last_index.insert(id.to_string(), i);
        }
    }

    // Mark every occurrence except the last one for removal
    let mut keep = vec![true; messages.len()];
    for (i, msg) in messages.iter().enumerate() {
        if msg["role"].as_str() == Some("tool")
            && let Some(id) = msg["tool_call_id"].as_str()
            && let Some(&last_i) = last_index.get(id)
            && i != last_i
        {
            keep[i] = false;
        }
    }

    // Single O(n) in-place compaction, instead of O(n²) Vec::remove in reverse
    let mut idx = 0;
    messages.retain(|_| {
        let keep_i = keep[idx];
        idx += 1;
        keep_i
    });
}

/// Make each assistant `tool_calls` group an adjacent OpenAI pair.
///
/// Tools that answer this assistant are pulled forward (so a catalog/user
/// note or a tool-image user message cannot sit between the calls and the
/// results). Tool ids with no result before the next assistant are stripped.
/// Duplicate or unmatched `tool` messages in that window are dropped.
fn repair_openai_chat_tool_pairing(messages: &mut Vec<Value>) {
    let input = std::mem::take(messages);
    let mut output = Vec::with_capacity(input.len());
    let mut iter = input.into_iter().peekable();

    while let Some(msg) = iter.next() {
        let call_ids = openai_assistant_tool_call_ids(&msg);
        if call_ids.is_empty() {
            output.push(msg);
            continue;
        }

        let mut pending_tools = Vec::new();
        let mut pending_other = Vec::new();
        while let Some(next) = iter.peek() {
            match next.get("role").and_then(Value::as_str) {
                Some("assistant") => break,
                Some("tool") => pending_tools.push(iter.next().unwrap()),
                _ => pending_other.push(iter.next().unwrap()),
            }
        }

        let mut pending_tools: Vec<Option<Value>> =
            pending_tools.into_iter().map(Some).collect();
        let mut matched_tools = Vec::new();
        let mut kept_ids = Vec::new();
        for id in &call_ids {
            let Some(index) = pending_tools.iter().position(|tool| {
                tool.as_ref()
                    .and_then(|tool| tool.get("tool_call_id").and_then(Value::as_str))
                    == Some(id.as_str())
            }) else {
                continue;
            };
            matched_tools.push(pending_tools[index].take().expect("tool slot occupied"));
            kept_ids.push(id.clone());
        }

        let mut assistant = msg;
        retain_assistant_tool_calls(&mut assistant, &kept_ids);
        output.push(assistant);
        output.extend(matched_tools);
        output.extend(pending_other);
    }

    *messages = output;
}

fn openai_assistant_tool_call_ids(message: &Value) -> Vec<String> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| {
                    call.get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn retain_assistant_tool_calls(assistant: &mut Value, kept_ids: &[String]) {
    let Some(Value::Array(calls)) = assistant.get_mut("tool_calls").map(Value::take) else {
        return;
    };
    let mut calls: Vec<Option<Value>> = calls.into_iter().map(Some).collect();
    let mut kept = Vec::new();
    for id in kept_ids {
        let Some(index) = calls.iter().position(|call| {
            call.as_ref()
                .and_then(|call| call.get("id").and_then(Value::as_str))
                == Some(id.as_str())
        }) else {
            continue;
        };
        kept.push(calls[index].take().expect("tool_call slot occupied"));
    }
    if kept.is_empty() {
        if let Some(obj) = assistant.as_object_mut() {
            obj.remove("tool_calls");
        }
        if assistant.get("content").is_none() {
            assistant["content"] = json!("");
        }
    } else {
        assistant["tool_calls"] = Value::Array(kept);
    }
}

/// Merge consecutive assistant messages into one
fn merge_consecutive_assistant(messages: &mut Vec<Value>) {
    let is_assistant = |message: &Value| message["role"].as_str() == Some("assistant");
    if !messages
        .windows(2)
        .any(|pair| is_assistant(&pair[0]) && is_assistant(&pair[1]))
    {
        return;
    }

    let mut merged: Vec<Value> = Vec::with_capacity(messages.len());
    for next in messages.drain(..) {
        match merged.last_mut() {
            Some(curr) if is_assistant(curr) && is_assistant(&next) => {
                absorb_assistant(curr, next)
            }
            _ => merged.push(next),
        }
    }
    *messages = merged;
}

fn absorb_assistant(curr: &mut Value, mut next: Value) {
    append_string_field(curr, &mut next, "content");
    append_string_field(curr, &mut next, "reasoning_content");
    if let Some(Value::Array(next_tool_calls)) = next.get_mut("tool_calls").map(Value::take) {
        if let Some(obj) = curr.as_object_mut() {
            if let Value::Array(tool_calls) = obj.entry("tool_calls").or_insert_with(|| json!([])) {
                tool_calls.extend(next_tool_calls);
            }
        }
    }
}

fn append_string_field(curr: &mut Value, next: &mut Value, key: &str) {
    let tail = match next.get_mut(key) {
        Some(Value::String(text)) => std::mem::take(text),
        _ => String::new(),
    };
    match curr.get_mut(key) {
        Some(Value::String(text)) => text.push_str(&tail),
        _ if !tail.is_empty() => curr[key] = Value::String(tail),
        _ => {}
    }
}

fn wire_facts(messages: &[Value], compat: &ProviderCompat) -> WireFacts {
    let mut facts = WireFacts {
        protocol: "openai_chat",
        messages: messages.len(),
        bytes: serde_json::to_vec(messages).map_or(0, |bytes| bytes.len()),
        drop_prior_turn_reasoning: compat.drop_prior_turn_reasoning(),
        require_reasoning_content: compat.require_reasoning_content(),
        ..WireFacts::default()
    };
    for message in messages {
        match message["role"].as_str() {
            Some("assistant") => {
                facts.assistant_messages += 1;
                match message.get("reasoning_content").and_then(Value::as_str) {
                    Some(text) if !text.trim().is_empty() => facts.reasoning_kept += 1,
                    Some(_) => facts.reasoning_placeholders += 1,
                    None => {}
                }
            }
            Some("tool") => facts.tool_messages += 1,
            _ => {}
        }
        if let Some(parts) = message["content"].as_array() {
            facts.images += parts
                .iter()
                .filter(|part| part["type"].as_str() == Some("image_url"))
                .count();
        }
    }
    facts
}

fn drop_prior_turn_reasoning(
    messages: &mut [Value],
    require_reasoning_content: bool,
) -> Option<usize> {
    let Some(turn_start) = take_turn_start(messages) else {
        return None;
    };
    for msg in &mut messages[..turn_start] {
        if msg["role"].as_str() != Some("assistant") {
            continue;
        }
        let Some(obj) = msg.as_object_mut() else {
            continue;
        };
        if require_reasoning_content {
            obj.insert(
                "reasoning_content".into(),
                json!(REASONING_CONTENT_PLACEHOLDER),
            );
        } else {
            obj.remove("reasoning_content");
        }
    }
    Some(turn_start)
}

fn take_turn_start(messages: &mut [Value]) -> Option<usize> {
    let turn_start = messages
        .iter()
        .position(|m| m.get(TURN_START_MARKER).is_some());
    for msg in messages.iter_mut() {
        if let Some(obj) = msg.as_object_mut() {
            obj.remove(TURN_START_MARKER);
        }
    }
    turn_start
}

fn apply_reasoning_passback(
    messages: &mut [Value],
    turn_start: Option<usize>,
    passback: ReasoningPassback,
) {
    let current_from = turn_start.unwrap_or(0);
    let fill_all = passback == ReasoningPassback::AllAssistants;
    let fill_current_tools = match passback {
        ReasoningPassback::AllAssistants | ReasoningPassback::CurrentTurnTools => true,
        ReasoningPassback::Observed => current_turn_has_real_reasoning(messages, current_from),
    };
    if !fill_all && !fill_current_tools {
        return;
    }
    for (index, msg) in messages.iter_mut().enumerate() {
        if msg["role"].as_str() != Some("assistant") || reasoning_content_present(msg) {
            continue;
        }
        let fill = if fill_all {
            true
        } else {
            index >= current_from && has_tool_calls(msg)
        };
        if fill {
            msg["reasoning_content"] = json!(REASONING_CONTENT_PLACEHOLDER);
        }
    }
}

fn reasoning_content_present(message: &Value) -> bool {
    message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

fn has_tool_calls(message: &Value) -> bool {
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|calls| !calls.is_empty())
}

/// Real chain-of-thought, not the single-space placeholder. Checked after
/// prior-turn stripping so an older turn cannot force placeholders onto a
/// fresh tool call that never entered thinking mode.
fn current_turn_has_real_reasoning(messages: &[Value], current_from: usize) -> bool {
    messages.iter().skip(current_from).any(|message| {
        message["role"].as_str() == Some("assistant")
            && message
                .get("reasoning_content")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
    })
}

const MALFORMED_ARGUMENT_EXCERPT_CHARS: usize = 300;

/// State for accumulating tool call deltas by index
struct ToolCallAccumulator {
    id: String,
    name: String,
    arguments: String,
    extra: Option<Value>,
    announced: bool,
    last_progress_signature: String,
}

struct StreamState {
    tool_calls: Vec<ToolCallAccumulator>,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    /// Cache-read (prompt-cache hit) tokens reported by the provider, if any.
    /// Informational: surfaced into the Done event's usage so the cache-hit rate
    /// is observable for domestic OpenAI-compatible providers (DeepSeek/GLM/Qwen/…)
    /// that do automatic prefix caching. 0 when the provider reports none.
    cache_read_tokens: u64,
    /// Deferred Done event: populated when finish_reason arrives, emitted on
    /// [DONE] so the final usage-only chunk has a chance to update token counts.
    pending_done: Option<LlmEvent>,
    /// The first terminal reason is retained so harmless duplicate terminal
    /// frames can be accepted while contradictory reasons are still rejected.
    finish_reason: Option<String>,
    /// Once finish_reason appears, only terminal echoes, usage/accounting
    /// metadata, or continuation fragments for the same tool calls may follow.
    finish_seen: bool,
    /// Provider compatibility setting captured from `parse_sse_chunk` and used
    /// only when final calls are atomically committed at `[DONE]` or clean EOF.
    auto_tool_id: bool,
    /// A malformed SSE payload makes the rest of the provider turn
    /// untrustworthy. Once poisoned, no later chunk or `[DONE]` sentinel may
    /// resurrect accumulated calls or commit a terminal Done.
    fatal_error: bool,
    fatal_reason: Option<String>,
    /// Settle a call with rejected arguments as `ToolUseMalformed` instead of
    /// failing the whole turn. Set from the request, never by the parser.
    isolate_malformed: bool,
    /// Reasons for calls settled as `ToolUseMalformed`, kept so the raw SSE
    /// is still persisted for diagnosis although the turn did not fail.
    isolated_reasons: Vec<String>,
    /// Bounded excerpt around the JSON parse error column of the first
    /// malformed tool-call argument payload in this turn, preserved in
    /// failed-SSE metadata even if the raw `.sse` capture truncates.
    malformed_args_excerpt: Option<MalformedArgsExcerpt>,
}

impl StreamState {
    fn new() -> Self {
        Self {
            tool_calls: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            cache_read_tokens: 0,
            pending_done: None,
            finish_reason: None,
            finish_seen: false,
            auto_tool_id: false,
            fatal_error: false,
            fatal_reason: None,
            isolate_malformed: false,
            isolated_reasons: Vec::new(),
            malformed_args_excerpt: None,
        }
    }

    fn malformed_args_excerpt(&self) -> Option<&MalformedArgsExcerpt> {
        self.malformed_args_excerpt.as_ref()
    }

    fn diagnostic_reason(&self) -> Option<String> {
        if let Some(reason) = self.fatal_reason() {
            return Some(reason.to_owned());
        }
        (!self.isolated_reasons.is_empty()).then(|| self.isolated_reasons.join("; "))
    }

    fn poison(&mut self, message: impl Into<String>) -> Vec<LlmEvent> {
        let message = message.into();
        self.tool_calls.clear();
        self.pending_done = None;
        self.fatal_error = true;
        self.fatal_reason = Some(message.clone());
        vec![LlmEvent::Error(message)]
    }

    fn fatal_error(&self) -> bool {
        self.fatal_error
    }

    fn fatal_reason(&self) -> Option<&str> {
        self.fatal_reason.as_deref()
    }

    /// Atomically validate and emit structured calls plus the deferred Done
    /// event with up-to-date token counts.
    ///
    /// OpenAI sends usage in a separate trailing chunk (choices:[]) *after* the
    /// chunk that carries `finish_reason`. We defer the Done event until [DONE]
    /// so that token counts are always accurate.
    fn drain_terminal_events(&mut self) -> Vec<LlmEvent> {
        if self.fatal_error {
            self.tool_calls.clear();
            self.pending_done = None;
            return Vec::new();
        }
        let Some(pending) = self.pending_done.take() else {
            self.tool_calls.clear();
            return Vec::new();
        };
        let LlmEvent::Done {
            mut stop_reason, ..
        } = pending
        else {
            return vec![pending];
        };

        let mut events = Vec::new();
        if matches!(stop_reason, StopReason::MaxTokens) {
            // The ceiling cut the response mid-composition. The accumulators are
            // never executable (see `drain_truncated_tool_calls`), but their
            // identity is a fact the next round needs, so drain them into
            // non-executable `ToolUseTruncated` events here — the single true
            // terminal — rather than discarding them in the `length` arm. They
            // must precede the `Done` push below: the engine rejects any event
            // that arrives after a terminal Done as a protocol violation.
            events = drain_truncated_tool_calls(self);
        } else if matches!(stop_reason, StopReason::Refusal) {
            // A refusal's partial arguments are not truncated work to resume.
            self.tool_calls.clear();
        } else if !self.tool_calls.is_empty() || matches!(stop_reason, StopReason::ToolUse) {
            if self.tool_calls.is_empty() {
                return self.poison(
                    "OpenAI-compatible provider finished with tool_calls but supplied no structured tool call",
                );
            }
            match finalize_structured_tool_calls(self, self.auto_tool_id) {
                Ok(tool_events) => {
                    events = tool_events;
                    // Gemini and several compatible gateways use `stop` even
                    // when their delta contains structured tool calls.
                    stop_reason = StopReason::ToolUse;
                }
                Err(error) => return self.poison(error),
            }
        }

        events.push(LlmEvent::Done {
            stop_reason,
            usage: TokenUsage {
                input_tokens: self.input_tokens,
                output_tokens: self.output_tokens,
                reasoning_tokens: self.reasoning_tokens,
                cache_creation_tokens: 0,
                cache_read_tokens: self.cache_read_tokens,
            },
        });
        events
    }

    fn infer_terminal_from_done(&mut self) {
        if self.finish_seen {
            return;
        }
        let has_tools = !self.tool_calls.is_empty();
        self.finish_seen = true;
        self.finish_reason = Some(if has_tools { "tool_calls" } else { "stop" }.to_owned());
        self.pending_done = Some(LlmEvent::Done {
            stop_reason: if has_tools {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            },
            usage: TokenUsage::default(),
        });
    }

    #[cfg(test)]
    fn flush_done(&mut self) -> Option<LlmEvent> {
        self.drain_terminal_events()
            .into_iter()
            .find(|event| matches!(event, LlmEvent::Done { .. }))
    }

    fn get_or_create_tool(&mut self, index: usize) -> &mut ToolCallAccumulator {
        while self.tool_calls.len() <= index {
            self.tool_calls.push(ToolCallAccumulator {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
                extra: None,
                announced: false,
                last_progress_signature: String::new(),
            });
        }
        &mut self.tool_calls[index]
    }
}

#[async_trait]
impl LlmProvider for OpenAIProvider {
    fn describe_request(&self, request: &LlmRequest) -> Option<WireFacts> {
        let messages = Self::build_messages_with_passback(
            &request.messages,
            &request.system,
            &self.compat,
            self.compat.require_reasoning_content(),
            self.reasoning_passback(request, false),
        );
        Some(wire_facts(&messages, &self.compat))
    }

    async fn stream(
        &self,
        request: &LlmRequest,
    ) -> Result<mpsc::Receiver<LlmEvent>, ProviderError> {
        let url = format!("{}{}", self.base_url, self.compat.api_path());
        let client = crate::http_client();

        let mut sanitize_tool_schemas = self.should_sanitize_tool_schemas();
        let mut include_stream_usage = true;
        let mut learned_schema_fallback = false;
        let mut force_effort_none = !request.tools.is_empty()
            && self.requires_effort_none_with_tools(&request.model);
        let mut learned_effort_fallback = false;
        let mut force_reasoning_passback = self.requires_reasoning_passback(&request.model);
        let mut learned_reasoning_passback = false;
        let mut output_cap = request
            .max_tokens
            .and_then(|_| self.learned_output_cap(&request.model));
        let mut negotiated_output_cap: Option<u32> = None;
        let initial_deadline = tokio::time::Instant::now() + crate::INITIAL_REQUEST_DEADLINE;

        // Negotiate the optional OpenAI extensions independently. A gateway can
        // reject stream usage metadata, rich tool schemas, the tools +
        // reasoning_effort combination, an output ceiling above its supported
        // range, or a thinking-mode history that omitted `reasoning_content`.
        // A bounded loop adjusts each incompatible extension once without
        // retrying unrelated 4xx responses.
        let (response, headers, body) = loop {
            let body = self.build_request_body(
                request,
                sanitize_tool_schemas,
                include_stream_usage,
                force_effort_none,
                force_reasoning_passback,
                output_cap,
            );
            let max_tokens_field = self
                .compat
                .max_tokens_field
                .as_deref()
                .unwrap_or("max_tokens");
            tracing::info!(
                target: "nomi_providers",
                model = %request.model,
                max_tokens_field,
                max_tokens = request.max_tokens,
                "Sending OpenAI-compatible SSE request"
            );
            let message_count = body
                .get("messages")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let tool_count = body
                .get("tools")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            tracing::debug!(
                target: "nomi_providers",
                model = %request.model,
                message_count,
                tool_count,
                include_stream_usage,
                sanitize_tool_schemas,
                force_effort_none,
                "outgoing request summary"
            );

            match crate::send_with_deadline(
                initial_deadline,
                self.send_initial_with_key_rotation(&client, &url, &body),
            )
            .await
            {
                Ok((response, headers)) => break (response, headers, body),
                Err(error)
                    if include_stream_usage
                        && error.is_stream_usage_options_incompatible() =>
                {
                    tracing::warn!(
                        target: "nomi_providers",
                        provider = "openai",
                        error = %error,
                        "provider rejected stream usage metadata; retrying without stream_options"
                    );
                    include_stream_usage = false;
                }
                Err(error)
                    if !request.tools.is_empty()
                        && !sanitize_tool_schemas
                        && error.is_tool_schema_incompatible() =>
                {
                    let ProviderError::Api { status, .. } = &error else {
                        unreachable!("schema classifier only accepts API errors");
                    };
                    tracing::warn!(
                        target: "nomi_providers",
                        provider = "openai",
                        status,
                        "provider rejected tool schemas; retrying with Bedrock-compatible schema roots"
                    );
                    sanitize_tool_schemas = true;
                    learned_schema_fallback = true;
                }
                Err(error)
                    if !request.tools.is_empty()
                        && !force_effort_none
                        && error.is_tools_with_reasoning_effort_incompatible() =>
                {
                    tracing::warn!(
                        target: "nomi_providers",
                        provider = "openai",
                        model = %request.model,
                        "provider requires reasoning_effort='none' with function tools; retrying with effort disabled"
                    );
                    force_effort_none = true;
                    learned_effort_fallback = true;
                }
                Err(error)
                    if !force_reasoning_passback
                        && error.is_missing_reasoning_content_passback() =>
                {
                    tracing::warn!(
                        target: "nomi_providers",
                        provider = "openai",
                        model = %request.model,
                        "provider requires reasoning_content on thinking-mode history; retrying with placeholders"
                    );
                    force_reasoning_passback = true;
                    learned_reasoning_passback = true;
                }
                Err(error) if negotiated_output_cap.is_none() && request.max_tokens.is_some() => {
                    let Some(rejected_cap) = error.output_limit_rejection() else {
                        return Err(error);
                    };
                    let requested = request
                        .max_tokens
                        .expect("guarded by request.max_tokens.is_some()");
                    // Compare against the ceiling actually sent, so a learned
                    // cap above a smaller request cannot trigger a retry that
                    // would resend the same body.
                    let sent = output_cap.map_or(requested, |cap| requested.min(cap));
                    if rejected_cap >= sent {
                        return Err(error);
                    }
                    tracing::warn!(
                        target: "nomi_providers",
                        provider = "openai",
                        model = %request.model,
                        sent,
                        negotiated = rejected_cap,
                        "provider rejected an output ceiling above its supported range; retrying with the negotiated limit"
                    );
                    output_cap = Some(rejected_cap);
                    negotiated_output_cap = Some(rejected_cap);
                }
                Err(error) => return Err(error),
            }
        };
        if learned_schema_fallback {
            self.sanitize_tool_schemas.store(true, Ordering::Release);
        }
        if learned_effort_fallback {
            self.remember_effort_none_for_tools(&request.model);
        }
        if learned_reasoning_passback {
            self.remember_reasoning_passback(&request.model);
        }
        if let Some(cap) = negotiated_output_cap {
            self.remember_output_cap(&request.model, cap);
        }

        let (tx, rx) = mpsc::channel(64);
        let auto_tool_id = self.compat.auto_tool_id();
        let isolate_malformed = request.isolate_malformed_tool_calls;
        let client = client.clone();
        let url_clone = url.clone();
        let failure_capture = FailedSseCaptureContext::for_openai_compatible(
            &request.model,
            crate::current_flowy_billing_turn_id(),
        );

        tokio::spawn(async move {
            let outcome = process_sse_stream_with_capture(
                response,
                &tx,
                auto_tool_id,
                isolate_malformed,
                Some(failure_capture.clone()),
            )
            .await;
            crate::retry::finish_stream_with_retry(
                outcome,
                &tx,
                || crate::retry::send_and_check(&client, &url_clone, &headers, &body),
                |resp| {
                    process_sse_stream_with_capture(
                        resp,
                        &tx,
                        auto_tool_id,
                        isolate_malformed,
                        Some(failure_capture.clone()),
                    )
                },
            )
            .await;
        });

        Ok(rx)
    }
}

#[cfg(test)]
async fn process_sse_stream(
    response: reqwest::Response,
    tx: &mpsc::Sender<LlmEvent>,
    auto_tool_id: bool,
) -> StreamOutcome {
    process_sse_stream_with_capture(response, tx, auto_tool_id, false, None).await
}

async fn process_sse_stream_with_capture(
    response: reqwest::Response,
    tx: &mpsc::Sender<LlmEvent>,
    auto_tool_id: bool,
    isolate_malformed: bool,
    failure_capture_context: Option<FailedSseCaptureContext>,
) -> StreamOutcome {
    use futures::StreamExt;

    let mut state = StreamState::new();
    state.isolate_malformed = isolate_malformed;
    let mut failure_capture = failure_capture_context.map(FailedSseCapture::new);
    // Keep raw bytes until a complete SSE line is available. HTTP chunks may
    // split a multi-byte UTF-8 scalar; decoding each chunk independently would
    // inject U+FFFD into Chinese/tool arguments or corrupt otherwise valid JSON.
    let mut buffer = Vec::new();
    let mut stream = response.bytes_stream();
    let mut emitted_content = false;

    // A local engine can withhold the next byte until the whole generation
    // finishes. Stop drops the consumer; this wait must end then, so the
    // response (and its socket) is dropped instead of running to a normal Done.
    loop {
        let next_chunk = tokio::select! {
            biased;
            _ = tx.closed() => return StreamOutcome::Ok,
            next_chunk = stream.next() => next_chunk,
        };
        let Some(chunk) = next_chunk else {
            break;
        };
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                let err = ProviderError::Connection(e.to_string());
                let reason = err.to_string();
                persist_failed_sse_capture(failure_capture.as_ref(), Some(&reason), None);
                return if emitted_content {
                    StreamOutcome::FailedPartial(err)
                } else {
                    StreamOutcome::FailedEmpty(err)
                };
            }
        };
        if let Some(capture) = failure_capture.as_mut() {
            capture.record(&chunk);
        }
        buffer.extend_from_slice(&chunk);

        // Process complete lines
        while let Some(line_end) = buffer.iter().position(|byte| *byte == b'\n') {
            let raw_line = buffer.drain(..=line_end).collect::<Vec<_>>();
            let line_bytes = raw_line.strip_suffix(b"\n").unwrap_or(&raw_line);
            let Ok(line) = std::str::from_utf8(line_bytes) else {
                for event in state.poison(
                    "OpenAI-compatible provider returned invalid UTF-8 in an SSE line",
                ) {
                    let _ = tx.send(event).await;
                }
                persist_failed_sse_capture(
                    failure_capture.as_ref(),
                    state.fatal_reason(),
                    state.malformed_args_excerpt(),
                );
                return StreamOutcome::Ok;
            };
            let line = line.trim();

            if line.is_empty() || line.starts_with(':') {
                continue;
            }

            if let Some(data) = line.strip_prefix("data:").map(str::trim_start) {
                tracing::debug!(target: "nomi_providers", data_len = data.len(), "sse chunk received");
                if data == "[DONE]" {
                    // A few compatible gateways use [DONE] as their only
                    // terminal marker. Infer stop/tool_calls from the already
                    // validated stream shape; malformed/incomplete tool JSON is
                    // still rejected during the atomic drain below.
                    state.infer_terminal_from_done();
                    // Atomically release staged calls and Done now that the
                    // legal usage-only tail has updated token counts.
                    let terminal_events = state.drain_terminal_events();
                    if let Some(reason) = state.diagnostic_reason() {
                        persist_failed_sse_capture(
                            failure_capture.as_ref(),
                            Some(&reason),
                            state.malformed_args_excerpt(),
                        );
                    }
                    for event in terminal_events {
                        if tx.send(event).await.is_err() {
                            return StreamOutcome::Ok;
                        }
                    }
                    return StreamOutcome::Ok;
                }

                let events = parse_sse_chunk(data, &mut state, auto_tool_id);
                for event in events {
                    if matches!(
                        event,
                        LlmEvent::TextDelta(_)
                            | LlmEvent::ThinkingDelta(_)
                            | LlmEvent::ToolUseDelta { .. }
                            | LlmEvent::ToolUse { .. }
                            | LlmEvent::ToolUseMalformed { .. }
                    ) {
                        emitted_content = true;
                    }
                    if tx.send(event).await.is_err() {
                        return StreamOutcome::Ok;
                    }
                }
                if state.fatal_error() {
                    // The parser already emitted the one actionable Error.
                    // Stop consuming immediately so a later valid-looking
                    // finish chunk or [DONE] cannot commit this turn.
                    persist_failed_sse_capture(
                    failure_capture.as_ref(),
                    state.fatal_reason(),
                    state.malformed_args_excerpt(),
                );
                    return StreamOutcome::Ok;
                }
            }
        }
    }

    // EOF may terminate a final SSE line without a newline. Parse that line
    // before deciding whether the stream is clean; otherwise an invalid or
    // truncated tail after finish_reason could be silently ignored while its
    // already-staged tool calls were committed.
    let trailing = match std::str::from_utf8(&buffer) {
        Ok(trailing) => trailing.trim(),
        Err(_) => {
            for event in state.poison(
                "OpenAI-compatible stream ended with incomplete UTF-8 in its trailing SSE line",
            ) {
                let _ = tx.send(event).await;
            }
            persist_failed_sse_capture(
                failure_capture.as_ref(),
                state.fatal_reason(),
                state.malformed_args_excerpt(),
            );
            return StreamOutcome::Ok;
        }
    };
    if !trailing.is_empty() && !trailing.starts_with(':') {
        let Some(data) = trailing.strip_prefix("data:").map(str::trim_start) else {
            for event in state.poison(
                "OpenAI-compatible stream ended with an invalid trailing SSE line",
            ) {
                let _ = tx.send(event).await;
            }
            persist_failed_sse_capture(
                failure_capture.as_ref(),
                state.fatal_reason(),
                state.malformed_args_excerpt(),
            );
            return StreamOutcome::Ok;
        };
        if data == "[DONE]" {
            state.infer_terminal_from_done();
            let terminal_events = state.drain_terminal_events();
            if let Some(reason) = state.diagnostic_reason() {
                persist_failed_sse_capture(
                    failure_capture.as_ref(),
                    Some(&reason),
                    state.malformed_args_excerpt(),
                );
            }
            for event in terminal_events {
                if tx.send(event).await.is_err() {
                    return StreamOutcome::Ok;
                }
            }
            return StreamOutcome::Ok;
        }

        for event in parse_sse_chunk(data, &mut state, auto_tool_id) {
            if matches!(
                event,
                LlmEvent::TextDelta(_)
                    | LlmEvent::ThinkingDelta(_)
                    | LlmEvent::ToolUseDelta { .. }
                    | LlmEvent::ToolUse { .. }
                    | LlmEvent::ToolUseMalformed { .. }
            ) {
                emitted_content = true;
            }
            if tx.send(event).await.is_err() {
                return StreamOutcome::Ok;
            }
        }
        if state.fatal_error() {
            persist_failed_sse_capture(
                failure_capture.as_ref(),
                state.fatal_reason(),
                state.malformed_args_excerpt(),
            );
            return StreamOutcome::Ok;
        }
    }

    // Some OpenAI-compatible servers close cleanly after finish_reason without
    // an explicit `[DONE]`. reqwest reports transport truncation as an error;
    // reaching this branch means the framed body ended normally, so complete
    // tool calls can be validated and committed just like a `[DONE]` stream.
    if state.finish_seen {
        let terminal_events = state.drain_terminal_events();
        if let Some(reason) = state.diagnostic_reason() {
            persist_failed_sse_capture(
                failure_capture.as_ref(),
                Some(&reason),
                state.malformed_args_excerpt(),
            );
        }
        for event in terminal_events {
            if tx.send(event).await.is_err() {
                return StreamOutcome::Ok;
            }
        }
        StreamOutcome::Ok
    } else {
        let error = ProviderError::Connection(
            "OpenAI-compatible stream ended before finish_reason".to_string(),
        );
        let reason = error.to_string();
        persist_failed_sse_capture(failure_capture.as_ref(), Some(&reason), None);
        if emitted_content {
            StreamOutcome::FailedPartial(error)
        } else {
            StreamOutcome::FailedEmpty(error)
        }
    }
}

fn persist_failed_sse_capture(
    capture: Option<&FailedSseCapture>,
    reason: Option<&str>,
    malformed_args_excerpt: Option<&MalformedArgsExcerpt>,
) {
    let Some(capture) = capture else {
        return;
    };
    let reason = reason.unwrap_or("OpenAI-compatible stream failed without a diagnostic reason");
    match capture.persist(reason, malformed_args_excerpt) {
        Ok(path) => tracing::warn!(
            target: "nomi_providers",
            path = %path.display(),
            captured_bytes = std::fs::metadata(&path).map(|metadata| metadata.len()).unwrap_or_default(),
            "persisted failed OpenAI-compatible SSE diagnostic"
        ),
        Err(error) => tracing::warn!(
            target: "nomi_providers",
            error = %error,
            "failed to persist OpenAI-compatible SSE diagnostic"
        ),
    }
}

const TOOL_PROGRESS_PREVIEW_FIELDS: &[&str] = &[
    "file_path",
    "filePath",
    "path",
    "file_name",
    "fileName",
    "relative_path",
    "relativePath",
    "dir",
    "glob",
    "command",
    "cmd",
    "script",
    "pattern",
    "query",
    "url",
    "skill",
];

fn tool_argument_value_progress_preview(input: &Value) -> Option<Value> {
    let Value::Object(map) = input else {
        return None;
    };

    let mut preview = serde_json::Map::new();
    for key in TOOL_PROGRESS_PREVIEW_FIELDS {
        if let Some(value) = map.get(*key)
            && is_small_preview_value(value)
        {
            preview.insert((*key).to_string(), value.clone());
        }
    }

    if preview.is_empty() {
        None
    } else {
        Some(Value::Object(preview))
    }
}

fn tool_argument_progress_preview(arguments: &str) -> Option<Value> {
    let mut preview = serde_json::Map::new();

    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(arguments) {
        return tool_argument_value_progress_preview(&Value::Object(map));
    } else {
        for key in TOOL_PROGRESS_PREVIEW_FIELDS {
            if let Some(value) = extract_json_string_field(arguments, key) {
                preview.insert((*key).to_string(), Value::String(value));
            }
        }
    }

    if preview.is_empty() {
        None
    } else {
        Some(Value::Object(preview))
    }
}

fn is_small_preview_value(value: &Value) -> bool {
    match value {
        Value::String(s) => s.len() <= 2_000,
        Value::Number(_) | Value::Bool(_) => true,
        _ => false,
    }
}

fn extract_json_string_field(arguments: &str, key: &str) -> Option<String> {
    let quoted_key = format!("\"{key}\"");
    let mut search_from = 0usize;

    while let Some(relative_pos) = arguments[search_from..].find(&quoted_key) {
        let mut cursor = search_from + relative_pos + quoted_key.len();
        cursor = skip_json_whitespace(arguments, cursor);
        if arguments[cursor..].chars().next()? != ':' {
            search_from = cursor;
            continue;
        }
        cursor += ':'.len_utf8();
        cursor = skip_json_whitespace(arguments, cursor);
        if arguments[cursor..].chars().next()? != '"' {
            search_from = cursor;
            continue;
        }
        cursor += '"'.len_utf8();

        let mut escaped = false;
        for (offset, ch) in arguments[cursor..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                let end = cursor + offset;
                let raw = &arguments[cursor..end];
                let quoted = format!("\"{raw}\"");
                return serde_json::from_str::<String>(&quoted)
                    .ok()
                    .or_else(|| Some(raw.to_string()));
            }
        }

        return None;
    }

    None
}

/// Atomically finalize structured OpenAI tool calls.
///
/// If any call has malformed arguments, return an error and emit none of the
/// calls, so malformed JSON can never become an executable `{}` payload.
///
/// With `state.isolate_malformed` the offending call is instead emitted as the
/// non-executable `ToolUseMalformed` in its original position; the consumer
/// settles it as an error result and its error-cascade policy decides whether
/// later siblings may still run.
fn finalize_structured_tool_calls(
    state: &mut StreamState,
    auto_tool_id: bool,
) -> Result<Vec<LlmEvent>, String> {
    let calls = std::mem::take(&mut state.tool_calls);
    let mut events = Vec::with_capacity(calls.len());

    for tc in calls {
        let id = if tc.id.is_empty() && auto_tool_id {
            generate_call_id()
        } else {
            tc.id
        };
        let input = match crate::parse_tool_call_arguments_with_diagnostic(
            "OpenAI-compatible provider",
            &tc.name,
            &id,
            &tc.arguments,
        ) {
            Ok(input) => input,
            Err(error) => {
                if state.malformed_args_excerpt.is_none() && error.malformed_excerpt.is_some() {
                    state.malformed_args_excerpt = error.malformed_excerpt;
                }
                if state.isolate_malformed
                    && crate::is_malformed_tool_arguments_text(&error.message)
                {
                    state.isolated_reasons.push(error.message.clone());
                    events.push(LlmEvent::ToolUseMalformed {
                        id,
                        name: tc.name,
                        error: format!(
                            "{}. Received arguments (first {MALFORMED_ARGUMENT_EXCERPT_CHARS} chars): {}",
                            error.message,
                            tc.arguments
                                .chars()
                                .take(MALFORMED_ARGUMENT_EXCERPT_CHARS)
                                .collect::<String>()
                        ),
                        extra: tc.extra,
                    });
                    continue;
                }
                return Err(error.message);
            }
        };
        events.push(LlmEvent::ToolUse {
            id,
            name: tc.name,
            input,
            extra: tc.extra,
        });
    }

    Ok(events)
}

/// Drain the accumulators of a response the provider truncated at its output
/// ceiling into non-executable `ToolUseTruncated` facts.
///
/// This is the one place a truncated call's identity survives. It is reached
/// only from the MaxTokens branch of [`StreamState::drain_terminal_events`], so
/// none of these can ever become an executable `LlmEvent::ToolUse`: the sole
/// caller of `finalize_structured_tool_calls` lives in a sibling branch that a
/// MaxTokens terminal never takes.
///
/// Filtered on the name only, never the id: gateways that run with
/// `auto_tool_id` do not send ids at all, and dropping their truncated calls
/// would blind the resumable round on exactly the provider family that needs
/// it. A nameless accumulator is unidentifiable and carries no usable fact.
fn drain_truncated_tool_calls(state: &mut StreamState) -> Vec<LlmEvent> {
    state
        .tool_calls
        .drain(..)
        .filter(|acc| !acc.name.trim().is_empty())
        .map(|acc| LlmEvent::ToolUseTruncated {
            id: acc.id,
            name: acc.name,
            argument_bytes: acc.arguments.len(),
        })
        .collect()
}

fn skip_json_whitespace(input: &str, mut index: usize) -> usize {
    while let Some(ch) = input[index..].chars().next() {
        if !ch.is_whitespace() {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

fn maybe_tool_progress_event(
    acc: &mut ToolCallAccumulator,
    auto_tool_id: bool,
) -> Option<LlmEvent> {
    if acc.name.trim().is_empty() {
        return None;
    }

    if acc.id.trim().is_empty() {
        if auto_tool_id {
            acc.id = generate_call_id();
        } else {
            return None;
        }
    }

    let input = tool_argument_progress_preview(&acc.arguments);
    let signature = input
        .as_ref()
        .and_then(|value| serde_json::to_string(value).ok())
        .unwrap_or_default();

    if !acc.announced || (!signature.is_empty() && signature != acc.last_progress_signature) {
        acc.announced = true;
        acc.last_progress_signature = signature;
        Some(LlmEvent::ToolUseDelta {
            id: acc.id.clone(),
            name: acc.name.clone(),
            input,
        })
    } else {
        None
    }
}

/// Extract one reasoning delta from the OpenAI-compatible variants used by
/// different gateways. Prefer the scalar fields to avoid duplicating output
/// when a provider includes both a normalized field and `reasoning_details`.
fn extract_reasoning_delta(delta: &Value) -> Option<String> {
    for field in ["reasoning_content", "reasoning"] {
        if let Some(text) = delta[field].as_str().filter(|text| !text.is_empty()) {
            return Some(text.to_string());
        }
    }

    let mut reasoning = String::new();
    for detail in delta["reasoning_details"].as_array()? {
        let text = detail["text"]
            .as_str()
            .filter(|text| !text.is_empty())
            .or_else(|| {
                detail["content"]
                    .as_str()
                    .filter(|content| !content.is_empty())
            });
        if let Some(text) = text {
            reasoning.push_str(text);
        }
    }

    (!reasoning.is_empty()).then_some(reasoning)
}

fn optional_usage_u64(
    usage: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, String> {
    match usage.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .or_else(|| value.as_str().and_then(|raw| raw.trim().parse().ok()))
            .map(Some)
            .ok_or_else(|| {
                format!(
                    "OpenAI-compatible provider returned non-integer usage field '{field}'"
                )
            }),
    }
}

fn update_stream_usage(json: &Value, state: &mut StreamState) -> Result<(), String> {
    // OpenCode/OpenRouter-style gateways can report their final accounting in a
    // private `normalizedUsage` frame instead of OpenAI's `usage` object.
    if json.get("usage").is_none_or(Value::is_null)
        && let Some(Value::Object(usage)) = json.get("normalizedUsage")
    {
        let input =
            optional_usage_u64(usage, "inputTokens")?.unwrap_or(state.input_tokens);
        state.output_tokens = optional_usage_u64(usage, "outputTokens")?
            .unwrap_or(state.output_tokens);
        let cache_read = optional_usage_u64(usage, "cacheReadTokens")?
            .unwrap_or(state.cache_read_tokens);
        state.input_tokens = input.checked_add(cache_read).ok_or_else(|| {
            "OpenAI-compatible provider returned overflowing normalized input usage".to_string()
        })?;
        state.cache_read_tokens = cache_read;
        return Ok(());
    }

    let usage = match json.get("usage") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Object(usage)) => usage,
        Some(_) => {
            return Err(
                "OpenAI-compatible provider returned a non-object usage payload".to_string(),
            );
        }
    };

    let base_prompt = optional_usage_u64(usage, "prompt_tokens")?.unwrap_or(state.input_tokens);
    // Some gateways (DeepSeek/Flowy Cloud) report the miss side explicitly.
    // It is authoritative, so prefer it for the non-cached input; `hit + miss`
    // then equals the true prompt size.
    let prompt_cache_miss = optional_usage_u64(usage, "prompt_cache_miss_tokens")?;
    let cache_hit = optional_usage_u64(usage, "prompt_cache_hit_tokens")?.unwrap_or(0);
    // DeepSeek reports `prompt_tokens` as the full input (hit + miss) and
    // `prompt_cache_hit_tokens` as a breakdown. Adding them double-counts
    // cache hits. Only add when hit is larger than prompt_tokens (the
    // miss-only gateway shape without an explicit miss field), and never when
    // `prompt_cache_miss_tokens` already gives us the split.
    state.input_tokens = match prompt_cache_miss {
        // An explicit miss side is authoritative: the true prompt is hit + miss
        // whatever shape `prompt_tokens` took (full input or miss-only).
        Some(miss) => miss.checked_add(cache_hit).ok_or_else(|| {
            "OpenAI-compatible provider returned overflowing prompt token usage".to_string()
        })?,
        None if cache_hit > base_prompt => base_prompt.checked_add(cache_hit).ok_or_else(|| {
            "OpenAI-compatible provider returned overflowing prompt token usage".to_string()
        })?,
        None => base_prompt,
    };
    state.output_tokens =
        optional_usage_u64(usage, "completion_tokens")?.unwrap_or(state.output_tokens);

    state.reasoning_tokens = match usage.get("completion_tokens_details") {
        None | Some(Value::Null) => state.reasoning_tokens,
        Some(Value::Object(details)) => optional_usage_u64(details, "reasoning_tokens")?
            .unwrap_or(state.reasoning_tokens),
        Some(_) => {
            return Err(
                "OpenAI-compatible provider returned non-object completion_tokens_details"
                    .to_string(),
            );
        }
    };

    let detail_cached = match usage.get("prompt_tokens_details") {
        None | Some(Value::Null) => 0,
        Some(Value::Object(details)) => {
            optional_usage_u64(details, "cached_tokens")?.unwrap_or(0)
        }
        Some(_) => {
            return Err(
                "OpenAI-compatible provider returned non-object prompt_tokens_details"
                    .to_string(),
            );
        }
    };
    let cached = if cache_hit > 0 {
        cache_hit
    } else {
        detail_cached
    };
    if cached > 0 {
        state.cache_read_tokens = cached;
    }

    Ok(())
}

fn is_accounting_metadata(json: &Value) -> bool {
    json.get("usage").is_some_and(Value::is_object)
        || json.get("normalizedUsage").is_some_and(Value::is_object)
        || json.get("cost").is_some()
        || json.get("x-opencode-type").and_then(Value::as_str) == Some("inference-cost")
}

fn provider_error_detail(error: &Value) -> String {
    error
        .as_str()
        .or_else(|| error.get("message").and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string())
}

fn normalize_finish_reason(reason: &str) -> Result<&'static str, String> {
    if reason.eq_ignore_ascii_case("stop")
        || reason.eq_ignore_ascii_case("end_turn")
    {
        Ok("stop")
    } else if reason.eq_ignore_ascii_case("content_filter")
        || reason.eq_ignore_ascii_case("refusal")
    {
        Ok("refusal")
    } else if reason.eq_ignore_ascii_case("tool_calls")
        || reason.eq_ignore_ascii_case("function_call")
    {
        Ok("tool_calls")
    } else if reason.eq_ignore_ascii_case("length")
        || reason.eq_ignore_ascii_case("max_tokens")
    {
        Ok("length")
    } else {
        Err(format!(
            "OpenAI-compatible provider returned unsupported finish_reason '{reason}'"
        ))
    }
}

fn parse_sse_chunk(data: &str, state: &mut StreamState, auto_tool_id: bool) -> Vec<LlmEvent> {
    if state.fatal_error {
        return Vec::new();
    }

    state.auto_tool_id = auto_tool_id;
    let mut events = Vec::new();

    let json: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(error) => {
            return state.poison(format!(
                "OpenAI-compatible provider returned malformed SSE JSON: {error}"
            ));
        }
    };

    if !json.is_object() {
        return state.poison(
            "OpenAI-compatible provider returned a non-object SSE payload",
        );
    }

    if let Some(error) = json.get("error").filter(|error| !error.is_null()) {
        return state.poison(format!(
            "OpenAI-compatible provider returned an error: {}",
            provider_error_detail(error)
        ));
    }

    if let Err(error) = update_stream_usage(&json, state) {
        return state.poison(error);
    }

    let Some(choices) = json.get("choices").and_then(Value::as_array) else {
        if is_accounting_metadata(&json) {
            return events;
        }
        return state.poison(
            "OpenAI-compatible provider returned an SSE payload without a choices array",
        );
    };
    // Usage/accounting frames have no completion choice. Some gateways send
    // them before the terminal choice, some after it, and some omit usage while
    // retaining `choices: []`; all are semantically inert.
    if choices.is_empty() {
        if state.finish_seen || is_accounting_metadata(&json) {
            return events;
        }
        return state.poison(
            "OpenAI-compatible provider returned an empty choices array before completion",
        );
    }
    if choices.len() != 1 {
        return state.poison(format!(
            "OpenAI-compatible provider returned {} choices in a streamed response; expected exactly one",
            choices.len()
        ));
    }
    let Some(choice) = choices[0].as_object() else {
        return state.poison(
            "OpenAI-compatible provider returned a non-object streamed choice",
        );
    };
    let Some(delta_value) = choice.get("delta").or_else(|| choice.get("message")) else {
        return state.poison(
            "OpenAI-compatible provider returned a streamed choice without an object delta",
        );
    };
    let Some(delta) = delta_value.as_object() else {
        return state.poison(
            "OpenAI-compatible provider returned a streamed choice without an object delta",
        );
    };
    let finish_reason = match choice.get("finish_reason") {
        None | Some(Value::Null) => None,
        Some(Value::String(reason)) => match normalize_finish_reason(reason) {
            Ok(reason) => Some(reason),
            Err(error) => return state.poison(error),
        },
        Some(_) => {
            return state.poison(
                "OpenAI-compatible provider returned a non-string finish_reason",
            );
        }
    };
    let post_finish = state.finish_seen;
    if post_finish
        && let Some(reason) = finish_reason
        && state.finish_reason.as_deref() != Some(reason)
    {
        return state.poison(format!(
            "OpenAI-compatible provider changed finish_reason from '{}' to '{reason}'",
            state.finish_reason.as_deref().unwrap_or("<missing>")
        ));
    }

    for field in ["role", "content", "reasoning_content", "reasoning"] {
        if let Some(value) = delta.get(field)
            && !value.is_null()
            && !value.is_string()
        {
            return state.poison(format!(
                "OpenAI-compatible provider returned non-string delta field '{field}'"
            ));
        }
    }
    if let Some(details) = delta.get("reasoning_details")
        && !details.is_null()
    {
        let Some(details) = details.as_array() else {
            return state.poison(
                "OpenAI-compatible provider returned non-array reasoning_details",
            );
        };
        for detail in details {
            let Some(detail) = detail.as_object() else {
                return state.poison(
                    "OpenAI-compatible provider returned a non-object reasoning detail",
                );
            };
            for field in ["text", "content"] {
                if let Some(value) = detail.get(field)
                    && !value.is_null()
                    && !value.is_string()
                {
                    return state.poison(format!(
                        "OpenAI-compatible provider returned non-string reasoning detail field '{field}'"
                    ));
                }
            }
        }
    }

    if post_finish {
        let has_late_text = ["content", "reasoning_content", "reasoning"]
            .iter()
            .any(|field| {
                delta
                    .get(*field)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.is_empty())
            })
            || delta
                .get("reasoning_details")
                .and_then(Value::as_array)
                .is_some_and(|details| {
                    details.iter().any(|detail| {
                        ["text", "content"].iter().any(|field| {
                            detail
                                .get(*field)
                                .and_then(Value::as_str)
                                .is_some_and(|value| !value.is_empty())
                        })
                    })
                });
        if has_late_text {
            return state.poison(
                "OpenAI-compatible provider emitted content after finish_reason",
            );
        }
        // A late tool fragment after a `length` finish is NOT poisoned. Gateways
        // that defer their final tool fragment past their first finish_reason
        // (see the deferral note below) would otherwise turn every truncated
        // tool call into a hard stream error instead of a resumable MaxTokens
        // terminal. The fragment appends into the same index-keyed accumulator
        // the earlier chunks built, so `argument_bytes` reports the real final
        // count; and the accumulators remain structurally non-executable,
        // because the only path from `tool_calls` to `LlmEvent::ToolUse` is
        // `finalize_structured_tool_calls`, which a MaxTokens terminal never
        // reaches (`drain_terminal_events` takes the truncation branch first).
    }

    // Reasoning content (OpenAI reasoning models)
    if let Some(reasoning) = extract_reasoning_delta(delta_value) {
        events.push(LlmEvent::ThinkingDelta(reasoning));
    }

    // Text content
    if let Some(content) = delta.get("content").and_then(Value::as_str)
        && !content.is_empty()
    {
        events.push(LlmEvent::TextDelta(content.to_string()));
    }

    // Tool calls
    let tool_calls: Option<Vec<&Value>> = match delta.get("tool_calls") {
        None | Some(Value::Null) => match delta.get("function_call") {
            None | Some(Value::Null) => None,
            Some(Value::Object(_)) => Some(vec![&delta["function_call"]]),
            Some(_) => {
                return state.poison(
                    "OpenAI-compatible provider returned non-object delta.function_call",
                );
            }
        },
        Some(Value::Array(tool_calls)) => Some(tool_calls.iter().collect()),
        Some(_) => {
            return state.poison(
                "OpenAI-compatible provider returned non-array delta.tool_calls",
            );
        }
    };
    if let Some(tool_calls) = tool_calls {
        for (position, tc) in tool_calls.into_iter().enumerate() {
            let Some(tc) = tc.as_object() else {
                return state.poison(
                    "OpenAI-compatible provider returned a non-object tool_calls item",
                );
            };
            let raw_index = match tc.get("index") {
                None | Some(Value::Null) => position as u64,
                Some(index) => match index.as_u64() {
                    Some(index) => index,
                    None => {
                        return state.poison(
                            "OpenAI-compatible provider returned a tool_calls item with an invalid index",
                        );
                    }
                },
            };
            if raw_index >= MAX_STRUCTURED_TOOL_CALLS_PER_TURN as u64 {
                return state.poison(format!(
                    "OpenAI-compatible provider returned tool-call index {raw_index}; maximum supported index is {}",
                    MAX_STRUCTURED_TOOL_CALLS_PER_TURN - 1
                ));
            }
            let index = raw_index as usize;
            if let Some(kind) = tc.get("type") {
                let compatible = kind.is_null()
                    || kind.as_str() == Some("")
                    || kind.as_str() == Some("function");
                if !compatible {
                    return state.poison(
                        "OpenAI-compatible provider returned a tool_calls item with a non-function type",
                    );
                }
            }
            let id = match tc.get("id") {
                None | Some(Value::Null) => None,
                Some(Value::String(id)) if id.trim().is_empty() => None,
                Some(Value::String(id)) => Some(id.clone()),
                Some(Value::Number(id)) => Some(id.to_string()),
                Some(_) => {
                    return state.poison(
                        "OpenAI-compatible provider returned an unsupported tool call id type",
                    );
                }
            };
            let function = match tc.get("function") {
                None | Some(Value::Null) => {
                    // Legacy `delta.function_call` and a few compatible
                    // gateways put name/arguments directly on the call item.
                    (tc.contains_key("name") || tc.contains_key("arguments")).then_some(tc)
                }
                Some(Value::Object(function)) => Some(function),
                Some(_) => {
                    return state.poison(
                        "OpenAI-compatible provider returned a tool_calls item with a non-object function",
                    );
                }
            };
            let name = match function.and_then(|function| function.get("name")) {
                None | Some(Value::Null) => None,
                Some(Value::String(name)) if name.trim().is_empty() => None,
                Some(Value::String(name)) => Some(name.trim().to_owned()),
                Some(_) => {
                    return state.poison(
                        "OpenAI-compatible provider returned an empty or non-string function name",
                    );
                }
            };
            let arguments = match function.and_then(|function| function.get("arguments")) {
                None | Some(Value::Null) => None,
                Some(Value::String(arguments)) => Some(arguments.clone()),
                // Several gateways deserialize the arguments string before
                // forwarding it. Re-serialize it and let the same final object
                // validator enforce the executable contract.
                Some(arguments) => Some(arguments.to_string()),
            };

            if let Some(existing) = state.tool_calls.get(index) {
                if let Some(id) = id.as_deref()
                    && !existing.id.is_empty()
                    && existing.id != id
                {
                    return state.poison(format!(
                        "OpenAI-compatible provider changed the id for tool-call index {index}"
                    ));
                }
                if let Some(name) = name.as_deref()
                    && !existing.name.is_empty()
                    && existing.name != name
                {
                    return state.poison(format!(
                        "OpenAI-compatible provider changed the function name for tool-call index {index}"
                    ));
                }
            }

            // Captured before the mutable accumulator borrow below.
            let truncated_terminal = state.finish_reason.as_deref() == Some("length");
            let acc = state.get_or_create_tool(index);

            if let Some(id) = id {
                acc.id = id;
            }
            if let Some(name) = name {
                acc.name = name;
            }
            if let Some(arguments) = arguments {
                // A gateway that repeats its terminal frame re-sends the same
                // argument string. Suppressing that echo keeps the accumulator
                // (and therefore a truncation's reported byte count) equal to
                // what was actually streamed once.
                //
                // The `is_ok` parse check identifies a COMPLETE argument string,
                // which is why a truncated one needs its own clause: a
                // `length`-truncated string never parses, so without this the
                // echo would append and report exactly double the real count.
                let duplicate_terminal_echo = post_finish
                    && finish_reason.is_some()
                    && acc.arguments == arguments
                    && (truncated_terminal
                        || serde_json::from_str::<Value>(&acc.arguments).is_ok());
                if !duplicate_terminal_echo {
                    acc.arguments.push_str(&arguments);
                }
            }
            if let Some(extra) = tc.get("extra_content").filter(|v| !v.is_null()) {
                acc.extra = Some(extra.clone());
            }
            if let Some(event) = maybe_tool_progress_event(acc, auto_tool_id) {
                events.push(event);
            }
        }
    }

    // Defer final validation and structured calls until [DONE] (or a clean
    // framed EOF). This leaves room for compatible gateways that attach usage
    // to a duplicate terminal frame or deliver the final tool fragment after
    // their first finish_reason, while keeping execution atomic.
    if let Some(finish_reason) = finish_reason
        && !post_finish
    {
        state.finish_seen = true;
        state.finish_reason = Some(finish_reason.to_owned());
        match finish_reason {
            "tool_calls" => {
                state.pending_done = Some(LlmEvent::Done {
                    stop_reason: StopReason::ToolUse,
                    usage: TokenUsage::default(),
                });
            }
            "stop" => {
                state.pending_done = Some(LlmEvent::Done {
                    stop_reason: StopReason::EndTurn,
                    usage: TokenUsage::default(),
                });
            }
            "length" => {
                // A length-truncated argument stream is never safe to execute,
                // even if the accumulated JSON happens to parse. Report the
                // actual terminal condition, but KEEP the accumulators: their
                // identity is drained into non-executable `ToolUseTruncated`
                // events at the single terminal point
                // (`drain_terminal_events`), so a resumable round can tell the
                // next attempt which call was cut off and how far it got.
                //
                // Retention cannot leak an executable call. The only function
                // that turns an accumulator into `LlmEvent::ToolUse` is
                // `finalize_structured_tool_calls`, whose sole caller sits in
                // the `else if` branch that a MaxTokens terminal never reaches;
                // `infer_terminal_from_done` returns early because
                // `finish_seen` is set immediately below; and `poison` clears
                // the accumulators outright.
                state.pending_done = Some(LlmEvent::Done {
                    stop_reason: StopReason::MaxTokens,
                    usage: TokenUsage::default(),
                });
            }
            "refusal" => {
                state.tool_calls.clear();
                state.pending_done = Some(LlmEvent::Done {
                    stop_reason: StopReason::Refusal,
                    usage: TokenUsage::default(),
                });
            }
            _ => unreachable!("finish reasons are normalized above"),
        }
    }

    events
}

#[cfg(test)]
mod tests {
    use super::{
        extract_reasoning_delta, parse_sse_chunk, process_sse_stream_with_capture, StreamOutcome,
        StreamState,
    };
    use crate::failed_sse_capture::FailedSseCaptureContext;
    use nomi_types::llm::{LlmEvent, ThinkingConfig};
    use nomi_types::message::StopReason;
    use serde_json::json;

    #[test]
    fn extracts_reasoning_content_delta() {
        let delta = json!({"reasoning_content": "thinking"});
        assert_eq!(extract_reasoning_delta(&delta).as_deref(), Some("thinking"));
    }

    #[test]
    fn extracts_reasoning_delta() {
        let delta = json!({"reasoning": "thinking"});
        assert_eq!(extract_reasoning_delta(&delta).as_deref(), Some("thinking"));
    }

    #[test]
    fn extracts_reasoning_details_text_and_content() {
        let delta = json!({
            "reasoning_details": [
                {"type": "reasoning.text", "text": "first "},
                {"type": "reasoning.text", "content": "second"},
                {"text": "", "content": " third"}
            ]
        });
        assert_eq!(
            extract_reasoning_delta(&delta).as_deref(),
            Some("first second third")
        );
    }

    #[test]
    fn scalar_reasoning_field_takes_precedence_over_details() {
        let delta = json!({
            "reasoning_content": "once",
            "reasoning": "duplicate",
            "reasoning_details": [{"text": "duplicate"}]
        });
        assert_eq!(extract_reasoning_delta(&delta).as_deref(), Some("once"));
    }

    #[test]
    fn reasoning_variants_emit_thinking_deltas() {
        for chunk in [
            r#"{"choices":[{"delta":{"reasoning_content":"from content"},"finish_reason":null,"index":0}]}"#,
            r#"{"choices":[{"delta":{"reasoning":"from reasoning"},"finish_reason":null,"index":0}]}"#,
            r#"{"choices":[{"delta":{"reasoning_details":[{"text":"from "},{"content":"details"}]},"finish_reason":null,"index":0}]}"#,
        ] {
            let mut state = StreamState::new();
            let events = parse_sse_chunk(chunk, &mut state, false);
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, LlmEvent::ThinkingDelta(text) if !text.is_empty())),
                "expected ThinkingDelta for chunk: {chunk}"
            );
        }
    }

    #[test]
    fn literal_tool_call_markup_is_exact_text_and_never_a_tool() {
        for literal in [
            r#"<tool_call>{"name":"counted_tool","arguments":{}}</tool_call>"#,
            r#"<tool_call>not json</tool_call>"#,
            r#"<tool_call>{"name":"counted_tool""#,
        ] {
            let mut state = StreamState::new();
            let chunk = json!({
                "choices": [{
                    "delta": { "content": literal },
                    "finish_reason": "stop",
                    "index": 0
                }]
            })
            .to_string();

            let events = parse_sse_chunk(&chunk, &mut state, true);
            let text = events
                .iter()
                .filter_map(|event| match event {
                    LlmEvent::TextDelta(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>();

            assert_eq!(text, literal);
            assert!(events.iter().all(|event| !matches!(
                event,
                LlmEvent::ToolUse { .. } | LlmEvent::ToolUseDelta { .. } | LlmEvent::Error(_)
            )));
            assert!(matches!(
                state.drain_terminal_events().as_slice(),
                [LlmEvent::Done {
                    stop_reason: StopReason::EndTurn,
                    ..
                }]
            ));
        }
    }

    #[test]
    fn split_literal_tool_tags_round_trip_exactly_without_progress() {
        let literal =
            r#"prefix <tool_call>{"name":"counted_tool","arguments":{}}</tool_call> suffix"#;
        for split in [1, 8, 15, 27, 48, literal.len() - 3] {
            let mut state = StreamState::new();
            let first = json!({
                "choices": [{
                    "delta": { "content": &literal[..split] },
                    "finish_reason": null,
                    "index": 0
                }]
            })
            .to_string();
            let second = json!({
                "choices": [{
                    "delta": { "content": &literal[split..] },
                    "finish_reason": "stop",
                    "index": 0
                }]
            })
            .to_string();

            let mut events = parse_sse_chunk(&first, &mut state, true);
            events.extend(parse_sse_chunk(&second, &mut state, true));
            let text = events
                .iter()
                .filter_map(|event| match event {
                    LlmEvent::TextDelta(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>();

            assert_eq!(text, literal, "split at byte {split}");
            assert!(events.iter().all(|event| !matches!(
                event,
                LlmEvent::ToolUse { .. } | LlmEvent::ToolUseDelta { .. } | LlmEvent::Error(_)
            )));
        }
    }

    #[test]
    fn reasoning_tool_markup_is_exact_thinking_and_never_a_tool() {
        let literal = r#"<tool_call>{"name":"counted_tool","arguments":{}}</tool_call>"#;
        let mut state = StreamState::new();
        let chunk = json!({
            "choices": [{
                "delta": { "reasoning_content": literal },
                "finish_reason": "stop",
                "index": 0
            }]
        })
        .to_string();

        let events = parse_sse_chunk(&chunk, &mut state, true);
        assert!(matches!(
            events.as_slice(),
            [LlmEvent::ThinkingDelta(text)] if text == literal
        ));
        assert!(matches!(
            state.drain_terminal_events().as_slice(),
            [LlmEvent::Done {
                stop_reason: StopReason::EndTurn,
                ..
            }]
        ));
    }

    #[test]
    fn tool_calls_finish_without_structured_delta_is_an_error() {
        let mut state = StreamState::new();
        let chunk = json!({
            "choices": [{
                "delta": {
                    "content": r#"<tool_call>{"name":"counted_tool","arguments":{}}</tool_call>"#
                },
                "finish_reason": "tool_calls",
                "index": 0
            }]
        })
        .to_string();

        let events = parse_sse_chunk(&chunk, &mut state, true);
        assert!(events
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. } | LlmEvent::Error(_))));
        let terminal = state.drain_terminal_events();
        assert!(terminal.iter().any(
            |event| matches!(event, LlmEvent::Error(message) if message.contains("no structured tool call"))
        ));
    }

    #[test]
    fn sparse_tool_call_index_is_rejected_before_vector_growth() {
        let mut state = StreamState::new();
        let chunk = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": u64::MAX,
                        "id": "call_sparse",
                        "function": {"name": "Read", "arguments": "{}"}
                    }]
                },
                "finish_reason": "tool_calls",
                "index": 0
            }]
        })
        .to_string();

        let events = parse_sse_chunk(&chunk, &mut state, false);

        assert!(matches!(
            events.as_slice(),
            [LlmEvent::Error(message)] if message.contains("tool-call index")
        ));
        assert!(state.fatal_error());
        assert!(state.tool_calls.is_empty());
        assert!(state.drain_terminal_events().is_empty());
    }

    #[test]
    fn invalid_tool_call_index_is_rejected() {
        for item in [
            json!({
                "index": "0",
                "id": "call_string_index",
                "function": {"name": "Read", "arguments": "{}"}
            }),
            json!({
                "index": -1,
                "id": "call_negative_index",
                "function": {"name": "Read", "arguments": "{}"}
            }),
        ] {
            let mut state = StreamState::new();
            let chunk = json!({
                "choices": [{
                    "delta": {"tool_calls": [item]},
                    "finish_reason": "tool_calls",
                    "index": 0
                }]
            })
            .to_string();

            let events = parse_sse_chunk(&chunk, &mut state, false);

            assert!(matches!(
                events.as_slice(),
                [LlmEvent::Error(message)] if message.contains("invalid index")
            ));
            assert!(state.fatal_error());
            assert!(state.drain_terminal_events().is_empty());
        }
    }

    #[test]
    fn missing_tool_call_index_defaults_to_array_position() {
        let mut state = StreamState::new();
        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"id":"call_missing_index","function":{"name":"Read","arguments":"{}"}}]},"finish_reason":"tool_calls","index":0}]}"#;

        assert!(parse_sse_chunk(chunk, &mut state, false)
            .iter()
            .all(|event| !matches!(event, LlmEvent::Error(_))));
        assert!(state.drain_terminal_events().iter().any(
            |event| matches!(event, LlmEvent::ToolUse { id, name, .. } if id == "call_missing_index" && name == "Read")
        ));
    }

    #[test]
    fn legacy_function_call_delta_is_normalized() {
        let mut state = StreamState::new();
        let chunk = r#"{"choices":[{"delta":{"function_call":{"name":"Read","arguments":"{\"path\":\"README.md\"}"}},"finish_reason":"function_call","index":0}]}"#;

        parse_sse_chunk(chunk, &mut state, true);
        assert!(state.drain_terminal_events().iter().any(
            |event| matches!(event, LlmEvent::ToolUse { name, input, .. } if name == "Read" && input["path"] == "README.md")
        ));
    }

    #[test]
    fn malformed_envelope_cannot_be_washed_by_a_later_valid_finish() {
        for malformed in [
            r#"{}"#,
            r#"[]"#,
            r#"{"choices":[]}"#,
            r#"{"choices":[null]}"#,
            r#"{"choices":[{"delta":null,"finish_reason":null}]}"#,
        ] {
            let mut state = StreamState::new();
            let partial = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_partial","type":"function","function":{"name":"Read","arguments":"{"}}]},"finish_reason":null,"index":0}]}"#;
            parse_sse_chunk(partial, &mut state, false);

            let malformed_events = parse_sse_chunk(malformed, &mut state, false);
            let finish = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
            let later_events = parse_sse_chunk(finish, &mut state, false);

            assert!(malformed_events
                .iter()
                .any(|event| matches!(event, LlmEvent::Error(_))),
                "payload should poison: {malformed}"
            );
            assert!(later_events.is_empty());
            assert!(state.drain_terminal_events().is_empty());
        }
    }

    #[test]
    fn changed_tool_identity_for_one_index_is_rejected() {
        for second in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_other","function":{"arguments":"}"}}]},"finish_reason":"tool_calls","index":0}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"Write","arguments":"}"}}]},"finish_reason":"tool_calls","index":0}]}"#,
        ] {
            let mut state = StreamState::new();
            let first = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_same","type":"function","function":{"name":"Read","arguments":"{"}}]},"finish_reason":null,"index":0}]}"#;
            parse_sse_chunk(first, &mut state, false);

            let events = parse_sse_chunk(second, &mut state, false);

            assert!(events.iter().any(
                |event| matches!(event, LlmEvent::Error(message) if message.contains("changed the"))
            ));
            assert!(state.drain_terminal_events().is_empty());
        }
    }

    #[test]
    fn length_finish_reports_a_truncated_tool_call_and_never_executes_it() {
        let mut state = StreamState::new();

        let partial = r#"{"file_path":"/tmp/index.html","content":"<html><body>hello"#;
        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_write","type":"function","function":{"name":"Write","arguments":"{\"file_path\":\"/tmp/index.html\",\"content\":\"<html><body>hello"}}]},"finish_reason":"length","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, true);

        assert!(
            events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. })),
            "length-truncated arguments must never execute"
        );
        // The accumulator is RETAINED, not discarded: its identity is the fact a
        // resumable round needs. Retention is safe because the only path from
        // `tool_calls` to an executable `ToolUse` is
        // `finalize_structured_tool_calls`, which a MaxTokens terminal never
        // reaches.
        assert_eq!(state.tool_calls.len(), 1);
        assert_eq!(state.tool_calls[0].name, "Write");
        assert_eq!(state.tool_calls[0].arguments, partial);
        let streamed_bytes = partial.len();
        assert!(matches!(
            state.pending_done,
            Some(LlmEvent::Done {
                stop_reason: StopReason::MaxTokens,
                ..
            })
        ));

        // The single terminal converts it to a non-executable fact, ahead of the
        // Done — the engine rejects any event that arrives after a Done.
        let terminal = state.drain_terminal_events();
        assert!(matches!(
            terminal.as_slice(),
            [
                LlmEvent::ToolUseTruncated {
                    id,
                    name,
                    argument_bytes,
                },
                LlmEvent::Done {
                    stop_reason: StopReason::MaxTokens,
                    ..
                }
            ] if id == "call_write" && name == "Write" && *argument_bytes == streamed_bytes
        ));
        assert!(state.tool_calls.is_empty(), "the drain must not leave a survivor");
    }

    /// The deferral invariant this file documents: a gateway may deliver its
    /// final tool fragment after its first `finish_reason`. That must append into
    /// the same accumulator (so `argument_bytes` is the real final count) rather
    /// than poison the stream, which would turn every truncated tool call on
    /// those gateways into a hard error instead of a resumable MaxTokens.
    #[test]
    fn a_post_finish_argument_fragment_is_counted_once_and_never_executed() {
        let mut state = StreamState::new();

        let first = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_write","type":"function","function":{"name":"Write","arguments":"{\"file_path\":\"/tmp/a.html\",\"conte"}}]},"finish_reason":"length","index":0}]}"#;
        parse_sse_chunk(first, &mut state, true);
        let after_finish = state.tool_calls[0].arguments.len();

        let late = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"nt\":\"<html>"}}]},"index":0}]}"#;
        let late_events = parse_sse_chunk(late, &mut state, true);
        assert!(
            late_events
                .iter()
                .all(|event| !matches!(event, LlmEvent::Error(_))),
            "a deferred tool fragment after `length` must not poison the stream"
        );
        let after_late = state.tool_calls[0].arguments.len();
        assert!(
            after_late > after_finish,
            "the late fragment must append into the SAME accumulator"
        );

        let terminal = state.drain_terminal_events();
        let [LlmEvent::ToolUseTruncated { argument_bytes, .. }, LlmEvent::Done { .. }] =
            terminal.as_slice()
        else {
            panic!("expected exactly one truncation fact then Done, got {terminal:?}");
        };
        assert_eq!(
            *argument_bytes, after_late,
            "the late fragment must be counted exactly once"
        );
        assert!(
            terminal
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. })),
            "a deferred fragment must never make the call executable"
        );
    }

    /// A gateway that repeats its terminal frame must not make the truncated
    /// call look twice as long as it was. The complete-JSON parse check cannot
    /// recognise a truncated echo, since a cut-off argument string never parses.
    #[test]
    fn a_repeated_length_terminal_frame_does_not_double_count_the_cutoff() {
        let mut state = StreamState::new();
        let frame = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_write","type":"function","function":{"name":"Write","arguments":"{\"file_path\":\"/tmp/a.html\",\"content\":\"<htm"}}]},"finish_reason":"length","index":0}]}"#;
        parse_sse_chunk(frame, &mut state, true);
        let streamed = state.tool_calls[0].arguments.len();

        // The same terminal frame again, as duplicate-terminal gateways send it.
        parse_sse_chunk(frame, &mut state, true);
        assert_eq!(
            state.tool_calls[0].arguments.len(),
            streamed,
            "the echoed argument string must not append a second time"
        );

        let terminal = state.drain_terminal_events();
        assert!(matches!(
            terminal.as_slice(),
            [
                LlmEvent::ToolUseTruncated { argument_bytes, .. },
                LlmEvent::Done {
                    stop_reason: StopReason::MaxTokens,
                    ..
                }
            ] if *argument_bytes == streamed
        ));
    }

    /// A refusal's partial arguments are not truncated work to resume, so they
    /// stay discarded silently rather than becoming a truncation fact.
    #[test]
    fn refusal_discards_partial_tool_arguments_without_reporting_a_cutoff() {
        let mut state = StreamState::new();
        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_write","type":"function","function":{"name":"Write","arguments":"{\"file_path\":\"/tmp/a"}}]},"finish_reason":"content_filter","index":0}]}"#;
        parse_sse_chunk(chunk, &mut state, true);

        let terminal = state.drain_terminal_events();
        assert!(matches!(
            terminal.as_slice(),
            [LlmEvent::Done {
                stop_reason: StopReason::Refusal,
                ..
            }]
        ));
        assert!(state.tool_calls.is_empty());
    }

    #[test]
    fn length_finish_does_not_execute_even_complete_tool_arguments() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_complete","type":"function","function":{"name":"Read","arguments":"{\"path\":\"/tmp/file\"}"}}]},"finish_reason":"length","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, true);

        assert!(
            events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. }))
        );
        assert!(matches!(
            state.pending_done,
            Some(LlmEvent::Done {
                stop_reason: StopReason::MaxTokens,
                ..
            })
        ));
    }

    #[test]
    fn length_finish_treats_text_markup_as_text_and_never_a_tool() {
        let literal =
            r#"<tool_call>{"name":"Write","arguments":{"file_path":"/tmp/index.html""#;
        let mut state = StreamState::new();
        let chunk = json!({
            "choices": [{
                "delta": { "reasoning_content": literal },
                "finish_reason": "length",
                "index": 0
            }]
        })
        .to_string();

        let events = parse_sse_chunk(&chunk, &mut state, true);

        assert!(matches!(
            events.as_slice(),
            [LlmEvent::ThinkingDelta(text)] if text == literal
        ));
        assert!(matches!(
            state.drain_terminal_events().as_slice(),
            [LlmEvent::Done {
                stop_reason: StopReason::MaxTokens,
                ..
            }]
        ));
    }

    fn incident_parallel_read_chunk() -> String {
        json!({
            "choices": [{
                "delta": { "tool_calls": [
                    {"index":0,"id":"call_bad","type":"function","function":{"name":"Read",
                        "arguments":"{\"file_paths\": C:/Users/a/updateAutoDownload.ts}"}},
                    {"index":1,"id":"call_ok1","type":"function","function":{"name":"Read",
                        "arguments":"{\"file_path\": \"C:/Users/a/taskProfileStore.ts\"}"}},
                    {"index":2,"id":"call_ok2","type":"function","function":{"name":"Read",
                        "arguments":"{\"file_path\": \"C:/Users/a/composerDraftStore.ts\"}"}}
                ]},
                "finish_reason": "tool_calls",
                "index": 0
            }]
        })
        .to_string()
    }

    #[test]
    fn malformed_call_fails_the_whole_turn_without_isolation() {
        let mut state = StreamState::new();
        parse_sse_chunk(&incident_parallel_read_chunk(), &mut state, false);

        let events = state.drain_terminal_events();

        assert!(matches!(
            events.as_slice(),
            [LlmEvent::Error(message)] if crate::is_malformed_tool_arguments_text(message)
        ));
    }

    #[test]
    fn isolated_malformed_call_keeps_valid_siblings_in_order() {
        let mut state = StreamState::new();
        state.isolate_malformed = true;
        parse_sse_chunk(&incident_parallel_read_chunk(), &mut state, false);

        let events = state.drain_terminal_events();

        let [
            LlmEvent::ToolUseMalformed { id, name, error, .. },
            LlmEvent::ToolUse { id: ok1, input: input1, .. },
            LlmEvent::ToolUse { id: ok2, .. },
            LlmEvent::Done { stop_reason: StopReason::ToolUse, .. },
        ] = events.as_slice()
        else {
            panic!("unexpected events: {events:?}");
        };
        assert_eq!((id.as_str(), name.as_str()), ("call_bad", "Read"));
        assert!(error.contains("expected value at line 1 column 16"), "{error}");
        assert!(error.contains("file_paths"), "{error}");
        assert_eq!(ok1, "call_ok1");
        assert_eq!(input1["file_path"], "C:/Users/a/taskProfileStore.ts");
        assert_eq!(ok2, "call_ok2");
        assert!(state.diagnostic_reason().is_some());
        assert!(!state.fatal_error());
    }

    #[test]
    fn isolation_never_covers_a_call_without_identity() {
        let mut state = StreamState::new();
        state.isolate_malformed = true;
        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_x","type":"function","function":{"name":"","arguments":"{"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        parse_sse_chunk(chunk, &mut state, false);

        let events = state.drain_terminal_events();

        assert!(matches!(events.as_slice(), [LlmEvent::Error(_)]), "{events:?}");
    }

    #[test]
    fn post_finish_content_poison_clears_staged_structured_calls() {
        let mut state = StreamState::new();
        let finish = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_staged","type":"function","function":{"name":"Read","arguments":"{\"path\":\"/tmp/file\"}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        let finish_events = parse_sse_chunk(finish, &mut state, true);

        assert!(finish_events
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. })));
        assert_eq!(state.tool_calls.len(), 1);

        let tail = r#"{"choices":[{"delta":{"content":"illegal tail"},"finish_reason":null,"index":0}]}"#;
        let tail_events = parse_sse_chunk(tail, &mut state, true);

        assert!(tail_events.iter().any(
            |event| matches!(event, LlmEvent::Error(message) if message.contains("after finish_reason"))
        ));
        assert!(state.drain_terminal_events().is_empty());
    }

    #[test]
    fn second_finish_after_finish_reason_poison_clears_staged_calls() {
        let mut state = StreamState::new();
        let finish = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_staged","type":"function","function":{"name":"Read","arguments":"{\"path\":\"/tmp/file\"}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        parse_sse_chunk(finish, &mut state, true);
        assert_eq!(state.tool_calls.len(), 1);

        let second_finish =
            r#"{"choices":[{"delta":{},"finish_reason":"stop","index":0}]}"#;
        let events = parse_sse_chunk(second_finish, &mut state, true);

        assert!(events.iter().any(|event| matches!(event, LlmEvent::Error(_))));
        assert!(state.drain_terminal_events().is_empty());
    }

    #[test]
    fn usage_only_tail_preserves_staged_calls_and_updates_done_usage() {
        let mut state = StreamState::new();
        let finish = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_staged","type":"function","function":{"name":"Read","arguments":"{\"path\":\"/tmp/file\"}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        parse_sse_chunk(finish, &mut state, true);

        let usage = r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#;
        assert!(parse_sse_chunk(usage, &mut state, true).is_empty());

        let terminal = state.drain_terminal_events();
        assert!(matches!(terminal.first(), Some(LlmEvent::ToolUse { .. })));
        assert!(matches!(
            terminal.last(),
            Some(LlmEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage
            }) if usage.input_tokens == 11 && usage.output_tokens == 7
        ));
    }

    #[test]
    fn late_tool_name_after_finish_completes_the_same_call() {
        let mut state = StreamState::new();
        let early_finish = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_late_name","type":"function","function":{"arguments":"{\"path\":\"README.md\"}"}}]},"finish_reason":"tool_calls"}]}"#;
        assert!(parse_sse_chunk(early_finish, &mut state, true)
            .iter()
            .all(|event| !matches!(event, LlmEvent::Error(_))));

        let late_name = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"name":"Read"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":5}}"#;
        assert!(parse_sse_chunk(late_name, &mut state, true)
            .iter()
            .all(|event| !matches!(event, LlmEvent::Error(_))));

        let terminal = state.drain_terminal_events();
        assert!(terminal.iter().any(
            |event| matches!(event, LlmEvent::ToolUse { id, name, input, .. } if id == "call_late_name" && name == "Read" && input["path"] == "README.md")
        ));
        assert!(matches!(
            terminal.last(),
            Some(LlmEvent::Done { usage, .. })
                if usage.input_tokens == 12 && usage.output_tokens == 5
        ));
    }

    #[test]
    fn duplicate_terminal_tool_echo_is_deduplicated() {
        let mut state = StreamState::new();
        let finish = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_echo","function":{"name":"Read","arguments":"{\"path\":\"README.md\"}"}}]},"finish_reason":"tool_calls"}]}"#;
        assert!(parse_sse_chunk(finish, &mut state, true)
            .iter()
            .all(|event| !matches!(event, LlmEvent::Error(_))));

        let echoed = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_echo","function":{"name":"Read","arguments":"{\"path\":\"README.md\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":"9","completion_tokens":"3"}}"#;
        assert!(parse_sse_chunk(echoed, &mut state, true)
            .iter()
            .all(|event| !matches!(event, LlmEvent::Error(_))));

        let terminal = state.drain_terminal_events();
        assert_eq!(
            terminal
                .iter()
                .filter(|event| matches!(event, LlmEvent::ToolUse { .. }))
                .count(),
            1
        );
        assert!(terminal.iter().all(|event| !matches!(event, LlmEvent::Error(_))));
    }

    #[test]
    fn private_cost_metadata_after_finish_is_accepted() {
        let mut state = StreamState::new();
        let finish = r#"{"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}"#;
        parse_sse_chunk(finish, &mut state, false);

        let accounting = r#"{"choices":[],"x-opencode-type":"inference-cost","cost":"0","normalizedUsage":{"inputTokens":8,"outputTokens":2,"cacheReadTokens":4}}"#;
        assert!(parse_sse_chunk(accounting, &mut state, false).is_empty());

        assert!(matches!(
            state.drain_terminal_events().last(),
            Some(LlmEvent::Done { usage, .. })
                if usage.input_tokens == 12 && usage.output_tokens == 2 && usage.cache_read_tokens == 4
        ));
    }

    #[test]
    fn duplicate_stop_frame_with_usage_is_a_benign_terminal_echo() {
        let mut state = StreamState::new();
        let finish = r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;
        parse_sse_chunk(finish, &mut state, false);

        let echoed = r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":1}}"#;
        assert!(parse_sse_chunk(echoed, &mut state, false).is_empty());

        assert!(matches!(
            state.drain_terminal_events().as_slice(),
            [LlmEvent::Done {
                stop_reason: StopReason::EndTurn,
                usage
            }] if usage.input_tokens == 4 && usage.output_tokens == 1
        ));
    }

    #[tokio::test]
    async fn stream_without_done_sentinel_still_emits_done() {
        use super::{StreamOutcome, process_sse_stream};
        // Some OpenAI-compatible servers (vLLM, local deployments) close the
        // connection after the final chunk without sending the `[DONE]`
        // sentinel. A side-effect-free EndTurn may still complete.
        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        );
        let http_resp = http::Response::builder()
            .status(200)
            .body(body.to_string())
            .unwrap();
        let response = reqwest::Response::from(http_resp);

        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let outcome = process_sse_stream(response, &tx, false).await;
        drop(tx);

        let mut saw_done = false;
        while let Some(ev) = rx.recv().await {
            if matches!(ev, LlmEvent::Done { .. }) {
                saw_done = true;
            }
        }
        assert!(saw_done, "stream ending without [DONE] must still emit a Done");
        assert!(matches!(outcome, StreamOutcome::Ok));
    }

    #[tokio::test]
    async fn dropping_the_receiver_closes_a_stalled_local_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (disconnected_tx, disconnected_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n",
                )
                .await
                .unwrap();
            let mut probe = [0u8; 1];
            let _ = socket.read(&mut probe).await;
            let _ = disconnected_tx.send(());
        });

        let provider = OpenAIProvider::new("key", &format!("http://{addr}"), openai_compat());
        let rx = provider.stream(&simple_request()).await.unwrap();
        drop(rx);

        tokio::time::timeout(std::time::Duration::from_secs(2), disconnected_rx)
            .await
            .expect("dropping the stream consumer must close the stalled local response")
            .unwrap();
    }

    #[tokio::test]
    async fn utf8_scalar_split_across_http_chunks_round_trips_exactly() {
        use super::{StreamOutcome, process_sse_stream};
        use futures::stream;

        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"你好\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        // Split one byte into the three-byte UTF-8 encoding of `你`. This is
        // legal at the HTTP body layer and used to become U+FFFD twice because
        // every reqwest chunk was decoded independently with from_utf8_lossy.
        let split = body.find('你').expect("fixture contains multi-byte text") + 1;
        let chunks = vec![
            Ok::<Vec<u8>, std::io::Error>(body.as_bytes()[..split].to_vec()),
            Ok(body.as_bytes()[split..].to_vec()),
        ];
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(reqwest::Body::wrap_stream(stream::iter(chunks)))
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, false).await;
        drop(tx);
        let mut text = String::new();
        let mut saw_done = false;
        while let Some(event) = rx.recv().await {
            match event {
                LlmEvent::TextDelta(delta) => text.push_str(&delta),
                LlmEvent::Done { .. } => saw_done = true,
                LlmEvent::Error(error) => panic!("valid split UTF-8 was rejected: {error}"),
                _ => {}
            }
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert_eq!(text, "你好");
        assert!(saw_done);
    }

    #[tokio::test]
    async fn done_without_finish_reason_commits_complete_tool_and_accepts_compact_data_prefix() {
        use super::{StreamOutcome, process_sse_stream};

        let body = concat!(
            "data:{\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"id\":\"call_done_only\",\"function\":{\"name\":\"Read\",\"arguments\":{\"path\":\"README.md\"}}}]},\"finish_reason\":null}]}\n\n",
            "data:[DONE]\n\n",
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_owned())
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, true).await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert!(events.iter().all(|event| !matches!(event, LlmEvent::Error(_))));
        assert!(events.iter().any(
            |event| matches!(event, LlmEvent::ToolUse { id, name, input, .. } if id == "call_done_only" && name == "Read" && input["path"] == "README.md")
        ));
        assert!(matches!(
            events.last(),
            Some(LlmEvent::Done {
                stop_reason: StopReason::ToolUse,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn clean_eof_commits_complete_structured_tool_call() {
        use super::{StreamOutcome, process_sse_stream};

        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_eof\",\"type\":\"function\",\"function\":{\"name\":\"update_base\",\"arguments\":\"{\\\"kb_id\\\":\\\"kb_1\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_string())
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, false).await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert!(events.iter().all(|event| !matches!(event, LlmEvent::Error(_))));
        assert!(events.iter().any(
            |event| matches!(event, LlmEvent::ToolUse { id, .. } if id == "call_eof")
        ));
        assert!(matches!(
            events.last(),
            Some(LlmEvent::Done {
                stop_reason: StopReason::ToolUse,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn explicit_done_sentinel_commits_structured_tool_call() {
        use super::{StreamOutcome, process_sse_stream};

        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_done\",\"type\":\"function\",\"function\":{\"name\":\"update_base\",\"arguments\":\"{\\\"kb_id\\\":\\\"kb_1\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_string())
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, false).await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, LlmEvent::ToolUse { .. }))
                .count(),
            1
        );
        assert!(events
            .iter()
            .any(|event| matches!(event, LlmEvent::ToolUse { id, .. } if id == "call_done")));
        assert!(matches!(
            events.last(),
            Some(LlmEvent::Done {
                stop_reason: StopReason::ToolUse,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn unterminated_tail_after_finish_cannot_commit_staged_tool_call() {
        use super::{StreamOutcome, process_sse_stream};

        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_staged\",\"type\":\"function\",\"function\":{\"name\":\"update_base\",\"arguments\":\"{\\\"kb_id\\\":\\\"kb_1\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":["
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_string())
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, false).await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, LlmEvent::Error(_)))
                .count(),
            1
        );
        assert!(events.iter().all(|event| !matches!(
            event,
            LlmEvent::ToolUse { .. } | LlmEvent::Done { .. }
        )));
    }

    #[tokio::test]
    async fn malformed_json_stream_stops_before_later_tool_finish_and_done() {
        use super::{StreamOutcome, process_sse_stream};

        let body = concat!(
            "data: {\"choices\":[\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_late\",\"type\":\"function\",\"function\":{\"name\":\"update_base\",\"arguments\":\"{\\\"kb_id\\\":\\\"kb_1\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_string())
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, true).await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, LlmEvent::Error(_)))
                .count(),
            1
        );
        assert!(events.iter().all(|event| !matches!(
            event,
            LlmEvent::ToolUse { .. } | LlmEvent::ToolUseDelta { .. } | LlmEvent::Done { .. }
        )));
    }

    #[tokio::test]
    async fn stream_literal_tool_tags_round_trip_across_delta_splits() {
        use super::{StreamOutcome, process_sse_stream};

        for literal in [
            r#"<tool_call>{"name":"counted_tool","arguments":{}}</tool_call>"#,
            r#"<tool_call>not json</tool_call>"#,
            r#"<tool_call>{"name":"counted_tool""#,
        ] {
            for split in [1, 7, literal.len() / 2, literal.len() - 1] {
                let first = json!({
                    "choices": [{
                        "delta": { "content": &literal[..split] },
                        "finish_reason": null,
                        "index": 0
                    }]
                })
                .to_string();
                let second = json!({
                    "choices": [{
                        "delta": { "content": &literal[split..] },
                        "finish_reason": "stop",
                        "index": 0
                    }]
                })
                .to_string();
                let body = format!("data: {first}\n\ndata: {second}\n\ndata: [DONE]\n\n");
                let response = reqwest::Response::from(
                    http::Response::builder()
                        .status(200)
                        .body(body)
                        .unwrap(),
                );
                let (tx, mut rx) = tokio::sync::mpsc::channel(16);

                let outcome = process_sse_stream(response, &tx, true).await;
                drop(tx);
                let mut events = Vec::new();
                while let Some(event) = rx.recv().await {
                    events.push(event);
                }
                let text = events
                    .iter()
                    .filter_map(|event| match event {
                        LlmEvent::TextDelta(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>();

                assert!(matches!(outcome, StreamOutcome::Ok));
                assert_eq!(text, literal, "split at byte {split}");
                assert!(events.iter().all(|event| !matches!(
                    event,
                    LlmEvent::ToolUse { .. }
                        | LlmEvent::ToolUseDelta { .. }
                        | LlmEvent::Error(_)
                )));
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| matches!(
                            event,
                            LlmEvent::Done {
                                stop_reason: StopReason::EndTurn,
                                ..
                            }
                        ))
                        .count(),
                    1
                );
            }
        }
    }

    #[tokio::test]
    async fn post_finish_content_stream_clears_staged_call_and_emits_no_done() {
        use super::{StreamOutcome, process_sse_stream};

        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_staged\",\"type\":\"function\",\"function\":{\"name\":\"Read\",\"arguments\":\"{\\\"path\\\":\\\"/tmp/file\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"illegal tail\"},\"finish_reason\":null}]}\n\n",
            "data: [DONE]\n\n",
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_string())
                .unwrap(),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        let outcome = process_sse_stream(response, &tx, true).await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(matches!(outcome, StreamOutcome::Ok));
        assert!(events.iter().any(|event| matches!(event, LlmEvent::Error(_))));
        assert!(events.iter().all(|event| !matches!(
            event,
            LlmEvent::ToolUse { .. } | LlmEvent::Done { .. }
        )));
    }

    #[test]
    fn tool_images_ride_in_follow_up_user_message() {
        use nomi_types::message::{ContentBlock, Message, Role};
        let messages = vec![Message::new(
            Role::Tool,
            vec![ContentBlock::ToolResult {
                tool_use_id: "call_1".to_string(),
                content: "screenshot taken".to_string(),
                is_error: false,
                images: vec![nomi_types::tool::ToolImage {
                    media_type: "image/png".to_string(),
                    data: "aGVsbG8=".to_string(),
                }],
            }],
        )];
        let compat = nomi_config::compat::ProviderCompat::openai_defaults();
        let result = OpenAIProvider::build_messages(&messages, "", &compat, false);
        // tool message first, then a user message carrying the image
        assert_eq!(result[0]["role"], "tool");
        assert_eq!(result[0]["content"], "screenshot taken");
        assert_eq!(result[1]["role"], "user");
        let parts = result[1]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert!(
            parts[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
    }

    #[test]
    fn trailing_text_on_a_tool_result_message_survives_as_a_user_message() {
        use nomi_types::message::{ContentBlock, Message, Role};
        // The engine appends the loop-guard nudge and drained steering messages
        // as trailing Text blocks on the same User message that carries the
        // tool results. Dropping them silently disables both mechanisms.
        let messages = vec![Message::new(
            Role::User,
            vec![
                ContentBlock::ToolResult {
                    tool_use_id: "call_1".to_string(),
                    content: "skill body".to_string(),
                    is_error: false,
                    images: Vec::new(),
                },
                ContentBlock::Text {
                    text: "Loop guard: stop repeating the same action.".to_string(),
                },
                ContentBlock::Text {
                    text: "steer: answer from the skill list".to_string(),
                },
            ],
        )];
        let compat = nomi_config::compat::ProviderCompat::openai_defaults();
        let result = OpenAIProvider::build_messages(&messages, "", &compat, false);

        assert_eq!(result[0]["role"], "tool");
        assert_eq!(result[0]["tool_call_id"], "call_1");
        assert_eq!(result[1]["role"], "user");
        assert_eq!(
            result[1]["content"],
            "Loop guard: stop repeating the same action.\nsteer: answer from the skill list"
        );
    }

    #[test]
    fn user_message_image_block_produces_image_url_content() {
        use nomi_types::message::{ContentBlock, Message, Role};
        let messages = vec![Message::new(
            Role::User,
            vec![
                ContentBlock::Text {
                    text: "Describe this image".to_string(),
                },
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: "aGVsbG8=".to_string(),
                },
            ],
        )];
        let compat = nomi_config::compat::ProviderCompat::openai_defaults();
        let result = OpenAIProvider::build_messages(&messages, "", &compat, false);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["role"], "user");
        let content = result[0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "Describe this image");
        assert_eq!(content[1]["type"], "image_url");
        assert!(
            content[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        assert!(
            content[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .ends_with("aGVsbG8=")
        );
    }

    #[test]
    fn strips_user_image_when_supports_image_false() {
        use nomi_types::message::{ContentBlock, Message, Role};
        let compat = ProviderCompat {
            supports_image: Some(false),
            ..Default::default()
        };
        let messages = vec![Message::new(
            Role::User,
            vec![
                ContentBlock::Text { text: "看这张图".into() },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                },
            ],
        )];
        let out = OpenAIProvider::build_messages(&messages, "", &compat, false);
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("image_url"), "不应出现 image_url: {s}");
        assert!(s.contains("图片已省略"), "应出现占位: {s}");
    }

    #[test]
    fn tool_images_are_noted_when_dropped_for_a_text_only_model() {
        use nomi_types::message::{ContentBlock, Message, Role};
        let compat = ProviderCompat {
            supports_image: Some(false),
            ..Default::default()
        };
        let messages = vec![Message::new(
            Role::User,
            vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: "observed".into(),
                is_error: false,
                images: vec![nomi_types::tool::ToolImage {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                }],
            }],
        )];
        let out = OpenAIProvider::build_messages(&messages, "", &compat, false);
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("image_url"), "{s}");
        assert!(s.contains("1 tool image(s) omitted"), "{s}");
    }

    #[test]
    fn keeps_user_image_when_supports_image_true() {
        use nomi_types::message::{ContentBlock, Message, Role};
        let compat = ProviderCompat::default(); // supports_image() == true
        let messages = vec![Message::new(
            Role::User,
            vec![ContentBlock::Image {
                media_type: "image/png".into(),
                data: "AAAA".into(),
            }],
        )];
        let out = OpenAIProvider::build_messages(&messages, "", &compat, false);
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains("image_url"), "应保留 image_url: {s}");
    }

    use super::*;

    fn no_compat() -> ProviderCompat {
        ProviderCompat::default()
    }

    fn openai_compat() -> ProviderCompat {
        ProviderCompat::openai_defaults()
    }

    fn simple_request() -> LlmRequest {
        LlmRequest {
            model: "gpt-4o-mini".into(),
            system: String::new(),
            messages: vec![Message::new(
                Role::User,
                vec![ContentBlock::Text {
                    text: "hello".into(),
                }],
            )],
            tools: vec![],
            max_tokens: Some(16),
            thinking: None,
            reasoning_effort: None,
            temperature: None,
            retain_provider_round: false,
            isolate_malformed_tool_calls: false,
            json_object: false,
        }
    }

    async fn drain_stream(mut rx: tokio::sync::mpsc::Receiver<LlmEvent>) {
        while rx.recv().await.is_some() {}
    }

    #[test]
    fn deepseek_free_multiturn_tool_history_gets_reasoning_placeholder() {
        let mut compat = openai_compat();
        compat.require_reasoning_content = Some(true);
        let provider = OpenAIProvider::new("key", "http://localhost", compat);
        let mut request = simple_request();
        request.model = "deepseek-v4-flash-free".into();
        request.messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "call_1".into(),
                    name: "read".into(),
                    input: json!({"path": "README.md"}),
                    extra: None,
                }],
            ),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".into(),
                    content: "contents".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ];

        let body = provider.build_request_body(
            &request,
            provider.should_sanitize_tool_schemas(),
            true,
            false,
            false,
            None,
        );
        let assistant = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap();
        assert_eq!(assistant["reasoning_content"], " ");
        assert!(assistant["tool_calls"].is_array());
    }

    #[test]
    fn reasoning_placeholder_requires_explicit_provider_compat() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut request = simple_request();
        request.model = "other-free".into();
        request.messages = vec![Message::new(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: "answer".into(),
            }],
        )];

        let body = provider.build_request_body(
            &request,
            provider.should_sanitize_tool_schemas(),
            true,
            false,
            false,
            None,
        );
        assert!(
            body["messages"][0].get("reasoning_content").is_none(),
            "unrelated models must retain normal OpenAI message semantics"
        );
    }

    fn silent_tool_call(id: &str) -> Message {
        Message::new(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: id.into(),
                name: "read".into(),
                input: json!({"path": "README.md"}),
                extra: None,
            }],
        )
    }

    fn silent_tool_history() -> Vec<Message> {
        vec![
            Message::new(
                Role::User,
                vec![ContentBlock::Text { text: "go".into() }],
            ),
            silent_tool_call("call_1"),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".into(),
                    content: "contents".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ]
    }

    #[test]
    fn silent_tool_round_after_real_reasoning_gets_a_placeholder() {
        let mut history = two_turn_history_with_context_carriers();
        history.push(silent_tool_call("call_silent"));
        history.push(context_carrier("call_silent", Vec::new()));

        let out = OpenAIProvider::build_messages(&history, "", &reasoning_compat(), false);

        assert_eq!(
            assistant_reasoning(&out),
            vec![
                None,
                None,
                Some("cur-a".to_owned()),
                Some("cur-b".to_owned()),
                Some(" ".to_owned()),
            ]
        );
    }

    #[test]
    fn tool_call_without_any_reasoning_stays_unmarked() {
        let out = OpenAIProvider::build_messages(&silent_tool_history(), "", &openai_compat(), false);
        assert_eq!(assistant_reasoning(&out), vec![None]);
    }

    #[test]
    fn enabled_thinking_placeholders_a_silent_tool_call() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut request = simple_request();
        request.thinking = Some(ThinkingConfig::Enabled { budget_tokens: 1024 });
        request.messages = silent_tool_history();

        let body = provider.build_request_body(
            &request,
            false,
            true,
            false,
            false,
            None,
        );
        let assistant = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap();
        assert_eq!(assistant["reasoning_content"], " ");
    }

    #[test]
    fn disabled_thinking_does_not_placeholder_a_silent_tool_call() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut request = simple_request();
        request.thinking = Some(ThinkingConfig::Disabled);
        request.messages = silent_tool_history();

        let body = provider.build_request_body(&request, false, true, false, false, None);
        let assistant = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap();
        assert!(assistant.get("reasoning_content").is_none());
    }

    #[test]
    fn forced_passback_fills_history_and_keeps_real_reasoning() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut request = simple_request();
        request.messages = vec![
            Message::new(
                Role::User,
                vec![ContentBlock::Text { text: "first".into() }],
            ),
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text { text: "plain".into() }],
            ),
            Message::new(
                Role::User,
                vec![ContentBlock::Text { text: "second".into() }],
            ),
            reasoning_call("current", "call_2"),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "call_2".into(),
                    content: "contents".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ];

        let body = provider.build_request_body(&request, false, true, false, true, None);
        assert_eq!(
            assistant_reasoning(body["messages"].as_array().unwrap()),
            vec![Some(" ".to_owned()), Some("current".to_owned())]
        );
    }

    #[test]
    fn thinking_does_not_backfill_reasoning_on_earlier_plain_assistants() {
        use nomi_types::message::{ContentBlock, Message, Role};

        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: "plain".into(),
                }],
            ),
            Message::new(
                Role::User,
                vec![ContentBlock::Text { text: "ok".into() }],
            ),
            Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking {
                        thinking: "secret".into(),
                        signature: None,
                    },
                    ContentBlock::Text {
                        text: "answer".into(),
                    },
                ],
            ),
        ];
        let out = OpenAIProvider::build_messages(&messages, "", &openai_compat(), false);
        let assistants: Vec<_> = out
            .iter()
            .filter(|message| message["role"] == "assistant")
            .collect();
        assert_eq!(assistants.len(), 2);
        assert!(
            assistants[0].get("reasoning_content").is_none(),
            "earlier plain assistants must keep their original JSON shape"
        );
        assert_eq!(assistants[1]["reasoning_content"], "secret");
    }

    fn two_turn_tool_history() -> Vec<Message> {
        let thinking = |text: &str| ContentBlock::Thinking {
            thinking: text.into(),
            signature: None,
        };
        let tool_use = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            input: json!({"path": "README.md"}),
            extra: None,
        };
        let tool_result = |id: &str| ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content: "contents".into(),
            is_error: false,
            images: Vec::new(),
        };
        vec![
            Message::new(Role::User, vec![ContentBlock::Text { text: "first".into() }]),
            Message::new(Role::Assistant, vec![thinking("old-a"), tool_use("call_1")]),
            Message::new(Role::User, vec![tool_result("call_1")]),
            Message::new(
                Role::Assistant,
                vec![thinking("old-b"), ContentBlock::Text { text: "done".into() }],
            ),
            Message::new(Role::User, vec![ContentBlock::Text { text: "second".into() }]),
            Message::new(Role::Assistant, vec![thinking("current"), tool_use("call_2")]),
            Message::new(Role::User, vec![tool_result("call_2")]),
        ]
    }

    fn assistant_reasoning(out: &[Value]) -> Vec<Option<String>> {
        out.iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m.get("reasoning_content").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }

    #[test]
    fn merge_consecutive_assistant_folds_each_run_into_its_first_message() {
        let mut messages = vec![
            json!({ "role": "user", "content": "q" }),
            json!({ "role": "assistant", "content": null, "reasoning_content": "r1",
                    "tool_calls": [{ "id": "a" }] }),
            json!({ "role": "assistant", "content": "t2" }),
            json!({ "role": "assistant", "content": "t3", "reasoning_content": "r3",
                    "tool_calls": [{ "id": "b" }, { "id": "c" }] }),
            json!({ "role": "tool", "tool_call_id": "a", "content": "ok" }),
            json!({ "role": "assistant", "content": "" }),
            json!({ "role": "assistant", "tool_calls": [{ "id": "d" }] }),
        ];

        merge_consecutive_assistant(&mut messages);

        assert_eq!(
            messages,
            vec![
                json!({ "role": "user", "content": "q" }),
                json!({ "role": "assistant", "content": "t2t3", "reasoning_content": "r1r3",
                        "tool_calls": [{ "id": "a" }, { "id": "b" }, { "id": "c" }] }),
                json!({ "role": "tool", "tool_call_id": "a", "content": "ok" }),
                json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "d" }] }),
            ]
        );
    }

    #[test]
    fn drop_prior_turn_reasoning_keeps_only_current_turn() {
        let mut compat = openai_compat();
        compat.drop_prior_turn_reasoning = Some(true);
        let out = OpenAIProvider::build_messages(&two_turn_tool_history(), "", &compat, false);
        assert_eq!(
            assistant_reasoning(&out),
            vec![None, None, Some("current".to_owned())]
        );
    }

    #[test]
    fn drop_prior_turn_reasoning_uses_placeholder_when_required() {
        let mut compat = openai_compat();
        compat.drop_prior_turn_reasoning = Some(true);
        let out = OpenAIProvider::build_messages(&two_turn_tool_history(), "", &compat, true);
        assert_eq!(
            assistant_reasoning(&out),
            vec![
                Some(" ".to_owned()),
                Some(" ".to_owned()),
                Some("current".to_owned())
            ]
        );
    }

    #[test]
    fn prior_turn_reasoning_is_kept_by_default() {
        let out =
            OpenAIProvider::build_messages(&two_turn_tool_history(), "", &openai_compat(), false);
        assert_eq!(
            assistant_reasoning(&out),
            vec![
                Some("old-a".to_owned()),
                Some("old-b".to_owned()),
                Some("current".to_owned())
            ]
        );
    }

    fn context_text() -> ContentBlock {
        ContentBlock::Text {
            text: format!("{}date: today", nomi_types::message::TURN_TAIL_CONTEXT_PREFIX),
        }
    }

    fn user_prompt(text: &str) -> Message {
        Message::new(
            Role::User,
            vec![context_text(), ContentBlock::Text { text: text.into() }],
        )
    }

    fn context_carrier(id: &str, images: Vec<nomi_types::tool::ToolImage>) -> Message {
        Message::new(
            Role::User,
            vec![
                context_text(),
                ContentBlock::ToolResult {
                    tool_use_id: id.into(),
                    content: "contents".into(),
                    is_error: false,
                    images,
                },
            ],
        )
    }

    fn reasoning_call(reasoning: &str, id: &str) -> Message {
        Message::new(
            Role::Assistant,
            vec![
                ContentBlock::Thinking {
                    thinking: reasoning.into(),
                    signature: None,
                },
                ContentBlock::ToolUse {
                    id: id.into(),
                    name: "read".into(),
                    input: json!({"path": "README.md"}),
                    extra: None,
                },
            ],
        )
    }

    fn two_turn_history_with_context_carriers() -> Vec<Message> {
        vec![
            user_prompt("first"),
            reasoning_call("old-a", "call_1"),
            context_carrier("call_1", Vec::new()),
            Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking {
                        thinking: "old-b".into(),
                        signature: None,
                    },
                    ContentBlock::Text { text: "done".into() },
                ],
            ),
            user_prompt("second"),
            reasoning_call("cur-a", "call_2"),
            context_carrier("call_2", Vec::new()),
            reasoning_call("cur-b", "call_3"),
            context_carrier("call_3", Vec::new()),
        ]
    }

    fn reasoning_compat() -> ProviderCompat {
        let mut compat = openai_compat();
        compat.drop_prior_turn_reasoning = Some(true);
        compat.merge_assistant_messages = Some(true);
        compat.clean_orphan_tool_calls = Some(true);
        compat.dedup_tool_results = Some(true);
        compat
    }

    #[test]
    fn tool_loop_reasoning_survives_context_blocks_on_carriers() {
        let out = OpenAIProvider::build_messages(
            &two_turn_history_with_context_carriers(),
            "",
            &reasoning_compat(),
            false,
        );

        let roles: Vec<&str> = out.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(
            roles,
            [
                "user", "assistant", "tool", "user", "assistant", "user", "assistant", "tool",
                "user", "assistant", "tool", "user"
            ],
            "every carrier must still expand to a tool message plus a trailing user message"
        );
        assert_eq!(
            assistant_reasoning(&out),
            vec![None, None, Some("cur-a".to_owned()), Some("cur-b".to_owned())]
        );
    }

    #[test]
    fn placeholder_reasoning_is_limited_to_prior_turns_with_context_carriers() {
        let out = OpenAIProvider::build_messages(
            &two_turn_history_with_context_carriers(),
            "",
            &reasoning_compat(),
            true,
        );

        assert_eq!(
            assistant_reasoning(&out),
            vec![
                Some(" ".to_owned()),
                Some(" ".to_owned()),
                Some("cur-a".to_owned()),
                Some("cur-b".to_owned())
            ]
        );
    }

    #[test]
    fn context_only_user_message_inside_a_loop_does_not_end_the_turn() {
        let mut history = two_turn_history_with_context_carriers();
        history.push(Message::new(
            Role::User,
            vec![ContentBlock::Text {
                text: format!("{}plan mode on", nomi_types::message::TURN_TAIL_CONTEXT_PREFIX),
            }],
        ));
        history.push(reasoning_call("cur-c", "call_4"));
        history.push(context_carrier("call_4", Vec::new()));

        let out = OpenAIProvider::build_messages(&history, "", &reasoning_compat(), false);

        assert_eq!(
            assistant_reasoning(&out),
            vec![
                None,
                None,
                Some("cur-a".to_owned()),
                Some("cur-b".to_owned()),
                Some("cur-c".to_owned())
            ]
        );
    }

    #[test]
    fn tool_images_inside_a_loop_do_not_end_the_turn() {
        let compat = reasoning_compat();
        let screenshot = nomi_types::tool::ToolImage {
            media_type: "image/png".into(),
            data: "aGVsbG8=".into(),
        };
        let history = vec![
            user_prompt("look at the screen"),
            reasoning_call("shot", "call_1"),
            context_carrier("call_1", vec![screenshot]),
            reasoning_call("after-shot", "call_2"),
            context_carrier("call_2", Vec::new()),
        ];

        let out = OpenAIProvider::build_messages(&history, "", &compat, false);

        assert!(
            out.iter().any(|m| {
                m["role"] == "user"
                    && m["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))
            }),
            "the tool screenshot must reach the wire as a user message"
        );
        assert_eq!(
            assistant_reasoning(&out),
            vec![Some("shot".to_owned()), Some("after-shot".to_owned())]
        );
    }

    #[test]
    fn steering_message_starts_a_new_reasoning_turn() {
        let history = vec![
            user_prompt("start"),
            reasoning_call("before-steer", "call_1"),
            context_carrier("call_1", Vec::new()),
            Message::new(
                Role::User,
                vec![ContentBlock::Text {
                    text: "actually use the other file".into(),
                }],
            ),
            reasoning_call("after-steer", "call_2"),
            context_carrier("call_2", Vec::new()),
        ];

        let out = OpenAIProvider::build_messages(&history, "", &reasoning_compat(), false);

        assert_eq!(
            assistant_reasoning(&out),
            vec![None, Some("after-steer".to_owned())]
        );
    }

    #[test]
    fn history_without_a_user_turn_keeps_all_reasoning() {
        let history = vec![
            reasoning_call("a", "call_1"),
            context_carrier("call_1", Vec::new()),
            reasoning_call("b", "call_2"),
        ];

        let out = OpenAIProvider::build_messages(&history, "", &reasoning_compat(), false);

        assert_eq!(
            assistant_reasoning(&out),
            vec![Some("a".to_owned()), Some("b".to_owned())]
        );
    }

    #[test]
    fn turn_start_marker_never_reaches_the_wire() {
        for enabled in [true, false] {
            let mut compat = openai_compat();
            compat.drop_prior_turn_reasoning = Some(enabled);
            let out = OpenAIProvider::build_messages(
                &two_turn_history_with_context_carriers(),
                "sys",
                &compat,
                false,
            );
            assert!(
                out.iter().all(|m| m.get(TURN_START_MARKER).is_none()),
                "marker leaked with drop_prior_turn_reasoning={enabled}"
            );
        }
    }

    fn described(compat: ProviderCompat, history: Vec<Message>) -> WireFacts {
        let provider = OpenAIProvider::new("key", "http://127.0.0.1:9", compat);
        let mut request = simple_request();
        request.messages = history;
        provider
            .describe_request(&request)
            .expect("the OpenAI provider exposes its wire format")
    }

    #[test]
    fn describe_request_counts_images_that_reach_the_wire() {
        let history = || {
            vec![
                Message::new(
                    Role::User,
                    vec![ContentBlock::Image {
                        media_type: "image/png".into(),
                        data: "AAAA".into(),
                    }],
                ),
                Message::new(
                    Role::User,
                    vec![ContentBlock::ToolResult {
                        tool_use_id: "t1".into(),
                        content: "shot".into(),
                        is_error: false,
                        images: vec![nomi_types::tool::ToolImage {
                            media_type: "image/png".into(),
                            data: "BBBB".into(),
                        }],
                    }],
                ),
            ]
        };

        assert_eq!(described(no_compat(), history()).images, 2);

        let text_only = ProviderCompat {
            supports_image: Some(false),
            ..ProviderCompat::default()
        };
        assert_eq!(described(text_only, history()).images, 0);
    }

    #[test]
    fn describe_request_reports_kept_reasoning_when_nothing_is_dropped() {
        let facts = described(openai_compat(), two_turn_history_with_context_carriers());

        assert_eq!(facts.protocol, "openai_chat");
        assert_eq!(facts.reasoning_kept, 4);
        assert_eq!(facts.reasoning_placeholders, 0);
        assert!(!facts.drop_prior_turn_reasoning);
        assert!(facts.bytes > 0);
    }

    #[test]
    fn describe_request_reports_dropped_prior_turn_reasoning_as_placeholders() {
        let mut compat = reasoning_compat();
        compat.require_reasoning_content = Some(true);

        let facts = described(compat, two_turn_history_with_context_carriers());

        assert_eq!(facts.reasoning_kept, 2, "only the current turn keeps reasoning");
        assert_eq!(facts.reasoning_placeholders, 2);
        assert!(facts.drop_prior_turn_reasoning);
        assert!(facts.require_reasoning_content);
        assert_eq!(facts.assistant_messages, 4);
        assert_eq!(facts.tool_messages, 3);
    }

    #[test]
    fn describe_request_without_required_reasoning_has_no_placeholders() {
        let facts = described(reasoning_compat(), two_turn_history_with_context_carriers());

        assert_eq!(facts.reasoning_kept, 2);
        assert_eq!(facts.reasoning_placeholders, 0);
        assert!(!facts.require_reasoning_content);
    }

    #[test]
    fn describe_request_matches_the_message_count_sent_on_the_wire() {
        let compat = reasoning_compat();
        let history = two_turn_history_with_context_carriers();
        let wire = OpenAIProvider::build_messages(&history, "sys", &compat, false);
        let provider = OpenAIProvider::new("key", "http://127.0.0.1:9", compat);
        let mut request = simple_request();
        request.system = "sys".into();
        request.messages = history;

        let facts = provider.describe_request(&request).unwrap();

        assert_eq!(facts.messages, wire.len());
        assert_eq!(facts.bytes, serde_json::to_vec(&wire).unwrap().len());
    }

    #[tokio::test]
    async fn stream_reuses_shared_http_client() {
        use crate::http_client_build_count;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let body = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .expect(2)
            .mount(&server)
            .await;

        let provider = OpenAIProvider::new("key", &server.uri(), openai_compat());

        // First call may trigger the one-time lazy build (0 if another test in
        // this binary already initialized the process-wide shared client).
        drain_stream(provider.stream(&simple_request()).await.unwrap()).await;
        let after_first = http_client_build_count();

        // A second call must NOT rebuild — the shared client (and its keep-alive
        // connection pool) is reused across requests and providers.
        drain_stream(provider.stream(&simple_request()).await.unwrap()).await;
        assert_eq!(
            http_client_build_count(),
            after_first,
            "shared HTTP client must be reused, not rebuilt per call"
        );
        assert!(
            after_first <= 1,
            "shared HTTP client must be built at most once per process, got {after_first}"
        );
    }

    #[tokio::test]
    async fn stream_retries_without_unsupported_usage_options() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

        #[derive(Clone, Copy)]
        struct UsageOptionsResponder;

        impl Respond for UsageOptionsResponder {
            fn respond(&self, request: &Request) -> ResponseTemplate {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                if body.get("stream_options").is_some() {
                    ResponseTemplate::new(400).set_body_json(json!({
                        "error": { "message": "unknown parameter: stream_options" }
                    }))
                } else {
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(concat!(
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
                            "data: [DONE]\n\n",
                        ))
                }
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(UsageOptionsResponder)
            .expect(2)
            .mount(&server)
            .await;
        let provider = OpenAIProvider::new("key", &server.uri(), openai_compat());

        let mut rx = provider.stream(&simple_request()).await.unwrap();
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }

        assert!(events.iter().all(|event| !matches!(event, LlmEvent::Error(_))));
        assert!(events.iter().any(|event| matches!(event, LlmEvent::TextDelta(text) if text == "ok")));
        assert!(matches!(events.last(), Some(LlmEvent::Done { .. })));
    }

    #[tokio::test]
    async fn stream_retries_once_when_thinking_history_omits_reasoning_content() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

        #[derive(Clone, Copy)]
        struct ReasoningPassbackResponder;

        impl Respond for ReasoningPassbackResponder {
            fn respond(&self, request: &Request) -> ResponseTemplate {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let missing = body["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|message| {
                        message["role"] == "assistant"
                            && message.get("reasoning_content").is_none()
                    })
                });
                if missing {
                    ResponseTemplate::new(400).set_body_string(
                        r#"{"error":{"message":"The `reasoning_content` in the thinking mode must be passed back to the API.","type":"invalid_request_error","code":"invalid_request_error"}}"#,
                    )
                } else {
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(concat!(
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
                            "data: [DONE]\n\n",
                        ))
                }
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ReasoningPassbackResponder)
            .mount(&server)
            .await;
        let provider = OpenAIProvider::new("key", &server.uri(), openai_compat());
        let mut request = simple_request();
        request.model = "channel-model-80".into();
        request.messages = silent_tool_history();

        let mut rx = provider.stream(&request).await.unwrap();
        while rx.recv().await.is_some() {}
        // The learned placeholder is sent on the next request, so this one
        // must not burn another 400.
        let mut rx = provider.stream(&request).await.unwrap();
        while rx.recv().await.is_some() {}

        let received = server.received_requests().await.unwrap();
        assert_eq!(received.len(), 3, "one rejection, one repair, one learned request");
        let bodies: Vec<Value> = received
            .iter()
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        assert!(bodies[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "assistant" && message.get("reasoning_content").is_none()));
        for body in &bodies[1..] {
            let assistant = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["role"] == "assistant")
                .unwrap();
            assert_eq!(assistant["reasoning_content"], " ");
        }
    }

    // --- max_tokens_field ---

    #[test]
    fn test_max_tokens_field_default() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let req = LlmRequest {
            model: "gpt-4o".into(),
            system: String::new(),
            messages: vec![],
            tools: vec![],
            max_tokens: Some(1024),
            thinking: None,
            reasoning_effort: None,
            temperature: None,
            retain_provider_round: false,
            isolate_malformed_tool_calls: false,
            json_object: false,
        };
        let body = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert_eq!(body["max_tokens"], 1024);
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn test_max_tokens_field_custom() {
        let compat = ProviderCompat {
            max_tokens_field: Some("max_completion_tokens".into()),
            ..Default::default()
        };
        let provider = OpenAIProvider::new("key", "http://localhost", compat);
        let req = LlmRequest {
            model: "gpt-4o".into(),
            system: String::new(),
            messages: vec![],
            tools: vec![],
            max_tokens: Some(2048),
            thinking: None,
            reasoning_effort: None,
            temperature: None,
            retain_provider_round: false,
            isolate_malformed_tool_calls: false,
            json_object: false,
        };
        let body = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert_eq!(body["max_completion_tokens"], 2048);
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn test_output_cap_applies_to_dynamic_max_tokens_field() {
        let compat = ProviderCompat {
            max_tokens_field: Some("max_completion_tokens".into()),
            ..Default::default()
        };
        let provider = OpenAIProvider::new("key", "http://localhost", compat);
        let mut req = simple_request();
        req.max_tokens = Some(200);
        let body = provider.build_request_body(&req, false, true, false, false, Some(100));
        assert_eq!(body["max_completion_tokens"], 100);
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn test_forced_effort_none_is_written_without_request_effort() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let req = simple_request();
        assert!(req.reasoning_effort.is_none());

        let body = provider.build_request_body(&req, false, true, true, false, None);
        assert_eq!(
            body["reasoning_effort"], "none",
            "a gateway that demands effort=none for tools must receive it even when the caller configured no effort"
        );
    }

    // --- temperature ---

    #[test]
    fn test_temperature_some_is_serialized() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut req = simple_request();
        req.temperature = Some(0.5);
        let body = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert_eq!(body["temperature"], 0.5);
    }

    #[test]
    fn test_temperature_none_is_omitted() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let req = simple_request();
        let with_none = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert!(with_none.get("temperature").is_none());
    }

    // --- thinking ---

    #[test]
    fn test_thinking_disabled_is_serialized() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut req = simple_request();
        req.thinking = Some(ThinkingConfig::Disabled);
        let body = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert_eq!(body["thinking"], json!({ "type": "disabled" }));
    }

    #[test]
    fn test_thinking_enabled_carries_budget() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut req = simple_request();
        req.thinking = Some(ThinkingConfig::Enabled { budget_tokens: 8000 });
        let body = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert_eq!(
            body["thinking"],
            json!({ "type": "enabled", "budget_tokens": 8000 })
        );
    }

    #[test]
    fn test_thinking_none_is_omitted() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let req = simple_request();
        let body = provider.build_request_body(&req, provider.should_sanitize_tool_schemas(), true, false, false, None);
        assert!(body.get("thinking").is_none());
    }

    // --- merge_assistant_messages ---

    #[test]
    fn test_merge_assistant_messages_enabled() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: "hello".into(),
                }],
            ),
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: " world".into(),
                }],
            ),
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &openai_compat(), false);
        let assistant_msgs: Vec<_> = result.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(assistant_msgs.len(), 1);
        assert_eq!(assistant_msgs[0]["content"], "hello world");
    }

    #[test]
    fn test_merge_assistant_messages_disabled() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: "hello".into(),
                }],
            ),
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: " world".into(),
                }],
            ),
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &no_compat(), false);
        let assistant_msgs: Vec<_> = result.iter().filter(|m| m["role"] == "assistant").collect();
        assert_eq!(assistant_msgs.len(), 2);
    }

    // --- clean_orphan_tool_calls ---

    #[test]
    fn test_clean_orphan_tool_calls_enabled() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::ToolUse {
                        id: "tc1".into(),
                        name: "bash".into(),
                        input: json!({}),
                        extra: None,
                    },
                    ContentBlock::ToolUse {
                        id: "tc2".into(),
                        name: "read".into(),
                        input: json!({}),
                        extra: None,
                    },
                ],
            ),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "tc1".into(),
                    content: "ok".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
            // tc2 has no result -> orphan
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &openai_compat(), false);
        let assistant = result.iter().find(|m| m["role"] == "assistant").unwrap();
        let tcs = assistant["tool_calls"].as_array().unwrap();
        assert_eq!(tcs.len(), 1);
        assert_eq!(tcs[0]["id"], "tc1");
    }

    #[test]
    fn test_clean_orphan_tool_calls_disabled() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::ToolUse {
                        id: "tc1".into(),
                        name: "bash".into(),
                        input: json!({}),
                        extra: None,
                    },
                    ContentBlock::ToolUse {
                        id: "tc2".into(),
                        name: "read".into(),
                        input: json!({}),
                        extra: None,
                    },
                ],
            ),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "tc1".into(),
                    content: "ok".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &no_compat(), false);
        let assistant = result.iter().find(|m| m["role"] == "assistant").unwrap();
        let tcs = assistant["tool_calls"].as_array().unwrap();
        assert_eq!(tcs.len(), 2);
    }

    fn wire_roles(messages: &[Value]) -> Vec<&str> {
        messages
            .iter()
            .filter_map(|message| message["role"].as_str())
            .collect()
    }

    fn wire_tool_call_ids(message: &Value) -> Vec<&str> {
        message["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|call| call["id"].as_str())
            .collect()
    }

    #[test]
    fn repair_pulls_tool_results_ahead_of_an_intervening_user_message() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "call_skill".into(),
                    name: "Skill".into(),
                    input: json!({"skill": "officecli-xlsx"}),
                    extra: None,
                }],
            ),
            Message::new(
                Role::User,
                vec![ContentBlock::Text {
                    text: "[Catalog Skills this turn]\n- xlsx".into(),
                }],
            ),
            Message::new(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "call_skill".into(),
                    content: "skill body".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &openai_compat(), false);
        assert_eq!(wire_roles(&result), ["assistant", "tool", "user"]);
        assert_eq!(wire_tool_call_ids(&result[0]), ["call_skill"]);
        assert_eq!(result[1]["tool_call_id"], "call_skill");
        assert!(
            result[2]["content"]
                .as_str()
                .unwrap()
                .contains("Catalog Skills")
        );
    }

    #[test]
    fn repair_moves_tool_images_after_every_adjacent_tool_result() {
        let screenshot = nomi_types::tool::ToolImage {
            media_type: "image/png".into(),
            data: "aGVsbG8=".into(),
        };
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::ToolUse {
                        id: "call_a".into(),
                        name: "Read".into(),
                        input: json!({}),
                        extra: None,
                    },
                    ContentBlock::ToolUse {
                        id: "call_b".into(),
                        name: "Skill".into(),
                        input: json!({"skill": "officecli-xlsx"}),
                        extra: None,
                    },
                ],
            ),
            Message::new(
                Role::User,
                vec![
                    ContentBlock::ToolResult {
                        tool_use_id: "call_a".into(),
                        content: "shot".into(),
                        is_error: false,
                        images: vec![screenshot],
                    },
                    ContentBlock::ToolResult {
                        tool_use_id: "call_b".into(),
                        content: "skill body".into(),
                        is_error: false,
                        images: Vec::new(),
                    },
                ],
            ),
        ];
        let mut compat = openai_compat();
        compat.supports_image = Some(true);
        let result = OpenAIProvider::build_messages(&messages, "", &compat, false);
        assert_eq!(wire_roles(&result), ["assistant", "tool", "tool", "user"]);
        assert_eq!(wire_tool_call_ids(&result[0]), ["call_a", "call_b"]);
        assert_eq!(result[1]["tool_call_id"], "call_a");
        assert_eq!(result[2]["tool_call_id"], "call_b");
        assert_eq!(result[3]["role"], "user");
        assert!(
            result[3]["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image_url")),
            "tool screenshots must follow the complete tool-result group"
        );
    }

    #[test]
    fn repair_after_merge_strips_tool_calls_that_are_not_immediately_answered() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "a".into(),
                    name: "Skill".into(),
                    input: json!({}),
                    extra: None,
                }],
            ),
            Message::new(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: "t2".into(),
                }],
            ),
            Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::Text {
                        text: "t3".into(),
                    },
                    ContentBlock::ToolUse {
                        id: "b".into(),
                        name: "Read".into(),
                        input: json!({}),
                        extra: None,
                    },
                    ContentBlock::ToolUse {
                        id: "c".into(),
                        name: "Read".into(),
                        input: json!({}),
                        extra: None,
                    },
                ],
            ),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "a".into(),
                    content: "ok".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &openai_compat(), false);
        assert_eq!(wire_roles(&result), ["assistant", "tool"]);
        assert_eq!(wire_tool_call_ids(&result[0]), ["a"]);
        assert_eq!(result[0]["content"], "t2t3");
        assert_eq!(result[1]["tool_call_id"], "a");
    }

    // --- dedup_tool_results ---

    #[test]
    fn test_dedup_tool_results_enabled() {
        let messages = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "tc1".into(),
                    name: "bash".into(),
                    input: json!({}),
                    extra: None,
                }],
            ),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "tc1".into(),
                    content: "first".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
            Message::new(
                Role::Tool,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "tc1".into(),
                    content: "second".into(),
                    is_error: false,
                    images: Vec::new(),
                }],
            ),
        ];
        let result = OpenAIProvider::build_messages(&messages, "", &openai_compat(), false);
        let tool_msgs: Vec<_> = result.iter().filter(|m| m["role"] == "tool").collect();
        assert_eq!(tool_msgs.len(), 1);
        assert_eq!(tool_msgs[0]["content"], "second");
    }

    // --- usage token parsing ---

    #[test]
    fn test_usage_from_trailing_chunk() {
        // OpenAI sends usage in a trailing chunk where choices:[] — the Done
        // event must carry the token counts from that chunk, not zeros.
        let mut state = StreamState::new();

        // chunk 1: finish_reason + text delta, no usage
        let chunk1 = r#"{"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}"#;
        let events = parse_sse_chunk(chunk1, &mut state, false);
        // TextDelta is emitted immediately; Done is deferred.
        assert!(
            events.iter().all(|e| !matches!(e, LlmEvent::Done { .. })),
            "Done should be deferred, not emitted with finish_reason chunk"
        );
        assert!(state.pending_done.is_some());

        // chunk 2: trailing usage-only chunk (choices:[])
        let chunk2 = r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#;
        let events2 = parse_sse_chunk(chunk2, &mut state, false);
        assert!(events2.is_empty());
        assert_eq!(state.input_tokens, 10);
        assert_eq!(state.output_tokens, 5);

        // [DONE] — flush with final counts
        let done = state.flush_done().expect("pending_done should be Some");
        match done {
            LlmEvent::Done { stop_reason, usage } => {
                assert_eq!(stop_reason, StopReason::EndTurn);
                assert_eq!(usage.input_tokens, 10);
                assert_eq!(usage.output_tokens, 5);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn test_usage_in_finish_chunk() {
        // Some providers/models include usage in the same chunk as finish_reason.
        // Counts should still be correct after flush.
        let mut state = StreamState::new();

        // No text delta here, only finish_reason + usage in the same chunk.
        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":3}}"#;
        let events = parse_sse_chunk(chunk, &mut state, false);
        assert!(
            events.iter().all(|e| !matches!(e, LlmEvent::Done { .. })),
            "Done should be deferred even when usage is in the finish chunk"
        );
        assert_eq!(state.output_tokens, 3);

        let done = state.flush_done().unwrap();
        match done {
            LlmEvent::Done { usage, .. } => {
                assert_eq!(usage.output_tokens, 3);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn test_build_tools_deferred_has_empty_parameters() {
        let tools = vec![
            ToolDef {
                name: "Read".into(),
                description: "Read a file".into(),
                input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                deferred: false,
            },
            ToolDef {
                name: "DelegateTool".into(),
                description: "Delegate tasks to Agents".into(),
                input_schema: json!({"type": "object", "properties": {"agents": {"type": "array"}}}),
                deferred: true,
            },
        ];
        let result = OpenAIProvider::build_tools(&tools, false);

        // Core tool has full parameters
        let read_params = &result[0]["function"]["parameters"];
        assert!(read_params["properties"].get("path").is_some());

        // Deferred tool has empty parameters and modified description
        let spawn_params = &result[1]["function"]["parameters"];
        assert!(spawn_params["properties"].as_object().unwrap().is_empty());
        let spawn_desc = result[1]["function"]["description"].as_str().unwrap();
        assert!(spawn_desc.contains("ToolSearch"));
    }

    #[test]
    fn test_request_body_uses_explicit_schema_sanitize_snapshot() {
        let provider = OpenAIProvider::new("key", "http://localhost", openai_compat());
        let mut request = simple_request();
        request.tools.push(ToolDef {
            name: "Read".into(),
            description: "Read a file".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "oneOf": [{ "required": ["path"] }]
            }),
            deferred: false,
        });

        provider.sanitize_tool_schemas.store(true, Ordering::Release);

        let unsanitized = provider.build_request_body(&request, false, true, false, false, None);
        assert!(
            unsanitized["tools"][0]["function"]["parameters"]
                .get("oneOf")
                .is_some()
        );

        let sanitized = provider.build_request_body(&request, true, true, false, false, None);
        assert!(
            sanitized["tools"][0]["function"]["parameters"]
                .get("oneOf")
                .is_none()
        );
    }

    #[test]
    fn usage_includes_prompt_cache_hit_tokens() {
        // DeepSeek reports prompt_tokens as the full input (hit + miss).
        // prompt_cache_hit_tokens is a breakdown, not an extra addend.
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000000,"completion_tokens":100,"prompt_cache_hit_tokens":999500,"prompt_cache_miss_tokens":500}}"#;
        let _ = parse_sse_chunk(chunk, &mut state, false);

        assert_eq!(state.input_tokens, 1_000_000);
        assert_eq!(state.cache_read_tokens, 999_500);
        assert_eq!(state.output_tokens, 100);
    }

    #[test]
    fn usage_adds_cache_hit_when_prompt_tokens_are_miss_only() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":500,"completion_tokens":100,"prompt_cache_hit_tokens":999500}}"#;
        let _ = parse_sse_chunk(chunk, &mut state, false);

        assert_eq!(state.input_tokens, 1_000_000);
        assert_eq!(state.cache_read_tokens, 999_500);
        assert_eq!(state.output_tokens, 100);
    }

    #[test]
    fn usage_explicit_miss_is_authoritative_when_hit_is_smaller_than_miss() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":20000,"completion_tokens":10,"prompt_cache_hit_tokens":7900,"prompt_cache_miss_tokens":20000}}"#;
        let _ = parse_sse_chunk(chunk, &mut state, false);

        assert_eq!(state.input_tokens, 27_900);
        assert_eq!(state.cache_read_tokens, 7_900);
    }

    #[test]
    fn usage_with_prompt_tokens_details_cached() {
        // OpenAI standard: prompt_tokens already includes cached_tokens (it's the total)
        // prompt_tokens_details.cached_tokens is informational only
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000000,"completion_tokens":100,"prompt_tokens_details":{"cached_tokens":999000}}}"#;
        let _ = parse_sse_chunk(chunk, &mut state, false);

        // prompt_tokens is already the full total for OpenAI
        assert_eq!(state.input_tokens, 1_000_000);
        assert_eq!(state.output_tokens, 100);
    }

    #[test]
    fn usage_without_cache_fields_unchanged() {
        // Provider that only sends prompt_tokens (no cache fields)
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":50000,"completion_tokens":200}}"#;
        let _ = parse_sse_chunk(chunk, &mut state, false);

        assert_eq!(state.input_tokens, 50_000);
        assert_eq!(state.output_tokens, 200);
    }

    #[test]
    fn tool_calls_with_stop_finish_reason_are_committed_as_tool_use() {
        // Gemini and some OpenAI-compatible gateways use `stop` even when a
        // structured call was emitted. The call is still validated atomically.
        let mut state = StreamState::new();

        // chunk 1: tool call delta (name + partial args)
        let chunk1 = r#"{"choices":[{"delta":{"role":"assistant","tool_calls":[{"index":0,"extra_content":{},"function":{"arguments":"{\"skill\":\"test\",\"args\":\"hello\"}","name":"Skill"},"id":"call_abc123","type":"function"}]},"index":0}]}"#;
        let events1 = parse_sse_chunk(chunk1, &mut state, false);
        let progress = events1
            .iter()
            .find(|e| matches!(e, LlmEvent::ToolUseDelta { .. }))
            .expect("tool call deltas should announce running work before finish_reason");
        if let LlmEvent::ToolUseDelta { id, name, input } = progress {
            assert_eq!(id, "call_abc123");
            assert_eq!(name, "Skill");
            assert_eq!(input.as_ref().unwrap()["skill"], "test");
        }
        assert_eq!(state.tool_calls.len(), 1);
        assert_eq!(state.tool_calls[0].name, "Skill");

        // chunk 2: finish_reason:"stop" (not "tool_calls")
        let chunk2 = r#"{"choices":[{"delta":{"role":"assistant"},"finish_reason":"stop","index":0}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}"#;
        let events2 = parse_sse_chunk(chunk2, &mut state, false);

        assert!(events2
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. } | LlmEvent::Done { .. })));
        let terminal = state.drain_terminal_events();
        assert!(terminal.iter().any(
            |event| matches!(event, LlmEvent::ToolUse { id, name, .. } if id == "call_abc123" && name == "Skill")
        ));
        assert!(matches!(
            terminal.last(),
            Some(LlmEvent::Done {
                stop_reason: StopReason::ToolUse,
                ..
            })
        ));
    }

    #[test]
    fn malformed_single_chunk_tool_arguments_emit_error_not_tool_use() {
        let mut state = StreamState::new();
        let chunk = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_bad",
                        "function": {
                            "name": "update_base",
                            "arguments": "{\"kb_id\":]"
                        }
                    }]
                },
                "finish_reason": "tool_calls",
                "index": 0
            }]
        })
        .to_string();

        let events = parse_sse_chunk(&chunk, &mut state, false);

        assert!(
            events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. })),
            "malformed arguments must never become an executable tool call: {events:?}"
        );
        let terminal = state.drain_terminal_events();
        let message = terminal
            .iter()
            .find_map(|event| match event {
                LlmEvent::Error(message) => Some(message),
                _ => None,
            })
            .expect("malformed arguments should surface an explicit provider error");
        assert!(message.contains("malformed JSON arguments"));
        assert!(message.contains("update_base"));
        assert!(message.contains("call_bad"));
        assert!(state.pending_done.is_none());
    }

    #[test]
    fn malformed_streamed_tool_arguments_emit_error_after_aggregation() {
        let mut state = StreamState::new();
        let first = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_split_bad",
                        "function": {
                            "name": "create_base",
                            "arguments": "{\"name\":"
                        }
                    }]
                },
                "finish_reason": null,
                "index": 0
            }]
        })
        .to_string();
        let second = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "arguments": "]}" }
                    }]
                },
                "finish_reason": "tool_calls",
                "index": 0
            }]
        })
        .to_string();

        let first_events = parse_sse_chunk(&first, &mut state, false);
        assert!(
            first_events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. }))
        );
        let final_events = parse_sse_chunk(&second, &mut state, false);

        assert!(
            final_events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. }))
        );
        let terminal = state.drain_terminal_events();
        assert!(terminal.iter().any(
            |event| matches!(event, LlmEvent::Error(message) if message.contains("call_split_bad"))
        ));
        assert!(state.pending_done.is_none());
    }

    #[tokio::test]
    async fn malformed_tool_arguments_persist_raw_failed_sse() {
        let directory = std::env::temp_dir().join(format!(
            "nomi-openai-sse-capture-{}",
            uuid::Uuid::now_v7()
        ));
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_bad\",\"function\":{\"name\":\"Write\",\"arguments\":\"{\\\"file_path\\\":\\\"index.html\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_owned())
                .expect("build SSE response"),
        );
        let capture = FailedSseCaptureContext::with_directory(
            directory.clone(),
            "openai-compatible",
            "test-model",
            Some("turn-test".into()),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        assert!(matches!(
            process_sse_stream_with_capture(response, &tx, false, false, Some(capture)).await,
            StreamOutcome::Ok
        ));
        drop(tx);
        assert!(matches!(
            rx.recv().await,
            Some(nomi_types::llm::LlmEvent::ToolUseDelta { .. })
        ));
        assert!(matches!(
            rx.recv().await,
            Some(nomi_types::llm::LlmEvent::Error(message)) if message.contains("malformed JSON arguments")
        ));

        let sse_path = std::fs::read_dir(&directory)
            .expect("capture directory exists")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|extension| extension == "sse"))
            .expect("failed stream is persisted");
        assert_eq!(std::fs::read_to_string(&sse_path).expect("read SSE"), body);
        let metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(sse_path.with_extension("json")).expect("read metadata"),
        )
        .expect("metadata JSON");
        assert_eq!(metadata["turn_id"], "turn-test");
        assert!(metadata["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("malformed JSON arguments")));

        std::fs::remove_dir_all(directory).expect("remove test diagnostics");
    }

    #[tokio::test]
    async fn truncated_sse_malformed_tool_args_persists_error_column_excerpt_in_metadata() {
        let directory = std::env::temp_dir().join(format!(
            "nomi-openai-sse-truncated-malformed-{}",
            uuid::Uuid::now_v7()
        ));
        // Build an SSE stream larger than 256 KiB so the raw `.sse` file is
        // truncated before the broken JSON syntax appears in the tool arguments.
        let mut body = String::new();
        body.push_str(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_big\",\"type\":\"function\",\"function\":{\"name\":\"ls_patch_activities\",\"arguments\":\"{\\\"ops\\\":[{\\\"text\\\":\\\"\"}}]},\"finish_reason\":null}]}\n\n",
        );
        // Each SSE event is ~150 bytes; 2200 events > 330 KiB (> 256 KiB cap).
        let filler_chunk = "边界层黏性底层分析";
        let mut expected_raw = String::from("{\"ops\":[{\"text\":\"");
        for _ in 0..2200 {
            body.push_str(&format!(
                "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":\"{filler_chunk}\"}}}}]}},\"finish_reason\":null}}]}}\n\n"
            ));
            expected_raw.push_str(filler_chunk);
        }
        let broken_tail = "\"}, unquoted_bad_key: \"激波干扰后缀\"]}";
        let escaped_tail = serde_json::to_string(broken_tail).expect("escape tail");
        body.push_str(&format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":{escaped_tail}}}}}]}},\"finish_reason\":\"tool_calls\"}}]}}\n\n"
        ));
        body.push_str("data: [DONE]\n\n");
        expected_raw.push_str(broken_tail);

        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body)
                .expect("build truncated malformed SSE response"),
        );
        let capture = FailedSseCaptureContext::with_directory(
            directory.clone(),
            "openai-compatible",
            "test-model",
            Some("turn-truncated-malformed".into()),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);

        assert!(matches!(
            process_sse_stream_with_capture(response, &tx, false, false, Some(capture)).await,
            StreamOutcome::Ok
        ));
        drop(tx);
        let mut saw_error = false;
        while let Some(event) = rx.recv().await {
            if let LlmEvent::Error(message) = event
                && message.contains("malformed JSON arguments")
            {
                saw_error = true;
            }
        }
        assert!(saw_error, "malformed tool arguments must emit LlmEvent::Error");

        let sse_path = std::fs::read_dir(&directory)
            .expect("capture directory exists")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|extension| extension == "sse"))
            .expect("failed stream is persisted");
        let sse_text = String::from_utf8_lossy(&std::fs::read(&sse_path).expect("read SSE"))
            .into_owned();
        assert!(
            !sse_text.contains("unquoted_bad_key"),
            "test precondition: .sse capture must truncate before the broken tail"
        );

        let metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(sse_path.with_extension("json")).expect("read metadata"),
        )
        .expect("metadata JSON");
        assert_eq!(metadata["truncated"], true);
        let excerpt = &metadata["malformed_args_excerpt"];
        assert_eq!(excerpt["tool"], "ls_patch_activities");
        assert_eq!(excerpt["call_id"], "call_big");
        assert_eq!(excerpt["total_chars"], expected_raw.chars().count());
        assert!(excerpt["error_column"].as_u64().is_some_and(|col| col > 1000));
        let excerpt_text = excerpt["excerpt"]
            .as_str()
            .expect("malformed_args_excerpt.excerpt must be a string");
        assert!(
            excerpt_text.contains("unquoted_bad_key"),
            "excerpt must preserve the broken token past the 256KiB SSE truncation limit: {excerpt_text}"
        );
        assert!(excerpt_text.chars().count() <= 1001);

        std::fs::remove_dir_all(directory).expect("remove test diagnostics");
    }

    #[tokio::test]
    async fn invalid_utf8_sse_emits_stream_error_and_persists_capture() {
        let directory = std::env::temp_dir().join(format!(
            "nomi-openai-sse-invalid-utf8-{}",
            uuid::Uuid::now_v7()
        ));
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(b"data: {\xff}\n\n".to_vec())
                .expect("build invalid UTF-8 SSE response"),
        );
        let capture = FailedSseCaptureContext::with_directory(
            directory.clone(),
            "openai-compatible",
            "test-model",
            Some("turn-invalid-utf8".into()),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        assert!(matches!(
            process_sse_stream_with_capture(response, &tx, false, false, Some(capture)).await,
            StreamOutcome::Ok
        ));
        drop(tx);
        assert!(matches!(
            rx.recv().await,
            Some(LlmEvent::Error(message)) if message.contains("invalid UTF-8")
        ));

        let metadata_path = std::fs::read_dir(&directory)
            .expect("capture directory exists")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|extension| extension == "json"))
            .expect("failed stream metadata is persisted");
        let metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(metadata_path).expect("read metadata"),
        )
        .expect("metadata JSON");
        assert_eq!(metadata["turn_id"], "turn-invalid-utf8");
        assert!(metadata["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("invalid UTF-8")));

        std::fs::remove_dir_all(directory).expect("remove test diagnostics");
    }

    #[tokio::test]
    async fn eof_before_finish_reason_returns_failed_stream_and_persists_capture() {
        let directory = std::env::temp_dir().join(format!(
            "nomi-openai-sse-eof-{}",
            uuid::Uuid::now_v7()
        ));
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n"
        );
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(body.to_owned())
                .expect("build truncated SSE response"),
        );
        let capture = FailedSseCaptureContext::with_directory(
            directory.clone(),
            "openai-compatible",
            "test-model",
            Some("turn-eof".into()),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);

        assert!(matches!(
            process_sse_stream_with_capture(response, &tx, false, false, Some(capture)).await,
            StreamOutcome::FailedPartial(_)
        ));
        assert!(matches!(rx.recv().await, Some(LlmEvent::TextDelta(text)) if text == "partial"));
        drop(tx);

        let metadata_path = std::fs::read_dir(&directory)
            .expect("capture directory exists")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|extension| extension == "json"))
            .expect("failed stream metadata is persisted");
        let metadata: serde_json::Value = serde_json::from_slice(
            &std::fs::read(metadata_path).expect("read metadata"),
        )
        .expect("metadata JSON");
        assert_eq!(metadata["turn_id"], "turn-eof");
        assert!(metadata["failure_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("before finish_reason")));

        std::fs::remove_dir_all(directory).expect("remove test diagnostics");
    }

    #[test]
    fn object_tool_arguments_are_normalized_and_validated() {
        let mut state = StreamState::new();
        let chunk = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_object_args",
                        "function": {
                            "name": "update_base",
                            "arguments": { "kb_id": "kb_1" }
                        }
                    }]
                },
                "finish_reason": "tool_calls",
                "index": 0
            }]
        })
        .to_string();

        let events = parse_sse_chunk(&chunk, &mut state, false);
        assert!(events
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. } | LlmEvent::Done { .. })));
        assert!(state.drain_terminal_events().iter().any(
            |event| matches!(event, LlmEvent::ToolUse { name, input, .. } if name == "update_base" && input["kb_id"] == "kb_1")
        ));
    }

    #[test]
    fn tool_call_argument_stream_emits_file_target_preview_before_finish() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_write_1","function":{"name":"Write","arguments":"{\"file_path\":\"/tmp/snake.html\",\"content\":\""}}]},"finish_reason":null,"index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, false);

        let progress = events
            .iter()
            .find(|e| matches!(e, LlmEvent::ToolUseDelta { .. }))
            .expect("Write should be announced while arguments are still streaming");
        if let LlmEvent::ToolUseDelta { id, name, input } = progress {
            assert_eq!(id, "call_write_1");
            assert_eq!(name, "Write");
            assert_eq!(input.as_ref().unwrap()["file_path"], "/tmp/snake.html");
            assert!(
                input.as_ref().unwrap().get("content").is_none(),
                "large write content must not be pushed as a progress preview"
            );
        }
    }

    #[test]
    fn auto_tool_id_is_stable_between_progress_and_final_tool_use() {
        let mut state = StreamState::new();

        let chunk1 = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"Bash","arguments":"{\"command\":\"bun test\"}"}}]},"finish_reason":null,"index":0}]}"#;
        let events1 = parse_sse_chunk(chunk1, &mut state, true);
        let progress_id = events1
            .iter()
            .find_map(|e| match e {
                LlmEvent::ToolUseDelta { id, .. } => Some(id.clone()),
                _ => None,
            })
            .expect("auto-id providers should still emit a stable progress event");

        let chunk2 = r#"{"choices":[{"delta":{},"finish_reason":"tool_calls","index":0}]}"#;
        let events2 = parse_sse_chunk(chunk2, &mut state, true);
        assert!(events2
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. })));
        let terminal = state.drain_terminal_events();
        let final_id = terminal
            .iter()
            .find_map(|e| match e {
                LlmEvent::ToolUse { id, .. } => Some(id.clone()),
                _ => None,
            })
            .expect("final tool use should be emitted");

        assert_eq!(progress_id, final_id);
    }

    #[test]
    fn stop_without_tool_calls_unchanged() {
        // Standard stop without tool calls should still produce EndTurn.
        let mut state = StreamState::new();

        let chunk =
            r#"{"choices":[{"delta":{"content":"done"},"finish_reason":"stop","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, false);

        let text_events: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, LlmEvent::TextDelta(_)))
            .collect();
        assert_eq!(text_events.len(), 1);

        let done = state.flush_done().unwrap();
        match done {
            LlmEvent::Done { stop_reason, .. } => {
                assert_eq!(stop_reason, StopReason::EndTurn);
            }
            other => panic!("expected Done with EndTurn, got {other:?}"),
        }
    }

    #[test]
    fn test_auto_tool_id_generates_id_when_empty() {
        let mut state = StreamState::new();

        // Simulate a provider that returns tool_calls without an id field
        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"get_weather","arguments":"{\"city\":\"Beijing\"}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, true);
        assert!(events
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. })));
        let terminal = state.drain_terminal_events();

        let tool_use = terminal
            .iter()
            .find(|e| matches!(e, LlmEvent::ToolUse { .. }))
            .expect("should emit ToolUse event");

        if let LlmEvent::ToolUse { id, name, .. } = tool_use {
            assert!(!id.is_empty(), "id should be auto-generated, not empty");
            assert!(id.starts_with("call_"), "id should have call_ prefix");
            assert_eq!(name, "get_weather");
        }
    }

    #[test]
    fn test_auto_tool_id_preserves_existing_id() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_existing_123","function":{"name":"read_file","arguments":"{}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, true);
        assert!(events
            .iter()
            .all(|event| !matches!(event, LlmEvent::ToolUse { .. })));
        let terminal = state.drain_terminal_events();

        let tool_use = terminal
            .iter()
            .find(|e| matches!(e, LlmEvent::ToolUse { .. }))
            .expect("should emit ToolUse event");

        if let LlmEvent::ToolUse { id, .. } = tool_use {
            assert_eq!(id, "call_existing_123", "existing id should be preserved");
        }
    }

    #[test]
    fn missing_tool_id_emits_error_when_auto_id_is_disabled() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"get_weather","arguments":"{}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, false);

        assert!(
            events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. }))
        );
        let terminal = state.drain_terminal_events();
        assert!(terminal.iter().any(
            |event| matches!(event, LlmEvent::Error(message) if message.contains("without a call id"))
        ));
    }

    #[test]
    fn missing_tool_name_emits_error() {
        let mut state = StreamState::new();

        let chunk = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_missing_name","function":{"arguments":"{}"}}]},"finish_reason":"tool_calls","index":0}]}"#;
        let events = parse_sse_chunk(chunk, &mut state, false);

        assert!(
            events
                .iter()
                .all(|event| !matches!(event, LlmEvent::ToolUse { .. }))
        );
        let terminal = state.drain_terminal_events();
        assert!(terminal.iter().any(
            |event| matches!(event, LlmEvent::Error(message) if message.contains("missing function name") && message.contains("call_missing_name"))
        ));
    }
}
