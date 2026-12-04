//! Refined bottom-left Account Menu popover extracted from `dock.rs`.
//!
//! Responsibilities:
//! - Account identity header (deduplicated subtitle; never repeats the plan name)
//! - Plan & Credits inner card (`radius_tile`, compact `Small + pill` upgrade CTA,
//!   muted credits count with `?` icon)
//! - Compact grouped actions (`账号` / `设置`, `主页 ↗` / `文档 ↗`, `退出登录`);
//!   About remains accessible inside Settings rather than duplicating a row here.

use flowy_ui as theme;
use gpui::{Context, FontWeight, div, prelude::*, px};

use super::dock::dock_avatar;
use crate::app::{FlowyApp, settings};

const ACCOUNT_MENU_WIDTH: f32 = 274.0;

impl FlowyApp {
    pub(in crate::app) fn toggle_user_menu(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.prepare_dock_popover_toggle(cx);
        self.notification_popover = false;
        self.user_menu = !self.user_menu;
        cx.notify();
    }

    pub(in crate::app) fn close_user_menu(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.user_menu {
            return;
        }
        self.user_menu = false;
        cx.notify();
    }

    pub(in crate::app) fn user_menu_content(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let name = self.auth.session.as_ref().map_or_else(
            || self.t("dock.user_fallback"),
            |session| session.display_name.clone(),
        );
        let initial = name.chars().next().unwrap_or('F').to_string();
        let credits = self.studio.read(cx).credits_label();
        self.account_menu_card(name, initial, credits, cx)
    }

    fn account_menu_card(
        &self,
        name: String,
        initial: String,
        credits: String,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let menu = theme::menu(
            "user-menu",
            self.t("dock.user_fallback"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(ACCOUNT_MENU_WIDTH))
        .rounded(self.theme.modal_radius())
        .p(px(8.))
        .gap(px(2.))
        .on_click(cx.listener(|_app, _event, _window, cx| {
            cx.stop_propagation();
        }))
        .child(self.account_menu_header(&name, &initial))
        .child(self.account_menu_plan_card(&credits, cx))
        .child(self.account_menu_row(
            "user-account",
            theme::icons::user(),
            self.t("settings.account"),
            false,
            cx,
            |app, cx| {
                app.open_settings_page(settings::Page::Account, cx);
            },
        ))
        .child(self.account_menu_row(
            "user-settings",
            theme::icons::sliders_horizontal(),
            self.t("dock.settings"),
            false,
            cx,
            |app, cx| {
                app.open_settings_page(settings::Page::General, cx);
            },
        ))
        .child(account_menu_divider(&self.theme))
        .child(self.account_menu_row(
            "user-home",
            theme::icons::house(),
            self.t("dock.home"),
            true,
            cx,
            |app, cx| {
                app.user_menu = false;
                app.note("notice.cloud_later", cx);
            },
        ))
        .child(self.account_menu_row(
            "user-docs",
            theme::icons::book(),
            self.t("dock.docs"),
            true,
            cx,
            |app, cx| {
                app.user_menu = false;
                app.note("notice.cloud_later", cx);
            },
        ))
        .child(account_menu_divider(&self.theme))
        .child(self.account_menu_sign_out(cx));
        #[cfg(test)]
        let menu = menu.debug_selector(|| "account-menu-bounds".to_owned());
        menu
    }

    fn account_menu_header(
        &self,
        name: &str,
        initial: &str,
    ) -> impl IntoElement {
        let subtitle = self
            .auth
            .session
            .as_ref()
            .map(|s| s.email.trim())
            .filter(|email| !email.is_empty() && *email != name.trim())
            .map_or_else(|| self.t("dock.account_personal"), ToOwned::to_owned);
        div()
            .px(px(8.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(dock_avatar(&self.theme, initial))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.caption_size())
                            .line_height(px(16.))
                            .text_color(self.theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(subtitle),
                    ),
            )
    }

    fn account_menu_plan_card(
        &self,
        credits: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let item_size = (self.theme.body_size() - px(1.)).max(px(12.));
        let plan_label = self.t(self.studio.read(cx).plan.label_key());
        div()
            .mx(px(2.))
            .my(px(4.))
            .px(px(12.))
            .py(px(10.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.account_menu_surface())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(plan_label),
                    )
                    .child(
                        theme::Button::new(
                            "user-upgrade",
                            self.t("studio.upgrade"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .pill(true)
                        .render(
                            &self.theme,
                            cx.listener(|app, _event, _window, cx| {
                                cx.stop_propagation();
                                app.user_menu = false;
                                app.note("notice.upgrade_later", cx);
                            }),
                        ),
                    ),
            )
            .child(
                theme::interactive(
                    "user-credits",
                    self.t("credits.balance"),
                    &self.theme,
                )
                .mx(px(-6.))
                .px(px(6.))
                .py(px(4.))
                .rounded(self.theme.radius_control())
                .flex()
                .items_center()
                .justify_between()
                .hover(|row| row.bg(self.theme.account_menu_hover()))
                .on_click(cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.user_menu = false;
                    app.open_invite(cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            theme::icons::sparkles()
                                .size(px(14.))
                                .text_color(self.theme.muted()),
                        )
                        .child(
                            div()
                                .font(theme::ui_font())
                                .text_size(item_size)
                                .text_color(self.theme.ink())
                                .child(self.t("credits.balance")),
                        )
                        .child(
                            theme::icons::circle_help()
                                .size(px(13.))
                                .text_color(self.theme.muted()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .font(theme::ui_font())
                                .text_size(item_size)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.muted())
                                .child(credits.to_owned()),
                        )
                        .child(
                            theme::icons::chevron_right()
                                .size(px(14.))
                                .text_color(self.theme.muted()),
                        ),
                ),
            )
    }

    fn account_menu_row(
        &self,
        id: &'static str,
        icon: theme::icons::Icon,
        label: String,
        external: bool,
        cx: &Context<'_, Self>,
        action: impl Fn(&mut Self, &mut Context<'_, Self>) + 'static,
    ) -> impl IntoElement {
        let item_size = (self.theme.body_size() - px(1.)).max(px(12.));
        theme::interactive(id, label.clone(), &self.theme)
            .w_full()
            .h(px(34.))
            .px(px(8.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .gap(px(10.))
            .hover(|row| row.bg(self.theme.account_menu_hover()))
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                action(app, cx);
            }))
            .child(icon.size(px(15.)).text_color(self.theme.muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font(theme::ui_font())
                    .text_size(item_size)
                    .text_color(self.theme.ink())
                    .child(label),
            )
            .when(external, |row| {
                row.child(
                    theme::icons::arrow_up_right()
                        .size(px(13.))
                        .text_color(self.theme.muted()),
                )
            })
    }

    fn account_menu_sign_out(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let item_size = (self.theme.body_size() - px(1.)).max(px(12.));
        let label = self.t("dock.sign_out");
        theme::interactive("user-sign-out", label.clone(), &self.theme)
            .w_full()
            .h(px(34.))
            .px(px(8.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .gap(px(10.))
            .text_color(self.theme.danger())
            .hover(|row| row.bg(self.theme.account_menu_hover()))
            .on_click(cx.listener(|app, _event, _window, cx| {
                cx.stop_propagation();
                app.user_menu = false;
                app.sign_out(cx);
            }))
            .child(theme::icons::log_out().size(px(15.)))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(item_size)
                    .child(label),
            )
    }
}

fn account_menu_divider(theme: &flowy_ui::ResolvedTheme) -> impl IntoElement {
    div().my(px(4.)).mx(px(8.)).child(theme::h_divider(theme))
}

#[cfg(test)]
mod tests {
    use super::ACCOUNT_MENU_WIDTH;
    use crate::app::{
        Screen,
        test_support::{open_sized_app, settle_frames, test_root},
    };
    use gpui::{TestAppContext, px};
    use gpui_kit::test::TestQueryExt as _;

    #[gpui::test]
    fn account_menu_renders_refined_width_and_omits_about_row(
        cx: &TestAppContext,
    ) {
        let root = test_root("account-menu");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (about_label, home_label, docs_label) =
            app.update(&mut vcx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                app.user_menu = true;
                cx.notify();
                (
                    app.t("settings.about"),
                    app.t("dock.home"),
                    app.t("dock.docs"),
                )
            });
        settle_frames(&mut vcx);

        let bounds = vcx
            .debug_bounds("account-menu-bounds")
            .expect("account menu must paint when open");
        assert_eq!(bounds.size.width, px(ACCOUNT_MENU_WIDTH));

        vcx.update(|window, _| {
            assert!(
                window.find_all_by_label(&about_label).is_empty(),
                "About row must be removed from account menu"
            );
            assert!(
                !window.find_all_by_label(&home_label).is_empty(),
                "Home link must remain in account menu"
            );
            assert!(
                !window.find_all_by_label(&docs_label).is_empty(),
                "Docs link must remain in account menu"
            );
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
