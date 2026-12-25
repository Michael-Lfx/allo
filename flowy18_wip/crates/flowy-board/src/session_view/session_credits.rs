//! Band 2 credits tile and Band 4 collapsible Per-Turn Model Call Ledger
//! across all four billing modes.

use flowy_agent::SessionTurnTracking;
use flowy_studio_ports::SessionBoardGroup;
use flowy_studio_ports::credits::{
    BillingMode, SessionCreditsCompleteness, TurnUsageEntry, grouped,
    summarize_session_credits,
};
use flowy_ui as theme;
use flowy_ui::motion::rotating_chevron;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use crate::charts::{BarDatum, InteractiveBarChart};
use crate::view::{BoardEvent, BoardView, KeyedCollapsibleReveal};

impl BoardView {
    pub(super) fn render_session_credits_and_turns(
        &self,
        group: &SessionBoardGroup,
        cx: &Context<'_, Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let credits = self.board_credits();
        match &credits.billing_mode {
            BillingMode::CustomThirdPartyKey { provider } => {
                let p = if provider.trim().is_empty() {
                    self.t("board.billing_byok_generic")
                } else {
                    provider.clone()
                };
                return (
                    self.render_session_credit_degrade_tile(
                        self.t("board.credit_tag_byok"),
                        self.t("board.session_credits_unsupported"),
                        self.tf(
                            "board.session_credits_byok_sub",
                            &[("provider", &p)],
                        ),
                    ),
                    None,
                );
            }
            BillingMode::FlowyApiKey => {
                return (
                    self.render_session_credit_degrade_tile(
                        self.t("board.billing_flowy_key_tag"),
                        self.t("board.billing_login_required"),
                        self.t("board.session_credits_flowy_key_sub"),
                    ),
                    None,
                );
            }
            BillingMode::SignedOut => {
                return (
                    self.render_session_credit_degrade_tile(
                        self.t("board.billing_signed_out"),
                        self.t("board.session_credits_sign_in"),
                        self.t("board.session_credits_no_fake_zero"),
                    ),
                    None,
                );
            }
            BillingMode::FlowyCloudJwt => {}
        }

        let idx = &group.turn_usage_index;
        match idx.tracking {
            SessionTurnTracking::Empty => (
                self.render_session_credit_degrade_tile(
                    self.t("board.session_turns_empty_tag"),
                    "—".to_owned(),
                    self.t("board.session_turns_empty_sub"),
                ),
                None,
            ),
            SessionTurnTracking::UntrackedLegacy => (
                self.render_session_credit_degrade_tile(
                    self.t("board.session_turns_legacy_tag"),
                    self.t("board.credit_tag_untracked"),
                    self.tf(
                        "board.session_turns_legacy_sub",
                        &[("count", &idx.untracked_turn_count.to_string())],
                    ),
                ),
                None,
            ),
            SessionTurnTracking::Ready | SessionTurnTracking::Partial => {
                let summary =
                    summarize_session_credits(idx, &credits.turn_usage);
                let mut bars = Vec::with_capacity(idx.tracked_turn_ids.len());

                for (t_i, tid) in idx.tracked_turn_ids.iter().enumerate() {
                    let turn_num = t_i + 1;
                    let entry = credits.turn_usage.get(tid);
                    let is_active = idx.is_turn_active(tid);
                    if let Some(usage) = entry.and_then(TurnUsageEntry::usage) {
                        let c = u64::try_from(usage.credits_consumed.max(0))
                            .unwrap_or(0);
                        let failed = usage.calls.iter().any(|call| {
                            call.call_status.eq_ignore_ascii_case("FAILED")
                        });
                        let is_provisional = is_active
                            || entry.is_some_and(|e| {
                                e.is_provisional() || e.is_loading()
                            });
                        let mut y_label = self.tf(
                            "board.tip_turn_credits",
                            &[
                                ("credits", &grouped(c)),
                                ("calls", &usage.call_count.to_string()),
                            ],
                        );
                        if is_active {
                            y_label.push_str(" (");
                            y_label.push_str(&self.t("board.state_running"));
                            y_label.push(')');
                        }
                        bars.push(BarDatum {
                            x_label: format!("T#{turn_num}"),
                            y_label,
                            value: c as f32,
                            color: if failed {
                                self.theme.danger()
                            } else if is_provisional {
                                self.theme.viz_blue().opacity(0.65)
                            } else {
                                self.theme.viz_blue()
                            },
                        });
                    } else {
                        bars.push(BarDatum {
                            x_label: format!("T#{turn_num}"),
                            y_label: if entry
                                .is_some_and(TurnUsageEntry::is_failed)
                            {
                                self.t("credits.error")
                            } else {
                                self.t("credits.loading")
                            },
                            value: 0.0,
                            color: self.theme.muted(),
                        });
                    }
                }

                let is_complete = summary.completeness
                    == SessionCreditsCompleteness::Complete;
                let head_title = if is_complete {
                    self.t("board.session_credits_title")
                } else {
                    self.t("board.session_credits_partial_title")
                };
                let turns_meta =
                    if summary.loaded_turns < summary.total_tracked_turns {
                        format!(
                            "{}/{}",
                            summary.loaded_turns, summary.total_tracked_turns
                        )
                    } else {
                        summary.total_tracked_turns.to_string()
                    };
                let head_meta = self.tf(
                    "board.session_turns_calls_meta",
                    &[
                        ("turns", &turns_meta),
                        ("calls", &summary.total_calls.to_string()),
                    ],
                );
                let val_str = if summary.loaded_turns == 0
                    && summary.total_tracked_turns > 0
                {
                    "—".to_owned()
                } else if is_complete {
                    grouped(summary.total_credits)
                } else {
                    format!("{}+", grouped(summary.total_credits))
                };

                let weak = cx.entity().downgrade();
                let mini_bars = InteractiveBarChart::new(
                    "board-session-turn-bars",
                    bars,
                    px(34.),
                    self.theme,
                )
                .gap(3.0)
                .show_track(false)
                .on_bar_click(move |_, _, cx| {
                    let _ = weak.update(cx, |board, cx| {
                        board.board_state.show_turn_ledger =
                            !board.board_state.show_turn_ledger;
                        cx.notify();
                    });
                });

                let tile = div()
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
                    .gap(px(5.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.))
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(head_title)
                            .child(head_meta),
                    )
                    .child(
                        div()
                            .text_size(self.theme.page_title_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(val_str),
                    )
                    .child(mini_bars)
                    .into_any_element();

                // Collapsible per-turn `calls[]` ledger
                let policy = self.theme.motion_policy();
                let open = self.board_state.show_turn_ledger;
                let toggle_label = if open {
                    self.t("board.turn_ledger_hide")
                } else {
                    self.t("board.turn_ledger_show")
                };
                let ledger_col = div().w_full().flex().flex_col().child(
                    theme::interactive(
                        "board-turn-ledger-toggle",
                        toggle_label.clone(),
                        &self.theme,
                    )
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .py(px(2.))
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(rotating_chevron(
                        "board-turn-ledger-chevron",
                        open,
                        px(12.),
                        policy,
                    ))
                    .child(toggle_label)
                    .on_click(cx.listener(
                        |board, _, _, cx| {
                            board.board_state.show_turn_ledger =
                                !board.board_state.show_turn_ledger;
                            cx.notify();
                        },
                    )),
                );

                let inner_radius =
                    (self.theme.radius_control() - px(1.)).max(px(0.));
                let last_t_idx = idx.tracked_turn_ids.len().saturating_sub(1);
                let has_untracked_footer = idx.untracked_turn_count > 0;
                let mut table = div()
                    .w_full()
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col();

                for (t_i, tid) in idx.tracked_turn_ids.iter().enumerate() {
                    if t_i > 0 {
                        table = table.child(theme::h_divider());
                    }
                    let row_open =
                        self.board_state.expanded_turn_ids.contains(tid);
                    let entry = credits.turn_usage.get(tid);
                    let usage = entry.and_then(TurnUsageEntry::usage);
                    let is_loading =
                        entry.is_some_and(TurnUsageEntry::is_loading);
                    let is_err = entry.is_some_and(TurnUsageEntry::is_failed);
                    let is_provisional = idx.is_turn_active(tid)
                        || entry.is_some_and(TurnUsageEntry::is_provisional);

                    let (model_lbl, calls_lbl, creds_lbl) =
                        if let Some(u) = usage {
                            let primary_model = u
                                .calls
                                .first()
                                .map_or("—", |c| c.model_name.as_str())
                                .to_owned();
                            let base_creds = grouped(
                                u64::try_from(u.credits_consumed.max(0))
                                    .unwrap_or(0),
                            );
                            let creds_str = if is_provisional || is_loading {
                                format!("{base_creds}+")
                            } else {
                                base_creds
                            };
                            let calls_str = if is_err {
                                self.t("board.turn_retry_hint")
                            } else {
                                self.tf(
                                    "board.turn_calls_n",
                                    &[("count", &u.call_count.to_string())],
                                )
                            };
                            (primary_model, calls_str, creds_str)
                        } else if is_loading {
                            (
                                self.t("credits.loading"),
                                String::new(),
                                "—".to_owned(),
                            )
                        } else if is_err {
                            (
                                self.t("credits.error"),
                                self.t("board.turn_retry_hint"),
                                "—".to_owned(),
                            )
                        } else {
                            ("—".to_owned(), String::new(), "—".to_owned())
                        };

                    let tid_click = tid.clone();
                    let should_force_fetch = !is_loading
                        && (usage.is_none() || is_err || is_provisional);
                    let has_expandable_usage = usage.is_some();
                    let is_last_row = t_i == last_t_idx
                        && !has_untracked_footer
                        && !(row_open && has_expandable_usage);

                    let turn_hover_bg = self.theme.hover_bg();
                    table = table.child(
                        theme::interactive(
                            ("board-turn-row", t_i as u64),
                            format!("Turn #{}", t_i + 1),
                            &self.theme,
                        )
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .when(t_i == 0, |row| row.rounded_t(inner_radius))
                        .when(is_last_row, |row| row.rounded_b(inner_radius))
                        .hover(move |s| s.bg(turn_hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .text_size(self.theme.caption_size())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    (if row_open {
                                        theme::icons::chevron_down()
                                    } else {
                                        theme::icons::chevron_right()
                                    })
                                    .size(px(11.))
                                    .text_color(self.theme.muted()),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(self.theme.ink())
                                        .child(selectable::label(format!(
                                            "T#{}",
                                            t_i + 1
                                        ))),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_color(self.theme.muted())
                                .child(model_lbl),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(self.theme.muted())
                                .child(calls_lbl),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .child(creds_lbl),
                        )
                        .on_click(cx.listener(
                            move |board, _, _, cx| {
                                if should_force_fetch {
                                    cx.emit(BoardEvent::FetchTurnUsage {
                                        turn_id: tid_click.clone(),
                                    });
                                }
                                if has_expandable_usage {
                                    board
                                        .board_state
                                        .toggle_turn_row(tid_click.clone());
                                }
                                cx.notify();
                            },
                        )),
                    );

                    if row_open && let Some(u) = usage {
                        let is_last_sub =
                            t_i == last_t_idx && !has_untracked_footer;
                        let mut sub = div()
                            .w_full()
                            .px(px(16.))
                            .py(px(5.))
                            .when(is_last_sub, |s| s.rounded_b(inner_radius))
                            .bg(self.theme.card())
                            .flex()
                            .flex_col()
                            .gap(px(3.));
                        for (call_ix, call) in u.calls.iter().enumerate() {
                            sub = sub.child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.))
                                    .text_size(self.theme.caption_size())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .text_color(self.theme.muted())
                                            .child(selectable::text(
                                                ("board-call-model", call_ix),
                                                format!(
                                                    "{} ({})",
                                                    call.model_name,
                                                    call.call_status
                                                ),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(self.theme.ink())
                                            .child(selectable::text(
                                                ("board-call-credits", call_ix),
                                                grouped(
                                                    call.credit_consumed.max(0)
                                                        as u64,
                                                ),
                                            )),
                                    ),
                            );
                        }
                        table = table.child(sub);
                    }
                }

                if idx.untracked_turn_count > 0 {
                    table = table.child(theme::h_divider()).child(
                        div()
                            .w_full()
                            .px(px(8.))
                            .py(px(5.))
                            .rounded_b(inner_radius)
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(selectable::label(self.tf(
                                "board.session_turns_legacy_sub",
                                &[(
                                    "count",
                                    &idx.untracked_turn_count.to_string(),
                                )],
                            ))),
                    );
                }

                let row_pitch_px = 29.0_f32;
                let footer_h = if has_untracked_footer { 24.0 } else { 0.0 };
                let estimated_h = (idx.tracked_turn_ids.len() as f32)
                    .mul_add(row_pitch_px, 8.0 + footer_h);
                let state_key: gpui::ElementId = gpui::SharedString::from(
                    format!("board-turn-ledger-h-{}", group.session_id),
                )
                .into();
                let ledger_reveal = KeyedCollapsibleReveal {
                    state_key,
                    reveal_id: "board-turn-ledger-reveal".into(),
                    expanded: open,
                    estimated_height: estimated_h,
                    policy,
                    content: div()
                        .w_full()
                        .pt(px(6.))
                        .child(table)
                        .into_any_element(),
                };
                let ledger_col = ledger_col.child(ledger_reveal);

                (tile, Some(ledger_col.into_any_element()))
            }
        }
    }

    fn render_session_credit_degrade_tile(
        &self,
        tag: String,
        value: String,
        sub: String,
    ) -> AnyElement {
        div()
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
            .gap(px(5.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .text_size(self.theme.caption_size())
                    .child(div().text_color(self.theme.muted()).child(
                        selectable::label(
                            self.t("board.session_credits_title"),
                        ),
                    ))
                    .child(
                        div()
                            .text_color(self.theme.muted())
                            .child(selectable::label(tag)),
                    ),
            )
            .child(
                div()
                    .text_size(self.theme.body_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(selectable::label(value)),
            )
            .child(
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(sub),
            )
            .into_any_element()
    }
}
