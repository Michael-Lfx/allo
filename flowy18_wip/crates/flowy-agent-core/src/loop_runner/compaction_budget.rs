//! Token budget estimation, compaction policy thresholds, and old-turn
//! `Content::Thinking` pruning for segmented history compaction.
//!
//! Does not perform stratum cutting or checkpoint rendering.

use std::fmt;
use std::sync::Arc;

use flowy_agent_store::BudgetPolicyTable;
use rpi_agent::{AgentMessage, AgentTool};
use rpi_ai::types::{Content, UserContent};

/// Conservative fallback trigger threshold when `context_window == 0`.
const UNKNOWN_WINDOW_TRIGGER_TOKENS: usize = 60_000;
/// Minimum viable trigger threshold for normal windows above this size.
const MIN_TRIGGER_TOKENS: usize = 4_096;
/// Maximum recent tail tokens reserved when possible.
const MAX_KEEP_RECENT_TOKENS: usize = 24_000;
/// Fixed per-tool JSON schema framing overhead in token estimates.
const TOOL_SCHEMA_OVERHEAD: usize = 16;
/// Fixed per-message framing overhead in token estimates.
pub(super) const MESSAGE_OVERHEAD: usize = 4;

/// Hysteresis token thresholds governing segmented history compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactionPolicy {
    pub(super) trigger: usize,
    pub(super) target: usize,
    pub(super) keep_recent: usize,
}

impl CompactionPolicy {
    /// Derives the active compaction policy for a provider `context_window`,
    /// always capping `trigger` at [`BudgetPolicyTable::compaction_token_threshold`] (`150_000`)
    /// without exceeding small windows.
    #[must_use]
    pub(super) fn for_context_window(context_window: u64) -> Self {
        let cap_tokens =
            BudgetPolicyTable::default().compaction_token_threshold();
        let trigger = if context_window == 0 {
            UNKNOWN_WINDOW_TRIGGER_TOKENS.min(cap_tokens)
        } else {
            let window =
                usize::try_from(context_window).unwrap_or(usize::MAX / 4);
            let three_quarters = window.saturating_mul(3) / 4;
            if window <= MIN_TRIGGER_TOKENS {
                three_quarters.max(512).min(window)
            } else {
                three_quarters.min(cap_tokens).max(MIN_TRIGGER_TOKENS)
            }
        };
        Self::from_trigger_tokens(trigger)
    }

    #[must_use]
    pub(super) fn from_trigger_tokens(trigger_tokens: usize) -> Self {
        let trigger = trigger_tokens.max(512);
        let target = (trigger.saturating_mul(45) / 100).max(256);
        let keep_recent = (trigger.saturating_mul(16) / 100)
            .clamp(128, MAX_KEEP_RECENT_TOKENS);
        Self {
            trigger,
            target,
            keep_recent,
        }
    }

    #[must_use]
    pub(super) const fn segment_budget(self) -> usize {
        let delta = self.trigger.saturating_sub(self.target);
        if delta < 256 { 256 } else { delta }
    }
}

/// Structured fail-closed rejection when even maximum safe compaction cannot
/// fit the final outbound request inside `context_window`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BudgetExceededError {
    pub(super) total_tokens: usize,
    pub(super) context_window: usize,
    pub(super) system_tokens: usize,
    pub(super) tools_tokens: usize,
    pub(super) message_tokens: usize,
    pub(super) dynamic_tail_tokens: usize,
    pub(super) output_reserve_tokens: usize,
}

impl fmt::Display for BudgetExceededError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "context_limit_exceeded: final request estimate ({} tokens: system={}, tools={}, messages={}, dynamic_tail={}, output_reserve={}) exceeds context window ({} tokens) after maximum safe compaction",
            self.total_tokens,
            self.system_tokens,
            self.tools_tokens,
            self.message_tokens,
            self.dynamic_tail_tokens,
            self.output_reserve_tokens,
            self.context_window,
        )
    }
}

/// CJK-aware conservative token estimate: ~4 ASCII chars/token, ~1.5 non-ASCII chars/token.
#[must_use]
pub(super) fn estimate_text_tokens(text: &str) -> usize {
    let mut ascii = 0_usize;
    let mut non_ascii = 0_usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    let ascii_tokens = ascii.div_ceil(4);
    let non_ascii_tokens = non_ascii.saturating_mul(2).div_ceil(3);
    ascii_tokens.saturating_add(non_ascii_tokens)
}

#[must_use]
pub(super) fn estimate_system_tokens(system_prompt: &str) -> usize {
    if system_prompt.is_empty() {
        0
    } else {
        estimate_text_tokens(system_prompt).saturating_add(MESSAGE_OVERHEAD)
    }
}

#[must_use]
pub(super) fn estimate_tools_tokens(tools: &[Arc<dyn AgentTool>]) -> usize {
    tools
        .iter()
        .map(|tool| {
            let schema = tool.schema();
            estimate_text_tokens(&schema.name)
                .saturating_add(estimate_text_tokens(&schema.description))
                .saturating_add(estimate_text_tokens(
                    &schema.parameters.as_value().to_string(),
                ))
                .saturating_add(TOOL_SCHEMA_OVERHEAD)
        })
        .sum()
}

#[must_use]
pub(super) fn output_reserve_tokens(
    context_window: u64,
    max_tokens: u64,
) -> usize {
    if context_window == 0 {
        return usize::try_from(max_tokens).unwrap_or(0);
    }
    if max_tokens > 0 {
        usize::try_from(max_tokens).unwrap_or(usize::MAX)
    } else {
        let window = usize::try_from(context_window).unwrap_or(usize::MAX);
        (window / 10).clamp(256, 4_096).min(window / 2)
    }
}

/// Estimates outbound token cost of one `AgentMessage`, ALWAYS counting any
/// `Content::Thinking` currently present in the message.
#[must_use]
pub(super) fn estimate_message_tokens(message: &AgentMessage) -> usize {
    let body = match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => estimate_text_tokens(text),
            UserContent::Blocks(blocks) => blocks
                .iter()
                .map(|b| match b {
                    Content::Text(t) => estimate_text_tokens(&t.text),
                    Content::Image(_) => 1_024,
                    _ => 0,
                })
                .sum(),
        },
        AgentMessage::Assistant(assistant) => assistant
            .content
            .iter()
            .map(|c| match c {
                Content::Text(t) => estimate_text_tokens(&t.text),
                Content::Thinking(t) => estimate_text_tokens(&t.thinking),
                Content::ToolCall(call) => estimate_text_tokens(&call.name)
                    .saturating_add(estimate_text_tokens(
                        &call.arguments.to_string(),
                    )),
                Content::Image(_) => 256,
            })
            .sum(),
        AgentMessage::ToolResult(result) => result
            .content
            .iter()
            .map(|c| match c {
                Content::Text(t) => estimate_text_tokens(&t.text),
                Content::Thinking(t) => estimate_text_tokens(&t.thinking),
                Content::ToolCall(_) => 16,
                Content::Image(_) => 256,
            })
            .sum(),
        AgentMessage::Custom(_) => 0,
    };
    body.saturating_add(MESSAGE_OVERHEAD)
}

/// Removes `Content::Thinking` blocks ONLY from completed prior turns
/// (`idx < active_turn_start`) when the assistant message retains at least one
/// non-thinking block, leaving active-turn reasoning, signatures, and all
/// `ToolCall`/`ToolResult` protocol fields untouched.
pub(super) fn strip_old_thinking_blocks(
    messages: &mut [AgentMessage],
    active_turn_start: usize,
) -> usize {
    let limit = active_turn_start.min(messages.len());
    let mut removed = 0_usize;
    for msg in &mut messages[..limit] {
        let AgentMessage::Assistant(assistant) = msg else {
            continue;
        };
        let has_non_thinking = assistant
            .content
            .iter()
            .any(|b| !matches!(b, Content::Thinking(_)));
        if !has_non_thinking {
            continue;
        }
        let before = assistant.content.len();
        assistant
            .content
            .retain(|b| !matches!(b, Content::Thinking(_)));
        removed = removed
            .saturating_add(before.saturating_sub(assistant.content.len()));
    }
    removed
}
