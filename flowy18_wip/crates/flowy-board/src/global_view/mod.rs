//! Global Overview surface for the Progress Board (`BoardScope::Global`).
//!
//! Structured in 6 semantically grouped, height-balanced bands aligned with `DESIGN.md`:
//! - Band 1: 4 equal-height causal icon-free KPI cards with interactive X/Y sparklines.
//! - Band 2: 1:1:1 equal-height Visualization Trio (Model Call Distribution /
//!   Work Access Mix + Spendable Credits Mix + 24-Hour Active Rhythm).
//! - Band 3: Activity Heatmap + 4-stat summary / period bars (left) paired with
//!   Automatic Check-in Calendar (right, local `HH:MM` timestamp & 2-char English weekdays).
//! - Band 4: 1:1 equal-height Local Insights Duo (Workspace Health +
//!   Deliverable Formats / Top Skills).
//! - Band 5: Dedicated full-width Multi-Task Status card (default 5 rows with
//!   Expand/Collapse toggle and fixed-width right-hand status/work/context/credit ruler columns).
//! - Band 6 (`FlowyCloudJwt` only): Dedicated full-width `224px` fixed-height
//!   credits ledger with contained nested scroll, local timestamps, and localized reasons.

mod activity_heatmap;
mod charts_trio;
mod checkin_calendar;
mod credits_ledger;
mod kpi_band;
mod local_insights;
mod task_status;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use flowy_studio_ports::{
    AttentionNavTarget, SessionBoardGroup, redact_trace_text,
};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, Rgba, div, prelude::*, px};

#[cfg(test)]
pub use checkin_calendar::format_checkin_local_hm;
#[cfg(test)]
pub use credits_ledger::{
    format_ledger_expire_time, format_ledger_local_time, ledger_reason_i18n_key,
};
#[cfg(any(test, feature = "test-support"))]
pub use task_status::MULTI_TASK_DEFAULT_VISIBLE;

use crate::session_view::AgentVisualState;
use crate::state::is_wide_board_layout;
use crate::view::{BoardEvent, BoardView};

/// Parses RFC3339 (with explicit offset/`Z`) or naive UTC ISO-8601 timestamps
/// returned by `FlowyClaw` (e.g. `2026-12-03T01:25:16.247496`) into local time.
pub fn parse_cloud_timestamp_to_local(raw: &str) -> Option<DateTime<Local>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Local));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(Utc.from_utc_datetime(&naive).with_timezone(&Local));
        }
    }
    None
}

impl BoardView {
    /// Renders all bands of the Global Progress Board (`BoardScope::Global`).
    pub(crate) fn render_board_global_view(
        &self,
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let wide = is_wide_board_layout(self.board_state.board_width_px);
        let sessions: Vec<&SessionBoardGroup> = self
            .board_snapshot()
            .sessions
            .iter()
            .filter(|group| !group.archived)
            .collect();

        let attention_strip = self.render_global_attention_strip(&sessions, cx);
        let band1_kpis = self.render_global_kpi_band(&sessions, wide);
        let band2_charts = self.render_global_charts_trio_band(wide);
        let band3_activity =
            self.render_global_activity_and_checkin_band(wide, cx);
        let band4_local_duo =
            self.render_global_local_insights_duo_band(&sessions, wide, cx);
        let band5_tasks = self.render_multi_task_status_card(
            &sessions,
            now_ms,
            tz_offset_secs,
            cx,
        );

        let mut root = div()
            .id("board-global-body")
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(14.))
            .when_some(attention_strip, gpui::ParentElement::child)
            .child(band1_kpis)
            .child(band2_charts)
            .child(band3_activity)
            .child(band4_local_duo)
            .child(band5_tasks);

        if self.board_credits().billing_mode.supports_full_billing() {
            root = root.child(self.render_global_dedicated_ledger_band(cx));
        }

        root.into_any_element()
    }

    /// Above-the-fold calm attention locate strip mounted ONLY when active
    /// sessions carry pending confirmations or error attention items. Preserves
    /// Entry 3 of the 4-entry attention-navigation contract (`ux06` / dual-card).
    fn render_global_attention_strip(
        &self,
        sessions: &[&SessionBoardGroup],
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let mut items: Vec<&flowy_agent::AttentionItem> = Vec::new();
        for group in sessions {
            if let Some(attns) = self
                .board_snapshot()
                .session_attentions
                .get(&group.session_id)
            {
                for item in attns.iter().take(3) {
                    items.push(item);
                    if items.len() >= 6 {
                        break;
                    }
                }
            }
            if items.len() >= 6 {
                break;
            }
        }
        if items.is_empty() {
            return None;
        }

        let item_count = items.len();
        let mut chips = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.));
        for (idx, item) in items.into_iter().enumerate() {
            let is_err = item.severity == flowy_agent::AttentionSeverity::Error;
            let dot_fg = if is_err {
                self.theme.danger()
            } else {
                self.theme.status_attention()
            };
            let state_key = match item.kind {
                flowy_agent::AttentionKind::NeedsVerification => {
                    "chat.status_needs_verification"
                }
                flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                    "notice.legacy_waiting_no_card"
                }
                flowy_agent::AttentionKind::Failed
                | flowy_agent::AttentionKind::VerificationFailed => {
                    "chat.status_error"
                }
                _ => "board.badge_approval",
            };
            let label = if item.title.trim().is_empty() {
                self.t(state_key)
            } else {
                redact_trace_text(item.title.trim())
            };
            let nav_target = AttentionNavTarget::from_item(item);
            let a11y = self.tf(
                "a11y.board_attention_target_titled",
                &[("title", label.as_str())],
            );
            chips = chips.child(
                theme::interactive(
                    ("board-attn-chip", idx as u64),
                    a11y,
                    &self.theme,
                )
                .debug_selector(|| "board-attention-target-chip".to_owned())
                .max_w(px(260.))
                .px(px(9.))
                .py(px(3.))
                .rounded_full()
                .border_1()
                .border_color(dot_fg.opacity(0.45))
                .bg(self.theme.canvas())
                .cursor_pointer()
                .hover({
                    let hover_bg = self.theme.hover_bg();
                    let hover_border = self.theme.control_border_hover();
                    move |s| s.bg(hover_bg).border_color(hover_border)
                })
                .flex()
                .items_center()
                .gap(px(5.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(dot_fg))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(self.theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .child(label),
                )
                .on_click(cx.listener(
                    move |board, _, _, cx| {
                        cx.stop_propagation();
                        if board.board_state.active_modal.is_some()
                            || board.board_state.override_ack_key.is_some()
                        {
                            board.board_state.close_action_drawer();
                            cx.notify();
                        }
                        cx.emit(BoardEvent::OpenAttentionTarget(
                            nav_target.clone(),
                        ));
                    },
                )),
            );
        }

        Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(self.theme.radius_tile())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.card())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .text_size(self.theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.muted())
                        .child(selectable::label(self.tf(
                            "board.task_filter_attention",
                            &[("count", &item_count.to_string())],
                        ))),
                )
                .child(chips)
                .into_any_element(),
        )
    }

    // -----------------------------------------------------------------------
    // Band 3: Responsive Activity Heatmap / Period Bars + Auto Check-in Calendar
    // -----------------------------------------------------------------------

    fn render_global_activity_and_checkin_band(
        &self,
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let activity = self.render_activity_heatmap_card(cx);
        let calendar = self.render_checkin_calendar_card(cx);
        if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(self.theme.space(14.))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(px(0.))
                        .min_w_0()
                        .child(activity),
                )
                .child(div().w(px(360.)).flex_none().child(calendar))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(activity)
                .child(calendar)
                .into_any_element()
        }
    }

    // -----------------------------------------------------------------------
    // Shared visual helpers for Global & Session views
    // -----------------------------------------------------------------------

    fn render_degraded_card(
        &self,
        title: String,
        pill_text: String,
        box_title: String,
        box_desc: String,
    ) -> AnyElement {
        div()
            .w_full()
            .h_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(self.theme.space(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(self.theme.body_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(selectable::label(title)),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(self.theme.radius_pill())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.soft())
                            .text_size(
                                flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE,
                            )
                            .text_color(self.theme.muted())
                            .child(pill_text),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .p(self.theme.space(14.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.control_border())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(6.))
                    .when(!box_title.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(self.theme.caption_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .child(box_title),
                        )
                    })
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .line_height(px(17.))
                            .text_color(self.theme.muted())
                            .child(box_desc),
                    ),
            )
            .into_any_element()
    }

    /// Reusable segmented control wired to `flowy_ui::SegmentedControl` with
    /// critically damped GPU sliding-pill transitions.
    pub(crate) fn render_segmented_control<T, F>(
        &self,
        control_id: &'static str,
        items: Vec<(&'static str, String, bool, bool, T)>,
        on_select: F,
        cx: &Context<'_, Self>,
    ) -> AnyElement
    where
        T: Copy + 'static,
        F: Fn(&mut Self, T, &mut Context<'_, Self>) + Copy + 'static,
    {
        let mut control = theme::SegmentedControl::new(control_id, &self.theme);
        for (id, label, active, disabled, value) in items {
            let mut option = theme::SegmentedOption::new(id, label)
                .selected(active)
                .disabled(disabled);
            if !disabled {
                option =
                    option.on_click(cx.listener(move |board, _, _, cx| {
                        on_select(board, value, cx);
                    }));
            }
            control = control.option(option);
        }
        control.into_any_element()
    }

    /// Resolves `(dot_color, pill_bg, pill_fg, pill_label)` for a session group
    /// from the single-source [`AgentVisualState`] table (WCAG AA >= 4.5:1 on
    /// both `card()` and `canvas()` in Light & Dark themes).
    pub(crate) fn session_state_visual(
        &self,
        group: &SessionBoardGroup,
    ) -> (Rgba, Rgba, Rgba, String) {
        let st = AgentVisualState::from_session(group);
        (
            st.dot_color(self.theme),
            st.soft_bg(self.theme),
            st.pill_fg(self.theme),
            self.t(st.label_key()),
        )
    }
}
