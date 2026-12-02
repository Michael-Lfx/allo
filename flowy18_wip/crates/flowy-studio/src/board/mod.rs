//! Progress Board root surface (`StudioSurface::Board`).
//!
//! Architecture:
//! - Sticky top header rendered OUTSIDE the scrollable body:
//!   * Scope dropdown (`全部总览` / each session) via measured `anchor_trigger`
//!     + `ActivePopover::BoardScope`.
//!   * `← 返回总览` button when viewing a single session.
//!   * Persistent `日 | 周 | 月` granularity switcher.
//!   * Honest 4-tier billing mode / balance badge + primary action.
//! - Scrollable body (`flowy_ui::scroll_area`) backed by `BoardState::board_scroll_handle`,
//!   automatically resetting scroll offset to `(0, 0)` on scope switches.
//! - In-place routing between [`global_view`] and [`session_view`] (zero overlay
//!   side drawer replacing the canvas).

pub mod charts;
pub mod context_report;
mod global_view;
mod session_view;
pub mod state;
mod trace_panel;

#[cfg(test)]
mod tests;

use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, Window, div, prelude::*, px};

use crate::board::state::{BoardGranularity, BoardScope};
use crate::credits::{BillingMode, CreditsViewState, grouped};
use crate::panel::{ActivePopover, StudioEvent, StudioPanel};
use crate::ports::{
    DeliverableFormat, SessionBoardGroup, civil_month_day_in_tz,
    local_days_ago, local_tz_offset_secs, normalize_epoch_ms, now_epoch_ms,
};

pub use state::BoardState;
pub use trace_panel::TraceFilter;

impl StudioPanel {
    pub(crate) fn format_tag_label(&self, format: DeliverableFormat) -> String {
        match format {
            DeliverableFormat::Pdf => self.t("board.format_pdf"),
            DeliverableFormat::Markdown => self.t("board.format_md"),
            DeliverableFormat::CodeWeb => self.t("deliverables.kind_code"),
            DeliverableFormat::Other => self.t("deliverables.kind_file"),
            other => other.tag().to_owned(),
        }
    }

    pub(crate) fn format_relative_time(
        &self,
        updated_at: u64,
        now_ms: u64,
        tz_offset_secs: i32,
    ) -> String {
        let ts = normalize_epoch_ms(updated_at);
        if ts == 0 {
            return String::new();
        }
        let age_secs = now_ms.saturating_sub(ts) / 1_000;
        if age_secs < 60 {
            self.t("time.just_now")
        } else if age_secs < 3_600 {
            let mins = (age_secs / 60).max(1);
            self.tf("time.mins_ago", &[("n", &mins.to_string())])
        } else if age_secs < 86_400 {
            let hours = (age_secs / 3_600).max(1);
            self.tf("time.hours_ago", &[("n", &hours.to_string())])
        } else if age_secs < 30 * 86_400 {
            let days = local_days_ago(ts, now_ms, tz_offset_secs)
                .filter(|d| *d > 0)
                .map_or_else(|| (age_secs / 86_400).max(1), i64::cast_unsigned);
            self.tf("time.days_ago", &[("n", &days.to_string())])
        } else {
            let (month, day) = civil_month_day_in_tz(ts, tz_offset_secs);
            format!("{month}/{day}")
        }
    }

    /// Switches back to Global overview, closes scope popover, and scrolls to top.
    pub(crate) fn enter_board_global(&mut self, cx: &mut Context<'_, Self>) {
        if self.popover == ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        self.board_state.enter_global();
        self.preview_state.clear();
        if self.board_credits.billing_mode.supports_full_billing() {
            cx.emit(StudioEvent::RefreshBoardCredits {
                dim: self.board_state.granularity.to_consumption_dim(),
                month: self.board_state.calendar_ym(),
            });
        }
        cx.notify();
    }

    /// Enters Single-Session scope, scrolls to top, and requests any missing
    /// per-turn cloud credits for tracked turns when JWT is signed in.
    pub(crate) fn enter_board_session(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.popover == ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        let exists = self
            .board_snapshot
            .sessions
            .iter()
            .any(|g| g.session_id == session_id);
        if !exists {
            self.refresh_board_snapshot();
        }
        let tracked_to_fetch: Vec<String> = self
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == session_id)
            .map_or_default(|group| {
                group
                    .turn_usage_index
                    .tracked_turn_ids
                    .iter()
                    .filter(|tid| {
                        !self.board_credits.turn_usage.contains_key(*tid)
                            && !self
                                .board_credits
                                .turn_usage_loading
                                .contains(*tid)
                            && !self
                                .board_credits
                                .turn_usage_errors
                                .contains(*tid)
                    })
                    .cloned()
                    .collect()
            });

        if !self
            .board_snapshot
            .sessions
            .iter()
            .any(|g| g.session_id == session_id)
        {
            self.board_state.enter_global();
            cx.notify();
            return;
        }

        self.board_state.enter_session(session_id);
        self.preview_state.clear();
        if self.board_credits.billing_mode.supports_full_billing() {
            for turn_id in tracked_to_fetch {
                cx.emit(StudioEvent::FetchTurnUsage { turn_id });
            }
        }
        cx.notify();
    }

    /// Updates the persistent time granularity (`Day | Week | Month`) and
    /// triggers a cloud billing refresh when JWT is active.
    pub(crate) fn set_board_granularity(
        &mut self,
        granularity: BoardGranularity,
        cx: &mut Context<'_, Self>,
    ) {
        if self.board_state.granularity != granularity {
            self.board_state.granularity = granularity;
            if self.board_credits.billing_mode.supports_full_billing() {
                cx.emit(StudioEvent::RefreshBoardCredits {
                    dim: granularity.to_consumption_dim(),
                    month: self.board_state.calendar_ym(),
                });
            }
            cx.notify();
        }
    }

    /// Resolves the currently active single-session group when in `BoardScope::Session`.
    #[must_use]
    pub(crate) fn active_board_session_group(
        &self,
    ) -> Option<&SessionBoardGroup> {
        let sid = self.board_state.selected_session_id()?;
        self.board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == sid)
    }

    /// Root Progress Board surface (`StudioSurface::Board`).
    pub(crate) fn board_canvas(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let snapshot = &self.board_snapshot;
        let now_ms = if snapshot.generated_at_ms > 0 {
            snapshot.generated_at_ms
        } else {
            now_epoch_ms()
        };
        let tz_offset_secs = if snapshot.generated_at_ms > 0 {
            snapshot.tz_offset_secs
        } else {
            local_tz_offset_secs()
        };

        let active_session = self.active_board_session_group();
        let header = self.render_board_sticky_header(active_session, cx);
        let body_content = match active_session {
            Some(group) => self.render_board_session_view(
                group,
                now_ms,
                tz_offset_secs,
                cx,
            ),
            None => self.render_board_global_view(now_ms, tz_offset_secs, cx),
        };

        let scrollable_body =
            theme::scroll_area("board-main-scroll", &self.theme)
                .track_scroll(&self.board_state.board_scroll_handle)
                .a11y_label(self.t("a11y.scroll_board_main"))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .viewport_style({
                    let px_pad = self.theme.space(22.);
                    let py_top = self.theme.space(16.);
                    let py_bot = self.theme.space(28.);
                    move |v| v.px(px_pad).pt(py_top).pb(py_bot)
                })
                .child(body_content);

        let weak_panel = cx.entity().downgrade();
        let root = div()
            .id("board-root")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .child(header)
            .child(theme::h_divider(&self.theme))
            .child(scrollable_body);

        theme::PrepaintBounds::new(root, move |bounds, cx| {
            let next_w = f32::from(bounds.size.width);
            if next_w >= 200.0 {
                let _ = weak_panel.update(cx, |panel, cx| {
                    if (panel.board_state.board_width_px - next_w).abs() > 2.0 {
                        panel.board_state.board_width_px = next_w;
                        cx.notify();
                    }
                });
            }
        })
        .into_any_element()
    }

    fn render_board_sticky_header(
        &self,
        active_session: Option<&SessionBoardGroup>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let gran = self.board_state.granularity;
        let gran_tabs = self.render_segmented_control(
            vec![
                (
                    "board-gran-day",
                    self.t("board.gran_day"),
                    gran == BoardGranularity::Day,
                    false,
                    BoardGranularity::Day,
                ),
                (
                    "board-gran-week",
                    self.t("board.gran_week"),
                    gran == BoardGranularity::Week,
                    false,
                    BoardGranularity::Week,
                ),
                (
                    "board-gran-month",
                    self.t("board.gran_month"),
                    gran == BoardGranularity::Month,
                    false,
                    BoardGranularity::Month,
                ),
            ],
            |panel, next, cx| {
                panel.set_board_granularity(next, cx);
            },
            cx,
        );

        let scope_label = match active_session {
            None => self.t("board.scope_global"),
            Some(group) => {
                if group.child_workers.is_empty() {
                    format!(
                        "{} ({})",
                        group.title,
                        self.t("board.direct_turn_tag")
                    )
                } else {
                    format!(
                        "{} ({})",
                        group.title,
                        self.tf(
                            "board.works_short_n",
                            &[(
                                "count",
                                &group.child_workers.len().to_string()
                            )],
                        )
                    )
                }
            }
        };

        let scope_trigger = theme::anchor_trigger(
            theme::interactive(
                "board-scope-trigger-btn",
                self.t("board.scope_picker_a11y"),
                &self.theme,
            )
            .min_w(px(210.))
            .max_w(px(300.))
            .px(px(10.))
            .py(px(5.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(if self.popover == ActivePopover::BoardScope {
                self.theme.ink()
            } else {
                self.theme.control_border()
            })
            .bg(self.theme.card())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(scope_label),
            )
            .child(
                theme::icons::chevron_down()
                    .size(px(13.))
                    .flex_none()
                    .text_color(self.theme.muted()),
            )
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.toggle_popover(ActivePopover::BoardScope);
                cx.notify();
            })),
            "board-scope-trigger",
            &self.ui,
        );

        let left_group = match active_session {
            None => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(15.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.theme.ink())
                        .child(self.t("board.title")),
                )
                .child(scope_trigger),
            Some(group) => {
                let (dot_col, pill_bg, pill_fg, pill_text) =
                    self.session_state_visual(group);
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        theme::Button::new(
                            "board-back-global",
                            self.t("board.back_to_global"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .icon(theme::icons::arrow_left().size(px(13.)))
                        .render(
                            &self.theme,
                            cx.listener(|panel, _, _, cx| {
                                panel.enter_board_global(cx);
                            }),
                        ),
                    )
                    .child(scope_trigger)
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(self.theme.radius_pill())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.card())
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(group.workspace_display.clone()),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(self.theme.radius_pill())
                            .bg(pill_bg)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded(self.theme.radius_pill())
                                    .bg(dot_col),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pill_fg)
                                    .child(pill_text),
                            ),
                    )
            }
        };

        let right_group = match active_session {
            None => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(gran_tabs)
                .child(self.render_header_billing_pill())
                .child(
                    theme::Button::new(
                        "board-header-new-task",
                        self.t("dock.new_task"),
                    )
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .render(
                        &self.theme,
                        cx.listener(|panel, _, _, cx| {
                            panel.new_task(cx);
                        }),
                    ),
                ),
            Some(group) => {
                let sid_open = group.session_id.clone();
                let is_synthetic = group.is_synthetic();
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(gran_tabs)
                    .when(!is_synthetic, |row| {
                        row.child(
                            theme::Button::new(
                                "board-header-open-chat",
                                self.t("board.open_chat"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .trailing_icon(
                                theme::icons::arrow_up_right().size(px(13.)),
                            )
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.open_session(&sid_open, cx);
                                }),
                            ),
                        )
                    })
            }
        };

        div()
            .id("board-sticky-header")
            .w_full()
            .flex_none()
            .px(self.theme.space(22.))
            .py(self.theme.space(11.))
            .bg(self.theme.canvas())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(left_group)
            .child(right_group)
            .into_any_element()
    }

    fn render_header_billing_pill(&self) -> AnyElement {
        let (bg, border, fg, text) = match &self.board_credits.billing_mode {
            BillingMode::FlowyCloudJwt => {
                let bal = match &self.board_credits.balance {
                    CreditsViewState::Ready { total, .. } => self.tf(
                        "board.header_credits_available",
                        &[("count", &grouped(*total))],
                    ),
                    other => other.label(&self.i18n),
                };
                (
                    self.theme.soft(),
                    self.theme.hairline(),
                    self.theme.ink(),
                    bal,
                )
            }
            BillingMode::FlowyApiKey => {
                let bal = self.board_credits.balance.label(&self.i18n);
                (
                    self.theme.viz_teal_bg(),
                    self.theme.viz_teal().opacity(0.35),
                    self.theme.viz_teal_ink(),
                    self.tf(
                        "board.header_credits_balance_only",
                        &[("balance", &bal)],
                    ),
                )
            }
            BillingMode::CustomThirdPartyKey { provider } => {
                let p = if provider.trim().is_empty() {
                    self.t("board.billing_byok_generic")
                } else {
                    provider.clone()
                };
                (
                    self.theme.status_attention_bg(),
                    self.theme.viz_warn().opacity(0.35),
                    self.theme.status_attention(),
                    self.tf("board.billing_byok_short", &[("provider", &p)]),
                )
            }
            BillingMode::SignedOut => (
                self.theme.soft(),
                self.theme.hairline(),
                self.theme.muted(),
                self.t("board.billing_signed_out"),
            ),
        };

        div()
            .px(px(9.))
            .py(px(3.))
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .child(text)
            .into_any_element()
    }

    /// Dropdown popover listing Global overview + every active session.
    pub(crate) fn board_scope_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_global = self.board_state.scope == BoardScope::Global;
        let mut list = div().w_full().flex().flex_col().gap(px(2.));

        list = list.child(
            theme::interactive(
                "board-scope-opt-global",
                self.t("board.scope_global"),
                &self.theme,
            )
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .bg(if is_global {
                self.theme.dock_selected()
            } else {
                self.theme.card().opacity(0.)
            })
            .hover({
                let hover_bg = self.theme.dock_hover();
                move |s| s.bg(hover_bg)
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(if is_global {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(self.theme.ink())
                    .child(self.t("board.scope_global")),
            )
            .when(is_global, |row| {
                row.child(
                    theme::icons::check()
                        .size(px(13.))
                        .text_color(self.theme.ink()),
                )
            })
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.enter_board_global(cx);
            })),
        );

        let sessions: Vec<&SessionBoardGroup> = self
            .board_snapshot
            .sessions
            .iter()
            .filter(|g| !g.archived)
            .collect();
        if !sessions.is_empty() {
            list = list
                .child(div().py(px(3.)).child(theme::h_divider(&self.theme)));
        }

        for (idx, group) in sessions.iter().enumerate() {
            let selected = self.board_state.selected_session_id()
                == Some(group.session_id.as_str());
            let (dot_col, _, _, _) = self.session_state_visual(group);
            let sid = group.session_id.clone();
            let meta = if group.child_workers.is_empty() {
                self.t("board.direct_turn_tag")
            } else {
                self.tf(
                    "board.works_short_n",
                    &[("count", &group.child_workers.len().to_string())],
                )
            };

            list = list.child(
                theme::interactive(
                    ("board-scope-opt", idx as u64),
                    group.title.clone(),
                    &self.theme,
                )
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(self.theme.radius_control())
                .bg(if selected {
                    self.theme.dock_selected()
                } else {
                    self.theme.card().opacity(0.)
                })
                .hover({
                    let hover_bg = self.theme.dock_hover();
                    move |s| s.bg(hover_bg)
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(7.))
                        .flex_none()
                        .rounded(self.theme.radius_pill())
                        .bg(dot_col),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(self.theme.ink())
                        .child(group.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(self.theme.muted())
                        .child(meta),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        panel.enter_board_session(sid.clone(), cx);
                    },
                )),
            );
        }

        div()
            .w(px(320.))
            .p(px(6.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .child(
                theme::scroll_area("board-scope-menu-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_board_scope_menu"))
                    .max_h_viewport(px(340.))
                    .child(list),
            )
            .into_any_element()
    }
}
