//! Failed verification recovery banner and delegated child works section for
//! the Workbench Hub tab.

use flowy_agent::ChildWorkSummary;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use crate::drawer::InspectedWork;
use crate::drawer::shell_view::{
    DrawerCollapsibleReveal, effective_motion_policy,
};
use crate::drawer::workbench::WorkbenchDrawer;
use crate::feed::FailedVerificationItem;

const HUB_VISIBLE_WORKS: usize = 3;

impl WorkbenchDrawer {
    pub(super) fn failed_verifications_banner(
        &self,
        failures: &[FailedVerificationItem],
        active_session: Option<&str>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut banner = div()
            .id("deliverables-failed-banner")
            .w_full()
            .p(self.theme.space(10.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.danger().opacity(0.45))
            .bg(self.theme.danger().opacity(0.08))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::circle_alert()
                            .flex_none()
                            .size(px(14.))
                            .text_color(self.theme.danger()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.danger())
                            .child(crate::selectable::label(
                                self.t("drawer.section_needs_fix"),
                            )),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.t("drawer.needs_fix_hint"),
                    )),
            );

        for (index, item) in failures.iter().enumerate() {
            let name = crate::ports::basename(&item.artifact_path);
            let fix_summary = item.summary.clone();
            let fix_path = item.artifact_path.clone();
            let locate_report_id = item.report_id.clone();
            let locate_path = item.artifact_path.clone();
            let trace_sid = active_session.map(str::to_owned);
            let trace_report_id = item.report_id.clone();
            let copy_key = format!("hub-fail-{index}");
            let copy_payload = crate::ports::redact_diagnostic_payload(
                &format!("{name}: {}", item.summary),
            );
            let is_copied = self
                .diagnostics_drawer
                .copied_key
                .as_ref()
                .is_some_and(|(k, _)| k == &copy_key);

            banner = banner.child(
                div()
                    .id(("deliverables-failed-item", index as u64))
                    .w_full()
                    .p(self.theme.space(8.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(6.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(crate::selectable::text(
                                ("drawer-fail-name", index),
                                name,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                ("drawer-fail-summary", index),
                                item.summary.clone(),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(6.))
                            .child(
                                theme::Button::new(
                                    SharedString::from(format!(
                                        "deliverables-fail-fix-{index}"
                                    )),
                                    self.t("drawer.fix_in_chat"),
                                )
                                .variant(theme::ControlVariant::Primary)
                                .size(theme::ControlSize::Small)
                                .on_click(cx.listener(
                                    move |_drawer, _, _, cx| {
                                        cx.emit(
                                            crate::drawer::DrawerEvent::RequestFixInChat {
                                                summary: fix_summary.clone(),
                                                path: Some(fix_path.clone()),
                                            },
                                        );
                                    },
                                )),
                            )
                            .child(
                                theme::Button::new(
                                    SharedString::from(format!(
                                        "deliverables-fail-locate-{index}"
                                    )),
                                    self.t("drawer.locate_card"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .on_click(cx.listener(
                                    move |drawer, _, window, cx| {
                                        drawer.locate_verification_card(
                                            &locate_report_id,
                                            &locate_path,
                                            Some(window),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                theme::Button::new(
                                    SharedString::from(format!(
                                        "deliverables-fail-copy-{index}"
                                    )),
                                    if is_copied {
                                        self.t("chat.copied")
                                    } else {
                                        self.t("drawer.copy")
                                    },
                                )
                                .variant(theme::ControlVariant::Ghost)
                                .size(theme::ControlSize::Small)
                                .icon(if is_copied {
                                    theme::icons::check().size(px(12.))
                                } else {
                                    theme::icons::copy().size(px(12.))
                                })
                                .on_click(cx.listener(
                                    move |drawer, _, _, cx| {
                                        drawer.copy_diagnostics_text(
                                            copy_key.clone(),
                                            copy_payload.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when_some(trace_sid, |row, sid| {
                                row.child(
                                    theme::Button::new(
                                        SharedString::from(format!(
                                            "deliverables-fail-trace-{index}"
                                        )),
                                        self.t("drawer.quick_trace"),
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .on_click(cx.listener(
                                        move |_drawer, _, _, cx| {
                                            cx.emit(crate::drawer::DrawerEvent::Inspect(
                                                crate::ports::InspectRequest::Diagnostics {
                                                    session_id: Some(sid.clone()),
                                                    sub_view: crate::ports::DiagnosticsSubView::Calls,
                                                    filter: Some(
                                                        crate::ports::TraceFilter::WarnAndError,
                                                    ),
                                                    focus: Some(
                                                        crate::ports::InspectFocus::VerificationReport(
                                                            trace_report_id.clone(),
                                                        ),
                                                    ),
                                                },
                                            ));
                                        },
                                    )),
                                )
                            }),
                    ),
            );
        }

        banner.into_any_element()
    }

    pub(super) fn hub_works_section(
        &self,
        works: &[ChildWorkSummary],
        searching: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);

        let mut section = div()
            .id("drawer-hub-works")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(theme::h_divider())
            .child(
                div()
                    .w_full()
                    .pt(self.theme.space(6.))
                    .pb(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("drawer.section_works"),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(works.len().to_string()),
                    ),
            );

        let split_at = if searching {
            works.len()
        } else {
            works.len().min(HUB_VISIBLE_WORKS)
        };

        for (index, work) in works[..split_at].iter().enumerate() {
            section = section.child(self.render_hub_work_row(index, work, cx));
        }

        if split_at < works.len() {
            let overflow = &works[split_at..];
            let mut overflow_col = div().w_full().flex().flex_col().gap(px(2.));
            for (offset, work) in overflow.iter().enumerate() {
                overflow_col = overflow_col.child(self.render_hub_work_row(
                    split_at + offset,
                    work,
                    cx,
                ));
            }
            let estimated_h = ((overflow.len() as f32) * 44.0).min(200.0);
            section = section.child(DrawerCollapsibleReveal {
                state_key: "drawer-hub-works-overflow-h".into(),
                reveal_id: "drawer-hub-works-overflow".into(),
                expanded: self.drawer_works_expanded,
                estimated_height: estimated_h,
                policy,
                content: overflow_col.into_any_element(),
            });

            let toggle_label = if self.drawer_works_expanded {
                self.t("drawer.collapse")
            } else {
                self.tf(
                    "drawer.view_all",
                    &[("count", &works.len().to_string())],
                )
            };
            section = section.child(
                theme::interactive(
                    "drawer-hub-works-toggle",
                    toggle_label.clone(),
                    &self.theme,
                )
                .w_full()
                .px(self.theme.space(8.))
                .py(px(5.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(crate::motion::rotating_chevron(
                    "drawer-hub-works-chevron",
                    self.drawer_works_expanded,
                    px(12.),
                    policy,
                ))
                .child(toggle_label)
                .on_click(cx.listener(|drawer, _, _, cx| {
                    drawer.toggle_drawer_works_expanded(cx);
                })),
            );
        }

        section.into_any_element()
    }

    fn render_hub_work_row(
        &self,
        index: usize,
        work: &ChildWorkSummary,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let title =
            self.clean_public_task_title(&work.title, "chat.bg_task_running");
        let badge_key = crate::router_works::work_row_badge_key(work);
        let state_label = self.t(badge_key);
        let heartbeat = work.heartbeat.as_ref().and_then(|hb| {
            crate::pending_card::format_heartbeat_line_localized(hb, &|key| {
                self.t(key)
            })
        });
        let is_running = work.state == flowy_agent::ChildWorkState::Running;
        let pill_tone = if badge_key == "verify.card.passed" {
            theme::PillTone::Success
        } else {
            match work.state {
                flowy_agent::ChildWorkState::AwaitingApproval
                | flowy_agent::ChildWorkState::NeedsVerification
                | flowy_agent::ChildWorkState::Retrying => {
                    theme::PillTone::Warning
                }
                flowy_agent::ChildWorkState::Failed
                | flowy_agent::ChildWorkState::Partial => {
                    theme::PillTone::Danger
                }
                flowy_agent::ChildWorkState::Stopped
                | flowy_agent::ChildWorkState::Queued
                | flowy_agent::ChildWorkState::Stopping => {
                    theme::PillTone::Neutral
                }
                flowy_agent::ChildWorkState::Running
                | flowy_agent::ChildWorkState::Verifying
                | flowy_agent::ChildWorkState::Delivered
                | flowy_agent::ChildWorkState::Completed
                | flowy_agent::ChildWorkState::Idle => theme::PillTone::Active,
            }
        };
        let pill_dot = is_running.then(|| {
            crate::motion::live_dot(
                ("hub-work-live", index as u64),
                self.theme.status_active(),
                policy,
            )
        });
        let wid = work.work_id.clone();
        let inspect_title = title.clone();

        theme::interactive(
            ("drawer-hub-work", index as u64),
            SharedString::from(format!("{title} | {state_label}")),
            &self.theme,
        )
        .w_full()
        .min_w_0()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            theme::icons::workflow()
                .flex_none()
                .size(px(14.))
                .text_color(self.theme.muted()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(title),
                )
                .when_some(heartbeat, |col, hb| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(hb),
                    )
                }),
        )
        .child(
            theme::StatusPill::new(state_label)
                .tone(pill_tone)
                .when_some(pill_dot, theme::StatusPill::leading),
        )
        .on_click(cx.listener(move |drawer, _, _, cx| {
            drawer.open_work_inspector(
                InspectedWork::Session {
                    id: wid.clone(),
                    title: inspect_title.clone(),
                },
                cx,
            );
        }))
        .into_any_element()
    }
}
