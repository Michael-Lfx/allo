mod appearance;
pub(super) mod invite;

use super::FlowyApp;
use crate::i18n::Locale;
use flowy_ui as theme;
use gpui::{
    ClipboardItem, Context, FontWeight, Pixels, SharedString, Window, div,
    prelude::*, px,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Account,
    General,
    Appearance,
    Data,
    About,
}

impl Page {
    const fn key(self) -> &'static str {
        match self {
            Self::Account => "settings.account",
            Self::General => "settings.general",
            Self::Appearance => "settings.appearance",
            Self::Data => "settings.data",
            Self::About => "settings.about",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Picker {
    None,
    Language,
    Accent,
    Density,
}

const TOP: &[Page] = &[Page::Account];

const GROUPS: &[(&str, &[Page])] = &[
    (
        "settings.group_settings",
        &[Page::General, Page::Appearance],
    ),
    ("settings.group_data", &[Page::Data]),
];

const BOTTOM: &[Page] = &[Page::About];

impl FlowyApp {
    pub(super) fn open_settings_page(
        &mut self,
        page: Page,
        cx: &mut Context<'_, Self>,
    ) {
        self.activate_dialog(super::state::ActiveDialog::Settings, cx);
        self.settings.page = page;
        self.settings.picker = Picker::None;
        if page == Page::About {
            self.mark_current_ota_notification_read(cx);
        }
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, cx: &mut Context<'_, Self>) {
        self.active_dialog = super::state::ActiveDialog::None;
        self.settings.picker = Picker::None;
        cx.notify();
    }

    fn choose_locale(&mut self, locale: Locale, cx: &mut Context<'_, Self>) {
        self.prefs.locale = locale;
        self.i18n.set_locale(locale);
        let i18n = self.i18n.clone();
        self.studio.update(cx, |panel, cx| {
            panel.sync_i18n(i18n, cx);
        });
        self.sync_studio_skills(cx);
        let i18n = self.i18n.clone();
        self.library
            .update(cx, |panel, cx| panel.set_i18n(i18n, cx));
        self.sync_artifact_preview_locale(cx);
        self.settings.picker = Picker::None;
        self.prefs.save(self.store.root());
        cx.notify();
    }

    fn toggle_pref(&mut self, which: PrefToggle, cx: &mut Context<'_, Self>) {
        match which {
            PrefToggle::Notify => {
                self.prefs.notify_browser = !self.prefs.notify_browser;
            }
            PrefToggle::Telemetry => {
                self.prefs.telemetry_opt_out = !self.prefs.telemetry_opt_out;
                if let Some(telemetry) = crate::telemetry() {
                    telemetry.set_opt_out(self.prefs.telemetry_opt_out);
                }
            }
            PrefToggle::LaunchAtLogin => {
                self.prefs.launch_at_login = !self.prefs.launch_at_login;
                let _ = flowy_shell::set_autostart(self.prefs.launch_at_login);
            }
        }
        self.prefs.save(self.store.root());
        cx.notify();
    }

    pub(super) fn settings_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let query = self.settings.query.read(cx).value().trim().to_string();
        let mut shell = theme::SplitModalShell::new(
            "settings-panel",
            self.t("settings.general"),
        )
        .layer_id("settings-layer")
        .size(theme::ModalSize::Large)
        .rail_header(self.settings_rail_header(cx))
        .rail_nav(self.settings_links(&query, cx))
        .rail_scroll_a11y_label(self.t("a11y.scroll_settings_nav"))
        .title(self.t(self.settings.page.key()))
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _event, _window, cx| {
                app.close_settings(cx);
            }),
        )
        .body(self.settings_body(cx));
        if let Some(label) = self.settings_body_scroll_a11y() {
            shell = shell.body_scroll_a11y_label(label);
        }
        #[cfg(test)]
        let shell = shell
            .debug_selector("settings-panel-bounds")
            .rail_debug_selector("settings-rail-bounds")
            .pane_debug_selector("settings-pane-bounds");
        shell.render(&self.theme, &self.ui, cx)
    }

    fn settings_body_scroll_a11y(&self) -> Option<String> {
        match self.settings.page {
            Page::Appearance => Some(self.t("a11y.scroll_appearance")),
            Page::Account => Some(self.t("a11y.scroll_settings_account")),
            Page::General | Page::Data | Page::About => None,
        }
    }

    fn settings_rail_header(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let name = self.auth.session.as_ref().map_or_else(
            || self.t("dock.user_fallback"),
            |session| session.display_name.clone(),
        );
        let initial = name.chars().next().unwrap_or('F').to_string();
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(self.profile_block(&name, &initial, cx))
            .child(self.settings_search(cx))
            .child(div().px(px(12.)).child(theme::h_divider(&self.theme)))
    }

    fn profile_block(
        &self,
        name: &str,
        initial: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let plan_key = self.studio.read(cx).plan.label_key();
        let helper_size = self.theme.helper_size();
        div()
            .w_full()
            .px(px(12.))
            .pt(px(14.))
            .pb(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(initial_mark(&self.theme, initial, px(32.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(self.theme.control_line_height())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(theme::selectable::label(name.to_string())),
                    )
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(helper_size)
                            .line_height(helper_size * 1.5)
                            .text_color(self.theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(theme::selectable::label(self.t(plan_key))),
                    ),
            )
    }

    fn settings_search(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        div().w_full().px(px(12.)).pb(px(10.)).child(
            theme::SearchField::new(
                "settings-search",
                self.t("settings.search"),
                self.settings.query.clone(),
            )
            .placeholder(self.t("settings.search"))
            .clear_button(
                self.t("library.clear_search"),
                cx.listener(|app, _event, _window, cx| {
                    app.set_input_text(&app.settings.query, "", cx);
                    cx.notify();
                }),
            )
            .render(&self.theme, cx),
        )
    }

    fn settings_links(
        &self,
        query: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut column = div().w_full().flex().flex_col().gap(px(2.));
        let mut any_visible = false;
        if group_visible(self, TOP, query) {
            any_visible = true;
            column = column.child(self.link_list(TOP, query, cx));
        }
        for (title, pages) in GROUPS {
            if !group_visible(self, pages, query) {
                continue;
            }
            any_visible = true;
            column = column
                .child(group_label(&self.theme, &self.t(title)))
                .child(self.link_list(pages, query, cx));
        }
        if group_visible(self, BOTTOM, query) {
            any_visible = true;
            column = column
                .child(
                    div()
                        .my(px(8.))
                        .px(px(4.))
                        .child(theme::h_divider(&self.theme)),
                )
                .child(self.link_list(BOTTOM, query, cx));
        }
        if !any_visible {
            let helper_size = self.theme.helper_size();
            let empty = div()
                .px(px(10.))
                .py(px(12.))
                .font(theme::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(self.theme.muted())
                .whitespace_normal()
                .child(theme::selectable::label(self.t("search.empty")));
            #[cfg(test)]
            let empty =
                empty.debug_selector(|| "settings-search-empty".to_owned());
            column = column.child(empty);
        }
        column
    }

    fn link_list(
        &self,
        pages: &[Page],
        query: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut list = div().w_full().flex().flex_col().gap(px(2.));
        for page in pages {
            let label = self.t(page.key());
            if !matches_query(&label, query) {
                continue;
            }
            let selected = self.settings.page == *page;
            list = list.child(self.nav_link(*page, label, selected, cx));
        }
        list
    }

    fn nav_link(
        &self,
        page: Page,
        label: String,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = SharedString::from(format!("settings-{}", page.key()));
        let hover_bg = self.theme.dock_hover();
        let hover_ink = self.theme.ink();
        // Omit `Role::MenuItemRadio`, `.aria_toggled(...)`, and `.aria_selected(...)`
        // so `accesskit_consumer::is_invocable()` keeps Windows UIA InvokePattern.
        let link = theme::interactive(id, label.clone(), &self.theme)
            .w_full()
            .h(self.theme.control_height(theme::ControlSize::Medium))
            .px(px(10.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .font(theme::ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.control_line_height())
            .font_weight(if selected {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if selected {
                self.theme.ink()
            } else {
                self.theme.muted()
            })
            .bg(if selected {
                self.theme.dock_selected()
            } else {
                self.theme.dock()
            })
            .when(!selected, move |row| {
                row.hover(move |style| style.bg(hover_bg).text_color(hover_ink))
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |app, _event, _window, cx| {
                app.settings.page = page;
                app.settings.picker = Picker::None;
                if page == Page::About {
                    app.mark_current_ota_notification_read(cx);
                }
                cx.notify();
            }));
        #[cfg(test)]
        let link =
            link.debug_selector(move || format!("settings-nav-{}", page.key()));
        link
    }

    fn settings_body(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        match self.settings.page {
            Page::Account => return self.account_body(cx).into_any_element(),
            Page::Appearance => {
                return self.appearance_body(cx).into_any_element();
            }
            Page::About => return self.about_body(cx).into_any_element(),
            Page::Data => return self.data_body(cx).into_any_element(),
            Page::General => {}
        }
        let language_control = theme::anchor_trigger(
            theme::SelectField::new(
                "language-button",
                self.t("settings.language"),
                Locale::endonym(self.i18n.locale()).to_string(),
            )
            .width(px(220.))
            .expanded(self.settings.picker == Picker::Language)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.settings.picker =
                        if app.settings.picker == Picker::Language {
                            Picker::None
                        } else {
                            Picker::Language
                        };
                    cx.notify();
                }),
            ),
            "language-button",
            &self.ui,
        );
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                theme::SettingSection::new("")
                    .child(
                        theme::SettingRow::new(
                            self.t("settings.language"),
                            language_control,
                        )
                        .render(&self.theme),
                    )
                    .child(self.toggle_row(
                        "pref-notify",
                        "settings.notify",
                        self.prefs.notify_browser,
                        PrefToggle::Notify,
                        cx,
                    ))
                    .child(self.toggle_row(
                        "pref-launch",
                        "settings.launch_at_login",
                        self.prefs.launch_at_login,
                        PrefToggle::LaunchAtLogin,
                        cx,
                    ))
                    .render(&self.theme),
            )
            .into_any_element()
    }

    pub(super) fn language_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut list = theme::scroll_area("language-menu-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_language_menu"))
            .w_full()
            .max_h_viewport(px(320.))
            .scrollbar_inset(px(6.))
            .viewport_style(|s| s.p_1().flex().flex_col().gap(px(2.)));
        let hover_bg = self.theme.soft();
        for locale in Locale::ALL {
            let selected = self.i18n.locale() == locale;
            let id = SharedString::from(format!("locale-{}", locale.code()));
            list = list.child(
                // Keep Role::MenuItem (never MenuItemRadio) so Windows UIA keeps InvokePattern.
                theme::menu_item(
                    id,
                    locale.endonym(),
                    false,
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        app.choose_locale(locale, cx);
                    }),
                )
                .w_full()
                .h(self.theme.control_height(theme::ControlSize::Medium))
                .px(px(10.))
                .rounded(self.theme.radius_control())
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .line_height(self.theme.control_line_height())
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .whitespace_nowrap()
                .bg(if selected {
                    self.theme.dock_selected()
                } else {
                    self.theme.card()
                })
                .when(!selected, move |row| {
                    row.hover(move |style| style.bg(hover_bg))
                })
                .when(selected, |row| {
                    row.child(
                        theme::icons::check()
                            .size(px(14.))
                            .flex_none()
                            .text_color(self.theme.accent()),
                    )
                }),
            );
        }
        theme::menu(
            "language-menu",
            self.t("settings.language"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(240.))
        .p_0()
        .overflow_hidden()
        .child(list)
    }

    fn toggle_row(
        &self,
        id: &'static str,
        key: &'static str,
        on: bool,
        which: PrefToggle,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        theme::SettingRow::new(
            self.t(key),
            theme::Switch::new(id, self.t(key), on).render(
                &self.theme,
                cx.listener(move |app, _event, _window, cx| {
                    app.toggle_pref(which, cx);
                }),
            ),
        )
        .render(&self.theme)
    }
}

#[derive(Clone, Copy)]
enum PrefToggle {
    Notify,
    Telemetry,
    LaunchAtLogin,
}

impl FlowyApp {
    fn account_body(&self, cx: &Context<'_, Self>) -> gpui::Div {
        let name = self.auth.session.as_ref().map_or_else(
            || self.t("dock.user_fallback"),
            |session| session.display_name.clone(),
        );
        let initial = name.chars().next().unwrap_or('F').to_string();
        let email = self
            .auth
            .session
            .as_ref()
            .map_or_default(|session| session.email.clone());
        let user_id = self
            .auth
            .session
            .as_ref()
            .and_then(|session| session.user_id)
            .map_or_else(|| "—".into(), |id| id.to_string());
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(self.account_profile_row(&name, &initial, cx))
            .child(self.account_plan_card(cx))
            .child(
                theme::SettingSection::new("")
                    .top_divider()
                    .child(
                        theme::SettingRow::new(
                            self.t("settings.email"),
                            theme::Button::new(
                                "account-change-email",
                                self.t("settings.change"),
                            )
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .render(
                                &self.theme,
                                cx.listener(|app, _, _, cx| {
                                    app.note("notice.account_change_later", cx);
                                }),
                            ),
                        )
                        .description(email)
                        .render(&self.theme),
                    )
                    .child(
                        theme::SettingRow::new(
                            self.t("settings.user_id"),
                            theme::Button::new(
                                "account-copy-id",
                                self.t("settings.copy"),
                            )
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .render(
                                &self.theme,
                                cx.listener({
                                    let copied_id = user_id.clone();
                                    move |app, _, _, cx| {
                                        cx.write_to_clipboard(
                                            ClipboardItem::new_string(
                                                copied_id.clone(),
                                            ),
                                        );
                                        app.note("more.copied", cx);
                                    }
                                }),
                            ),
                        )
                        .description(user_id)
                        .render(&self.theme),
                    )
                    .child(
                        theme::SettingRow::new(
                            self.t("settings.login_methods"),
                            theme::Button::new(
                                "account-login-methods",
                                self.t("settings.manage"),
                            )
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .render(
                                &self.theme,
                                cx.listener(|app, _, _, cx| {
                                    app.note("notice.account_manage_later", cx);
                                }),
                            ),
                        )
                        .description(self.t("settings.login_methods_help"))
                        .render(&self.theme),
                    )
                    .child(
                        theme::SettingRow::new(
                            self.t("settings.connected_devices"),
                            theme::Button::new(
                                "account-devices",
                                self.t("settings.manage"),
                            )
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .render(
                                &self.theme,
                                cx.listener(|app, _, _, cx| {
                                    app.note("notice.account_manage_later", cx);
                                }),
                            ),
                        )
                        .description(self.t("settings.connected_devices_help"))
                        .render(&self.theme),
                    )
                    .child(
                        theme::SettingRow::new(
                            self.t("settings.delete_account"),
                            theme::Button::new(
                                "account-delete",
                                self.t("settings.delete_account"),
                            )
                            .variant(theme::ControlVariant::Danger)
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .render(
                                &self.theme,
                                cx.listener(|app, _, _, cx| {
                                    app.note("notice.account_delete_later", cx);
                                }),
                            ),
                        )
                        .description(self.t("settings.delete_account_help"))
                        .render(&self.theme),
                    )
                    .render(&self.theme),
            )
    }

    fn account_profile_row(
        &self,
        name: &str,
        initial: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let helper_size = self.theme.helper_size();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(initial_mark(&self.theme, initial, px(56.)))
            .child(
                div()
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
                            .text_color(self.theme.muted())
                            .child(theme::selectable::label(
                                self.t("settings.full_name"),
                            )),
                    )
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(self.theme.control_line_height())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(theme::selectable::label(name.to_string())),
                    ),
            )
            .child(
                theme::IconButton::new(
                    "account-sign-out",
                    self.t("dock.sign_out"),
                    theme::icons::log_out().size(px(16.)),
                )
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(|app, _, _, cx| {
                        app.sign_out(cx);
                    }),
                ),
            )
    }

    fn account_plan_card(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let plan_key = studio.plan.label_key();
        let (free_label, daily_label, daily_note) = match &studio.credits {
            flowy_studio::CreditsViewState::Ready { free, daily, .. } => {
                let free = free.map_or_else(
                    || studio.credits_label(),
                    flowy_studio::grouped_credits,
                );
                let daily = daily.map(flowy_studio::grouped_credits);
                let note = daily.as_ref().map(|count| {
                    self.tf("credits.daily_note", &[("count", count)])
                });
                (free, daily.unwrap_or_else(|| "—".into()), note)
            }
            _ => (
                studio.credits_label(),
                "—".into(),
                Some(self.t("credits.unavailable")),
            ),
        };
        let helper_size = self.theme.helper_size();
        div()
            .w_full()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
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
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.soft())
                            .font(theme::ui_font())
                            .text_size(helper_size)
                            .line_height(helper_size * 1.5)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(theme::selectable::label(self.t(plan_key))),
                    )
                    .child(
                        theme::Button::new(
                            "account-upgrade",
                            self.t("studio.upgrade"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .min_width(px(72.))
                        .render(
                            &self.theme,
                            cx.listener(|app, _, _, cx| {
                                app.note("notice.upgrade_later", cx);
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(32.))
                    .child(self.account_credit_stat(
                        free_label,
                        self.t("credits.free"),
                        None,
                    ))
                    .child(self.account_credit_stat(
                        daily_label,
                        self.t("credits.daily"),
                        daily_note,
                    )),
            )
    }

    fn account_credit_stat(
        &self,
        value: String,
        label: String,
        note: Option<String>,
    ) -> impl IntoElement {
        let helper_size = self.theme.helper_size();
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.page_title_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(theme::selectable::label(value)),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(self.theme.muted())
                    .child(theme::selectable::label(label)),
            )
            .when_some(note, |col, note| {
                col.child(
                    div()
                        .font(theme::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .text_color(self.theme.muted())
                        .child(theme::selectable::label(note)),
                )
            })
    }

    fn data_body(&self, cx: &Context<'_, Self>) -> gpui::Div {
        div().w_full().flex().flex_col().child(
            theme::SettingSection::new("")
                .child(
                    theme::SettingRow::new(
                        self.t("settings.telemetry"),
                        theme::Switch::new(
                            "pref-telemetry",
                            self.t("settings.telemetry"),
                            !self.prefs.telemetry_opt_out,
                        )
                        .render(
                            &self.theme,
                            cx.listener(|app, _event, _window, cx| {
                                app.toggle_pref(PrefToggle::Telemetry, cx);
                            }),
                        ),
                    )
                    .description(self.t("settings.telemetry_help"))
                    .render(&self.theme),
                )
                .child(
                    theme::SettingRow::new(
                        self.t("settings.local_data"),
                        theme::Button::new(
                            "data-open-folder",
                            self.t("settings.open_folder"),
                        )
                        .size(theme::ControlSize::Small)
                        .min_width(px(72.))
                        .render(
                            &self.theme,
                            cx.listener(|app, _, _, cx| {
                                let root = app.store.root();
                                let _ = std::fs::create_dir_all(root);
                                cx.open_with_system(root);
                            }),
                        ),
                    )
                    .description(self.t("settings.local_data_help"))
                    .render(&self.theme),
                )
                .render(&self.theme),
        )
    }
}

fn group_visible(app: &FlowyApp, pages: &[Page], query: &str) -> bool {
    pages
        .iter()
        .any(|page| matches_query(&app.t(page.key()), query))
}

fn matches_query(label: &str, query: &str) -> bool {
    query.is_empty() || label.to_lowercase().contains(&query.to_lowercase())
}

fn group_label(
    theme: &flowy_ui::ResolvedTheme,
    text: &str,
) -> impl IntoElement {
    let helper_size = theme.helper_size();
    div()
        .px(px(10.))
        .pt(px(12.))
        .pb(px(4.))
        .font(theme::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .text_color(theme.muted())
        .child(theme::selectable::label(text.to_string()))
}

fn initial_mark(
    theme: &flowy_ui::ResolvedTheme,
    initial: &str,
    size: Pixels,
) -> impl IntoElement {
    div()
        .size(size)
        .flex_none()
        .rounded_full()
        .bg(theme.fill())
        .text_color(theme.on_fill())
        .flex()
        .items_center()
        .justify_center()
        .font(theme::ui_font())
        .text_size(if size > px(40.) {
            theme.page_title_size()
        } else {
            theme.body_size()
        })
        .font_weight(FontWeight::MEDIUM)
        .child(initial.to_string())
}

#[cfg(test)]
mod nav_click_tests {
    use super::{Page, Picker};
    use crate::app::{
        FlowyApp, Screen, SessionStore,
        test_support::{open_sized_app, settle_frames, test_root},
    };
    use crate::i18n::Locale;
    use flowy_ui::{
        ControlSize, MODAL_VIEWPORT_INSET, ModalSize, SPLIT_MODAL_RAIL_WIDTH,
    };
    use gpui::{
        AppContext as _, Modifiers, MouseButton, TestAppContext, point, px,
    };
    use gpui_kit::test::TestQueryExt as _;

    #[gpui::test]
    fn clicking_settings_nav_link_switches_page(cx: &mut TestAppContext) {
        let root = test_root("nav");
        let (app, cx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.open_settings_page(Page::General, cx);
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let appearance = cx
            .debug_bounds("settings-nav-settings.appearance")
            .expect("appearance nav link must render with bounds");
        cx.simulate_click(appearance.center(), Modifiers::none());
        cx.run_until_parked();
        cx.read_entity(&app, |app, _| {
            assert_eq!(app.settings.page, Page::Appearance);
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn split_modal_shell_geometry_and_tab_stability_across_all_pages(
        cx: &TestAppContext,
    ) {
        let root = test_root("split-geometry");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.open_settings_page(Page::General, cx);
        });
        settle_frames(&mut vcx);

        let (radius, vp) = (
            app.read_with(&vcx, |app, _| app.theme.modal_radius()),
            vcx.update(|window, _| window.viewport_size()),
        );
        assert_eq!(radius, px(16.));

        let panel0 = vcx
            .debug_bounds("settings-panel-bounds")
            .expect("settings panel bounds");
        let rail0 = vcx
            .debug_bounds("settings-rail-bounds")
            .expect("settings rail bounds");
        let pane0 = vcx
            .debug_bounds("settings-pane-bounds")
            .expect("settings pane bounds");

        assert!(
            panel0.left() >= MODAL_VIEWPORT_INSET - px(0.5)
                && panel0.right() <= vp.width - MODAL_VIEWPORT_INSET + px(0.5)
                && panel0.top() >= MODAL_VIEWPORT_INSET - px(0.5)
                && panel0.bottom()
                    <= vp.height - MODAL_VIEWPORT_INSET + px(0.5),
            "settings modal must respect 24px viewport inset: {panel0:?}"
        );
        assert!(
            (panel0.center().x - vp.width / 2.).abs() <= px(1.)
                && (panel0.center().y - vp.height / 2.).abs() <= px(1.),
            "settings modal must be centered: {panel0:?} vs {vp:?}"
        );
        assert!(
            (panel0.size.width - ModalSize::Large.max_width()).abs() <= px(1.),
            "settings modal width expected 960px, got {:?}",
            panel0.size.width
        );
        assert!(
            (rail0.size.width - SPLIT_MODAL_RAIL_WIDTH).abs() <= px(1.),
            "settings rail width expected 224px, got {:?}",
            rail0.size.width
        );
        assert!(
            pane0.left() >= rail0.right(),
            "right pane must sit right of rail + v_divider"
        );

        for page in [Page::Account, Page::Appearance, Page::Data, Page::About] {
            app.update(&mut vcx, |app, cx| {
                app.open_settings_page(page, cx);
            });
            settle_frames(&mut vcx);
            let panel = vcx
                .debug_bounds("settings-panel-bounds")
                .expect("panel bounds on tab switch");
            let rail = vcx
                .debug_bounds("settings-rail-bounds")
                .expect("rail bounds on tab switch");
            let pane = vcx
                .debug_bounds("settings-pane-bounds")
                .expect("pane bounds on tab switch");
            for (name, base, cur) in [
                ("panel", panel0, panel),
                ("rail", rail0, rail),
                ("pane", pane0, pane),
            ] {
                assert!(
                    (base.origin.x - cur.origin.x).abs() <= px(0.5)
                        && (base.origin.y - cur.origin.y).abs() <= px(0.5)
                        && (base.size.width - cur.size.width).abs() <= px(0.5)
                        && (base.size.height - cur.size.height).abs()
                            <= px(0.5),
                    "settings {name} jumped switching to {page:?}: {base:?} -> {cur:?}"
                );
            }
        }

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn settings_search_filters_and_clear_restores_nav_links(
        cx: &TestAppContext,
    ) {
        let root = test_root("search");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (appearance_label, clear_label) =
            app.update(&mut vcx, |app, cx| {
                app.screen = Screen::Main;
                app.open_settings_page(Page::General, cx);
                let appearance = app.t(Page::Appearance.key());
                let clear = app.t("library.clear_search");
                let query = app.settings.query.clone();
                app.set_input_text(&query, &appearance, cx);
                (appearance, clear)
            });
        let _ = appearance_label;
        settle_frames(&mut vcx);

        assert!(
            vcx.debug_bounds("settings-nav-settings.appearance")
                .is_some()
        );
        assert!(vcx.debug_bounds("settings-nav-settings.data").is_none());
        assert!(vcx.debug_bounds("settings-search-empty").is_none());

        app.update(&mut vcx, |app, cx| {
            let query = app.settings.query.clone();
            app.set_input_text(&query, "zzz-no-settings-match", cx);
        });
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("settings-nav-settings.appearance")
                .is_none()
        );
        assert!(vcx.debug_bounds("settings-search-empty").is_some());

        let clear_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label(&clear_label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("search clear button visible")
                .bounds()
        });
        vcx.simulate_click(clear_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);

        assert!(vcx.debug_bounds("settings-nav-settings.data").is_some());
        assert!(vcx.debug_bounds("settings-search-empty").is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn settings_general_select_field_and_language_menu_switch_locale(
        cx: &TestAppContext,
    ) {
        let root = test_root("language-select");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (lang_label, expected_h) = app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.open_settings_page(Page::General, cx);
            (
                app.t("settings.language"),
                app.theme.control_height(ControlSize::Medium),
            )
        });
        settle_frames(&mut vcx);

        let trigger = vcx.update(|window, _| {
            window
                .find_all_by_label(&lang_label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("language SelectField visible")
                .bounds()
        });
        assert_eq!(trigger.size.width, px(220.));
        assert_eq!(trigger.size.height, expected_h);

        vcx.simulate_click(trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, _| app.settings.picker),
            Picker::Language
        );

        let de_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label(Locale::De.endonym())
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("de option visible")
                .bounds()
        });
        vcx.simulate_click(de_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);

        app.read_with(&vcx, |app, _| {
            assert_eq!(app.prefs.locale, Locale::De);
            assert_eq!(app.settings.picker, Picker::None);
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn settings_row_title_is_drag_selectable(cx: &TestAppContext) {
        let root = test_root("settings-select-text");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let lang_label = app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.open_settings_page(Page::General, cx);
            app.t("settings.language")
        });
        settle_frames(&mut vcx);

        let trigger = vcx.update(|window, _| {
            window
                .find_all_by_label(&lang_label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("language SelectField visible")
                .bounds()
        });
        let pane = vcx
            .debug_bounds("settings-pane-bounds")
            .expect("settings pane bounds");
        // Title is left-aligned in the pane body (24px padding). Drag across
        // the first few ems so a short localized label is still covered.
        let y = trigger.center().y;
        let title_left = pane.origin.x + px(24.);
        let start = point(title_left + px(2.), y);
        let end = point(title_left + px(48.), y);
        vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(
            end,
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        settle_frames(&mut vcx);

        let selected = vcx.update(|window, cx| {
            gpui_kit::base::TextSelection::selected_text(window, cx)
                .trim()
                .to_string()
        });
        assert!(
            !selected.is_empty()
                && (selected == lang_label
                    || lang_label.contains(&selected)
                    || selected.contains(&lang_label)),
            "expected a drag selection of {lang_label:?}, got {selected:?}"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
