//! Pure, zero-GPUI multi-agent context window read models and token budget
//! estimators (`Router` + each `Child Work`).
//!
//! Boundary invariant: owns data types, pressure classification, formatting,
//! and estimation math only — never imports `gpui`, `flowy_ui`, or `flowy_i18n`.

use flowy_agent::{ReportedContextUsage, WorkAccessMode};

pub use crate::ports::diagnostics::ContextAccuracy;
use crate::ports::{AgentContextStats, ChildWorkDelegation, SessionBoardGroup};

/// Default fallback context window size when no catalog model window is loaded.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u64 = 256_000;

/// Sentinel agent id representing the root Router inside a session view.
pub const ROUTER_AGENT_ID: &str = "router";

/// Semantic context pressure tier independent of UI theme colors
/// (`< 60%` Normal, `60-79%` Warn, `>= 80%` Danger).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextPressureLevel {
    Normal,
    Warn,
    Danger,
}

impl ContextPressureLevel {
    #[must_use]
    pub const fn from_pct(pct: u8) -> Self {
        if pct >= 80 {
            Self::Danger
        } else if pct >= 60 {
            Self::Warn
        } else {
            Self::Normal
        }
    }
}

/// Coarse token bucket inside an agent's independent context window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextCategoryKind {
    SystemPrompt,
    ToolDefinitions,
    SkillsMcp,
    WorkSnapshots,
    ConversationHistory,
}

impl ContextCategoryKind {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::SystemPrompt => "system",
            Self::ToolDefinitions => "tools",
            Self::SkillsMcp => "skills_mcp",
            Self::WorkSnapshots => "snapshots",
            Self::ConversationHistory => "conversation",
        }
    }

    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::SystemPrompt => "board.ctx_cat_system",
            Self::ToolDefinitions => "board.ctx_cat_tools",
            Self::SkillsMcp => "board.ctx_cat_skills_mcp",
            Self::WorkSnapshots => "board.ctx_cat_snapshots",
            Self::ConversationHistory => "board.ctx_cat_conversation",
        }
    }
}

/// One collapsible category row in an agent's context breakdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextCategoryBreakdown {
    pub kind: ContextCategoryKind,
    pub tokens: u64,
    pub items: Vec<(String, u64)>,
}

/// Independent context report for one agent (`Router` or `Child Work`),
/// automatically upgrading from local `Estimated` to `ProviderReported` once
/// provider token telemetry is recorded for that agent's session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentContextReport {
    pub agent_id: String,
    pub label: String,
    pub short_label: String,
    pub is_router: bool,
    pub context_window_tokens: u64,
    pub used_tokens: u64,
    pub usage_pct: u8,
    pub accuracy: ContextAccuracy,
    pub cache_read_tokens: Option<u64>,
    pub categories: Vec<ContextCategoryBreakdown>,
}

/// Pure character-to-token estimator (~3.5 chars per token for mixed CJK/ASCII).
#[must_use]
fn chars_to_tokens(chars: usize) -> u64 {
    if chars == 0 {
        return 0;
    }
    ((chars as u64).saturating_mul(10).saturating_add(34) / 35).max(1)
}

/// Formats a token count concisely (`~12.4K` when estimated; `12.4K` without
/// `~` when provider-reported).
#[must_use]
pub fn format_tokens_with_accuracy(
    tokens: u64,
    accuracy: ContextAccuracy,
) -> String {
    let prefix = match accuracy {
        ContextAccuracy::Estimated => "~",
        ContextAccuracy::ProviderReported => "",
    };
    if tokens >= 1_000 {
        format!("{prefix}{:.1}K", (tokens as f64) / 1_000.0)
    } else {
        format!("{prefix}{tokens}")
    }
}

/// Computes integer cache hit percentage (`0..=100`) when cache-read tokens
/// are present alongside reported input tokens.
#[must_use]
pub fn cache_hit_pct(used_tokens: u64, cache_read_tokens: u64) -> u8 {
    if used_tokens == 0 || cache_read_tokens == 0 {
        return 0;
    }
    let clamped = cache_read_tokens.min(used_tokens);
    let pct = ((clamped as f64 / used_tokens as f64) * 100.0).round();
    (pct.clamp(0.0, 100.0)) as u8
}

/// Formats a context window capacity label (`256K` / `128K`).
#[must_use]
pub fn format_window_k(window_tokens: u64) -> String {
    let k = (window_tokens / 1_000).max(1);
    format!("{k}K")
}

/// Localized item labels shared by Router & Child Work context estimators.
#[derive(Clone, Debug, Default)]
pub struct ContextReportLabels {
    pub router_label: String,
    pub workspace_hint: String,
    pub builtin_tools: String,
    pub skills_catalog: String,
    pub work_snapshots: String,
    pub contract: String,
    pub history_user: String,
    pub history_assistant: String,
    pub history_tools: String,
}

/// Estimates independent context window consumption for a session's Router.
#[must_use]
pub fn estimate_router_context(
    group: &SessionBoardGroup,
    installed_skill_count: usize,
    context_window_tokens: u64,
    labels: &ContextReportLabels,
) -> AgentContextReport {
    let stats = &group.router_context_stats;
    let base_system = 2_400_u64;
    let workspace_overhead = if group.workspace_name.is_some() {
        420_u64
    } else {
        160_u64
    };
    let system_tokens = base_system + workspace_overhead;

    let router_tools = 3_600_u64 + (stats.tool_call_count as u64) * 140;

    let installed_budget = (installed_skill_count as u64).min(16) * 260;
    let mentioned_budget = (stats.skill_mentions.len() as u64) * 950;
    let mcp_budget = (stats.mcp_tools.len() as u64) * 780;
    let skills_mcp_tokens = installed_budget + mentioned_budget + mcp_budget;

    let child_snapshot_tokens = (group.child_workers.len() as u64) * 1_150
        + (stats.verification_count as u64) * 420
        + chars_to_tokens(stats.snapshot_chars);

    let user_tok = chars_to_tokens(stats.user_chars);
    let asst_tok = chars_to_tokens(stats.assistant_chars);
    let tool_out_tok = chars_to_tokens(stats.tool_chars);
    let conv_tokens = user_tok + asst_tok + tool_out_tok;

    let mut skills_items = Vec::new();
    if installed_budget > 0 {
        skills_items.push((labels.skills_catalog.clone(), installed_budget));
    }
    for skill in &stats.skill_mentions {
        skills_items.push((skill.clone(), 950));
    }
    for mcp in &stats.mcp_tools {
        skills_items.push((mcp.clone(), 780));
    }

    let mut snap_items = Vec::new();
    if !group.child_workers.is_empty() {
        snap_items.push((
            labels.work_snapshots.clone(),
            (group.child_workers.len() as u64) * 1_150,
        ));
    }
    let extra_snap = (stats.verification_count as u64) * 420
        + chars_to_tokens(stats.snapshot_chars);
    if extra_snap > 0 {
        snap_items.push((
            format!("{} #{}", group.title, group.branches.len()),
            extra_snap,
        ));
    }

    let mut conv_items = Vec::new();
    if user_tok > 0 {
        conv_items.push((labels.history_user.clone(), user_tok));
    }
    if asst_tok > 0 {
        conv_items.push((labels.history_assistant.clone(), asst_tok));
    }
    if tool_out_tok > 0 {
        conv_items.push((labels.history_tools.clone(), tool_out_tok));
    }

    build_report(
        ROUTER_AGENT_ID.to_owned(),
        labels.router_label.clone(),
        labels.router_label.clone(),
        true,
        context_window_tokens,
        stats.latest_reported_context,
        vec![
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::SystemPrompt,
                tokens: system_tokens,
                items: vec![
                    ("Router Core".to_owned(), base_system),
                    (labels.workspace_hint.clone(), workspace_overhead),
                ],
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::ToolDefinitions,
                tokens: router_tools,
                items: vec![(labels.builtin_tools.clone(), router_tools)],
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::SkillsMcp,
                tokens: skills_mcp_tokens,
                items: skills_items,
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::WorkSnapshots,
                tokens: child_snapshot_tokens,
                items: snap_items,
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::ConversationHistory,
                tokens: conv_tokens,
                items: conv_items,
            },
        ],
    )
}

/// Estimates independent context window consumption for one Child Work.
#[must_use]
pub fn estimate_child_work_context(
    worker: &ChildWorkDelegation,
    context_window_tokens: u64,
    labels: &ContextReportLabels,
) -> AgentContextReport {
    let stats: &AgentContextStats = &worker.context_stats;
    let system_tokens = 1_850_u64;
    let base_tools = match worker.access_mode {
        WorkAccessMode::ReadOnly => 2_200_u64,
        WorkAccessMode::ReadWrite => 3_900_u64,
    };
    let tool_tokens = base_tools + (stats.tool_call_count as u64) * 160;

    let mentioned_budget = (stats.skill_mentions.len() as u64) * 950;
    let mcp_budget = (stats.mcp_tools.len() as u64) * 780;
    let skills_mcp_tokens = mentioned_budget + mcp_budget;

    let contract_tokens = (stats.contract_item_count as u64) * 380
        + (worker.deliverable_count as u64) * 520
        + chars_to_tokens(stats.snapshot_chars);

    let user_tok = chars_to_tokens(stats.user_chars);
    let asst_tok = chars_to_tokens(stats.assistant_chars);
    let tool_out_tok = chars_to_tokens(stats.tool_chars);
    let conv_tokens = user_tok + asst_tok + tool_out_tok;

    let mut skills_items = Vec::new();
    for skill in &stats.skill_mentions {
        skills_items.push((skill.clone(), 950));
    }
    for mcp in &stats.mcp_tools {
        skills_items.push((mcp.clone(), 780));
    }

    let mut snap_items = Vec::new();
    if contract_tokens > 0 {
        snap_items.push((labels.contract.clone(), contract_tokens));
    }

    let mut conv_items = Vec::new();
    if user_tok > 0 {
        conv_items.push((labels.history_user.clone(), user_tok));
    }
    if asst_tok > 0 {
        conv_items.push((labels.history_assistant.clone(), asst_tok));
    }
    if tool_out_tok > 0 {
        conv_items.push((labels.history_tools.clone(), tool_out_tok));
    }

    let short_label: String = worker.title.chars().take(18).collect();
    build_report(
        worker.session_id.clone(),
        worker.title.clone(),
        short_label,
        false,
        context_window_tokens,
        stats.latest_reported_context,
        vec![
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::SystemPrompt,
                tokens: system_tokens,
                items: vec![("Worker Prompt".to_owned(), system_tokens)],
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::ToolDefinitions,
                tokens: tool_tokens,
                items: vec![(labels.builtin_tools.clone(), tool_tokens)],
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::SkillsMcp,
                tokens: skills_mcp_tokens,
                items: skills_items,
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::WorkSnapshots,
                tokens: contract_tokens,
                items: snap_items,
            },
            ContextCategoryBreakdown {
                kind: ContextCategoryKind::ConversationHistory,
                tokens: conv_tokens,
                items: conv_items,
            },
        ],
    )
}

fn calibrate_categories_to_total(
    categories: &mut [ContextCategoryBreakdown],
    target_total: u64,
) {
    let estimated_sum: u64 = categories.iter().map(|cat| cat.tokens).sum();
    if target_total == 0 {
        for cat in categories {
            cat.tokens = 0;
            for (_, tok) in &mut cat.items {
                *tok = 0;
            }
        }
        return;
    }
    if estimated_sum == 0 {
        if let Some(conv) = categories
            .iter_mut()
            .find(|cat| cat.kind == ContextCategoryKind::ConversationHistory)
        {
            conv.tokens = target_total;
        }
        return;
    }
    let denom = u128::from(estimated_sum);
    let target_u128 = u128::from(target_total);
    let mut assigned: u64 = 0;
    let mut remainders: Vec<(usize, u128)> =
        Vec::with_capacity(categories.len());
    for (idx, cat) in categories.iter_mut().enumerate() {
        let numer = u128::from(cat.tokens).saturating_mul(target_u128);
        let floor_tokens = u64::try_from(numer / denom).unwrap_or(u64::MAX);
        cat.tokens = floor_tokens;
        assigned = assigned.saturating_add(floor_tokens);
        remainders.push((idx, numer % denom));
    }
    let mut leftover = target_total.saturating_sub(assigned);
    remainders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (idx, _) in remainders {
        if leftover == 0 {
            break;
        }
        categories[idx].tokens = categories[idx].tokens.saturating_add(1);
        leftover -= 1;
    }
    for cat in categories.iter_mut() {
        let item_sum: u64 = cat.items.iter().map(|(_, tok)| *tok).sum();
        if item_sum == 0 || cat.items.is_empty() {
            continue;
        }
        let cat_target = u128::from(cat.tokens);
        let item_denom = u128::from(item_sum);
        let mut item_assigned: u64 = 0;
        let mut item_rems: Vec<(usize, u128)> =
            Vec::with_capacity(cat.items.len());
        for (idx, (_, tok)) in cat.items.iter_mut().enumerate() {
            let numer = u128::from(*tok).saturating_mul(cat_target);
            let floor_tokens =
                u64::try_from(numer / item_denom).unwrap_or(u64::MAX);
            *tok = floor_tokens;
            item_assigned = item_assigned.saturating_add(floor_tokens);
            item_rems.push((idx, numer % item_denom));
        }
        let mut item_leftover = cat.tokens.saturating_sub(item_assigned);
        item_rems.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (idx, _) in item_rems {
            if item_leftover == 0 {
                break;
            }
            cat.items[idx].1 = cat.items[idx].1.saturating_add(1);
            item_leftover -= 1;
        }
    }
}

fn build_report(
    agent_id: String,
    label: String,
    short_label: String,
    is_router: bool,
    context_window_tokens: u64,
    reported: Option<ReportedContextUsage>,
    mut categories: Vec<ContextCategoryBreakdown>,
) -> AgentContextReport {
    let window = context_window_tokens.max(1_000);
    let (used_tokens, accuracy, cache_read_tokens) = if let Some(rep) =
        reported.filter(|usage| usage.total_input_tokens > 0)
    {
        calibrate_categories_to_total(&mut categories, rep.total_input_tokens);
        let cached = rep
            .cache_read_tokens
            .filter(|&n| n > 0)
            .map(|n| n.min(rep.total_input_tokens));
        (
            rep.total_input_tokens,
            ContextAccuracy::ProviderReported,
            cached,
        )
    } else {
        let estimated: u64 = categories.iter().map(|c| c.tokens).sum();
        (estimated, ContextAccuracy::Estimated, None)
    };
    let pct_raw = ((used_tokens as f64 / window as f64) * 100.0).round();
    let usage_pct = (pct_raw.clamp(0.0, 100.0)) as u8;
    AgentContextReport {
        agent_id,
        label,
        short_label,
        is_router,
        context_window_tokens: window,
        used_tokens,
        usage_pct,
        accuracy,
        cache_read_tokens,
        categories,
    }
}

/// Builds independent context reports for Router and every Child Work in `group`.
#[must_use]
pub fn build_session_context_reports(
    group: &SessionBoardGroup,
    installed_skill_count: usize,
    context_window_tokens: u64,
    labels: &ContextReportLabels,
) -> Vec<AgentContextReport> {
    let mut reports = Vec::with_capacity(1 + group.child_workers.len());
    reports.push(estimate_router_context(
        group,
        installed_skill_count,
        context_window_tokens,
        labels,
    ));
    for worker in &group.child_workers {
        reports.push(estimate_child_work_context(
            worker,
            context_window_tokens,
            labels,
        ));
    }
    reports
}

/// Computes peak context pressure across Router + all Child Works for Multi-Task strip.
#[must_use]
pub fn peak_session_context_pct(
    group: &SessionBoardGroup,
    installed_skill_count: usize,
    context_window_tokens: u64,
) -> u8 {
    let empty = ContextReportLabels::default();
    let mut peak = estimate_router_context(
        group,
        installed_skill_count,
        context_window_tokens,
        &empty,
    )
    .usage_pct;
    for worker in &group.child_workers {
        let w_pct =
            estimate_child_work_context(worker, context_window_tokens, &empty)
                .usage_pct;
        peak = peak.max(w_pct);
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_pressure_level_classifies_boundaries() {
        assert_eq!(
            ContextPressureLevel::from_pct(0),
            ContextPressureLevel::Normal
        );
        assert_eq!(
            ContextPressureLevel::from_pct(59),
            ContextPressureLevel::Normal
        );
        assert_eq!(
            ContextPressureLevel::from_pct(60),
            ContextPressureLevel::Warn
        );
        assert_eq!(
            ContextPressureLevel::from_pct(79),
            ContextPressureLevel::Warn
        );
        assert_eq!(
            ContextPressureLevel::from_pct(80),
            ContextPressureLevel::Danger
        );
        assert_eq!(
            ContextPressureLevel::from_pct(100),
            ContextPressureLevel::Danger
        );
    }

    #[test]
    fn format_tokens_and_cache_hit_handle_zero_and_clamped_bounds() {
        assert_eq!(
            format_tokens_with_accuracy(850, ContextAccuracy::Estimated),
            "~850"
        );
        assert_eq!(
            format_tokens_with_accuracy(
                12_400,
                ContextAccuracy::ProviderReported
            ),
            "12.4K"
        );
        assert_eq!(cache_hit_pct(0, 500), 0);
        assert_eq!(cache_hit_pct(1_000, 1_500), 100);
        assert_eq!(format_window_k(500), "1K");
        assert_eq!(format_window_k(256_000), "256K");
    }
}
