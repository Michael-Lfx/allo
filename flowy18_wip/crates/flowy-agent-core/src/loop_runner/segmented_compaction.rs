//! Provenance-aware, budget-enforced segmented history compaction.
//!
//! Coordinates two-stage prefix-stable stratum cutting (Stage 1) and
//! full-request budget enforcement (Stage 2: old-turn `Content::Thinking`
//! pruning, safe re-cutting clamped strictly before `active_turn_start`, and
//! fail-closed `BudgetExceededError` rejection). Delegates token accounting to
//! [`super::compaction_budget`] and checkpoint rendering to
//! [`super::checkpoint_evidence`].

use std::collections::HashSet;
use std::sync::Arc;

use rpi_agent::{AgentMessage, AgentTool};
use rpi_ai::types::{UserContent, UserMessage};

use super::checkpoint_evidence::build_evidence_checkpoint;
pub(super) use super::compaction_budget::{
    BudgetExceededError, CompactionPolicy, estimate_message_tokens,
};
use super::compaction_budget::{
    ContextBudget, estimate_dynamic_tail_tokens, estimate_system_tokens,
    estimate_tools_tokens, first_unbounded_image, normalize_outbound_images,
    strip_old_thinking_blocks,
};
use super::context_compaction::{
    MessageProvenance, sanitize_outbound_messages,
};

/// Full-request compaction & budget verification inputs from `turn_executor`.
pub(super) struct BudgetedCompactionInput<'a> {
    pub(super) messages: Vec<AgentMessage>,
    pub(super) initial_provenance: &'a [MessageProvenance],
    pub(super) active_turn_start: usize,
    pub(super) read_only_tools: &'a HashSet<String>,
    pub(super) system_prompt: &'a str,
    pub(super) tools: &'a [Arc<dyn AgentTool>],
    pub(super) dynamic_context_tail: Option<&'a str>,
    pub(super) context_window: u64,
    pub(super) max_tokens: u64,
}

/// Two-stage compaction + full-request approximate budget planner for
/// `turn_executor`, recalculated fresh on every outbound model request:
/// 1. Runs prefix-stable stratum compaction against 85%/55% of available input
///    budget `B` (counting stable `system + tools + messages`, independent of
///    volatile `dynamic_context_tail`), clamped strictly to `active_turn_start`.
/// 2. Re-verifies the full estimated request envelope (`system + tools +
///    messages + dynamic_tail + single output_reserve + safety_margin`) against
///    effective hard window `W = min(trusted_window, 300_000)` (or conservative fallback when
///    `context_window == 0`). If over `W`: strips old completed-turn
///    `Content::Thinking` and re-measures; re-cuts prior history along safe
///    boundaries up to `active_turn_start`; if still over `W`, returns
///    `Err(BudgetExceededError)` for fail-closed rejection.
pub(super) fn prepare_budgeted_turn_messages(
    input: BudgetedCompactionInput<'_>,
) -> Result<Vec<AgentMessage>, BudgetExceededError> {
    let tools_tokens = estimate_tools_tokens(input.tools);
    prepare_budgeted_turn_messages_with_tools_tokens(input, tools_tokens)
}

pub(super) fn prepare_budgeted_turn_messages_with_tools_tokens(
    input: BudgetedCompactionInput<'_>,
    tools_tokens: usize,
) -> Result<Vec<AgentMessage>, BudgetExceededError> {
    let BudgetedCompactionInput {
        mut messages,
        initial_provenance,
        active_turn_start,
        read_only_tools,
        system_prompt,
        tools: _,
        dynamic_context_tail,
        context_window,
        max_tokens,
    } = input;

    sanitize_outbound_messages(&mut messages);
    normalize_outbound_images(&mut messages);
    let budget = ContextBudget::for_route(context_window, max_tokens);
    let limit = budget.hard_window;
    let policy = budget.policy;
    let output_reserve = budget.output_reserve;
    let system_tokens = estimate_system_tokens(system_prompt);
    let dynamic_tail_tokens =
        estimate_dynamic_tail_tokens(dynamic_context_tail);
    let stable_input_overhead = system_tokens.saturating_add(tools_tokens);
    let fixed_overhead = stable_input_overhead
        .saturating_add(dynamic_tail_tokens)
        .saturating_add(output_reserve)
        .saturating_add(budget.safety_margin());
    let hard_max_cut = active_turn_start.min(messages.len().saturating_sub(1));

    // Stage 1: prefix-stable stratum cut using stable `system + tools + messages`,
    // independent of volatile `dynamic_context_tail`.
    let (stage1_cut, stage1_checkpoint) = solve_stage1_cut(
        &messages,
        initial_provenance,
        read_only_tools,
        policy,
        stable_input_overhead,
        active_turn_start,
    );
    let token_lens: Vec<usize> =
        messages.iter().map(estimate_message_tokens).collect();
    let stage1_msg_tokens =
        cut_message_tokens(&token_lens, stage1_cut, stage1_checkpoint.as_ref());
    let stage1_total = fixed_overhead.saturating_add(stage1_msg_tokens);
    let stage1_bad_image = first_unbounded_image(&messages[stage1_cut..]);

    if stage1_total <= limit && stage1_bad_image.is_none() {
        return Ok(materialize_cut(messages, stage1_cut, stage1_checkpoint));
    }

    // Stage 2a: actually strip old completed-turn `Content::Thinking` BEFORE
    // deducting its tokens, preserving active-turn protocol fields & pairing.
    let stripped = strip_old_thinking_blocks(&mut messages, active_turn_start);
    let updated_lens = if stripped > 0 {
        messages.iter().map(estimate_message_tokens).collect()
    } else {
        token_lens
    };
    let after_strip_msg_tokens = cut_message_tokens(
        &updated_lens,
        stage1_cut,
        stage1_checkpoint.as_ref(),
    );
    let after_strip_total =
        fixed_overhead.saturating_add(after_strip_msg_tokens);
    if after_strip_total <= limit && stage1_bad_image.is_none() {
        return Ok(materialize_cut(messages, stage1_cut, stage1_checkpoint));
    }

    // Stage 2b: re-cut prior history along safe boundaries (clamped strictly
    // to `hard_max_cut <= active_turn_start` so the active turn is never cut).
    let remaining_history_budget = limit.saturating_sub(fixed_overhead);
    let mut best_msg_tokens = after_strip_msg_tokens;
    let mut unresolved_bad_image = if fixed_overhead < limit {
        stage1_bad_image
    } else {
        first_unbounded_image(&messages[hard_max_cut..])
    };
    if fixed_overhead < limit && stage1_cut < hard_max_cut {
        let mut prefix_sum = vec![0_usize; updated_lens.len() + 1];
        for (idx, &toks) in updated_lens.iter().enumerate() {
            prefix_sum[idx + 1] = prefix_sum[idx].saturating_add(toks);
        }
        let total_raw = prefix_sum[updated_lens.len()];
        for candidate in (stage1_cut + 1)..=hard_max_cut {
            if !is_safe_cut_boundary(&messages, candidate) {
                continue;
            }
            let candidate_bad_image =
                first_unbounded_image(&messages[candidate..]);
            unresolved_bad_image = candidate_bad_image;
            let suffix_tokens = total_raw.saturating_sub(prefix_sum[candidate]);
            if candidate_bad_image.is_some()
                || suffix_tokens > remaining_history_budget
            {
                continue;
            }
            let cp = make_checkpoint_message(
                &messages[..candidate],
                initial_provenance,
                read_only_tools,
            );
            let candidate_msg_tokens =
                estimate_message_tokens(&cp).saturating_add(suffix_tokens);
            best_msg_tokens = best_msg_tokens.min(candidate_msg_tokens);
            if candidate_msg_tokens <= remaining_history_budget {
                return Ok(materialize_cut(messages, candidate, Some(cp)));
            }
        }
    }

    // Stage 2c: still exceeds effective hard window `W` or retains an
    // unbounded/oversized image — explicitly reject before send.
    Err(BudgetExceededError {
        total_tokens: fixed_overhead.saturating_add(best_msg_tokens),
        context_window: limit,
        system_tokens,
        tools_tokens,
        message_tokens: best_msg_tokens,
        dynamic_tail_tokens,
        output_reserve_tokens: output_reserve,
        unbounded_image_reason: unresolved_bad_image,
    })
}

/// Re-verifies the final outbound request envelope after `PromptCacheFence`
/// materializes `trailing_dynamic_block`, ensuring added framing or dynamic
/// reminders cannot silently exceed effective hard window `W`.
pub(super) fn verify_final_outbound_budget(
    stable_messages: &[AgentMessage],
    trailing_dynamic_block: Option<&str>,
    system_prompt: &str,
    tools: &[Arc<dyn AgentTool>],
    context_window: u64,
    max_tokens: u64,
) -> Result<(), BudgetExceededError> {
    let tools_tokens = estimate_tools_tokens(tools);
    verify_final_outbound_budget_with_tools_tokens(
        stable_messages,
        trailing_dynamic_block,
        system_prompt,
        tools_tokens,
        context_window,
        max_tokens,
    )
}

pub(super) fn verify_final_outbound_budget_with_tools_tokens(
    stable_messages: &[AgentMessage],
    trailing_dynamic_block: Option<&str>,
    system_prompt: &str,
    tools_tokens: usize,
    context_window: u64,
    max_tokens: u64,
) -> Result<(), BudgetExceededError> {
    let budget = ContextBudget::for_route(context_window, max_tokens);
    let system_tokens = estimate_system_tokens(system_prompt);
    let dynamic_tail_tokens =
        estimate_dynamic_tail_tokens(trailing_dynamic_block);
    let message_tokens: usize =
        stable_messages.iter().map(estimate_message_tokens).sum();
    let unbounded_image_reason = first_unbounded_image(stable_messages);
    let total_tokens = system_tokens
        .saturating_add(tools_tokens)
        .saturating_add(message_tokens)
        .saturating_add(dynamic_tail_tokens)
        .saturating_add(budget.output_reserve)
        .saturating_add(budget.safety_margin());
    if total_tokens <= budget.hard_window && unbounded_image_reason.is_none() {
        Ok(())
    } else {
        Err(BudgetExceededError {
            total_tokens,
            context_window: budget.hard_window,
            system_tokens,
            tools_tokens,
            message_tokens,
            dynamic_tail_tokens,
            output_reserve_tokens: budget.output_reserve,
            unbounded_image_reason,
        })
    }
}

/// Standalone provenance-aware segmented history compaction for unit tests.
#[cfg(test)]
#[must_use]
pub(super) fn compact_segmented_history_with_provenance(
    mut messages: Vec<AgentMessage>,
    provenances: &[MessageProvenance],
    read_only_tools: &HashSet<String>,
    policy: CompactionPolicy,
) -> Vec<AgentMessage> {
    sanitize_outbound_messages(&mut messages);
    normalize_outbound_images(&mut messages);
    let active_turn_start = messages.len().saturating_sub(1);
    let (cut, checkpoint) = solve_stage1_cut(
        &messages,
        provenances,
        read_only_tools,
        policy,
        0,
        active_turn_start,
    );
    materialize_cut(messages, cut, checkpoint)
}

fn solve_stage1_cut(
    messages: &[AgentMessage],
    provenances: &[MessageProvenance],
    read_only_tools: &HashSet<String>,
    policy: CompactionPolicy,
    stable_input_overhead: usize,
    active_turn_start: usize,
) -> (usize, Option<AgentMessage>) {
    let hard_max_cut = active_turn_start.min(messages.len().saturating_sub(1));
    if messages.len() <= 1 || hard_max_cut == 0 {
        return (0, None);
    }

    let token_lens: Vec<usize> =
        messages.iter().map(estimate_message_tokens).collect();
    let total_tokens: usize = token_lens.iter().sum();
    let msg_trigger = policy.trigger.saturating_sub(stable_input_overhead);
    if total_tokens <= msg_trigger {
        return (0, None);
    }

    let msg_target = policy.target.saturating_sub(stable_input_overhead);
    let segment_budget = if stable_input_overhead <= policy.target {
        policy.segment_budget()
    } else {
        let delta = msg_trigger.saturating_sub(msg_target);
        if delta == 0 { 1 } else { delta }
    };
    let mut prefix_sum = vec![0_usize; messages.len() + 1];
    for (idx, &toks) in token_lens.iter().enumerate() {
        prefix_sum[idx + 1] = prefix_sum[idx].saturating_add(toks);
    }

    let preferred_max_cut = hard_max_cut.min(messages.len().saturating_sub(2));
    let mut cut = 0_usize;

    let checkpoint_reserve = (msg_trigger / 10).min(1_200);
    let max_suffix_tokens = msg_trigger.saturating_sub(checkpoint_reserve);
    let keep_recent = policy.keep_recent.min(max_suffix_tokens);
    let Some(max_safe_cut) = (1..=hard_max_cut)
        .rev()
        .find(|&idx| is_safe_cut_boundary(messages, idx))
    else {
        return (0, None);
    };
    let min_projected = total_tokens
        .saturating_sub(prefix_sum[max_safe_cut])
        .saturating_add(checkpoint_reserve);
    let recent_tail_projected = keep_recent.saturating_add(checkpoint_reserve);
    let stop_target = if msg_target < min_projected.max(recent_tail_projected) {
        msg_trigger
    } else {
        msg_target
    };
    let solver = StratumSolver {
        messages,
        prefix_sum: &prefix_sum,
        segment_budget,
        preferred_max_cut,
        hard_max_cut,
        keep_recent,
        total_tokens,
        max_suffix_tokens,
    };
    while cut < hard_max_cut {
        let suffix_tokens = total_tokens.saturating_sub(prefix_sum[cut]);
        let projected = if cut == 0 {
            suffix_tokens
        } else {
            suffix_tokens.saturating_add(checkpoint_reserve)
        };
        if projected <= stop_target {
            break;
        }
        let Some(next_cut) = solver.next_cut(cut) else {
            break;
        };
        if next_cut <= cut {
            break;
        }
        cut = next_cut;
    }

    if cut == 0 {
        return (0, None);
    }

    // Re-measure the ACTUAL generated checkpoint size so a denser checkpoint
    // than `checkpoint_reserve` never silently overflows `msg_trigger`.
    let mut checkpoint =
        make_checkpoint_message(&messages[..cut], provenances, read_only_tools);
    while cut < hard_max_cut {
        let suffix_tokens = total_tokens.saturating_sub(prefix_sum[cut]);
        let actual_total =
            estimate_message_tokens(&checkpoint).saturating_add(suffix_tokens);
        if actual_total <= msg_trigger {
            break;
        }
        let Some(next_cut) = next_safe_cut_after(messages, cut, hard_max_cut)
        else {
            break;
        };
        cut = next_cut;
        checkpoint = make_checkpoint_message(
            &messages[..cut],
            provenances,
            read_only_tools,
        );
    }

    let final_suffix = total_tokens.saturating_sub(prefix_sum[cut]);
    let final_total =
        estimate_message_tokens(&checkpoint).saturating_add(final_suffix);
    if final_total >= total_tokens {
        return (0, None);
    }

    (cut, Some(checkpoint))
}

fn cut_message_tokens(
    token_lens: &[usize],
    cut: usize,
    checkpoint: Option<&AgentMessage>,
) -> usize {
    let cp_tokens = checkpoint.map_or(0, estimate_message_tokens);
    let suffix_tokens: usize =
        token_lens.get(cut..).unwrap_or(&[]).iter().sum();
    cp_tokens.saturating_add(suffix_tokens)
}

fn materialize_cut(
    mut messages: Vec<AgentMessage>,
    cut: usize,
    checkpoint: Option<AgentMessage>,
) -> Vec<AgentMessage> {
    let Some(cp) = checkpoint else {
        return messages;
    };
    if cut == 0 || cut >= messages.len() {
        return messages;
    }
    let mut out = Vec::with_capacity(messages.len() - cut + 1);
    out.push(cp);
    out.extend(messages.drain(cut..));
    out
}

fn make_checkpoint_message(
    dropped: &[AgentMessage],
    provenances: &[MessageProvenance],
    read_only_tools: &HashSet<String>,
) -> AgentMessage {
    let text = build_evidence_checkpoint(dropped, provenances, read_only_tools);
    AgentMessage::User(UserMessage::new(UserContent::Text(text), 0))
}

fn next_safe_cut_after(
    messages: &[AgentMessage],
    start: usize,
    hard_max_cut: usize,
) -> Option<usize> {
    ((start + 1)..=hard_max_cut)
        .find(|&idx| is_safe_cut_boundary(messages, idx))
}

struct StratumSolver<'a> {
    messages: &'a [AgentMessage],
    prefix_sum: &'a [usize],
    segment_budget: usize,
    preferred_max_cut: usize,
    hard_max_cut: usize,
    keep_recent: usize,
    total_tokens: usize,
    max_suffix_tokens: usize,
}

impl StratumSolver<'_> {
    fn next_cut(&self, start: usize) -> Option<usize> {
        let target_prefix =
            self.prefix_sum[start].saturating_add(self.segment_budget);
        let mut best_user_cut: Option<usize> = None;
        let mut best_safe_cut: Option<usize> = None;
        let mut minimal_recent_fit_cut: Option<usize> = None;
        let mut minimal_any_fit_cut: Option<usize> = None;
        let mut last_recent_cut: Option<usize> = None;
        let mut last_any_cut: Option<usize> = None;

        for (idx, &prefix_tokens) in self
            .prefix_sum
            .iter()
            .enumerate()
            .take(self.hard_max_cut + 1)
            .skip(start + 1)
        {
            if !is_safe_cut_boundary(self.messages, idx) {
                continue;
            }
            let suffix_tokens = self.total_tokens.saturating_sub(prefix_tokens);
            let preserves_recent = idx <= self.preferred_max_cut
                && suffix_tokens >= self.keep_recent;
            last_any_cut = Some(idx);
            if preserves_recent {
                last_recent_cut = Some(idx);
            }
            if suffix_tokens <= self.max_suffix_tokens {
                if minimal_any_fit_cut.is_none() {
                    minimal_any_fit_cut = Some(idx);
                }
                if preserves_recent && minimal_recent_fit_cut.is_none() {
                    minimal_recent_fit_cut = Some(idx);
                }
            }
            if prefix_tokens >= target_prefix && preserves_recent {
                if best_safe_cut.is_none() {
                    best_safe_cut = Some(idx);
                }
                if matches!(self.messages.get(idx), Some(AgentMessage::User(_)))
                {
                    best_user_cut = Some(idx);
                    break;
                }
                if let Some(first_safe) = best_safe_cut
                    && idx.saturating_sub(first_safe) >= 2
                {
                    break;
                }
            }
        }
        best_user_cut
            .or(best_safe_cut)
            .or(minimal_recent_fit_cut)
            .or(last_recent_cut)
            .or(minimal_any_fit_cut)
            .or(last_any_cut)
    }
}

fn is_safe_cut_boundary(messages: &[AgentMessage], idx: usize) -> bool {
    if idx == 0 || idx >= messages.len() {
        return false;
    }
    !matches!(messages.get(idx), Some(AgentMessage::ToolResult(_)))
}

#[cfg(test)]
#[path = "segmented_compaction_tests.rs"]
mod tests;
