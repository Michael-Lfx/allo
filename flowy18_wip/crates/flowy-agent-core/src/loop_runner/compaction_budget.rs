//! Approximate token budget estimation, decimal context-window ceiling,
//! soft-compaction policy thresholds, and old-turn `Content::Thinking` pruning
//! for segmented history compaction.
//!
//! All token figures are conservative heuristic estimates (not exact model
//! tokenizer counts). Does not perform stratum cutting or checkpoint rendering.

use std::fmt;
use std::sync::Arc;

use flowy_agent_store::BudgetPolicyTable;
use rpi_agent::{AgentMessage, AgentTool};
use rpi_ai::types::{Content, UserContent};

/// Conservative finite fallback window when provider `context_window == 0`.
/// Never treated as unbounded/infinite.
const UNKNOWN_CONTEXT_WINDOW_FALLBACK_TOKENS: usize = 64_000;
/// Nominal safety margin deducted from `W - output_reserve` on standard windows.
/// Scaled down proportionally on small windows so input budget is never starved.
const DEFAULT_SAFETY_MARGIN_TOKENS: usize = 4_000;
/// Soft-compaction trigger ratio as a percentage of available input budget `B`.
const SOFT_TRIGGER_PERCENT: usize = 85;
/// Soft-compaction target ratio as a percentage of available input budget `B`.
const SOFT_TARGET_PERCENT: usize = 55;
/// Maximum recent tail tokens reserved when possible.
const MAX_KEEP_RECENT_TOKENS: usize = 24_000;
/// Fixed per-tool JSON schema framing overhead in approximate token estimates.
const TOOL_SCHEMA_OVERHEAD: usize = 16;
/// Fixed per-message framing overhead in approximate token estimates.
pub const MESSAGE_OVERHEAD: usize = 4;

/// Resolves the effective decimal hard context-window ceiling `W`:
/// - Trusted provider window (`context_window > 0`): `min(context_window, 300_000)`
///   so large routes (e.g. 1M) are capped at 300,000 while smaller windows are
///   never enlarged.
/// - Unknown window (`context_window == 0`): conservative finite fallback
///   (`64_000`), never infinite.
#[must_use]
pub(super) fn effective_context_window(context_window: u64) -> usize {
    let hard_cap =
        BudgetPolicyTable::default().context_window_hard_cap_tokens();
    if context_window == 0 {
        UNKNOWN_CONTEXT_WINDOW_FALLBACK_TOKENS.min(hard_cap)
    } else {
        usize::try_from(context_window)
            .unwrap_or(usize::MAX)
            .min(hard_cap)
    }
}

/// Computes the single output-token reserve for an already-resolved effective
/// window `W`. Deducted once per request (never double-counted).
#[must_use]
pub(super) fn effective_output_reserve(
    effective_window: usize,
    max_tokens: u64,
) -> usize {
    if max_tokens > 0 {
        usize::try_from(max_tokens).unwrap_or(usize::MAX)
    } else {
        (effective_window / 10)
            .clamp(256, 4_096)
            .min(effective_window / 2)
    }
}

/// Computes the conservative safety margin deducted alongside `output_reserve`
/// to form available input budget `B`. Uses `4_000` on standard windows and
/// scales down proportionally (`<= 10%` of `W - output_reserve`) on small
/// windows.
#[must_use]
pub(super) fn safety_margin_tokens(
    effective_window: usize,
    output_reserve: usize,
) -> usize {
    let pre_margin_input = effective_window.saturating_sub(output_reserve);
    DEFAULT_SAFETY_MARGIN_TOKENS.min(pre_margin_input / 10)
}

/// Resolved per-request context window envelope and soft-compaction thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ContextBudget {
    pub(super) hard_window: usize,
    pub(super) output_reserve: usize,
    pub(super) policy: CompactionPolicy,
}

impl ContextBudget {
    /// Computes the per-request hard ceiling `W`, single output reserve,
    /// adapted safety margin, available input budget `B`, and 85%/55%
    /// soft-compaction policy.
    #[must_use]
    pub(super) fn for_route(context_window: u64, max_tokens: u64) -> Self {
        let hard_window = effective_context_window(context_window);
        let output_reserve = effective_output_reserve(hard_window, max_tokens);
        let safety_margin = safety_margin_tokens(hard_window, output_reserve);
        let available_input_budget = hard_window
            .saturating_sub(output_reserve)
            .saturating_sub(safety_margin);
        let policy =
            CompactionPolicy::from_available_input(available_input_budget);
        Self {
            hard_window,
            output_reserve,
            policy,
        }
    }

    #[must_use]
    pub(super) fn safety_margin(self) -> usize {
        safety_margin_tokens(self.hard_window, self.output_reserve)
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn available_input_budget(self) -> usize {
        self.hard_window
            .saturating_sub(self.output_reserve)
            .saturating_sub(self.safety_margin())
    }
}

/// Hysteresis token thresholds governing segmented history compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactionPolicy {
    pub(super) trigger: usize,
    pub(super) target: usize,
    pub(super) keep_recent: usize,
}

impl CompactionPolicy {
    /// Derives the default soft-compaction policy for a provider
    /// `context_window` with default output reserve (`max_tokens == 0`).
    #[cfg(test)]
    #[must_use]
    pub(super) fn for_context_window(context_window: u64) -> Self {
        ContextBudget::for_route(context_window, 0).policy
    }

    /// Derives soft-compaction thresholds from available input budget `B`:
    /// `trigger = 85% * B`, `target = 55% * B`. Replaces the legacy 150K cap
    /// rather than stacking it, and never enlarges small windows.
    #[must_use]
    pub(super) fn from_available_input(available_input_budget: usize) -> Self {
        let trigger =
            available_input_budget.saturating_mul(SOFT_TRIGGER_PERCENT) / 100;
        let target =
            available_input_budget.saturating_mul(SOFT_TARGET_PERCENT) / 100;
        let keep_recent = (trigger.saturating_mul(16) / 100)
            .min(MAX_KEEP_RECENT_TOKENS)
            .min(target);
        Self {
            trigger,
            target,
            keep_recent,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn from_trigger_tokens(trigger_tokens: usize) -> Self {
        let trigger = trigger_tokens;
        let target =
            trigger.saturating_mul(SOFT_TARGET_PERCENT) / SOFT_TRIGGER_PERCENT;
        let keep_recent = (trigger.saturating_mul(16) / 100)
            .min(MAX_KEEP_RECENT_TOKENS)
            .min(target);
        Self {
            trigger,
            target,
            keep_recent,
        }
    }

    #[must_use]
    pub(super) const fn segment_budget(self) -> usize {
        let delta = self.trigger.saturating_sub(self.target);
        if delta == 0 {
            1
        } else if self.trigger >= 512 && delta < 256 {
            256
        } else {
            delta
        }
    }
}

/// Structured fail-closed rejection when even maximum safe compaction cannot
/// fit the estimated outbound request envelope inside effective hard window `W`.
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
        let safety_margin = safety_margin_tokens(
            self.context_window,
            self.output_reserve_tokens,
        );
        write!(
            f,
            "context_limit_exceeded: final request estimate ({} estimated tokens including safety margin: system={}, tools={}, messages={}, dynamic_tail={}, output_reserve={}, safety_margin={}) exceeds effective context window ({} tokens) after maximum safe compaction",
            self.total_tokens,
            self.system_tokens,
            self.tools_tokens,
            self.message_tokens,
            self.dynamic_tail_tokens,
            self.output_reserve_tokens,
            safety_margin,
            self.context_window,
        )
    }
}

/// CJK-aware conservative heuristic token estimate (~4 ASCII chars/token,
/// ~1.5 non-ASCII chars/token). Approximation only; not exact tokenization.
#[must_use]
pub fn estimate_text_tokens(text: &str) -> usize {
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
pub(super) fn estimate_dynamic_tail_tokens(tail: Option<&str>) -> usize {
    tail.filter(|text| !text.is_empty()).map_or(0, |text| {
        estimate_text_tokens(text).saturating_add(MESSAGE_OVERHEAD)
    })
}

#[must_use]
pub(super) fn estimate_tool_schema_tokens(
    name: &str,
    description: &str,
    parameters_json: &str,
) -> usize {
    estimate_text_tokens(name)
        .saturating_add(estimate_text_tokens(description))
        .saturating_add(estimate_text_tokens(parameters_json))
        .saturating_add(TOOL_SCHEMA_OVERHEAD)
}

#[must_use]
pub(super) fn estimate_tools_tokens(tools: &[Arc<dyn AgentTool>]) -> usize {
    tools
        .iter()
        .map(|tool| {
            let schema = tool.schema();
            estimate_tool_schema_tokens(
                &schema.name,
                &schema.description,
                &schema.parameters.as_value().to_string(),
            )
        })
        .sum()
}

#[must_use]
pub fn output_reserve_tokens(context_window: u64, max_tokens: u64) -> usize {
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
