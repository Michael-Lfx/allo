//! Stateless bottom-left Account Menu popover view.
//!
//! Responsibilities:
//! - Account identity header (deduplicated subtitle; never repeats display name)
//! - Plan & Credits inner card (`radius_tile`, compact `Small + pill` upgrade
//!   CTA, muted credits count with `?` icon)
//! - Compact grouped actions (`Account` / `Settings`, `Home ↗` / `Docs ↗`,
//!   `Sign Out`); About remains inside Settings rather than duplicating here.

use std::rc::Rc;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    App, Div, FontWeight, IntoElement, Pixels, Rgba, Window, div, prelude::*,
    px,
};

use super::shell_top_bar::avatar_mark;
use crate::i18n::I18n;
use crate::session::Session;

pub(in crate::app) const ACCOUNT_MENU_WIDTH: f32 = 274.0;

/// User interaction emitted by [`AccountMenuPopover`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum AccountMenuAction {
    Upgrade,
    OpenCredits,
    OpenAccount,
    OpenSettings,
    OpenPersonalization,
    OpenNotifications,
    OpenUpdates,
    OpenBoard,
    OpenEnvStatus,
    OpenHome,
    OpenDocs,
    SignOut,
}

/// Callback invoked when the user activates an item in [`AccountMenuPopover`].
pub(in crate::app) type AccountMenuActionHandler =
    Rc<dyn Fn(AccountMenuAction, &mut Window, &mut App) + 'static>;

/// Stateless `RenderOnce` bottom-left Account Menu popover card.
#[derive(IntoElement)]
pub(in crate::app) struct AccountMenuPopover {
    display_name: String,
    email: Option<String>,
    plan_label_key: &'static str,
    credits: String,
    unread_notifications: usize,
    env_needs_attention: bool,
    i18n: I18n,
    ui: UiContext,
    on_action: AccountMenuActionHandler,
}

impl AccountMenuPopover {
    pub(in crate::app) fn from_session(
        session: Option<&Session>,
        plan_label_key: &'static str,
        credits: String,
        i18n: I18n,
        ui: UiContext,
        on_action: AccountMenuActionHandler,
    ) -> Self {
        let display_name = session.map_or_else(
            || i18n.t("dock.user_fallback"),
            |s| s.display_name.clone(),
        );
        let email = session.map(|s| s.email.clone());
        Self {
            display_name,
            email,
            plan_label_key,
            credits,
            unread_notifications: 0,
            env_needs_attention: false,
            i18n,
            ui,
            on_action,
        }
    }

    pub(in crate::app) const fn with_badges(
        mut self,
        unread_notifications: usize,
        env_needs_attention: bool,
    ) -> Self {
        self.unread_notifications = unread_notifications;
        self.env_needs_attention = env_needs_attention;
        self
    }
}

impl RenderOnce for AccountMenuPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.ui.snapshot(cx);
        let initial =
            self.display_name.chars().next().unwrap_or('F').to_string();
        let subtitle = account_subtitle(
            &self.display_name,
            self.email.as_deref(),
            &self.i18n,
        );
        let plan_label = self.i18n.t(self.plan_label_key);
        let menu = theme::menu(
            "user-menu",
            self.i18n.t("dock.user_fallback"),
            &theme,
            &self.ui,
            cx,
        )
        .w(px(ACCOUNT_MENU_WIDTH))
        .rounded(theme.modal_radius())
        .p(px(8.))
        .gap(px(2.))
        .on_click(|_event, _window, cx| {
            cx.stop_propagation();
        })
        .child(account_menu_header(
            theme,
            &self.display_name,
            &initial,
            subtitle,
        ))
        .child(account_menu_plan_card(
            theme,
            plan_label,
            &self.credits,
            &self.i18n,
            &self.on_action,
        ))
        .child(account_menu_row(
            theme,
            "user-account",
            theme::icons::user(),
            self.i18n.t("settings.account"),
            false,
            AccountMenuAction::OpenAccount,
            &self.on_action,
        ))
        .child(account_menu_row(
            theme,
            "user-settings",
            theme::icons::sliders_horizontal(),
            self.i18n.t("dock.settings"),
            false,
            AccountMenuAction::OpenSettings,
            &self.on_action,
        ))
        .child(account_menu_row(
            theme,
            "user-personalization",
            theme::icons::book(),
            self.i18n.t("more.personal"),
            false,
            AccountMenuAction::OpenPersonalization,
            &self.on_action,
        ))
        .child(account_menu_divider())
        .child(account_menu_status_row(
            theme,
            "user-notifications",
            theme::icons::bell(),
            self.i18n.t("notifications.title"),
            if self.unread_notifications > 0 {
                RowStatus::Badge(self.unread_notifications.to_string())
            } else {
                RowStatus::None
            },
            AccountMenuAction::OpenNotifications,
            &self.on_action,
        ))
        .child(account_menu_row(
            theme,
            "user-updates",
            theme::icons::list(),
            self.i18n.t("dock.updates"),
            false,
            AccountMenuAction::OpenUpdates,
            &self.on_action,
        ))
        .child(account_menu_row(
            theme,
            "user-board",
            theme::icons::layout_grid(),
            self.i18n.t("dock.board"),
            false,
            AccountMenuAction::OpenBoard,
            &self.on_action,
        ))
        .child(account_menu_status_row(
            theme,
            "user-env-status",
            theme::icons::shield_check(),
            self.i18n.t("env.popover_title"),
            if self.env_needs_attention {
                RowStatus::AttentionDot
            } else {
                RowStatus::None
            },
            AccountMenuAction::OpenEnvStatus,
            &self.on_action,
        ))
        .child(account_menu_divider())
        .child(account_menu_row(
            theme,
            "user-home",
            theme::icons::house(),
            self.i18n.t("dock.home"),
            true,
            AccountMenuAction::OpenHome,
            &self.on_action,
        ))
        .child(account_menu_row(
            theme,
            "user-docs",
            theme::icons::book(),
            self.i18n.t("dock.docs"),
            true,
            AccountMenuAction::OpenDocs,
            &self.on_action,
        ))
        .child(account_menu_divider())
        .child(account_menu_sign_out(
            theme,
            &self.i18n,
            &self.on_action,
        ));
        #[cfg(test)]
        let menu = menu.debug_selector(|| "account-menu-bounds".to_owned());
        menu
    }
}

fn account_subtitle(name: &str, email: Option<&str>, i18n: &I18n) -> String {
    email
        .map(str::trim)
        .filter(|addr| !addr.is_empty() && *addr != name.trim())
        .map_or_else(|| i18n.t("dock.account_personal"), ToOwned::to_owned)
}

fn menu_text(size: Pixels, color: Rgba) -> Div {
    div()
        .font(theme::ui_font())
        .text_size(size)
        .text_color(color)
}

fn menu_item_size(theme: ResolvedTheme) -> Pixels {
    (theme.body_size() - px(1.)).max(px(12.))
}

fn account_menu_header(
    theme: ResolvedTheme,
    name: &str,
    initial: &str,
    subtitle: String,
) -> impl IntoElement + use<> {
    h_flex()
        .px(px(8.))
        .py(px(6.))
        .gap(px(10.))
        .child(avatar_mark(theme, initial))
        .child(
            v_flex()
                .flex_fill()
                .gap(px(1.))
                .child(
                    menu_text(theme.body_size(), theme.ink())
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(name.to_owned()),
                )
                .child(
                    menu_text(theme.caption_size(), theme.muted())
                        .line_height(px(16.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(subtitle),
                ),
        )
}

fn account_menu_plan_card(
    theme: ResolvedTheme,
    plan_label: String,
    credits: &str,
    i18n: &I18n,
    on_action: &AccountMenuActionHandler,
) -> impl IntoElement + use<> {
    let item_size = menu_item_size(theme);
    let on_upgrade = Rc::clone(on_action);
    let on_credits = Rc::clone(on_action);
    let credits_label = i18n.t("credits.balance");
    v_flex()
        .mx(px(2.))
        .my(px(4.))
        .px(px(12.))
        .py(px(10.))
        .rounded(theme.radius_tile())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.account_menu_surface())
        .gap(px(6.))
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(
                    menu_text(theme.body_size(), theme.ink())
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(plan_label),
                )
                .child(
                    theme::Button::new(
                        "user-upgrade",
                        i18n.t("studio.upgrade"),
                    )
                    .primary()
                    .size(theme::ControlSize::Small)
                    .pill(true)
                    .on_click(move |_event, window, cx| {
                        cx.stop_propagation();
                        on_upgrade(AccountMenuAction::Upgrade, window, cx);
                    }),
                ),
        )
        .child(
            theme::interactive("user-credits", credits_label.clone(), &theme)
                .mx(px(-6.))
                .px(px(6.))
                .py(px(4.))
                .rounded(theme.radius_control())
                .h_flex()
                .justify_between()
                .hover(move |row| row.bg(theme.account_menu_hover()))
                .on_click(move |_event, window, cx| {
                    cx.stop_propagation();
                    on_credits(AccountMenuAction::OpenCredits, window, cx);
                })
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(
                            theme::icons::sparkles()
                                .size(px(14.))
                                .text_color(theme.muted()),
                        )
                        .child(
                            menu_text(item_size, theme.ink())
                                .child(credits_label),
                        )
                        .child(
                            theme::icons::circle_help()
                                .size(px(13.))
                                .text_color(theme.muted()),
                        ),
                )
                .child(
                    h_flex()
                        .gap(px(4.))
                        .child(
                            menu_text(item_size, theme.muted())
                                .font_weight(FontWeight::MEDIUM)
                                .child(credits.to_owned()),
                        )
                        .child(
                            theme::icons::chevron_right()
                                .size(px(14.))
                                .text_color(theme.muted()),
                        ),
                ),
        )
}

fn account_menu_row(
    theme: ResolvedTheme,
    id: &'static str,
    icon: theme::icons::Icon,
    label: String,
    external: bool,
    action: AccountMenuAction,
    on_action: &AccountMenuActionHandler,
) -> impl IntoElement + use<> {
    let item_size = menu_item_size(theme);
    let on_click = Rc::clone(on_action);
    theme::interactive(id, label.clone(), &theme)
        .w_full()
        .h(px(34.))
        .px(px(8.))
        .rounded(theme.radius_control())
        .h_flex()
        .gap(px(10.))
        .hover(move |row| row.bg(theme.account_menu_hover()))
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            on_click(action, window, cx);
        })
        .child(icon.size(px(15.)).text_color(theme.muted()))
        .child(menu_text(item_size, theme.ink()).flex_fill().child(label))
        .when(external, |row| {
            row.child(
                theme::icons::arrow_up_right()
                    .size(px(13.))
                    .text_color(theme.muted()),
            )
        })
}

enum RowStatus {
    None,
    Badge(String),
    AttentionDot,
}

fn account_menu_status_row(
    theme: ResolvedTheme,
    id: &'static str,
    icon: theme::icons::Icon,
    label: String,
    status: RowStatus,
    action: AccountMenuAction,
    on_action: &AccountMenuActionHandler,
) -> impl IntoElement + use<> {
    let item_size = menu_item_size(theme);
    let on_click = Rc::clone(on_action);
    let (badge, attention_dot) = match status {
        RowStatus::None => (None, false),
        RowStatus::Badge(count) => (Some(count), false),
        RowStatus::AttentionDot => (None, true),
    };
    theme::interactive(id, label.clone(), &theme)
        .w_full()
        .h(px(34.))
        .px(px(8.))
        .rounded(theme.radius_control())
        .h_flex()
        .gap(px(10.))
        .hover(move |row| row.bg(theme.account_menu_hover()))
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            on_click(action, window, cx);
        })
        .child(icon.size(px(15.)).text_color(theme.muted()))
        .child(menu_text(item_size, theme.ink()).flex_fill().child(label))
        .when_some(badge, |row, count| {
            row.child(theme::top_bar_badge(count, &theme))
        })
        .when(attention_dot, |row| {
            row.child(
                div()
                    .size(px(7.))
                    .flex_none()
                    .rounded(theme.radius_pill())
                    .bg(theme.status_attention()),
            )
        })
}

fn account_menu_sign_out(
    theme: ResolvedTheme,
    i18n: &I18n,
    on_action: &AccountMenuActionHandler,
) -> impl IntoElement + use<> {
    let item_size = menu_item_size(theme);
    let label = i18n.t("dock.sign_out");
    let on_click = Rc::clone(on_action);
    theme::interactive("user-sign-out", label.clone(), &theme)
        .w_full()
        .h(px(34.))
        .px(px(8.))
        .rounded(theme.radius_control())
        .h_flex()
        .gap(px(10.))
        .text_color(theme.danger())
        .hover(move |row| row.bg(theme.account_menu_hover()))
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            on_click(AccountMenuAction::SignOut, window, cx);
        })
        .child(theme::icons::log_out().size(px(15.)))
        .child(
            div()
                .font(theme::ui_font())
                .text_size(item_size)
                .child(label),
        )
}

fn account_menu_divider() -> impl IntoElement {
    div().my(px(4.)).mx(px(8.)).child(theme::h_divider())
}

#[cfg(test)]
mod tests {
    use super::account_subtitle;
    use crate::i18n::{I18n, Locale};

    #[test]
    fn account_subtitle_deduplicates_email_matching_display_name() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        let fallback = i18n.t("dock.account_personal");
        assert_eq!(
            account_subtitle("Alice", Some("alice@example.com"), &i18n),
            "alice@example.com"
        );
        assert_eq!(
            account_subtitle(
                "alice@example.com",
                Some(" alice@example.com "),
                &i18n
            ),
            fallback
        );
        assert_eq!(account_subtitle("Alice", Some("   "), &i18n), fallback);
        assert_eq!(account_subtitle("Alice", None, &i18n), fallback);
    }
}

#[cfg(test)]
#[path = "account_menu_tests.rs"]
mod gpui_tests;
