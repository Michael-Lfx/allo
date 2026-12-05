//! Fixed-size (`372×440px`) bell-right Notification Center popover.
//!
//! Reads strictly from [`crate::notifications::NotificationInbox`], renders a
//! locked header + 3-tab strip (`全部 / 通知 / 消息`), and keeps empty states
//! vertically centered so switching tabs never jumps the outer geometry.

use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use crate::app::FlowyApp;
use crate::notifications::{
    NotificationAction, NotificationItem, NotificationKind, NotificationTab,
};
use flowy_studio::ports::now_epoch_ms;

const NOTIFICATION_POPOVER_WIDTH: f32 = 372.0;
const NOTIFICATION_POPOVER_HEIGHT: f32 = 440.0;

impl FlowyApp {
    pub(in crate::app) fn notification_popover_content(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let active_tab = self.notification_tab;
        let items = self.notifications.items(active_tab);
        let tab_unread = self.notifications.unread_count_for(active_tab);
        let now_ms = now_epoch_ms();

        let body: AnyElement = if items.is_empty() {
            self.notification_empty_state(active_tab).into_any_element()
        } else {
            self.notification_list(&items, now_ms, cx)
                .into_any_element()
        };

        let card = theme::menu(
            "notification-popover-card",
            self.t("notifications.title"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(NOTIFICATION_POPOVER_WIDTH))
        .h(px(NOTIFICATION_POPOVER_HEIGHT))
        .p_0()
        .gap_0()
        .rounded(self.theme.modal_radius())
        .overflow_hidden()
        .on_click(cx.listener(|_app, _event, _window, cx| {
            cx.stop_propagation();
        }))
        .child(self.notification_header(active_tab, tab_unread, cx))
        .child(theme::h_divider(&self.theme))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(body),
        );
        #[cfg(test)]
        let card =
            card.debug_selector(|| "notification-popover-bounds".to_owned());
        card
    }

    fn notification_header(
        &self,
        active_tab: NotificationTab,
        tab_unread: usize,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mark_all_label = self.t("notifications.mark_all_read");
        let mark_all_disabled = tab_unread == 0;
        let mark_all_hover = self.theme.soft();
        let mark_all_ink = self.theme.ink();
        let mark_all = theme::button(
            "notifications-mark-all-read",
            mark_all_label.clone(),
            mark_all_disabled,
            &self.theme,
            cx.listener(|app, _event, _window, cx| {
                cx.stop_propagation();
                app.mark_all_notifications_read(cx);
            }),
        )
        .h(px(26.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(self.theme.radius_control())
        .text_size(self.theme.caption_size())
        .line_height(px(18.))
        .text_color(if mark_all_disabled {
            self.theme.muted().opacity(0.45)
        } else {
            self.theme.muted()
        })
        .when(!mark_all_disabled, move |btn| {
            btn.hover(move |s| s.bg(mark_all_hover).text_color(mark_all_ink))
        })
        .child(mark_all_label);

        let mut tabs_row = div().flex().items_center().gap(px(6.));
        for tab in NotificationTab::ALL {
            tabs_row =
                tabs_row.child(self.notification_tab_chip(tab, active_tab, cx));
        }

        let header = div()
            .flex_none()
            .w_full()
            .px(px(16.))
            .pt(px(14.))
            .pb(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.section_title_size())
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(self.t("notifications.title")),
                    )
                    .child(mark_all),
            )
            .child(tabs_row);
        #[cfg(test)]
        let header =
            header.debug_selector(|| "notification-popover-header".to_owned());
        header
    }

    fn notification_tab_chip(
        &self,
        tab: NotificationTab,
        active_tab: NotificationTab,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let selected = tab == active_tab;
        let label = self.t(tab.i18n_key());
        let unread = self.notifications.unread_count_for(tab);
        let id = match tab {
            NotificationTab::All => "notif-tab-all",
            NotificationTab::SystemNotices => "notif-tab-notices",
            NotificationTab::TaskMessages => "notif-tab-messages",
        };
        let hover_bg = self.theme.soft();
        let hover_ink = self.theme.ink();
        let count_text = (unread > 0).then(|| {
            if unread > 99 {
                "99+".to_owned()
            } else {
                unread.to_string()
            }
        });
        let tab_size = (self.theme.body_size() - px(1.)).max(px(12.));

        // Never attach `.aria_selected(...)` / `Role::MenuItemRadio` so Windows
        // UIA keeps InvokePattern intact on tab triggers.
        theme::interactive(id, label.clone(), &self.theme)
            .h(px(28.))
            .px(px(10.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(if selected {
                self.theme.tab_selected_bg()
            } else {
                self.theme.card().opacity(0.)
            })
            .text_color(if selected {
                self.theme.ink()
            } else {
                self.theme.muted()
            })
            .font_weight(if selected {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .when(!selected, move |chip| {
                chip.hover(move |s| s.bg(hover_bg).text_color(hover_ink))
            })
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                app.select_notification_tab(tab, cx);
            }))
            .child(div().text_size(tab_size).line_height(px(18.)).child(label))
            .when_some(count_text, |chip, count| {
                chip.child(
                    div()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px(px(5.))
                        .rounded(self.theme.radius_pill())
                        .bg(if selected {
                            self.theme.card().opacity(0.65)
                        } else {
                            self.theme.soft()
                        })
                        .text_color(self.theme.muted())
                        .font(theme::ui_font())
                        .text_size(px(11.))
                        .line_height(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(count),
                )
            })
    }

    fn notification_list(
        &self,
        items: &[&NotificationItem],
        now_ms: u64,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut scroll =
            theme::scroll_area("notifications-scroll", &self.theme)
                .a11y_label(self.t("a11y.scroll_notifications"))
                .scrollbar_inset(px(8.))
                .flex_1()
                .min_h_0()
                .w_full()
                .viewport_style(|v| v.flex().flex_col().py(px(4.)));

        let last_idx = items.len().saturating_sub(1);
        for (ix, item) in items.iter().enumerate() {
            scroll = scroll.child(self.notification_row(item, now_ms, cx));
            if ix < last_idx {
                scroll = scroll.child(
                    div()
                        .px(px(16.))
                        .w_full()
                        .child(theme::h_divider(&self.theme)),
                );
            }
        }
        scroll
    }

    fn notification_row(
        &self,
        item: &NotificationItem,
        now_ms: u64,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let event_key = item.event_key.clone();
        let row_id = SharedString::from(format!("notif-row-{event_key}"));
        let action = item.action.clone();
        let title = item.title.clone();
        let summary = notification_summary_text(&item.summary);
        let unread = !item.read;
        let kind_label = self.t(item.kind.badge_i18n_key());
        let time_label =
            format_relative_time(&self.i18n, item.created_at_ms, now_ms);
        let cta_label = match item.kind {
            NotificationKind::SessionCompleted => {
                self.t("notifications.action_open_session")
            }
            NotificationKind::AutomationFinished => {
                if matches!(
                    &item.action,
                    NotificationAction::AutomationRun {
                        conversation_id: Some(conv_id),
                        ..
                    } if !conv_id.trim().is_empty()
                ) {
                    self.t("notifications.action_open_session")
                } else {
                    self.t("notifications.action_view_run")
                }
            }
            NotificationKind::AppUpdate => {
                self.t("notifications.action_view_update")
            }
        };
        let (pill_bg, pill_fg) = match item.kind {
            NotificationKind::SessionCompleted => (
                self.theme.status_verified_bg(),
                self.theme.status_verified(),
            ),
            NotificationKind::AppUpdate => (
                self.theme.status_attention_bg(),
                self.theme.status_attention(),
            ),
            NotificationKind::AutomationFinished => {
                (self.theme.soft(), self.theme.muted())
            }
        };
        let hover_bg = self.theme.account_menu_hover();
        let title_size = (self.theme.body_size() - px(1.)).max(px(12.));
        let a11y_label = format!("{kind_label} · {title}");

        theme::interactive(row_id, a11y_label, &self.theme)
            .w_full()
            .px(px(16.))
            .py(px(11.))
            .rounded(px(0.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .hover(move |row| row.bg(hover_bg))
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                app.activate_notification(&event_key, action.clone(), cx);
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .bg(pill_bg)
                            .text_color(pill_fg)
                            .font(theme::ui_font())
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(kind_label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font(theme::ui_font())
                            .text_size(title_size)
                            .line_height(px(18.))
                            .font_weight(if unread {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(title),
                    )
                    .when(unread, |row| {
                        row.child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(self.theme.notification_badge_bg()),
                        )
                    }),
            )
            .when(!summary.is_empty(), |col| {
                col.child(
                    div()
                        .w_full()
                        .font(theme::ui_font())
                        .text_size(self.theme.caption_size())
                        .line_height(px(18.))
                        .text_color(self.theme.muted())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(summary),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .text_color(self.theme.muted())
                            .child(time_label),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .font(theme::ui_font())
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .text_color(self.theme.muted())
                            .child(cta_label)
                            .child(
                                theme::icons::chevron_right()
                                    .size(px(12.))
                                    .text_color(self.theme.muted()),
                            ),
                    ),
            )
    }

    fn notification_empty_state(
        &self,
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
        div()
            .flex_1()
            .w_full()
            .px(px(28.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(
                div()
                    .size(px(40.))
                    .rounded_full()
                    .bg(self.theme.soft())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        theme::icons::bell()
                            .size(px(18.))
                            .text_color(self.theme.muted()),
                    ),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .text_center()
                    .child(self.t(title_key)),
            )
            .child(
                div()
                    .max_w(px(280.))
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .line_height(px(18.))
                    .text_color(self.theme.muted())
                    .text_center()
                    .whitespace_normal()
                    .child(self.t(body_key)),
            )
    }
}

fn format_relative_time(
    i18n: &crate::i18n::I18n,
    created_at_ms: u64,
    now_ms: u64,
) -> String {
    let ts = if created_at_ms > 0 && created_at_ms < 10_000_000_000 {
        created_at_ms.saturating_mul(1_000)
    } else {
        created_at_ms
    };
    let diff_secs = now_ms.saturating_sub(ts) / 1_000;
    if diff_secs < 60 {
        i18n.t("time.just_now")
    } else if diff_secs < 3_600 {
        let mins = (diff_secs / 60).max(1).to_string();
        i18n.tf("time.mins_ago", &[("n", mins.as_str())])
    } else if diff_secs < 86_400 {
        let hours = (diff_secs / 3_600).max(1).to_string();
        i18n.tf("time.hours_ago", &[("n", hours.as_str())])
    } else {
        let days = (diff_secs / 86_400).max(1).to_string();
        i18n.tf("time.days_ago", &[("n", days.as_str())])
    }
}

fn notification_summary_text(raw: &str) -> String {
    flowy_agent::strip_markdown_inline(raw)
}

#[cfg(test)]
mod tests {
    use super::{NOTIFICATION_POPOVER_HEIGHT, NOTIFICATION_POPOVER_WIDTH};
    use crate::app::{
        Screen,
        settings::Page,
        test_support::{open_sized_app, settle_frames, test_root},
    };
    use crate::notifications::{
        NotificationAction, NotificationItem, NotificationKind, NotificationTab,
    };
    use gpui::{TestAppContext, px};

    #[gpui::test]
    fn notification_popover_stays_fixed_372x440_across_tabs_and_narrow_max_dock(
        cx: &TestAppContext,
    ) {
        let root = test_root("notif-popover-bounds");
        let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            app.prefs.dock_width = flowy_ui::DOCK_MAX_WIDTH;
            app.notifications.ingest(
                NotificationItem {
                    event_key: NotificationItem::session_result_key("s1", "m1"),
                    kind: NotificationKind::SessionCompleted,
                    title: "Q4 PPT".into(),
                    summary: "Delivered 2 files".into(),
                    created_at_ms: 9_000_000_000_000,
                    read: false,
                    root_session_id: Some("s1".into()),
                    action: NotificationAction::Session {
                        root_session_id: "s1".into(),
                    },
                },
                false,
            );
            app.notification_popover = true;
            cx.notify();
        });
        settle_frames(&mut vcx);

        let all_bounds = vcx
            .debug_bounds("notification-popover-bounds")
            .expect("notification popover must render on All tab");
        let all_header = vcx
            .debug_bounds("notification-popover-header")
            .expect("header bounds on All tab");
        assert_eq!(all_bounds.size.width, px(NOTIFICATION_POPOVER_WIDTH));
        assert_eq!(all_bounds.size.height, px(NOTIFICATION_POPOVER_HEIGHT));
        assert!(
            all_bounds.right() <= px(900.),
            "372px popover beside 360px dock must stay inside 900px viewport: {all_bounds:?}"
        );
        assert!(
            all_bounds.top() >= px(0.) && all_bounds.bottom() <= px(640.),
            "440px popover must stay vertically inside 640px viewport: {all_bounds:?}"
        );

        // Switch to empty SystemNotices tab: outer dimensions & header Y must not shift.
        app.update(&mut vcx, |app, cx| {
            app.select_notification_tab(NotificationTab::SystemNotices, cx);
        });
        settle_frames(&mut vcx);

        let empty_bounds =
            vcx.debug_bounds("notification-popover-bounds").expect(
                "notification popover must render on empty SystemNotices tab",
            );
        let empty_header = vcx
            .debug_bounds("notification-popover-header")
            .expect("header bounds on SystemNotices tab");
        assert_eq!(empty_bounds.size, all_bounds.size);
        assert_eq!(empty_header.origin, all_header.origin);
        assert_eq!(empty_header.size, all_header.size);

        // Collapsing the dock immediately closes the popover.
        app.update(&mut vcx, |app, cx| {
            app.toggle_dock(cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(!app.notification_popover);
            assert!(!app.user_menu);
        });

        // Reopen dock + popover, then navigate via section switch: popover must close.
        app.update(&mut vcx, |app, cx| {
            app.toggle_dock(cx);
            app.notification_popover = true;
            app.select_navigation("library", crate::app::Section::Library, cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(!app.notification_popover);
        });

        // Reopen popover, then open Settings modal: popover must close cleanly.
        app.update(&mut vcx, |app, cx| {
            app.notification_popover = true;
            app.open_settings_page(Page::About, cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(!app.notification_popover);
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn notification_summary_strips_persisted_markdown_markers() {
        let plain = super::notification_summary_text(
            "## 结论\n\n已完成 **Wave 1** [报告](https://example.com) 与 `main.rs`",
        );
        assert_eq!(plain, "结论 已完成 Wave 1 报告 与 main.rs");
    }
}
