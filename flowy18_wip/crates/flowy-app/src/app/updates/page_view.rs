//! Stateless GPUI rendering for the Updates ("动态") stream and the
//! round-trip "返回动态" return bar.

use std::rc::Rc;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, div, prelude::*, px};

use super::{
    UpdatesAction, UpdatesActionHandler, UpdatesFilter, UpdatesItem,
    UpdatesKind, UpdatesState, filter_updates_items,
};
use crate::i18n::I18n;

const UPDATES_MAX_WIDTH: f32 = 820.;

pub(in crate::app) struct UpdatesPageProps<'a> {
    pub(in crate::app) top_bar: AnyElement,
    pub(in crate::app) notice: Option<&'static str>,
    pub(in crate::app) items: &'a [UpdatesItem],
    pub(in crate::app) state: &'a mut UpdatesState,
    pub(in crate::app) theme: theme::ResolvedTheme,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) on_action: UpdatesActionHandler,
}

pub(in crate::app) fn render_updates_page(
    props: UpdatesPageProps<'_>,
    cx: &App,
) -> impl IntoElement + use<> {
    let t = props.theme;
    let i18n = props.i18n;
    let active_filter = props.state.filter;
    let selected_id = props.state.selected_item_id.clone();

    let mut filter_bar =
        theme::FilterTabs::new("updates-filter-tabs", i18n.t("updates.title"))
            .w_auto();
    for filter in UpdatesFilter::ALL {
        let on_filter = Rc::clone(&props.on_action);
        filter_bar = filter_bar.child(
            theme::filter_chip(
                filter.id(),
                i18n.t(filter.label_key()),
                active_filter == filter,
                &t,
            )
            .on_click(move |_, window, cx| {
                on_filter(UpdatesAction::SetFilter(filter), window, cx);
            }),
        );
    }

    let visible = filter_updates_items(props.items, active_filter);
    props
        .state
        .item_focus_handles
        .retain(|id, _| visible.iter().any(|item| item.id == *id));
    let mut rows = v_flex().w_full().gap(px(8.));

    if visible.is_empty() {
        rows = rows.child(
            div()
                .w_full()
                .py(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(t.body_size())
                .text_color(t.muted())
                .child(i18n.t("updates.empty")),
        );
    } else {
        for item in visible {
            let focus_handle = props.state.focus_handle_for(&item.id, cx);
            let selected = selected_id.as_deref() == Some(item.id.as_str());
            rows = rows.child(render_updates_row(
                item,
                selected,
                focus_handle,
                t,
                i18n,
                &props.on_action,
            ));
        }
    }

    let notice_banner =
        flowy_studio::render_notice_banner(props.notice, i18n, t);

    let scroll = theme::scroll_area("updates-scroll", &t)
        .track_scroll(&props.state.scroll)
        .a11y_label(i18n.t("a11y.scroll_updates"))
        .flex_1()
        .min_h_0()
        .debug_selector(|| "updates-scroll".into())
        .child(
            div()
                .w_full()
                .max_w(px(UPDATES_MAX_WIDTH))
                .mx_auto()
                .px(px(24.))
                .py(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .when_some(notice_banner, gpui::ParentElement::child)
                .child(filter_bar)
                .child(rows),
        );

    div()
        .id("updates-page")
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .bg(t.canvas())
        .debug_selector(|| "updates-page".into())
        .child(props.top_bar)
        .child(scroll)
}

fn render_updates_row(
    item: &UpdatesItem,
    selected: bool,
    focus_handle: gpui::FocusHandle,
    t: theme::ResolvedTheme,
    i18n: &I18n,
    on_action: &UpdatesActionHandler,
) -> impl IntoElement + use<> {
    let icon = match item.kind {
        UpdatesKind::Attention => theme::icons::circle_alert(),
        UpdatesKind::Work => theme::icons::list_check(),
        UpdatesKind::Delivery => theme::icons::file_text(),
        UpdatesKind::Automation => theme::icons::workflow(),
    };
    let icon_color = if item.urgent {
        t.status_attention()
    } else {
        t.muted()
    };
    let item_id = item.id.clone();
    let target = item.target.clone();
    let on_open = Rc::clone(on_action);
    let badge = item.badge.clone();
    let open_label = i18n.t("updates.open_target");

    theme::interactive(
        SharedString::from(format!("updates-item-{}", item.id)),
        item.title.clone(),
        &t,
    )
    .track_focus(&focus_handle)
    .w_full()
    .px(px(14.))
    .py(px(11.))
    .rounded(t.radius_card())
    .border_1()
    .border_color(if selected { t.accent() } else { t.hairline() })
    .bg(if selected {
        t.dock_selected()
    } else {
        t.card()
    })
    .hover(move |row| row.bg(t.dock_hover()))
    .flex()
    .items_center()
    .justify_between()
    .gap(px(12.))
    .on_click(move |_, window, cx| {
        on_open(
            UpdatesAction::OpenItem {
                item_id: item_id.clone(),
                target: target.clone(),
            },
            window,
            cx,
        );
    })
    .child(
        h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(10.))
            .child(icon.size(px(16.)).text_color(icon_color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(t.body_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink())
                                    .child(item.title.clone()),
                            )
                            .when_some(badge, |row, text| {
                                let pill =
                                    theme::StatusPill::new(text).compact();
                                let pill = if item.urgent {
                                    pill.warning()
                                } else {
                                    pill
                                };
                                row.child(pill)
                            }),
                    )
                    .when(!item.subtitle.trim().is_empty(), |col| {
                        col.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(t.caption_size())
                                .text_color(t.muted())
                                .child(item.subtitle.clone()),
                        )
                    }),
            ),
    )
    .child(
        div()
            .flex_none()
            .text_size(t.caption_size())
            .text_color(t.muted())
            .child(open_label),
    )
}

/// Compact floating "返回动态" return bar displayed while inspecting a target
/// opened from Updates, restoring filter, selection, scroll offset, and focus.
pub(in crate::app) fn render_updates_return_bar(
    i18n: &I18n,
    on_action: UpdatesActionHandler,
) -> impl IntoElement + use<> {
    let label = i18n.t("updates.return_to_updates");
    div()
        .id("updates-return-bar")
        .debug_selector(|| "updates-return-bar".into())
        .absolute()
        .bottom(px(18.))
        .right(px(20.))
        .child(
            theme::Button::new("updates-return-btn", label)
                .secondary()
                .size(theme::ControlSize::Small)
                .icon(theme::icons::arrow_left().size(px(13.)))
                .on_click(move |_, window, cx| {
                    on_action(UpdatesAction::ReturnToUpdates, window, cx);
                }),
        )
}
