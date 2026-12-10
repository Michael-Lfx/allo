//! Outbound prompt/history preparation, automation-result compaction, and
//! byte-stable context window trimming.
//!
//! Never mutates persisted session history; applies multimodal image budgets
//! and stable truncation markers before provider requests.

use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, UserContent, UserMessage};

use super::message_codec::{
    log_preview, now_ms, repair_tool_call_history, to_agent_message,
};
use super::prompt_cache_fence::stable_truncate_chars;
use crate::multimodal::{
    MultimodalWindowBudget, apply_multimodal_window,
    build_user_content_with_images,
};
use crate::types::{
    AutomationRunOutcome, ContentBlock, Message, MessageSource, Role,
};

/// Maximum Unicode scalar chars retained per tool result before host context
/// compaction trims the tail.
pub(super) const MAX_TOOL_RESULT_CHARS: usize = 32_000;

/// Keep only the newest scheduled automation results at full text in outbound
/// LLM history; older ones are compacted to a 1-line header + short summary.
const MAX_FULL_AUTOMATION_RESULTS_IN_CONTEXT: usize = 3;
const COMPACT_AUTOMATION_SUMMARY_CHARS: usize = 240;

/// Conservative fallback character budget when the provider catalog does not
/// declare `context_window`.
pub(super) const DEFAULT_CONTEXT_CHAR_BUDGET: usize = 240_000;

pub(super) struct PreparedOutboundInputs {
    pub(super) prompts: Vec<AgentMessage>,
    pub(super) history: Vec<AgentMessage>,
    pub(super) live_image_count: usize,
}

fn image_refs(blocks: &[ContentBlock]) -> Vec<&ContentBlock> {
    blocks
        .iter()
        .filter(|b| matches!(b, ContentBlock::Image { .. }))
        .collect()
}

fn is_automation_result_message(message: &Message) -> bool {
    match &message.source {
        MessageSource::AutomationResult(_) => true,
        MessageSource::SystemEvent { event_kind } => {
            event_kind == "automation_result"
        }
        _ => false,
    }
}

fn compact_automation_result_text(message: &Message) -> String {
    const PREFIX: &str = "[Scheduled automation result]\n";
    let raw = message.text();
    let rest = raw.strip_prefix(PREFIX).unwrap_or(&raw);
    let (header, body) = if let MessageSource::AutomationResult(meta) =
        &message.source
    {
        let outcome = match meta.outcome {
            AutomationRunOutcome::Succeeded => "succeeded",
            AutomationRunOutcome::Failed => "failed",
            AutomationRunOutcome::Interrupted => "interrupted",
        };
        let duration = meta
            .duration_secs
            .map_or_else(String::new, |secs| format!(", {secs}s"));
        let title = meta.title.trim();
        let header = if title.is_empty() {
            format!(
                "[Scheduled automation result (summary)] ({outcome}{duration})"
            )
        } else {
            format!(
                "[Scheduled automation result (summary)] {title} ({outcome}{duration})"
            )
        };
        let body = rest
            .split_once("\n\n")
            .map_or(rest, |(_, body)| body)
            .trim();
        (header, body)
    } else {
        let (raw_header, body) = if let Some((h, b)) = rest.split_once("\n\n") {
            (h.lines().next().unwrap_or("").trim(), b.trim())
        } else if let Some((h, b)) = rest.split_once('\n') {
            (h.trim(), b.trim())
        } else {
            ("", rest.trim())
        };
        let header = if raw_header.is_empty() {
            "[Scheduled automation result (summary)]".to_owned()
        } else {
            format!(
                "[Scheduled automation result (summary)] {}",
                log_preview(raw_header, 120)
            )
        };
        (header, body)
    };
    let collapsed: String =
        body.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        header
    } else {
        let summary = log_preview(&collapsed, COMPACT_AUTOMATION_SUMMARY_CHARS);
        format!("{header}\n{summary}")
    }
}

pub(super) fn prepare_outbound_inputs(
    history_messages: &[Message],
    prompt: &str,
    prompt_images: &[ContentBlock],
    supports_vision: bool,
) -> Result<PreparedOutboundInputs, String> {
    let budget = MultimodalWindowBudget::default();
    let (mut rem_turns, mut rem_total, mut live_total) =
        (budget.recent_image_turns, budget.max_total_images, 0_usize);
    let mut take_slots = |count: usize, avail: usize| -> usize {
        if !supports_vision || count == 0 || rem_turns == 0 || avail == 0 {
            return 0;
        }
        rem_turns -= 1;
        count.min(budget.max_images_per_turn).min(avail)
    };

    let p_refs = image_refs(prompt_images);
    let p_slots = take_slots(p_refs.len(), rem_total);
    let (prompt_content, p_live) = build_user_content_with_images(
        prompt,
        &p_refs,
        p_slots,
        supports_vision,
    );
    rem_total = rem_total.saturating_sub(p_live);
    live_total = live_total.saturating_add(p_live);

    let mut remaining_full_auto = MAX_FULL_AUTOMATION_RESULTS_IN_CONTEXT;
    let mut compact_auto = vec![false; history_messages.len()];
    for (idx, msg) in history_messages.iter().enumerate().rev() {
        if is_automation_result_message(msg) {
            if remaining_full_auto > 0 {
                remaining_full_auto -= 1;
            } else {
                compact_auto[idx] = true;
            }
        }
    }

    let mut hist_user = vec![None; history_messages.len()];
    if supports_vision {
        for (idx, msg) in history_messages.iter().enumerate().rev() {
            if msg.role != Role::User || compact_auto[idx] {
                continue;
            }
            let refs = image_refs(&msg.content);
            if refs.is_empty() {
                continue;
            }
            let slots = take_slots(refs.len(), rem_total);
            let (content, live) =
                build_user_content_with_images(&msg.text(), &refs, slots, true);
            rem_total = rem_total.saturating_sub(live);
            live_total = live_total.saturating_add(live);
            hist_user[idx] = Some(content);
        }
    }

    let mut history = Vec::with_capacity(history_messages.len());
    for (idx, msg) in history_messages.iter().enumerate() {
        if compact_auto[idx] {
            history.push(AgentMessage::User(UserMessage::new(
                UserContent::Text(compact_automation_result_text(msg)),
                now_ms(),
            )));
        } else if let Some(uc) = hist_user[idx].take() {
            history.push(AgentMessage::User(UserMessage::new(uc, now_ms())));
        } else if let Some(conv) = to_agent_message(msg)? {
            history.push(conv);
        }
    }
    Ok(PreparedOutboundInputs {
        prompts: vec![AgentMessage::User(UserMessage::new(
            prompt_content,
            now_ms(),
        ))],
        history: repair_tool_call_history(history),
        live_image_count: live_total,
    })
}

fn message_char_len(message: &AgentMessage) -> usize {
    match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text.chars().count(),
            UserContent::Blocks(blocks) => blocks
                .iter()
                .map(|b| match b {
                    Content::Text(t) => t.text.chars().count(),
                    Content::Image(_) => 1024,
                    _ => 0,
                })
                .sum(),
        },
        AgentMessage::Assistant(assistant) => assistant
            .content
            .iter()
            .map(|c| match c {
                Content::Text(t) => t.text.chars().count(),
                Content::Thinking(t) => t.thinking.chars().count(),
                Content::ToolCall(call) => {
                    call.name.len() + call.arguments.to_string().chars().count()
                }
                Content::Image(_) => 256,
            })
            .sum(),
        AgentMessage::ToolResult(result) => result
            .content
            .iter()
            .map(|c| match c {
                Content::Text(t) => t.text.chars().count(),
                Content::Thinking(t) => t.thinking.chars().count(),
                Content::ToolCall(_) => 64,
                Content::Image(_) => 256,
            })
            .sum(),
        AgentMessage::Custom(_) => 0,
    }
}

/// Bound per-tool-result length with byte-stable suffix and trim oldest history
/// turns while preserving strict `Assistant(ToolCall)` -> `ToolResult` pairing.
pub(super) fn compact_context_messages(
    mut messages: Vec<AgentMessage>,
    char_budget: usize,
) -> Vec<AgentMessage> {
    apply_multimodal_window(&mut messages, MultimodalWindowBudget::default());
    for message in &mut messages {
        if let AgentMessage::ToolResult(result) = message {
            for block in &mut result.content {
                if let Content::Text(text) = block
                    && let Some(trimmed) =
                        stable_truncate_chars(&text.text, MAX_TOOL_RESULT_CHARS)
                {
                    text.text = trimmed;
                }
            }
        }
    }
    let mut total_chars: usize = messages.iter().map(message_char_len).sum();
    if total_chars <= char_budget || messages.len() <= 2 {
        return messages;
    }
    let mut start = 0_usize;
    while total_chars > char_budget && messages.len().saturating_sub(start) > 2
    {
        let mut next_start = start + 1;
        if matches!(messages.get(start), Some(AgentMessage::Assistant(_))) {
            while next_start < messages.len()
                && matches!(
                    messages.get(next_start),
                    Some(AgentMessage::ToolResult(_))
                )
            {
                next_start += 1;
            }
        }
        if messages.len().saturating_sub(next_start) < 1 {
            break;
        }
        for dropped in &messages[start..next_start] {
            total_chars = total_chars.saturating_sub(message_char_len(dropped));
        }
        start = next_start;
    }
    while start < messages.len().saturating_sub(1)
        && matches!(messages.get(start), Some(AgentMessage::ToolResult(_)))
    {
        start += 1;
    }
    if start > 0 {
        messages.drain(..start);
    }
    messages
}
