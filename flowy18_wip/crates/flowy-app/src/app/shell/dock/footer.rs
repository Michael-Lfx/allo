//! Dock footer controls (user pill, avatar mark, notification bell) and
//! trailing resize handle.
//!
//! Renders purely from [`DockProps`] and dispatches footer/resize actions via
//! [`DockActionHandler`].

use std::rc::Rc;

use flowy_ui as theme;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{ClickEvent, FontWeight, MouseDownEvent, div, prelude::*, px};

use super::{DockAction, DockProps};

pub(super) fn render_dock_footer(
    props: &DockProps<'_>,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let initial = props.user_name.chars().next().unwrap_or('F').to_string();
    let unread_count = props.notifications.unread_count();
    let popover_open = props.notifications.popover_open();
    let bell_color = if popover_open {
        theme.ink()
    } else {
        theme.toolbar_icon()
    };
    let user_text_size = (theme.body_size() - px(1.)).max(px(12.));
    let on_user = Rc::clone(&props.on_action);
    let on_bell = Rc::clone(&props.on_action);

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(theme::h_divider())
        .child(
            div()
                .px_2()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    theme::anchor_trigger(
                        theme::interactive(
                            "dock-user",
                            props.user_name.clone(),
                            &theme,
                        )
                        .flex_1()
                        .min_w_0()
                        .h(px(32.))
                        .px(px(6.))
                        .rounded(theme.radius_control())
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(props.user_menu_open, |row| {
                            row.bg(theme.dock_selected())
                        })
                        .hover(move |row| row.bg(theme.dock_hover()))
                        .on_click(
                            move |_event, window, cx| {
                                cx.stop_propagation();
                                on_user(DockAction::ToggleUserMenu, window, cx);
                            },
                        ),
                        "dock-user",
                        props.ui,
                    )
                    .child(dock_avatar(theme, &initial))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font(theme::ui_font())
                            .text_size(user_text_size)
                            .text_color(theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(props.user_name.clone()),
                    ),
                )
                .child(
                    theme::IconButton::new(
                        "dock-bell-btn",
                        props.i18n.t("a11y.open_notifications"),
                        theme::icons::bell()
                            .size(px(16.))
                            .text_color(bell_color),
                    )
                    .extent(px(32.))
                    .badge_count(unread_count)
                    .on_click(move |_event, window, cx| {
                        cx.stop_propagation();
                        on_bell(
                            DockAction::ToggleNotificationPopover,
                            window,
                            cx,
                        );
                    })
                    .when(popover_open, |btn| btn.bg(theme.dock_selected()))
                    .anchor("dock-bell", props.ui),
                ),
        )
}

pub(super) fn render_dock_resize_handle(
    props: &DockProps<'_>,
) -> impl IntoElement + use<> {
    let on_begin = Rc::clone(&props.on_action);
    let on_reset = Rc::clone(&props.on_action);
    theme::h_resize_handle(
        "dock-resize",
        props.i18n.t("a11y.resize_dock"),
        &props.theme,
        move |event: &MouseDownEvent, window, cx| {
            on_begin(DockAction::BeginResize(event.position), window, cx);
        },
        move |event: &ClickEvent, window, cx| {
            if event.click_count() >= 2 {
                cx.stop_propagation();
                on_reset(DockAction::ResetWidth, window, cx);
            }
        },
    )
}

pub(in crate::app) fn dock_avatar(
    theme: ResolvedTheme,
    initial: &str,
) -> impl IntoElement + use<> {
    div()
        .size(px(28.))
        .flex_none()
        .rounded_full()
        .bg(theme.ink())
        .text_color(theme.on_ink())
        .flex()
        .items_center()
        .justify_center()
        .text_size(theme.caption_size())
        .font_weight(FontWeight::MEDIUM)
        .child(initial.to_owned())
}
