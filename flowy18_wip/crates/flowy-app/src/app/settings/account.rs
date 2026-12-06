//! Pure Settings Account page presentation (profile row, plan & credits card,
//! account management rows, and sign-out trigger).

use flowy_studio::CreditsViewState;
use flowy_ui as theme;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{ClipboardItem, Entity, FontWeight, div, prelude::*, px};

use super::controller::{SettingsController, SettingsEvent};
use super::modal::initial_mark;
use crate::i18n::I18n;
use crate::prefs::Plan;
use crate::session::Session;

/// Inputs required to render the Settings Account page.
pub(super) struct AccountBodyProps<'a> {
    pub(super) settings: &'a Entity<SettingsController>,
    pub(super) session: Option<&'a Session>,
    pub(super) plan: Plan,
    pub(super) credits: &'a CreditsViewState,
    pub(super) i18n: &'a I18n,
    pub(super) theme: ResolvedTheme,
}

pub(super) fn render_account_body(props: AccountBodyProps<'_>) -> gpui::Div {
    let i18n = props.i18n;
    let name = props.session.map_or_else(
        || i18n.t("dock.user_fallback"),
        |session| session.display_name.clone(),
    );
    let initial = name.chars().next().unwrap_or('F').to_string();
    let email = props
        .session
        .map_or_default(|session| session.email.clone());
    let user_id = props
        .session
        .and_then(|session| session.user_id)
        .map_or_else(|| "—".into(), |id| id.to_string());

    let copy_target = props.settings.clone();
    let copied_id = user_id.clone();
    let copy_row = theme::SettingRow::new(
        i18n.t("settings.user_id"),
        theme::Button::new("account-copy-id", i18n.t("settings.copy"))
            .size(theme::ControlSize::Small)
            .min_width(px(72.))
            .on_click(move |_event, _window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    copied_id.clone(),
                ));
                copy_target.update(cx, |_, cx| {
                    SettingsController::emit_event(
                        SettingsEvent::Notice("more.copied"),
                        cx,
                    );
                });
            }),
    )
    .description(user_id);

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(account_profile_row(
            props.settings,
            &name,
            &initial,
            i18n,
            props.theme,
        ))
        .child(account_plan_card(&props))
        .child(
            theme::SettingSection::new("")
                .top_divider()
                .child(notice_button_row(
                    props.settings,
                    i18n.t("settings.email"),
                    email,
                    "account-change-email",
                    i18n.t("settings.change"),
                    false,
                    "notice.account_change_later",
                ))
                .child(copy_row)
                .child(notice_button_row(
                    props.settings,
                    i18n.t("settings.login_methods"),
                    i18n.t("settings.login_methods_help"),
                    "account-login-methods",
                    i18n.t("settings.manage"),
                    false,
                    "notice.account_manage_later",
                ))
                .child(notice_button_row(
                    props.settings,
                    i18n.t("settings.connected_devices"),
                    i18n.t("settings.connected_devices_help"),
                    "account-devices",
                    i18n.t("settings.manage"),
                    false,
                    "notice.account_manage_later",
                ))
                .child(notice_button_row(
                    props.settings,
                    i18n.t("settings.delete_account"),
                    i18n.t("settings.delete_account_help"),
                    "account-delete",
                    i18n.t("settings.delete_account"),
                    true,
                    "notice.account_delete_later",
                )),
        )
}

fn notice_button_row(
    settings: &Entity<SettingsController>,
    title: String,
    description: String,
    button_id: &'static str,
    button_label: String,
    danger: bool,
    notice_key: &'static str,
) -> impl IntoElement {
    let target = settings.clone();
    let mut button = theme::Button::new(button_id, button_label)
        .size(theme::ControlSize::Small)
        .min_width(px(72.))
        .on_click(move |_event, _window, cx| {
            target.update(cx, |_, cx| {
                SettingsController::emit_event(
                    SettingsEvent::Notice(notice_key),
                    cx,
                );
            });
        });
    if danger {
        button = button.danger();
    }
    theme::SettingRow::new(title, button).description(description)
}

fn account_profile_row(
    settings: &Entity<SettingsController>,
    name: &str,
    initial: &str,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let helper_size = theme.helper_size();
    let target = settings.clone();
    let name_block = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .font(theme::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(theme.muted())
                .child(theme::selectable::label(i18n.t("settings.full_name"))),
        )
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.control_line_height())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(theme::selectable::label(name.to_string())),
        );
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(16.))
        .child(initial_mark(theme, initial, px(56.)))
        .child(name_block)
        .child(
            theme::IconButton::new(
                "account-sign-out",
                i18n.t("dock.sign_out"),
                theme::icons::log_out().size(px(16.)),
            )
            .size(theme::ControlSize::Small)
            .on_click(move |_event, _window, cx| {
                target.update(cx, |_, cx| {
                    SettingsController::emit_event(
                        SettingsEvent::SignOutRequested,
                        cx,
                    );
                });
            }),
        )
}

fn account_plan_card(props: &AccountBodyProps<'_>) -> impl IntoElement {
    let i18n = props.i18n;
    let theme = props.theme;
    let credits_label = props.credits.format_label(|k| i18n.t(k));
    let (free_label, daily_label, daily_note) = match props.credits {
        CreditsViewState::Ready { free, daily, .. } => {
            let free = free.map_or_else(
                || credits_label.clone(),
                flowy_studio::grouped_credits,
            );
            let daily = daily.map(flowy_studio::grouped_credits);
            let note = daily.as_ref().map(|count| {
                i18n.tf("credits.daily_note", &[("count", count.as_str())])
            });
            (free, daily.unwrap_or_else(|| "—".into()), note)
        }
        _ => (
            credits_label,
            "—".into(),
            Some(i18n.t("credits.unavailable")),
        ),
    };
    let helper_size = theme.helper_size();
    let upgrade_target = props.settings.clone();
    let plan_badge = div()
        .px(px(8.))
        .py(px(4.))
        .rounded(theme.radius_control())
        .bg(theme.soft())
        .font(theme::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .child(theme::selectable::label(i18n.t(props.plan.label_key())));
    let upgrade_btn =
        theme::Button::new("account-upgrade", i18n.t("studio.upgrade"))
            .primary()
            .size(theme::ControlSize::Small)
            .min_width(px(72.))
            .on_click(move |_event, _window, cx| {
                upgrade_target.update(cx, |_, cx| {
                    SettingsController::emit_event(
                        SettingsEvent::Notice("notice.upgrade_later"),
                        cx,
                    );
                });
            });

    div()
        .w_full()
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.card())
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(plan_badge)
                .child(upgrade_btn),
        )
        .child(
            div()
                .flex()
                .gap(px(32.))
                .child(account_credit_stat(
                    theme,
                    free_label,
                    i18n.t("credits.free"),
                    None,
                ))
                .child(account_credit_stat(
                    theme,
                    daily_label,
                    i18n.t("credits.daily"),
                    daily_note,
                )),
        )
}

fn account_credit_stat(
    theme: ResolvedTheme,
    value: String,
    label: String,
    note: Option<String>,
) -> impl IntoElement {
    let helper_size = theme.helper_size();
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.page_title_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .child(theme::selectable::label(value)),
        )
        .child(
            div()
                .font(theme::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(theme.muted())
                .child(theme::selectable::label(label)),
        )
        .when_some(note, |col, note| {
            col.child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(theme.muted())
                    .child(theme::selectable::label(note)),
            )
        })
}
