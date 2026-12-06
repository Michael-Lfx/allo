//! Chief Assistant entry card and primary/secondary dock navigation links.
//!
//! Renders purely from [`DockProps`] and dispatches navigation actions through
//! [`DockActionHandler`]; does not read host state directly.

use std::rc::Rc;

use flowy_studio::StudioSurface;
use flowy_ui as theme;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{Animation, AnimationExt, App, Window, div, prelude::*, px};

use super::{
    DockAction, DockActionHandler, DockIcon, DockProps, item_row,
    on_hover_flag, quiet_row, running_dot, truncated_label,
};
use crate::app::{Section, product_mark};

pub(super) fn render_chief_assistant_card(
    props: &DockProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let active_work = props.active_work;
    let selected = props.section == Section::Studio
        && props.studio_surface == StudioSurface::Chat;
    let hovered_state =
        window.use_keyed_state("dock-chief-hovered", cx, |_, _| false);
    let hovered = *hovered_state.read(cx);
    let scale = theme::motion::travel_scale(theme.motion_policy());
    let is_working = active_work > 0;
    let badge_core = div()
        .size(px(34.))
        .flex_shrink_0()
        .rounded(theme.radius_tile())
        .overflow_hidden()
        .shadow_sm()
        .flex()
        .items_center()
        .justify_center()
        .child(product_mark(34.));
    let badge = if is_working && scale > 0.0 {
        badge_core
            .with_animation(
                "dock-chief-pulse",
                Animation::new(theme::motion::PULSE)
                    .repeat()
                    .with_easing(theme::motion::pulsing_sine()),
                move |el, t| {
                    el.opacity(0.14_f32.mul_add(t, 0.86))
                        .relative()
                        .top(px(-1.5 * scale * t))
                },
            )
            .into_any_element()
    } else if hovered && scale > 0.0 {
        badge_core
            .relative()
            .top(px(-1.2 * scale))
            .into_any_element()
    } else {
        badge_core.into_any_element()
    };

    let title = props.i18n.t("dock.chief_assistant");
    let subtitle_text = props.chief_preview.clone().unwrap_or_else(|| {
        if is_working {
            let count = active_work.to_string();
            props
                .i18n
                .tf("dock.chief_working", &[("count", count.as_str())])
        } else {
            props.i18n.t("dock.chief_idle")
        }
    });
    let subtitle = h_flex()
        .gap(px(5.))
        .min_w_0()
        .when(is_working, |row| {
            row.child(running_dot("dock-chief-active-dot", theme))
        })
        .child(
            truncated_label()
                .text_size(theme.caption_size())
                .text_color(if is_working {
                    theme.status_active()
                } else {
                    theme.muted()
                })
                .child(subtitle_text),
        );

    let hover_bg = if selected {
        theme.card()
    } else {
        theme.dock_hover()
    };
    let border_color = if is_working {
        theme.status_active().opacity(0.55)
    } else if hovered || selected {
        theme.ink().opacity(0.18)
    } else {
        theme.hairline()
    };
    let active_tint = theme.status_active();
    let flow_bar = if is_working {
        let track = div()
            .w_full()
            .h(px(2.))
            .rounded_full()
            .overflow_hidden()
            .bg(active_tint.opacity(0.16));
        if scale > 0.0 {
            let runner = div()
                .h_full()
                .w(gpui::relative(0.42))
                .rounded_full()
                .bg(active_tint)
                .with_animation(
                    "dock-chief-flow",
                    Animation::new(theme::motion::RING_PULSE).repeat(),
                    move |el, t| {
                        // Smooth left-to-right sweep with soft edge fade.
                        let fade = (t * std::f32::consts::PI).sin().max(0.25);
                        el.relative()
                            .left(gpui::relative(t.mul_add(1.18, -0.30)))
                            .opacity(fade)
                    },
                );
            Some(track.child(runner))
        } else {
            Some(
                track.child(
                    div()
                        .h_full()
                        .w(gpui::relative(0.55))
                        .rounded_full()
                        .bg(active_tint),
                ),
            )
        }
    } else {
        None
    };

    let on_open = Rc::clone(&props.on_action);
    theme::interactive("dock-chief-assistant", title.clone(), &theme)
        .mx_2()
        .mb_3()
        .px(theme.space(8.))
        .py(px(9.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(border_color)
        .flex()
        .flex_col()
        .gap(px(6.))
        .bg(if is_working {
            theme.status_active_bg()
        } else if selected {
            theme.card()
        } else {
            theme.dock()
        })
        .when(selected || is_working || hovered, gpui::Styled::shadow_sm)
        .hover(move |card| card.bg(hover_bg))
        .on_hover(on_hover_flag(hovered_state))
        .on_click(move |_event, window, cx| {
            on_open(DockAction::OpenChiefAssistant, window, cx);
        })
        .child(
            h_flex().w_full().gap(theme.space(8.)).child(badge).child(
                v_flex()
                    .flex_fill()
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .gap(px(4.))
                            .child(
                                truncated_label()
                                    .font(theme::ui_font())
                                    .text_size(theme.body_size())
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(title),
                            )
                            .when(is_working, |row| {
                                row.child(
                                    theme::StatusPill::new(
                                        active_work.to_string(),
                                    )
                                    .colors(theme.card(), theme.status_active())
                                    .compact(),
                                )
                            })
                            .when(!is_working && hovered, |row| {
                                row.child(
                                    theme::icons::arrow_right()
                                        .size(px(13.))
                                        .text_color(theme.muted()),
                                )
                            }),
                    )
                    .child(subtitle),
            ),
        )
        .when_some(flow_bar, gpui::ParentElement::child)
}

pub(super) fn render_primary_nav(
    props: &DockProps<'_>,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let in_chat = props.section == Section::Studio
        && props.studio_surface == StudioSurface::Chat;
    let new_task_selected = props.section == Section::Studio && !in_chat;
    let board_selected = props.section == Section::Board
        && props.studio_surface == StudioSurface::Board;
    let skills_selected =
        matches!(props.section, Section::Skills | Section::MySkills);

    let on_board = Rc::clone(&props.on_action);
    let board_row = item_row(
        theme,
        "board",
        props.i18n.t("dock.board"),
        board_selected,
        DockIcon::Board,
    )
    .when(props.board_blockers > 0, |row| {
        row.child(div().flex_1().min_w_0()).child(
            theme::StatusPill::new(props.board_blockers.to_string())
                .warning()
                .compact()
                .rounded(px(5.)),
        )
    })
    .when(props.board_blockers == 0 && props.board_active > 0, |row| {
        row.child(div().flex_1().min_w_0()).child(
            theme::StatusPill::new(props.board_active.to_string())
                .active()
                .compact()
                .rounded(px(5.)),
        )
    })
    .on_click(move |_event, window, cx| {
        on_board(
            DockAction::SelectNavigation {
                id: "board",
                section: Section::Board,
            },
            window,
            cx,
        );
    });

    let on_skills = Rc::clone(&props.on_action);
    let skills_row = item_row(
        theme,
        "skills",
        props.i18n.t("more.skills"),
        skills_selected,
        DockIcon::Skills,
    )
    .on_click(move |_event, window, cx| {
        on_skills(
            DockAction::SelectNavigation {
                id: "skills",
                section: Section::Skills,
            },
            window,
            cx,
        );
    });

    // Top core 4 entries: New Task, Visual Board, Library, Skills.
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(nav_item(
            theme,
            "new-task",
            props.i18n.t("dock.new_task"),
            new_task_selected,
            Section::Studio,
            DockIcon::NewTask,
            &props.on_action,
        ))
        .child(board_row)
        .child(nav_item(
            theme,
            "library",
            props.i18n.t("dock.library"),
            props.section == Section::Library,
            Section::Library,
            DockIcon::Library,
            &props.on_action,
        ))
        .child(skills_row)
}

pub(super) fn render_secondary_nav(
    props: &DockProps<'_>,
) -> impl IntoElement + use<> {
    div()
        .mx_2()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().my_1().child(theme::h_divider()))
        .child(quiet_nav_item(
            props.theme,
            "personalization",
            props.i18n.t("more.personal"),
            props.section == Section::More,
            Section::More,
            DockIcon::Personalization,
            &props.on_action,
        ))
}

fn nav_item(
    theme: ResolvedTheme,
    id: &'static str,
    label: String,
    selected: bool,
    section: Section,
    icon: DockIcon,
    on_action: &DockActionHandler,
) -> impl IntoElement + use<> {
    let row = item_row(theme, id, label, selected, icon);
    let row = if id == "new-task" {
        row.debug_selector(|| "dock-nav-item".into())
    } else {
        row
    };
    let on_select = Rc::clone(on_action);
    row.on_click(move |_event, window, cx| {
        on_select(DockAction::SelectNavigation { id, section }, window, cx);
    })
}

fn quiet_nav_item(
    theme: ResolvedTheme,
    id: &'static str,
    label: String,
    selected: bool,
    section: Section,
    icon: DockIcon,
    on_action: &DockActionHandler,
) -> impl IntoElement + use<> {
    let on_select = Rc::clone(on_action);
    quiet_row(theme, id, label, selected, icon).on_click(
        move |_event, window, cx| {
            on_select(DockAction::SelectNavigation { id, section }, window, cx);
        },
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn dock_uses_shared_ring_pulse_duration_token() {
        assert_eq!(
            flowy_ui::motion::RING_PULSE,
            std::time::Duration::from_millis(1600)
        );
    }
}
