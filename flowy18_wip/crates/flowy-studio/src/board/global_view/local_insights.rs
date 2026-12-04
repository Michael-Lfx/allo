//! Band 4 of Global Progress Board: 1:1 equal-height Local Insights Duo
//! (Workspace Health + Deliverable Formats / Top Skills).

use std::collections::BTreeMap;

use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use crate::board::charts::proportional_hbar_row;
use crate::board::state::DeliverableSubTab;
use crate::panel::StudioPanel;
use crate::ports::{DeliverableFormat, SessionBoardGroup};

impl StudioPanel {
    // -----------------------------------------------------------------------
    // Band 4: 1:1 Equal-Height Local Insights Duo (Workspace + Deliverables)
    // -----------------------------------------------------------------------

    pub(super) fn render_global_local_insights_duo_band(
        &self,
        sessions: &[&SessionBoardGroup],
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let ws_card = self.render_workspace_health_card(sessions);
        let deliv_card = self.render_deliverables_and_skills_card(cx);

        if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(self.theme.space(14.))
                .child(div().flex_1().min_w_0().child(ws_card))
                .child(div().flex_1().min_w_0().child(deliv_card))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(ws_card)
                .child(deliv_card)
                .into_any_element()
        }
    }

    fn render_workspace_health_card(
        &self,
        sessions: &[&SessionBoardGroup],
    ) -> AnyElement {
        let mut by_ws: BTreeMap<String, (usize, usize, usize, usize)> =
            BTreeMap::new();
        for s in sessions {
            let key = s
                .workspace_name
                .clone()
                .unwrap_or_else(|| s.workspace_display.clone());
            let entry = by_ws.entry(key).or_default();
            entry.0 += 1;
            if s.has_blocker || s.has_error {
                entry.1 += 1;
            } else if s.is_running {
                entry.2 += 1;
            } else {
                entry.3 += 1;
            }
        }
        let mut rows: Vec<(String, usize, usize, usize, usize)> = by_ws
            .into_iter()
            .map(|(ws, (t, a, r, d))| (ws, t, a, r, d))
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        rows.truncate(6);

        let mut list = div().w_full().flex().flex_col().gap(px(9.));
        if rows.is_empty() {
            list = list.child(
                div()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("board.workspace_empty"),
                    )),
            );
        } else {
            for (ws, total, attn, run, done) in rows {
                let denom = total.max(1) as f32;
                list = list.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(self.theme.ink())
                                        .child(ws),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(self.theme.muted())
                                        .child(crate::selectable::label(
                                            self.tf(
                                                "board.workspace_task_count",
                                                &[(
                                                    "count",
                                                    &total.to_string(),
                                                )],
                                            ),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.))
                                .rounded(self.theme.radius_pill())
                                .bg(self.theme.canvas())
                                .overflow_hidden()
                                .flex()
                                .flex_row()
                                .gap(px(1.))
                                .when(attn > 0, |bar| {
                                    bar.child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (attn as f32) / denom,
                                            ))
                                            .bg(self.theme.viz_warn()),
                                    )
                                })
                                .when(run > 0, |bar| {
                                    bar.child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (run as f32) / denom,
                                            ))
                                            .bg(self.theme.viz_blue()),
                                    )
                                })
                                .when(done > 0, |bar| {
                                    bar.child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (done as f32) / denom,
                                            ))
                                            .bg(self.theme.viz_green()),
                                    )
                                }),
                        ),
                );
            }
        }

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
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.workspace_dist_title"),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("board.workspace_dist_sub"),
                            )),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_deliverables_and_skills_card(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let sub = self.board_state.deliverable_sub_tab;
        let title = match sub {
            DeliverableSubTab::Formats => {
                self.t("board.deliverable_formats_title")
            }
            DeliverableSubTab::Skills => self.t("board.top_skills_title"),
        };

        let seg = self.render_segmented_control(
            "board-deliv-sub-seg",
            vec![
                (
                    "deliv-sub-formats",
                    self.t("board.tab_formats"),
                    sub == DeliverableSubTab::Formats,
                    false,
                    DeliverableSubTab::Formats,
                ),
                (
                    "deliv-sub-skills",
                    self.t("board.tab_skills_mcp"),
                    sub == DeliverableSubTab::Skills,
                    false,
                    DeliverableSubTab::Skills,
                ),
            ],
            |panel, next, cx| {
                panel.board_state.deliverable_sub_tab = next;
                cx.notify();
            },
            cx,
        );

        let body: AnyElement = match sub {
            DeliverableSubTab::Formats => {
                let kpi = &self.board_snapshot.kpi;
                let mut rows: Vec<(String, usize)> = [
                    (DeliverableFormat::Slides, kpi.slides_count),
                    (DeliverableFormat::Sheet, kpi.sheet_count),
                    (DeliverableFormat::Markdown, kpi.markdown_count),
                    (DeliverableFormat::Pdf, kpi.pdf_count),
                    (DeliverableFormat::Doc, kpi.doc_count),
                    (DeliverableFormat::CodeWeb, kpi.code_count),
                    (DeliverableFormat::Other, kpi.other_count),
                ]
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(fmt, count)| (self.format_tag_label(fmt), count))
                .collect();
                rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                rows.truncate(5);

                if rows.is_empty() {
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("board.deliverables_skills_empty"),
                        ))
                        .into_any_element()
                } else {
                    let total: usize = rows.iter().map(|r| r.1).sum();
                    let denom = total.max(1) as f32;
                    let mut list = div().w_full().flex().flex_col().gap(px(8.));
                    for (rank, (label, count)) in rows.into_iter().enumerate() {
                        list = list.child(proportional_hbar_row(
                            label,
                            self.tf(
                                "board.deliverable_count_unit",
                                &[("count", &count.to_string())],
                            ),
                            (count as f32) / denom,
                            self.theme.viz_neutral_ramp(rank),
                            self.theme,
                        ));
                    }
                    list.into_any_element()
                }
            }
            DeliverableSubTab::Skills => {
                let rows = &self.board_snapshot.skill_usage;
                if rows.is_empty() {
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("board.deliverables_skills_empty"),
                        ))
                        .into_any_element()
                } else {
                    let max_c =
                        rows.first().map_or(1, |(_, c)| (*c).max(1)) as f32;
                    let mut list = div().w_full().flex().flex_col().gap(px(8.));
                    for (rank, (name, count)) in rows.iter().take(5).enumerate()
                    {
                        list = list.child(proportional_hbar_row(
                            name.clone(),
                            self.tf(
                                "board.skill_calls_unit",
                                &[("count", &count.to_string())],
                            ),
                            (*count as f32) / max_c,
                            self.theme.viz_neutral_ramp(rank),
                            self.theme,
                        ));
                    }
                    list.into_any_element()
                }
            }
        };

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
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(title)),
                    )
                    .child(seg),
            )
            .child(body)
            .into_any_element()
    }
}
