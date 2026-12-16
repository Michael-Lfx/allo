//! Chief Assistant entry card and primary/secondary dock navigation links.
//!
//! Renders purely from [`DockProps`] and dispatches navigation actions through
//! [`DockActionHandler`]; does not read host state directly.

use std::rc::Rc;

use flowy_studio::StudioSurface;
use flowy_ui as theme;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{App, Window, div, prelude::*, px};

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
    let badge = if hovered && scale > 0.0 {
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
    let flow_bar = is_working.then(|| {
        div()
            .w_full()
            .h(px(2.))
            .rounded_full()
            .overflow_hidden()
            .bg(active_tint.opacity(0.16))
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(0.55))
                    .rounded_full()
                    .bg(active_tint),
            )
    });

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
    let chat_selected = props.section == Section::Studio;
    let updates_selected = props.section == Section::Updates;
    let memory_selected = props.section == Section::More;

    let on_chat = Rc::clone(&props.on_action);
    let chat_item = item_row(
        theme,
        "chat",
        props.i18n.t("dock.chat"),
        chat_selected,
        DockIcon::Chat,
    )
    .flex_1()
    .min_w_0()
    .debug_selector(|| "dock-nav-item".into())
    .on_click(move |_event, window, cx| {
        on_chat(
            DockAction::SelectNavigation {
                id: "chat",
                section: Section::Studio,
            },
            window,
            cx,
        );
    });

    let on_new_draft = Rc::clone(&props.on_action);
    let new_draft_btn = theme::IconButton::new(
        "new-task",
        props.i18n.t("dock.new_draft"),
        DockIcon::NewTask
            .render()
            .size(px(14.))
            .text_color(theme.toolbar_icon()),
    )
    .extent(px(28.))
    .on_click(move |_event, window, cx| {
        on_new_draft(
            DockAction::SelectNavigation {
                id: "new-task",
                section: Section::Studio,
            },
            window,
            cx,
        );
    });

    let chat_row = h_flex()
        .w_full()
        .items_center()
        .gap(px(2.))
        .pr_2()
        .child(chat_item)
        .child(new_draft_btn);

    let on_updates = Rc::clone(&props.on_action);
    let updates_row = item_row(
        theme,
        "updates",
        props.i18n.t("dock.updates"),
        updates_selected,
        DockIcon::Updates,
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
        on_updates(
            DockAction::SelectNavigation {
                id: "updates",
                section: Section::Updates,
            },
            window,
            cx,
        );
    });

    // V3 4 primary entries: Chat (+ New Draft), Updates, Library, Memory.
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(chat_row)
        .child(updates_row)
        .child(nav_item(
            theme,
            "library",
            props.i18n.t("dock.library"),
            props.section == Section::Library,
            Section::Library,
            DockIcon::Library,
            &props.on_action,
        ))
        .child(nav_item(
            theme,
            "memory",
            props.i18n.t("dock.memory"),
            memory_selected,
            Section::More,
            DockIcon::Memory,
            &props.on_action,
        ))
        .when(props.creation_enabled, |column| {
            column.child(nav_item(
                theme,
                "creation",
                props.i18n.t("dock.creation"),
                props.section == Section::Creation,
                Section::Creation,
                DockIcon::Creation,
                &props.on_action,
            ))
        })
}

pub(super) fn render_secondary_nav(
    props: &DockProps<'_>,
) -> impl IntoElement + use<> {
    let board_selected = props.section == Section::Board
        && props.studio_surface == StudioSurface::Board;
    let skills_selected =
        matches!(props.section, Section::Skills | Section::MySkills);
    div()
        .mx_2()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().my_1().child(theme::h_divider()))
        .child(quiet_nav_item(
            props.theme,
            "board",
            props.i18n.t("dock.board"),
            board_selected,
            Section::Board,
            DockIcon::Board,
            &props.on_action,
        ))
        .child(quiet_nav_item(
            props.theme,
            "skills",
            props.i18n.t("more.skills"),
            skills_selected,
            Section::Skills,
            DockIcon::Skills,
            &props.on_action,
        ))
        .child(quiet_nav_item(
            props.theme,
            "personalization",
            props.i18n.t("more.personal"),
            false,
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
