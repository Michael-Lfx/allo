//! Failed verification recovery banner for the Workbench Hub tab.
//!
//! The duplicate right-side delegated child-works list (`hub_works_section`)
//! was retired in A2 in favor of the floating task drawer; every actionable
//! control (stop/retry/missing-items/approval/undo/diagnostics) remains hosted
//! by the Work main stage, Work Inspector, deliverables rows, and diagnostics
//! tab.

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use crate::drawer::workbench::WorkbenchDrawer;
use crate::feed::FailedVerificationItem;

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
}
