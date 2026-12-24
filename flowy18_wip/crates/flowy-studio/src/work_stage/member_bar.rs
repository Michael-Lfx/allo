//! Swarm member switcher bar shown strictly when viewing a child Work or
//! read-only queued receipt on the main stage (never mounted on Router).

use std::sync::Arc;

use flowy_agent::{ChildWorkState, ChildWorkSummary};
use flowy_i18n::I18n;
use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{
    App, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
};

use super::{ActiveWorkView, WorkStageAction, WorkStageActionHandler};

/// Pure declarative Swarm member switcher bar.
#[derive(IntoElement)]
pub struct WorkMemberBarView {
    pub active_view: ActiveWorkView,
    pub root_session_id: String,
    pub sibling_works: Vec<ChildWorkSummary>,
    pub include_siblings: bool,
    pub i18n: I18n,
    pub on_action: WorkStageActionHandler,
}

impl RenderOnce for WorkMemberBarView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let active_work_id = self.active_view.work_id().map(str::to_owned);
        let back_label = self.i18n.t("work_stage.back_to_router");
        let on_back = Arc::clone(&self.on_action);

        let router_pill = theme::interactive(
            "work-member-router",
            back_label.clone(),
            &theme,
        )
        .debug_selector(|| "work-member-router".to_owned())
        .flex_none()
        .h(px(28.))
        .px(theme.space(10.))
        .rounded(theme.radius_pill())
        .border_1()
        .border_color(theme.control_border())
        .bg(theme.card())
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .hover(move |s| {
            s.bg(theme.hover_bg())
                .border_color(theme.control_border_hover())
        })
        .child(
            theme::icons::chevron_left()
                .size(px(12.))
                .text_color(theme.muted()),
        )
        .child(
            div()
                .text_size(theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .whitespace_nowrap()
                .child(back_label),
        )
        .on_click(move |_, window, cx| {
            on_back(WorkStageAction::ReturnToRouter, window, cx);
        });

        let mut pills = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(router_pill);

        if !self.include_siblings
            && let ActiveWorkView::WorkSession { work_id, title, .. } =
                &self.active_view
        {
            let clean_title = crate::router_works::clean_public_task_title(
                &self.i18n,
                title,
                "chat.bg_task_fallback",
            );
            let selector = format!("work-member-{work_id}");
            pills = pills.child(
                div()
                    .id("work-member-active-title")
                    .debug_selector(move || selector)
                    .h(px(28.))
                    .px(theme.space(10.))
                    .rounded(theme.radius_pill())
                    .border_1()
                    .border_color(theme.ink().opacity(0.35))
                    .bg(theme.soft())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .max_w(px(280.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(clean_title),
                    ),
            );
        }

        for (ix, work) in self.sibling_works.iter().enumerate() {
            // Strictly belong to the same root_session_id (never cross-root).
            if work.root_session_id != self.root_session_id {
                continue;
            }
            let selected =
                active_work_id.as_deref() == Some(work.work_id.as_str());
            let clean_title = crate::router_works::clean_public_task_title(
                &self.i18n,
                &work.title,
                "chat.bg_task_fallback",
            );
            let badge_key = crate::router_works::work_row_badge_key(work);
            let badge_text = self.i18n.t(badge_key);
            let dot_color = match work.state {
                ChildWorkState::Running | ChildWorkState::Verifying => {
                    theme.status_active()
                }
                ChildWorkState::AwaitingApproval
                | ChildWorkState::NeedsVerification
                | ChildWorkState::Retrying => theme.status_attention(),
                ChildWorkState::Failed | ChildWorkState::Partial => {
                    theme.danger()
                }
                ChildWorkState::Completed | ChildWorkState::Delivered => {
                    theme.status_verified()
                }
                ChildWorkState::Queued
                | ChildWorkState::Stopped
                | ChildWorkState::Stopping
                | ChildWorkState::Idle => theme.muted(),
            };
            let wid = work.work_id.clone();
            let root_id = work.root_session_id.clone();
            let select_title = clean_title.clone();
            let on_select = Arc::clone(&self.on_action);
            let selector = format!("work-member-{}", work.work_id);
            let pill_a11y = format!("{clean_title} · {badge_text}");

            pills = pills.child(
                theme::interactive(
                    ("work-member-pill", ix as u64),
                    SharedString::from(pill_a11y),
                    &theme,
                )
                .debug_selector(move || selector)
                .h(px(28.))
                .px(theme.space(10.))
                .rounded(theme.radius_pill())
                .border_1()
                .border_color(if selected {
                    theme.selected_ink().opacity(0.35)
                } else {
                    theme.hairline()
                })
                .bg(if selected {
                    theme.selected_bg()
                } else {
                    theme.canvas()
                })
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .when(!selected, |row| {
                    row.hover(move |s| s.bg(theme.hover_bg()))
                })
                .child(
                    div().size(px(6.)).flex_none().rounded_full().bg(dot_color),
                )
                .child(
                    div()
                        .max_w(px(160.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(theme.caption_size())
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if selected {
                            theme.selected_ink()
                        } else {
                            theme.muted()
                        })
                        .child(clean_title),
                )
                .child(
                    div()
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .whitespace_nowrap()
                        .child(badge_text),
                )
                .on_click(move |_, window, cx| {
                    on_select(
                        WorkStageAction::SelectWork {
                            root_session_id: root_id.clone(),
                            work_id: wid.clone(),
                            title: select_title.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            );
        }

        #[cfg(test)]
        if let ActiveWorkView::ReadOnlyReceipt { receipt, .. } =
            &self.active_view
        {
            let badge = self.i18n.t("work_stage.receipt_readonly_badge");
            let label = crate::router_works::clean_public_task_title(
                &self.i18n,
                &receipt.text,
                "chat.queued_message_fallback",
            );
            pills = pills.child(
                div()
                    .id("work-member-readonly-receipt")
                    .debug_selector(|| {
                        "work-member-readonly-receipt".to_owned()
                    })
                    .h(px(28.))
                    .px(theme.space(10.))
                    .rounded(theme.radius_pill())
                    .border_1()
                    .border_color(theme.status_attention().opacity(0.45))
                    .bg(theme.status_attention_bg())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .max_w(px(160.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(theme.caption_size())
                            .text_color(theme.status_attention())
                            .whitespace_nowrap()
                            .child(badge),
                    ),
            );
        }

        div()
            .id("work-member-bar")
            .debug_selector(|| "work-member-bar".to_owned())
            .role(gpui::Role::Navigation)
            .aria_label(self.i18n.t("work_stage.member_bar_a11y"))
            .w_full()
            .flex_none()
            .px(theme.space(24.))
            .py(theme.space(8.))
            .bg(theme.canvas())
            .border_b_1()
            .border_color(theme.hairline())
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(crate::STAGE_MAX_W))
                    .flex()
                    .items_center()
                    .child(pills),
            )
    }
}
