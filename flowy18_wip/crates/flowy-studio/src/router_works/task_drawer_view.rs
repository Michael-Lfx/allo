//! Pure `RenderOnce` floating A2 task drawer view.
//!
//! Renders without a full-screen scrim and never opens on hover. Clicking any
//! task row emits [`TaskDrawerAction::OpenWorkInMainStage`] directly using the
//! cloned `work_id` / `root_session_id` captured for that row (never a row
//! index), and expanded "All tasks" mode mounts only the bounded slice returned
//! by [`TaskDrawerProjection::window`].

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use flowy_agent::ChildWorkState;
use flowy_i18n::I18n;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, FontWeight, IntoElement, SharedString, Window, div,
    prelude::*, px,
};

use super::task_drawer::{
    TaskDrawerAction, TaskDrawerActionHandler, TaskDrawerGroup,
    TaskDrawerLabels, TaskDrawerProjection, TaskDrawerRow, TaskDrawerWindow,
    stable_work_id_hash, task_drawer_clamped_width,
};
use crate::drawer::shell_view::effective_motion_policy;

const DEFAULT_MAX_LIST_HEIGHT_PX: f32 = 420.0;
const MIN_LIST_HEIGHT_PX: f32 = 180.0;
const MAX_LIST_HEIGHT_PX: f32 = 560.0;

/// Floating A2 task drawer shell (`304px` preferred width, clamped to viewport).
#[derive(IntoElement)]
pub struct TaskDrawerView {
    pub projection: TaskDrawerProjection,
    pub show_all: bool,
    pub page_limit: usize,
    pub has_active_work: bool,
    pub viewport_width_px: f32,
    pub max_height_px: f32,
    pub labels: TaskDrawerLabels,
    pub i18n: I18n,
    /// Root sessions whose effective mode is full access.
    pub full_access_roots: HashSet<String>,
    pub on_action: TaskDrawerActionHandler,
}

impl fmt::Debug for TaskDrawerView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskDrawerView")
            .field("visible_limit", &self.projection.visible_limit)
            .field("counts", &self.projection.counts)
            .field("show_all", &self.show_all)
            .field("page_limit", &self.page_limit)
            .field("has_active_work", &self.has_active_work)
            .field("viewport_width_px", &self.viewport_width_px)
            .field("max_height_px", &self.max_height_px)
            .finish_non_exhaustive()
    }
}

impl RenderOnce for TaskDrawerView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let policy = effective_motion_policy(theme.motion_policy(), cx);
        let width = task_drawer_clamped_width(self.viewport_width_px);
        let max_list_h =
            if self.max_height_px.is_finite() && self.max_height_px > 0.0 {
                self.max_height_px
                    .clamp(MIN_LIST_HEIGHT_PX, MAX_LIST_HEIGHT_PX)
            } else {
                DEFAULT_MAX_LIST_HEIGHT_PX
            };
        let window_slice =
            self.projection.window(self.show_all, self.page_limit);
        let list_pad = theme.space(6.);
        let list_gap = px(2.);
        let full_access_label = self.i18n.t("chat.full_access");
        let list_body = render_list_body(
            window_slice,
            self.show_all,
            &self.labels,
            &self.i18n,
            &self.full_access_roots,
            full_access_label.as_str(),
            policy,
            theme,
            &self.on_action,
        );
        let show_footer =
            self.show_all || self.projection.counts.total_count > 0;

        div()
            .id("task-drawer-popover")
            .debug_selector(|| "task-drawer-popover".to_owned())
            .occlude()
            .w(px(width))
            .max_w_full()
            .bg(theme.card())
            .border_1()
            .border_color(theme.modal_border())
            .rounded(theme.modal_radius())
            .shadow_md()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(render_header(
                self.show_all,
                &self.labels,
                theme,
                &self.on_action,
            ))
            .child(theme::h_divider())
            .when(self.has_active_work, |shell| {
                shell
                    .child(render_back_to_main(
                        &self.labels,
                        theme,
                        &self.on_action,
                    ))
                    .child(theme::h_divider())
            })
            .child(
                theme::scroll_area("task-drawer-scroll", &theme)
                    .a11y_label(self.labels.scroll_a11y.clone())
                    .debug_selector(|| "task-drawer-scroll".to_owned())
                    .contain_scroll()
                    .w_full()
                    .max_h_viewport(px(max_list_h))
                    .scrollbar_inset(px(6.))
                    .viewport_style(move |style| {
                        style.p(list_pad).flex().flex_col().gap(list_gap)
                    })
                    .child(list_body),
            )
            .when(show_footer, |shell| {
                shell.child(theme::h_divider()).child(render_footer(
                    self.show_all,
                    self.projection.counts.total_count,
                    self.projection.counts.overflow_active,
                    &self.labels,
                    theme,
                    &self.on_action,
                ))
            })
    }
}

fn render_header(
    show_all: bool,
    labels: &TaskDrawerLabels,
    theme: theme::ResolvedTheme,
    on_action: &TaskDrawerActionHandler,
) -> AnyElement {
    let heading = if show_all {
        labels.all_title.clone()
    } else {
        labels.title.clone()
    };
    let on_close = Rc::clone(on_action);
    div()
        .w_full()
        .px(theme.space(12.))
        .py(theme.space(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font(theme::ui_font())
                .text_size(theme.helper_size())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.ink())
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(heading),
        )
        .child(
            theme::IconButton::new(
                "task-drawer-close",
                labels.close_a11y.clone(),
                theme::icons::x().size(px(14.)),
            )
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .on_click(move |_, window, cx| {
                on_close(TaskDrawerAction::Close, window, cx);
            }),
        )
        .into_any_element()
}

fn render_back_to_main(
    labels: &TaskDrawerLabels,
    theme: theme::ResolvedTheme,
    on_action: &TaskDrawerActionHandler,
) -> AnyElement {
    let label = labels.back_to_main.clone();
    let on_back = Rc::clone(on_action);
    div()
        .w_full()
        .p(theme.space(4.))
        .child(
            theme::interactive("task-drawer-back-main", label.clone(), &theme)
                .debug_selector(|| "task-drawer-back-main".to_owned())
                .w_full()
                .min_w_0()
                .px(theme.space(8.))
                .py(px(6.))
                .rounded(theme.radius_control())
                .cursor_pointer()
                .hover(move |style| style.bg(theme.dock_hover()))
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(
                    theme::icons::chevron_left()
                        .flex_none()
                        .size(px(14.))
                        .text_color(theme.muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(label),
                )
                .on_click(move |_, window, cx| {
                    on_back(TaskDrawerAction::ReturnToMainChat, window, cx);
                }),
        )
        .into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "drawer list chrome is passed explicitly so the projection stays pure"
)]
fn render_list_body(
    window_slice: TaskDrawerWindow<'_>,
    show_all: bool,
    labels: &TaskDrawerLabels,
    i18n: &I18n,
    full_access_roots: &HashSet<String>,
    full_access_label: &str,
    policy: theme::MotionPolicy,
    theme: theme::ResolvedTheme,
    on_action: &TaskDrawerActionHandler,
) -> AnyElement {
    if window_slice.rows.is_empty() {
        return div()
            .id("task-drawer-empty")
            .debug_selector(|| "task-drawer-empty".to_owned())
            .w_full()
            .px(theme.space(12.))
            .py(theme.space(24.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme.helper_size())
            .text_color(theme.muted())
            .child(labels.empty.clone())
            .into_any_element();
    }

    let mut title_counts: HashMap<&str, usize> =
        HashMap::with_capacity(window_slice.rows.len());
    for row in window_slice.rows {
        *title_counts.entry(row.title.as_str()).or_insert(0) += 1;
    }

    let mut col = div().w_full().flex().flex_col().gap(px(2.));
    let mut rendered_any_group = false;

    for group in TaskDrawerGroup::ALL {
        let mut group_rows = window_slice
            .rows
            .iter()
            .filter(|row| row.group == group)
            .peekable();
        if group_rows.peek().is_none() {
            continue;
        }
        col = col.child(
            div()
                .w_full()
                .px(theme.space(8.))
                .pt(if rendered_any_group {
                    theme.space(8.)
                } else {
                    px(2.)
                })
                .pb(px(2.))
                .font(theme::ui_font())
                .text_size(theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted())
                .child(labels.group_label(group).to_owned()),
        );
        rendered_any_group = true;
        for row in group_rows {
            let duplicate =
                title_counts.get(row.title.as_str()).copied().unwrap_or(1) > 1;
            let full_access =
                full_access_roots.contains(row.root_session_id.as_str());
            col = col.child(render_row(
                row,
                duplicate,
                full_access,
                full_access_label,
                labels,
                i18n,
                policy,
                theme,
                on_action,
            ));
        }
    }

    if show_all && window_slice.has_more {
        let more_label = labels.format_load_more(window_slice.remaining);
        let on_more = Rc::clone(on_action);
        col = col.child(
            div().w_full().pt(theme.space(4.)).child(
                theme::Button::new("task-drawer-load-more", more_label)
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .full_width()
                    .on_click(move |_, window, cx| {
                        on_more(TaskDrawerAction::LoadMore, window, cx);
                    }),
            ),
        );
    }

    col.into_any_element()
}

fn disambiguated_row_title(
    title: &str,
    work_id: &str,
    duplicate_title: bool,
) -> String {
    if duplicate_title {
        let short_id = flowy_studio_ports::short_id(work_id);
        format!("{title} ({short_id})")
    } else {
        title.to_owned()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "row chrome is passed explicitly so each task row stays a pure element"
)]
fn render_row(
    row: &TaskDrawerRow,
    duplicate_title: bool,
    full_access: bool,
    full_access_label: &str,
    labels: &TaskDrawerLabels,
    i18n: &I18n,
    policy: theme::MotionPolicy,
    theme: theme::ResolvedTheme,
    on_action: &TaskDrawerActionHandler,
) -> AnyElement {
    let row_id = SharedString::from(format!(
        "task-drawer-row-{:016x}",
        stable_work_id_hash(&row.work_id)
    ));
    let state_text = if row.state == ChildWorkState::Verifying {
        labels.state_verifying.clone()
    } else {
        i18n.t(row.badge_key)
    };
    let disambiguated_title =
        disambiguated_row_title(&row.title, &row.work_id, duplicate_title);
    let a11y_label = if full_access {
        format!(
            "{disambiguated_title} \u{00b7} {full_access_label} \u{00b7} {state_text}"
        )
    } else {
        format!("{disambiguated_title} \u{00b7} {state_text}")
    };
    let trailing = render_row_trailing(row.state, state_text, labels, theme);
    let selected = row.is_selected;
    let root_session_id = row.root_session_id.clone();
    let work_id = row.work_id.clone();
    let title_for_action = row.title.clone();
    let on_open = Rc::clone(on_action);

    theme::interactive(row_id, a11y_label, &theme)
        .w_full()
        .min_w_0()
        .px(theme.space(8.))
        .py(px(7.))
        .rounded(theme.radius_control())
        .cursor_pointer()
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.card().opacity(0.)
        })
        .hover(move |style| {
            style.bg(if selected {
                theme.dock_selected()
            } else {
                theme.dock_hover()
            })
        })
        .flex()
        .items_center()
        .gap(theme.space(8.))
        .child(render_row_marker(row, policy, theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font(theme::ui_font())
                                .text_size(theme.helper_size())
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(disambiguated_title),
                        )
                        .when(full_access, |title_row| {
                            title_row.child(
                                crate::permission_marker::full_access_chip(
                                    SharedString::from(format!(
                                        "task-drawer-full-access-{:016x}",
                                        stable_work_id_hash(&row.work_id)
                                    )),
                                    full_access_label.to_owned(),
                                    &theme,
                                ),
                            )
                        }),
                )
                .when_some(row.subtitle.clone(), |text_col, sub| {
                    text_col.child(
                        div()
                            .font(theme::ui_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(sub),
                    )
                }),
        )
        .child(trailing)
        .on_click(move |_, window, cx| {
            on_open(
                TaskDrawerAction::OpenWorkInMainStage {
                    root_session_id: root_session_id.clone(),
                    work_id: work_id.clone(),
                    title: title_for_action.clone(),
                },
                window,
                cx,
            );
        })
        .into_any_element()
}

fn render_row_marker(
    row: &TaskDrawerRow,
    policy: theme::MotionPolicy,
    theme: theme::ResolvedTheme,
) -> AnyElement {
    if row.is_spinning {
        return div()
            .flex_none()
            .size(px(20.))
            .rounded_full()
            .bg(theme.status_active_bg())
            .flex()
            .items_center()
            .justify_center()
            .child(
                theme::icons::loader_circle()
                    .size(px(12.))
                    .text_color(theme.status_active())
                    .spinning(policy),
            )
            .into_any_element();
    }
    let (bg, icon) = match row.state {
        ChildWorkState::AwaitingApproval => (
            theme.status_attention_bg(),
            theme::icons::circle_help()
                .size(px(12.))
                .text_color(theme.status_attention()),
        ),
        ChildWorkState::NeedsVerification => (
            theme.status_attention_bg(),
            theme::icons::circle_alert()
                .size(px(12.))
                .text_color(theme.status_attention()),
        ),
        ChildWorkState::Failed | ChildWorkState::Partial => (
            theme.danger_bg(),
            theme::icons::circle_alert()
                .size(px(12.))
                .text_color(theme.danger()),
        ),
        ChildWorkState::Retrying
        | ChildWorkState::Stopping
        | ChildWorkState::Queued => (
            theme.soft(),
            theme::icons::clock()
                .size(px(12.))
                .text_color(theme.muted()),
        ),
        ChildWorkState::Delivered | ChildWorkState::Completed => {
            if row.badge_key == "verify.card.passed" {
                (
                    theme.status_verified_bg(),
                    theme::icons::check()
                        .size(px(12.))
                        .text_color(theme.status_verified()),
                )
            } else {
                (
                    theme.soft(),
                    theme::icons::check()
                        .size(px(12.))
                        .text_color(theme.muted()),
                )
            }
        }
        ChildWorkState::Stopped
        | ChildWorkState::Idle
        | ChildWorkState::Running
        | ChildWorkState::Verifying => (
            theme.soft(),
            theme::icons::square()
                .size(px(10.))
                .text_color(theme.muted()),
        ),
    };
    div()
        .flex_none()
        .size(px(20.))
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(icon)
        .into_any_element()
}

fn render_row_trailing(
    state: ChildWorkState,
    state_text: String,
    labels: &TaskDrawerLabels,
    theme: theme::ResolvedTheme,
) -> AnyElement {
    match state {
        ChildWorkState::AwaitingApproval => {
            theme::StatusPill::new(labels.action_confirm.clone())
                .warning()
                .compact()
                .into_any_element()
        }
        ChildWorkState::NeedsVerification => theme::StatusPill::new(state_text)
            .warning()
            .compact()
            .into_any_element(),
        ChildWorkState::Failed | ChildWorkState::Partial => {
            theme::StatusPill::new(state_text)
                .danger()
                .compact()
                .into_any_element()
        }
        ChildWorkState::Running
        | ChildWorkState::Verifying
        | ChildWorkState::Retrying
        | ChildWorkState::Stopping
        | ChildWorkState::Queued
        | ChildWorkState::Delivered
        | ChildWorkState::Completed
        | ChildWorkState::Stopped
        | ChildWorkState::Idle => div()
            .flex_none()
            .font(theme::ui_font())
            .text_size(theme.caption_size())
            .text_color(theme.muted())
            .whitespace_nowrap()
            .child(state_text)
            .into_any_element(),
    }
}

fn render_footer(
    show_all: bool,
    total_count: usize,
    overflow_active: usize,
    labels: &TaskDrawerLabels,
    theme: theme::ResolvedTheme,
    on_action: &TaskDrawerActionHandler,
) -> AnyElement {
    let label = if show_all {
        labels.back_to_recent.clone()
    } else {
        labels.format_all_tasks(total_count)
    };
    let overflow_text = (!show_all && overflow_active > 0)
        .then(|| labels.format_overflow_active(overflow_active));
    let on_toggle = Rc::clone(on_action);

    div()
        .w_full()
        .p(theme.space(4.))
        .child(
            theme::interactive("task-drawer-toggle-all", label.clone(), &theme)
                .debug_selector(|| "task-drawer-toggle-all".to_owned())
                .w_full()
                .min_w_0()
                .px(theme.space(8.))
                .py(px(6.))
                .rounded(theme.radius_control())
                .cursor_pointer()
                .hover(move |style| style.bg(theme.dock_hover()))
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(label),
                )
                .when_some(overflow_text, |row, text| {
                    row.child(
                        div()
                            .flex_none()
                            .font(theme::ui_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.status_attention())
                            .whitespace_nowrap()
                            .child(text),
                    )
                })
                .child(
                    if show_all {
                        theme::icons::chevron_left()
                    } else {
                        theme::icons::chevron_right()
                    }
                    .flex_none()
                    .size(px(14.))
                    .text_color(theme.muted()),
                )
                .on_click(move |_, window, cx| {
                    on_toggle(TaskDrawerAction::ToggleShowAll, window, cx);
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::disambiguated_row_title;

    #[test]
    fn r9_duplicate_titles_use_suffix_short_id_avoiding_prefix_collision() {
        let first = disambiguated_row_title(
            "Quarterly Report",
            "w-1760000000123000001",
            true,
        );
        let second = disambiguated_row_title(
            "Quarterly Report",
            "w-1760000000123000002",
            true,
        );
        assert_ne!(
            first, second,
            "same-prefix timestamp work_ids must remain distinct"
        );
        assert_eq!(first, "Quarterly Report (23000001)");
        assert_eq!(second, "Quarterly Report (23000002)");
        assert_eq!(
            disambiguated_row_title(
                "Quarterly Report",
                "w-1760000000123000001",
                false
            ),
            "Quarterly Report"
        );
        assert_eq!(
            disambiguated_row_title("报表", "任务-甲乙", true),
            "报表 (任务-甲乙)"
        );
    }
}
