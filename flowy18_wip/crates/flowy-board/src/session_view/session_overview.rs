//! Band 2 of Single-Session Board: Session Data Overview card (execution mix
//! + credits tile) and Band 4 Turn Ledger outer card wrapper.

use flowy_studio_ports::{ChildWorkDelegation, SessionBoardGroup};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::AgentVisualState;
use crate::view::BoardView;

impl BoardView {
    // -----------------------------------------------------------------------
    // Band 2 (Full-Width Fixed Height): Session Data Overview
    // + Band 4 (Full-Width Page Floor): Optional Collapsible Turn Ledger Card
    // -----------------------------------------------------------------------

    pub(super) fn render_session_overview_band_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        rel_time: &str,
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let router_state = AgentVisualState::from_session(group);

        let err_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Error
            })
            .count();
        let dec_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Decision
            })
            .count();
        let run_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Running
            })
            .count();
        let done_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Done
            })
            .count();
        let total_w = works.len().max(1) as f32;

        let verified_d = group.group_kpi.formal_deliverable_count;
        let total_d = verified_d + group.group_kpi.approval_count;

        let composition_tile = div()
            .w_full()
            .h_full()
            .min_w_0()
            .p(px(10.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(selectable::label(
                                self.t("board.session_exec_mix"),
                            )),
                    )
                    .child(
                        theme::StatusPill::new(
                            self.t(router_state.label_key()),
                        )
                        .compact()
                        .colors(
                            router_state.soft_bg(self.theme),
                            router_state.pill_fg(self.theme),
                        )
                        .text_size(self.theme.caption_size()),
                    ),
            )
            .child(
                div()
                    .text_size(self.theme.page_title_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(if works.is_empty() {
                        self.t("board.direct_turn_tag")
                    } else {
                        self.tf(
                            "board.works_short_n",
                            &[("count", &works.len().to_string())],
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.line())
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .gap(px(1.))
                    .when(dec_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((dec_n as f32) / total_w))
                                .bg(self.theme.viz_warn()),
                        )
                    })
                    .when(err_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((err_n as f32) / total_w))
                                .bg(self.theme.danger()),
                        )
                    })
                    .when(run_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((run_n as f32) / total_w))
                                .bg(self.theme.viz_blue()),
                        )
                    })
                    .when(done_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((done_n as f32) / total_w))
                                .bg(self.theme.viz_green()),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(if works.is_empty() {
                        self.t("board.session_direct_sub")
                    } else {
                        self.tf(
                            "board.session_deliv_ratio",
                            &[
                                ("verified", &verified_d.to_string()),
                                ("total", &total_d.to_string()),
                            ],
                        )
                    }),
            );

        let (credits_tile, turn_ledger_section) =
            self.render_session_credits_and_turns(group, cx);

        let summary_row = if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(12.))
                .child(div().flex_1().min_w_0().child(composition_tile))
                .child(div().flex_1().min_w_0().child(credits_tile))
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(composition_tile)
                .child(credits_tile)
        };

        let mut overview_card =
            theme::PanelCard::new(self.t("board.session_overview_title"))
                .justify_start()
                .child(summary_row);
        if !rel_time.is_empty() {
            overview_card = overview_card.trailing(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(rel_time.to_owned()),
            );
        }
        let overview_card = overview_card.into_any_element();

        let turn_ledger_card = turn_ledger_section.map(|ledger| {
            theme::PanelCard::new("")
                .id("board-turn-ledger-card")
                .debug_selector("board-turn-ledger-card")
                .gap_0()
                .child(ledger)
                .into_any_element()
        });

        (overview_card, turn_ledger_card)
    }
}
