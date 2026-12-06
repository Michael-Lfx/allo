//! Turn-grouped step cards, outer structured step list, and turn-level
//! verification outcome cards hosted on [`WorkbenchDrawer`].

use flowy_agent::{ChatLine, TurnStatus, VerificationIssue};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use super::{
    STEP_DETAIL_MAX_CHARS, StepTurnGroup, bounded_redacted_text,
    collect_step_turns,
};
use crate::drawer::shell_view::{
    DrawerCollapsibleReveal, effective_motion_policy,
};
use crate::drawer::workbench::WorkbenchDrawer;

pub(super) struct VerificationStepCard {
    pub(super) report_id: String,
    pub(super) artifact_path: String,
    pub(super) ok: bool,
    pub(super) override_used: bool,
    pub(super) issues: Vec<VerificationIssue>,
}

impl WorkbenchDrawer {
    pub fn structured_steps_view(
        &self,
        session_id: &str,
        lines: &[ChatLine],
        is_running: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let status = if is_running {
            TurnStatus::Running
        } else {
            TurnStatus::Completed
        };
        let turns = collect_step_turns(lines, &status);
        if turns.is_empty() {
            return div()
                .w_full()
                .px(self.theme.space(10.))
                .py(self.theme.space(12.))
                .rounded(self.theme.radius_card())
                .bg(self.theme.soft().opacity(0.45))
                .font(theme::ui_font())
                .text_size(self.theme.helper_size())
                .text_color(self.theme.muted())
                .whitespace_normal()
                .child(crate::selectable::label(self.t("drawer.work_no_steps")))
                .into_any_element();
        }

        let total_steps: usize = turns.iter().map(|t| t.steps.len()).sum();
        let summary_bar = div()
            .id("drawer-steps-summary")
            .w_full()
            .px(self.theme.space(8.))
            .py(px(4.))
            .flex()
            .items_center()
            .justify_between()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.muted())
                    .child(self.t("drawer.steps_summary_title")),
            )
            .child(div().text_xs().text_color(self.theme.muted()).child(
                self.tf(
                    "drawer.step_count",
                    &[("count", &total_steps.to_string())],
                ),
            ));

        let latest_turn_ix = turns.last().map(|t| t.turn_ix);
        let toggled = self.steps_drawer.turn_toggled.get(session_id);
        let mut root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(summary_bar);

        for turn in turns.into_iter().rev() {
            let default_open = Some(turn.turn_ix) == latest_turn_ix;
            let flipped =
                toggled.is_some_and(|set| set.contains(&turn.turn_ix));
            let expanded = default_open ^ flipped;
            root =
                root.child(self.render_step_turn_card(
                    session_id, turn, expanded, window, cx,
                ));
        }
        root.into_any_element()
    }

    fn render_step_turn_card(
        &self,
        session_id: &str,
        turn: StepTurnGroup,
        expanded: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let sid = session_id.to_owned();
        let turn_ix = turn.turn_ix;
        let turn_tag = self.tf(
            "drawer.step_turn_badge",
            &[("n", &turn.turn_number.to_string())],
        );
        let steps_count = self.tf(
            "drawer.step_count",
            &[("count", &turn.steps.len().to_string())],
        );
        let summary_label = if turn.user_prompt.is_empty() {
            format!("{turn_tag} | {steps_count}")
        } else {
            format!("{turn_tag} | {} | {steps_count}", turn.user_prompt)
        };

        let header = theme::interactive(
            ("drawer-step-turn", turn.turn_ix as u64),
            SharedString::from(summary_label),
            &self.theme,
        )
        .w_full()
        .px(self.theme.space(10.))
        .py(self.theme.space(8.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft().opacity(0.6)))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            div()
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(self.theme.radius_control())
                .bg(self.theme.soft())
                .font(theme::ui_font())
                .text_size(self.theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(self.theme.ink())
                .child(turn_tag),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(if turn.user_prompt.is_empty() {
                    self.theme.muted()
                } else {
                    self.theme.ink()
                })
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(if turn.user_prompt.is_empty() {
                    steps_count.clone()
                } else {
                    turn.user_prompt.clone()
                }),
        )
        .when(turn.running, |row| {
            row.child(crate::motion::live_dot(
                ("step-turn-live", turn.turn_ix as u64),
                self.theme.status_active(),
                policy,
            ))
        })
        .when(!turn.running && turn.has_error, |row| {
            row.child(
                theme::icons::circle_alert()
                    .flex_none()
                    .size(px(12.))
                    .text_color(self.theme.status_attention()),
            )
        })
        .when(turn.file_count > 0, |row| {
            row.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(format!(
                        "{} {}",
                        turn.file_count,
                        self.t("chat.deliverables")
                    ))),
            )
        })
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(self.theme.muted())
                .child(if turn.user_prompt.is_empty() {
                    String::new()
                } else {
                    steps_count
                }),
        )
        .child(div().flex_none().text_color(self.theme.muted()).child(
            crate::motion::rotating_chevron(
                ("step-turn-chevron", turn.turn_ix as u64),
                expanded,
                px(12.),
                policy,
            ),
        ))
        .on_click(cx.listener(move |drawer, _, _, cx| {
            drawer.toggle_step_turn(&sid, turn_ix, expanded, cx);
        }));

        let mut card = div()
            .w_full()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .child(header);

        // Always mount the lightweight `DrawerCollapsibleReveal` shell so GPUI
        // keeps each turn's spring and measured height state alive at `0.0`
        // across collapses (preserving smooth `0 -> 1` expand glide), while
        // keeping collapsed historical turns strictly O(1) by passing an empty
        // `div()` whenever `should_mount_step_turn_body` is false.
        let step_count = turn.steps.len();
        let reveal_content = if self
            .should_mount_step_turn_body(session_id, turn_ix, expanded, policy)
        {
            let mut body_items = div()
                .w_full()
                .px(self.theme.space(8.))
                .pb(self.theme.space(8.))
                .pt(self.theme.space(6.))
                .flex()
                .flex_col()
                .gap(self.theme.space(6.));
            if turn.steps.is_empty() && turn.running {
                body_items = body_items.child(
                    div()
                        .px(self.theme.space(8.))
                        .py(self.theme.space(6.))
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("chat.status_running"),
                        )),
                );
            } else {
                for step in turn.steps {
                    body_items = body_items
                        .child(self.render_step_item(step, window, cx));
                }
            }

            // Top divider lives inside `content` so collapsed height stays `0px`.
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(theme::h_divider())
                .child(body_items)
                .into_any_element()
        } else {
            div().into_any_element()
        };

        let estimated_h = ((step_count.max(1) as f32) * 44.0).min(280.0);
        let turn_key = format!("step-turn-{session_id}-{turn_ix}");
        card = card.child(
            div()
                .w_full()
                .debug_selector({
                    let id = format!("step-turn-reveal-{turn_ix}");
                    move || id
                })
                .child(DrawerCollapsibleReveal {
                    state_key: SharedString::from(format!("{turn_key}-h"))
                        .into(),
                    reveal_id: SharedString::from(format!("{turn_key}-body"))
                        .into(),
                    expanded,
                    estimated_height: estimated_h,
                    policy,
                    content: reveal_content,
                }),
        );

        card.into_any_element()
    }

    pub(super) fn render_verification_step(
        &self,
        item_id: &str,
        verification: VerificationStepCard,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let VerificationStepCard {
            report_id,
            artifact_path,
            ok,
            override_used,
            issues,
        } = verification;
        let name = crate::ports::basename(&artifact_path);
        let (icon, color, badge) = if ok {
            (
                theme::icons::check().size(px(13.)),
                self.theme.status_verified(),
                self.t("verify.card.passed"),
            )
        } else if override_used {
            (
                theme::icons::circle_alert().size(px(13.)),
                self.theme.status_attention(),
                self.t("verify.override.badge"),
            )
        } else {
            (
                theme::icons::circle_alert().size(px(13.)),
                self.theme.danger(),
                self.t("verify.card.failed"),
            )
        };
        let title = format!("{badge} | {name}");
        let issues_text = issues
            .iter()
            .map(|issue| {
                format!(
                    "- {} | {}",
                    self.t(flowy_agent::verify_ui_key(&issue.code)),
                    crate::ports::redact_trace_text(&issue.field)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let failed_unsettled = !ok && !override_used;
        let locate_id = report_id;
        let locate_path = artifact_path.clone();
        let fix_summary = format!("{badge}: {name}");
        let open_path = artifact_path.clone();

        let mut card = div()
            .id(SharedString::from(format!("step-{item_id}")))
            .w_full()
            .p(self.theme.space(8.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(if failed_unsettled {
                self.theme.danger().opacity(0.45)
            } else {
                self.theme.hairline()
            })
            .bg(if failed_unsettled {
                self.theme.danger().opacity(0.06)
            } else {
                self.theme.soft().opacity(0.45)
            })
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(6.))
                    .child(icon.flex_none().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(crate::selectable::label(title)),
                    ),
            );
        if !issues_text.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(bounded_redacted_text(
                        &issues_text,
                        STEP_DETAIL_MAX_CHARS,
                    )),
            );
        }
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(self.theme.space(6.));
        if failed_unsettled {
            let fix_path = Some(artifact_path);
            actions = actions
                .child(
                    theme::Button::new(
                        SharedString::from(format!(
                            "step-verify-fix-{item_id}"
                        )),
                        self.t("drawer.fix_in_chat"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .on_click(cx.listener(
                        move |_drawer, _, _, cx| {
                            cx.emit(
                                crate::drawer::DrawerEvent::RequestFixInChat {
                                    summary: fix_summary.clone(),
                                    path: fix_path.clone(),
                                },
                            );
                        },
                    )),
                )
                .child(
                    theme::Button::new(
                        SharedString::from(format!(
                            "step-verify-locate-{item_id}"
                        )),
                        self.t("drawer.locate_card"),
                    )
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .on_click(cx.listener(
                        move |drawer, _, window, cx| {
                            drawer.locate_verification_card(
                                &locate_id,
                                &locate_path,
                                Some(window),
                                cx,
                            );
                        },
                    )),
                );
        } else if !open_path.trim().is_empty() {
            actions = actions.child(
                theme::Button::new(
                    SharedString::from(format!("step-verify-open-{item_id}")),
                    self.t("library.preview"),
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .on_click(cx.listener(
                    move |drawer, _, _, cx| {
                        drawer.open_step_file_in_deliverables(&open_path, cx);
                    },
                )),
            );
        }
        card.child(actions).into_any_element()
    }
}
