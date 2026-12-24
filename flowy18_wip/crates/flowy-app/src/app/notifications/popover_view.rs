//! Fixed-size (`372x440px`) bell-right Notification Center popover view.
//!
//! Stateless `RenderOnce` presentation backed by [`NotificationCenter`], with a
//! locked header, 3-tab strip (`All / Notices / Messages`), and vertically
//! centered empty states so switching tabs never shifts outer geometry.

use std::rc::Rc;

use flowy_studio::ports::now_epoch_ms;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Div, FontWeight, IntoElement, Pixels, Rgba, SharedString,
    Window, div, prelude::*, px,
};

use super::center::NotificationCenter;
use crate::i18n::I18n;
use crate::notifications::{
    NotificationAction, NotificationItem, NotificationKind, NotificationTab,
};

pub(in crate::app) const NOTIFICATION_POPOVER_WIDTH: f32 = 372.0;
pub(in crate::app) const NOTIFICATION_POPOVER_HEIGHT: f32 = 440.0;

/// User interaction emitted by [`NotificationsPopover`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum NotificationsPopoverAction {
    SelectTab(NotificationTab),
    MarkAllRead,
    Activate(String),
}

/// Callback invoked when the user interacts with [`NotificationsPopover`].
pub(in crate::app) type NotificationsPopoverActionHandler =
    Rc<dyn Fn(NotificationsPopoverAction, &mut Window, &mut App) + 'static>;

/// Stateless `RenderOnce` Notification Center popover card.
#[derive(IntoElement)]
pub(in crate::app) struct NotificationsPopover {
    active_tab: NotificationTab,
    items: Vec<NotificationItem>,
    unread_counts: [usize; 3],
    i18n: I18n,
    ui: UiContext,
    on_action: NotificationsPopoverActionHandler,
}

impl NotificationsPopover {
    pub(in crate::app) fn from_center(
        center: &NotificationCenter,
        i18n: I18n,
        ui: UiContext,
        on_action: NotificationsPopoverActionHandler,
    ) -> Self {
        let active_tab = center.tab();
        let items = center.items(active_tab).into_iter().cloned().collect();
        let unread_counts = [
            center.unread_count_for(NotificationTab::All),
            center.unread_count_for(NotificationTab::SystemNotices),
            center.unread_count_for(NotificationTab::TaskMessages),
        ];
        Self {
            active_tab,
            items,
            unread_counts,
            i18n,
            ui,
            on_action,
        }
    }
}

const fn unread_for(counts: [usize; 3], tab: NotificationTab) -> usize {
    match tab {
        NotificationTab::All => counts[0],
        NotificationTab::SystemNotices => counts[1],
        NotificationTab::TaskMessages => counts[2],
    }
}

impl RenderOnce for NotificationsPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.ui.snapshot(cx);
        let tab = self.active_tab;
        let now_ms = now_epoch_ms();
        let body: AnyElement = if self.items.is_empty() {
            empty_state(&self.i18n, theme, tab).into_any_element()
        } else {
            item_list(&self.items, now_ms, &self.i18n, theme, &self.on_action)
                .into_any_element()
        };
        let header = popover_header(
            tab,
            self.unread_counts,
            &self.i18n,
            theme,
            &self.on_action,
        );
        let card = theme::menu(
            "notification-popover-card",
            self.i18n.t("notifications.title"),
            &theme,
            &self.ui,
            cx,
        )
        .w(px(NOTIFICATION_POPOVER_WIDTH))
        .h(px(NOTIFICATION_POPOVER_HEIGHT))
        .p_0()
        .gap_0()
        .rounded(theme.modal_radius())
        .overflow_hidden()
        .on_click(|_e, _w, cx| cx.stop_propagation())
        .child(header)
        .child(theme::h_divider())
        .child(
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(body),
        );
        #[cfg(test)]
        let card =
            card.debug_selector(|| "notification-popover-bounds".to_owned());
        card
    }
}

fn ui_text(size: Pixels, line_h: Pixels, color: Rgba) -> Div {
    div()
        .font(theme::ui_font())
        .text_size(size)
        .line_height(line_h)
        .text_color(color)
}

fn popover_header(
    active_tab: NotificationTab,
    counts: [usize; 3],
    i18n: &I18n,
    theme: ResolvedTheme,
    on_action: &NotificationsPopoverActionHandler,
) -> impl IntoElement {
    let disabled = unread_for(counts, active_tab) == 0;
    let mark_label = i18n.t("notifications.mark_all_read");
    let (hover_bg, hover_ink) = (theme.hover_bg(), theme.ink());
    let on_mark = Rc::clone(on_action);
    let mark_color = if disabled {
        theme.muted().opacity(0.45)
    } else {
        theme.muted()
    };
    let mark_all = theme::button(
        "notifications-mark-all-read",
        mark_label.clone(),
        disabled,
        &theme,
        move |_e, window, cx| {
            cx.stop_propagation();
            on_mark(NotificationsPopoverAction::MarkAllRead, window, cx);
        },
    )
    .h(px(26.))
    .px(px(6.))
    .h_flex()
    .rounded(theme.radius_control());
    let mark_all = mark_all
        .text_size(theme.caption_size())
        .line_height(px(18.))
        .text_color(mark_color)
        .when(!disabled, move |btn| {
            btn.hover(move |s| s.bg(hover_bg).text_color(hover_ink))
        })
        .child(mark_label);

    let mut tabs_row = h_flex().gap(px(6.));
    for tab in NotificationTab::ALL {
        let count = unread_for(counts, tab);
        tabs_row = tabs_row.child(tab_chip(
            tab,
            tab == active_tab,
            count,
            i18n,
            theme,
            on_action,
        ));
    }
    let title = ui_text(theme.section_title_size(), px(22.), theme.ink())
        .font_weight(FontWeight::SEMIBOLD)
        .child(i18n.t("notifications.title"));
    let title_row = h_flex().w_full().justify_between().gap_2();
    let title_row = title_row.child(title).child(mark_all);
    let header = v_flex().flex_none().w_full().px(px(16.)).pt(px(14.));
    let header = header
        .pb(px(10.))
        .gap(px(10.))
        .child(title_row)
        .child(tabs_row);
    #[cfg(test)]
    let header =
        header.debug_selector(|| "notification-popover-header".to_owned());
    header
}

fn tab_chip(
    tab: NotificationTab,
    selected: bool,
    unread: usize,
    i18n: &I18n,
    theme: ResolvedTheme,
    on_action: &NotificationsPopoverActionHandler,
) -> impl IntoElement {
    let label = i18n.t(tab.i18n_key());
    let id = match tab {
        NotificationTab::All => "notif-tab-all",
        NotificationTab::SystemNotices => "notif-tab-notices",
        NotificationTab::TaskMessages => "notif-tab-messages",
    };
    let (hover_bg, hover_ink) = (theme.hover_bg(), theme.ink());
    let badge = (unread > 0).then(|| {
        if unread > 99 {
            "99+".to_owned()
        } else {
            unread.to_string()
        }
    });
    let tab_size = (theme.body_size() - px(1.)).max(px(12.));
    let bg = if selected {
        theme.tab_selected_bg()
    } else {
        theme.card().opacity(0.)
    };
    let weight = if selected {
        FontWeight::MEDIUM
    } else {
        FontWeight::NORMAL
    };
    let fg = if selected {
        theme.selected_ink()
    } else {
        theme.muted()
    };
    let on_select = Rc::clone(on_action);

    // Omit `.aria_selected(...)` so Windows UIA keeps InvokePattern on tabs.
    let chip = theme::interactive(id, label.clone(), &theme)
        .h(px(28.))
        .px(px(10.))
        .rounded(theme.radius_control())
        .h_flex();
    chip.gap(px(6.))
        .bg(bg)
        .text_color(fg)
        .font_weight(weight)
        .when(!selected, move |c| {
            c.hover(move |s| s.bg(hover_bg).text_color(hover_ink))
        })
        .on_click(move |_e, window, cx| {
            cx.stop_propagation();
            on_select(NotificationsPopoverAction::SelectTab(tab), window, cx);
        })
        .child(div().text_size(tab_size).line_height(px(18.)).child(label))
        .when_some(badge, |c, count| {
            let pill_bg = if selected {
                theme.card().opacity(0.65)
            } else {
                theme.soft()
            };
            let pill = ui_text(px(11.), px(14.), theme.muted())
                .min_w(px(18.))
                .h(px(18.))
                .px(px(5.))
                .rounded(theme.radius_pill());
            let pill = pill
                .bg(pill_bg)
                .font_weight(FontWeight::MEDIUM)
                .h_flex()
                .justify_center()
                .child(count);
            c.child(pill)
        })
}

fn item_list(
    items: &[NotificationItem],
    now_ms: u64,
    i18n: &I18n,
    theme: ResolvedTheme,
    on_action: &NotificationsPopoverActionHandler,
) -> impl IntoElement {
    let mut scroll = theme::scroll_area("notifications-scroll", &theme)
        .a11y_label(i18n.t("a11y.scroll_notifications"))
        .scrollbar_inset(px(8.))
        .flex_1()
        .min_h_0()
        .w_full()
        .viewport_style(|v| v.v_flex().py(px(4.)));

    let last_idx = items.len().saturating_sub(1);
    for (ix, item) in items.iter().enumerate() {
        scroll = scroll.child(item_row(item, now_ms, i18n, theme, on_action));
        if ix < last_idx {
            scroll = scroll
                .child(div().px(px(16.)).w_full().child(theme::h_divider()));
        }
    }
    scroll
}

fn item_row(
    item: &NotificationItem,
    now_ms: u64,
    i18n: &I18n,
    theme: ResolvedTheme,
    on_action: &NotificationsPopoverActionHandler,
) -> impl IntoElement {
    let event_key = item.event_key.clone();
    let row_id = SharedString::from(format!("notif-row-{event_key}"));
    let summary = notification_summary_text(&item.summary);
    let kind_label = i18n.t(item.kind.badge_i18n_key());
    let a11y_label = format!("{kind_label} · {}", item.title);
    let hover_bg = theme.account_menu_hover();
    let on_activate = Rc::clone(on_action);

    theme::interactive(row_id, a11y_label, &theme)
        .w_full()
        .px(px(16.))
        .py(px(11.))
        .rounded(px(0.))
        .v_flex()
        .gap(px(5.))
        .hover(move |row| row.bg(hover_bg))
        .on_click(move |_e, window, cx| {
            cx.stop_propagation();
            on_activate(
                NotificationsPopoverAction::Activate(event_key.clone()),
                window,
                cx,
            );
        })
        .child(row_top_line(item, kind_label, theme))
        .when(!summary.is_empty(), |col| {
            let line = ui_text(theme.caption_size(), px(18.), theme.muted())
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(summary);
            col.child(line)
        })
        .child(row_footer_line(item, now_ms, i18n, theme))
}

fn row_top_line(
    item: &NotificationItem,
    kind_label: String,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let unread = !item.read;
    let title_size = (theme.body_size() - px(1.)).max(px(12.));
    let (pill_bg, pill_fg) = match item.kind {
        NotificationKind::SessionCompleted => {
            (theme.status_verified_bg(), theme.status_verified())
        }
        NotificationKind::AppUpdate => {
            (theme.status_attention_bg(), theme.status_attention())
        }
        NotificationKind::AutomationFinished => (theme.soft(), theme.muted()),
    };
    let pill = ui_text(px(11.), px(14.), pill_fg)
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(pill_bg)
        .font_weight(FontWeight::MEDIUM)
        .child(kind_label);
    let weight = if unread {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::MEDIUM
    };
    let title = ui_text(title_size, px(18.), theme.ink())
        .flex_1()
        .min_w_0()
        .font_weight(weight)
        .overflow_hidden()
        .whitespace_nowrap()
        .truncate()
        .child(item.title.clone());
    let dot = div()
        .size(px(7.))
        .flex_none()
        .rounded_full()
        .bg(theme.notification_badge_bg());

    h_flex()
        .w_full()
        .gap(px(8.))
        .child(pill)
        .child(title)
        .when(unread, |r| r.child(dot))
}

fn row_footer_line(
    item: &NotificationItem,
    now_ms: u64,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let time_label = format_relative_time(i18n, item.created_at_ms, now_ms);
    let cta_label = i18n.t(row_cta_key(item));
    let chevron = theme::icons::chevron_right()
        .size(px(12.))
        .text_color(theme.muted());
    let cta = ui_text(px(11.), px(16.), theme.muted())
        .h_flex()
        .gap(px(2.))
        .child(cta_label)
        .child(chevron);
    h_flex()
        .w_full()
        .justify_between()
        .gap_2()
        .child(ui_text(px(11.), px(16.), theme.muted()).child(time_label))
        .child(cta)
}

fn row_cta_key(item: &NotificationItem) -> &'static str {
    match item.kind {
        NotificationKind::SessionCompleted => {
            "notifications.action_open_session"
        }
        NotificationKind::AppUpdate => "notifications.action_view_update",
        NotificationKind::AutomationFinished => {
            let has_conv = matches!(
                &item.action,
                NotificationAction::AutomationRun {
                    conversation_id: Some(conv_id),
                    ..
                } if !conv_id.trim().is_empty()
            );
            if has_conv {
                "notifications.action_open_session"
            } else {
                "notifications.action_view_run"
            }
        }
    }
}

fn empty_state(
    i18n: &I18n,
    theme: ResolvedTheme,
    tab: NotificationTab,
) -> impl IntoElement {
    let (title_key, body_key) = match tab {
        NotificationTab::All => (
            "notifications.empty_all_title",
            "notifications.empty_all_body",
        ),
        NotificationTab::SystemNotices => (
            "notifications.empty_notices_title",
            "notifications.empty_notices_body",
        ),
        NotificationTab::TaskMessages => (
            "notifications.empty_messages_title",
            "notifications.empty_messages_body",
        ),
    };
    let bell = theme::icons::bell().size(px(18.)).text_color(theme.muted());
    let icon_badge = h_flex().size(px(40.)).rounded_full().bg(theme.soft());
    let icon_badge = icon_badge.justify_center().child(bell);
    let title = ui_text(theme.body_size(), px(20.), theme.ink())
        .font_weight(FontWeight::MEDIUM)
        .text_center()
        .child(i18n.t(title_key));
    let body = ui_text(theme.caption_size(), px(18.), theme.muted())
        .max_w(px(280.))
        .text_center()
        .whitespace_normal()
        .child(i18n.t(body_key));
    let col = v_flex().flex_1().w_full().px(px(28.)).items_center();
    col.justify_center()
        .gap(px(10.))
        .child(icon_badge)
        .child(title)
        .child(body)
}

fn format_relative_time(
    i18n: &I18n,
    created_at_ms: u64,
    now_ms: u64,
) -> String {
    let ts = if created_at_ms > 0 && created_at_ms < 10_000_000_000 {
        created_at_ms.saturating_mul(1_000)
    } else {
        created_at_ms
    };
    let diff = now_ms.saturating_sub(ts) / 1_000;
    if diff < 60 {
        i18n.t("time.just_now")
    } else if diff < 3_600 {
        let mins = (diff / 60).max(1).to_string();
        i18n.tf("time.mins_ago", &[("n", mins.as_str())])
    } else if diff < 86_400 {
        let hours = (diff / 3_600).max(1).to_string();
        i18n.tf("time.hours_ago", &[("n", hours.as_str())])
    } else {
        let days = (diff / 86_400).max(1).to_string();
        i18n.tf("time.days_ago", &[("n", days.as_str())])
    }
}

fn notification_summary_text(raw: &str) -> String {
    flowy_agent::strip_markdown_inline(raw)
}

#[cfg(test)]
mod tests {
    #[test]
    fn notification_summary_strips_persisted_markdown_markers() {
        let raw = "## 结论\n\n已完成 **Wave 1** \
                   [报告](https://example.com) 与 `main.rs`";
        let plain = super::notification_summary_text(raw);
        assert_eq!(plain, "结论 已完成 Wave 1 报告 与 main.rs");
    }
}
