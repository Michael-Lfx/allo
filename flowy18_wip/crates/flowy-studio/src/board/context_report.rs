//! Multi-Agent (`Router` + each `Child Work`) independent local context window
//! estimator and Context Explorer card for the Single-Session Board.

use flowy_agent::WorkAccessMode;
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, Rgba, div, prelude::*, px};

use crate::board::charts::{DonutSlice, InteractiveDonut};
use crate::board::state::ROUTER_AGENT_ID;
use crate::panel::StudioPanel;
use crate::ports::{AgentContextStats, ChildWorkDelegation, SessionBoardGroup};

/// Default fallback context window size when no catalog model window is loaded.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u64 = 256_000;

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

    #[must_use]
    pub fn color(self, theme: theme::ResolvedTheme) -> Rgba {
        match self {
            Self::SystemPrompt => theme.viz_ctx_normal(),
            Self::ToolDefinitions => theme.viz_purple(),
            Self::SkillsMcp => theme.viz_teal(),
            Self::WorkSnapshots => theme.viz_blue(),
            Self::ConversationHistory => theme.viz_fawn(),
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

/// Independent estimated context report for one agent (`Router` or `Child Work`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentContextReport {
    pub agent_id: String,
    pub label: String,
    pub short_label: String,
    pub is_router: bool,
    pub context_window_tokens: u64,
    pub used_tokens: u64,
    pub usage_pct: u8,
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

/// Selects semantic context pressure color (`< 60%` calm neutral, `60-79%` warn, `>= 80%` danger).
#[must_use]
pub fn context_pressure_color(pct: u8, theme: theme::ResolvedTheme) -> Rgba {
    if pct >= 80 {
        theme.viz_danger()
    } else if pct >= 60 {
        theme.viz_warn()
    } else {
        theme.viz_ctx_normal()
    }
}

/// Formats a token count concisely (`~12.4K` or `~840`).
#[must_use]
pub fn format_tokens_compact(tokens: u64) -> String {
    if tokens >= 1_000 {
        format!("~{:.1}K", (tokens as f64) / 1_000.0)
    } else {
        format!("~{tokens}")
    }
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

fn build_report(
    agent_id: String,
    label: String,
    short_label: String,
    is_router: bool,
    context_window_tokens: u64,
    categories: Vec<ContextCategoryBreakdown>,
) -> AgentContextReport {
    let window = context_window_tokens.max(1_000);
    let used_tokens: u64 = categories.iter().map(|c| c.tokens).sum();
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
        categories,
    }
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

impl StudioPanel {
    /// Active model context window size from `catalog`, falling back to `256K`.
    #[must_use]
    pub(crate) fn active_context_window_tokens(&self) -> u64 {
        self.catalog
            .selected_model()
            .map(|m| m.context_window)
            .filter(|&w| w > 0)
            .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS)
    }

    /// Builds independent context reports for Router and every Child Work in `group`.
    pub(crate) fn build_session_context_reports(
        &self,
        group: &SessionBoardGroup,
    ) -> Vec<AgentContextReport> {
        let window = self.active_context_window_tokens();
        let labels = ContextReportLabels {
            router_label: self.t("board.router_agent_label"),
            workspace_hint: self.t("board.ctx_item_workspace"),
            builtin_tools: self.t("board.ctx_item_builtin_tools"),
            skills_catalog: self.t("board.ctx_item_skills_catalog"),
            work_snapshots: self.t("board.ctx_item_work_snapshots"),
            contract: self.t("board.ctx_item_contract"),
            history_user: self.t("board.ctx_item_user_msgs"),
            history_assistant: self.t("board.ctx_item_assistant_msgs"),
            history_tools: self.t("board.ctx_item_tool_outputs"),
        };

        let mut reports = Vec::with_capacity(1 + group.child_workers.len());
        reports.push(estimate_router_context(
            group,
            self.installed_skills.len(),
            window,
            &labels,
        ));
        for worker in &group.child_workers {
            reports.push(estimate_child_work_context(worker, window, &labels));
        }
        reports
    }

    /// Renders the Single-Session Band 2 right card: Active Agent Independent Context Report.
    pub(crate) fn render_agent_context_report_card(
        &self,
        report: &AgentContextReport,
        agent_dot_color: Rgba,
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let free_tokens = report
            .context_window_tokens
            .saturating_sub(report.used_tokens);
        let free_pct = 100_u8.saturating_sub(report.usage_pct);
        let window_k = format_window_k(report.context_window_tokens);

        let badge_text = if report.is_router {
            self.t("board.router_agent_label")
        } else {
            self.tf("board.work_agent_badge", &[("name", &report.short_label)])
        };
        let header_right = self.tf(
            "board.ctx_usage_summary",
            &[
                ("used", &format_tokens_compact(report.used_tokens)),
                ("free", &format_tokens_compact(free_tokens)),
                ("window", &window_k),
            ],
        );

        let donut_slices: Vec<DonutSlice> = report
            .categories
            .iter()
            .filter(|cat| cat.tokens > 0)
            .map(|cat| {
                let pct = ((cat.tokens as f64
                    / report.context_window_tokens as f64)
                    * 100.0)
                    .round() as u64;
                DonutSlice {
                    label: self.t(cat.kind.label_key()),
                    detail: format!(
                        "{} tokens ({pct}%)",
                        format_tokens_compact(cat.tokens)
                    ),
                    value: cat.tokens as f32,
                    color: cat.kind.color(self.theme),
                }
            })
            .collect();

        let fill_ratio = ((report.used_tokens as f32)
            / (report.context_window_tokens.max(1) as f32))
            .clamp(0.0, 1.0);
        let donut = InteractiveDonut::new(
            gpui::ElementId::Name(gpui::SharedString::from(format!(
                "board-ctx-donut-{}",
                report.agent_id
            ))),
            donut_slices,
            124.0,
            10.0,
            format!("{}%", report.usage_pct),
            self.tf("board.ctx_free_pct", &[("pct", &free_pct.to_string())]),
            self.theme,
        )
        .fill_ratio(fill_ratio);

        let left_visual = div()
            .w(if wide { px(164.) } else { px(148.) })
            .flex_none()
            .py(px(4.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(donut)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(self.theme.helper_size())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(report.label.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(self.tf(
                                "board.ctx_isolated_window",
                                &[("window", &window_k)],
                            )),
                    ),
            );

        let total_used_f = (report.used_tokens.max(1)) as f32;
        let mut tree = div().flex_1().min_w_0().flex().flex_col().gap(px(6.));

        for (cat_idx, cat) in report.categories.iter().enumerate() {
            let toggle_key = format!("{}:{}", report.agent_id, cat.kind.key());
            let open = self.board_state.expanded_ctx_cats.contains(&toggle_key);
            let cat_name = self.t(cat.kind.label_key());
            let cat_color = cat.kind.color(self.theme);
            let share = ((cat.tokens as f32) / total_used_f).clamp(0.03, 1.0);

            let head_btn = theme::interactive(
                ("board-ctx-cat", cat_idx as u64),
                cat_name.clone(),
                &self.theme,
            )
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .flex()
            .items_center()
            .gap(px(8.))
            .hover({
                let hover_bg = self.theme.soft().opacity(0.65);
                move |s| s.bg(hover_bg)
            })
            .child(
                (if open {
                    theme::icons::chevron_down()
                } else {
                    theme::icons::chevron_right()
                })
                .size(px(12.))
                .flex_none()
                .text_color(self.theme.muted()),
            )
            .child(div().size(px(8.)).flex_none().rounded(px(2.)).bg(cat_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(self.theme.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(cat_name),
            )
            .child(
                div()
                    .w(px(56.))
                    .h(px(6.))
                    .flex_none()
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.canvas())
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(if cat.tokens == 0 {
                                0.0
                            } else {
                                share
                            }))
                            .rounded(self.theme.radius_pill())
                            .bg(cat_color),
                    ),
            )
            .child(
                div()
                    .w(px(54.))
                    .flex_none()
                    .text_right()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(format_tokens_compact(cat.tokens)),
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.board_state.toggle_ctx_category(toggle_key.clone());
                cx.notify();
            }));

            let mut cat_card = div()
                .w_full()
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.canvas())
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(head_btn);

            if open {
                let mut body = div()
                    .w_full()
                    .px(px(12.))
                    .py(px(6.))
                    .bg(self.theme.card())
                    .flex()
                    .flex_col()
                    .gap(px(4.));
                body = body.child(theme::h_divider(&self.theme));
                if cat.items.is_empty() {
                    body = body.child(
                        div()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(self.t("board.ctx_category_empty")),
                    );
                } else {
                    for (item_label, item_tok) in &cat.items {
                        body = body.child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .text_size(px(11.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(self.theme.muted())
                                        .child(item_label.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(self.theme.ink())
                                        .child(format_tokens_compact(
                                            *item_tok,
                                        )),
                                ),
                        );
                    }
                }
                cat_card = cat_card.child(body);
            }

            tree = tree.child(cat_card);
        }

        let body_layout = if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(self.theme.space(16.))
                .child(left_visual)
                .child(tree)
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(self.theme.space(12.))
                .child(left_visual)
                .child(tree)
        };

        div()
            .w_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(self.t("board.ctx_report_title")),
                            )
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(self.theme.radius_pill())
                                    .border_1()
                                    .border_color(self.theme.hairline())
                                    .bg(self.theme.soft())
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .size(px(6.))
                                            .rounded(self.theme.radius_pill())
                                            .bg(agent_dot_color),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(self.theme.ink())
                                            .child(badge_text),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(header_right),
                    ),
            )
            .child(body_layout)
            .into_any_element()
    }
}
