use super::FlowyApp;
use crate::prefs::FlexProvider;
use flowy_agent::{LlmConfig, Model};
use flowy_ui as theme;
use gpui::{Context, SharedString, div, prelude::*, px};
use gpui_kit::base::input::InputAccessibility;

impl FlowyApp {
    pub(super) fn open_flex(&mut self, cx: &mut Context<'_, Self>) {
        self.activate_dialog(super::state::ActiveDialog::Flex, cx);
        self.flex.provider_menu = false;
        self.flex.draft_provider = self.prefs.flex_provider;
        self.flex.secret = self.prefs.flex_api_key.clone();
        self.flex.key_visible = false;
        self.flex.error = None;
        let mask = "*".repeat(self.flex.secret.chars().count());
        let label = SharedString::from(self.t("flex.api_key"));
        let hint = SharedString::from(self.t("flex.api_key_placeholder"));
        self.flex.api_key.update(cx, |state, _cx| {
            state.set_accessibility(
                InputAccessibility::new(Some(gpui::Role::TextInput))
                    .with_label(Some(label))
                    .with_placeholder(Some(hint)),
            );
        });
        self.set_input_text(&self.flex.api_key, mask, cx);
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn close_flex(&mut self, cx: &mut Context<'_, Self>) {
        self.active_dialog = super::state::ActiveDialog::None;
        self.flex.provider_menu = false;
        self.flex.secret.clear();
        self.flex.key_visible = false;
        self.flex.error = None;
        self.set_input_text(&self.flex.api_key, "", cx);
        cx.notify();
    }

    pub(super) fn flex_layer(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let header = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .rounded(self.theme.radius_tile())
                    .bg(self.theme.soft())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        theme::icons::infinity()
                            .size(px(18.))
                            .text_color(self.theme.ink()),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .font(theme::ui_font())
                    .text_size(self.theme.page_title_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .whitespace_nowrap()
                    .truncate()
                    .child(self.t("flex.title")),
            )
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .py(px(2.))
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.soft())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.muted())
                    .child(self.t("flex.beta")),
            );

        let helper_size = self.theme.helper_size();
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("flex.body")),
            )
            .child(self.flex_provider_block(cx))
            .child(self.flex_key_block(cx))
            .when_some(self.flex.error, |col, key| {
                col.child(
                    div()
                        .id("flex-error")
                        .role(gpui::Role::Alert)
                        .font(theme::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .text_color(self.theme.danger())
                        .whitespace_normal()
                        .child(self.t(key)),
                )
            });

        theme::ModalShell::new("flex-dialog", self.t("flex.title"))
            .layer_id("flex-layer")
            .size(theme::ModalSize::Compact)
            .debug_selector("flex-dialog")
            .header(header)
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    app.close_flex(cx);
                }),
            )
            .scrollable(false)
            .body(body)
            .footer_leading(self.flex_cancel_button(cx))
            .footer(self.flex_connect_button(cx))
            .render(&self.theme, &self.ui, cx)
    }

    fn flex_provider_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let label = self.flex.draft_provider.map_or_else(
            || self.t("flex.provider_placeholder"),
            |provider| self.t(provider.name_key()),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(self.t("flex.provider")),
            )
            .child(theme::anchor_trigger(
                theme::SelectField::new(
                    "flex-provider",
                    self.t("flex.provider"),
                    label,
                )
                .full_width()
                .expanded(self.flex.provider_menu)
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.flex.provider_menu = !app.flex.provider_menu;
                        cx.notify();
                    }),
                ),
                "flex-provider",
                &self.ui,
            ))
    }

    pub(super) fn flex_provider_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        // Anchored to the trigger via OverlayHost popover layer.
        let mut menu = theme::menu(
            "flex-provider-menu",
            self.t("flex.provider"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(412.))
        .on_click(cx.listener(|_app, _event, _window, cx| {
            cx.stop_propagation();
        }));
        for provider in FlexProvider::ALL {
            let selected = self.flex.draft_provider == Some(provider);
            let id =
                SharedString::from(format!("flex-provider-{}", provider.id()));
            menu = menu.child(
                // Keep `Role::MenuItem` and omit `.aria_expanded` so
                // Windows UIA invocation works cleanly.
                theme::menu_item(
                    id,
                    self.t(provider.name_key()),
                    false,
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.flex.draft_provider = Some(provider);
                        app.flex.provider_menu = false;
                        app.flex.error = None;
                        cx.notify();
                    }),
                )
                .h(self.theme.control_height(theme::ControlSize::Medium))
                .px_3()
                .rounded(self.theme.radius_control())
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .line_height(self.theme.control_line_height())
                .flex()
                .items_center()
                .bg(if selected {
                    self.theme.dock_selected()
                } else {
                    self.theme.card()
                })
                .hover(|row| row.bg(self.theme.dock_hover())),
            );
        }
        menu
    }

    fn flex_key_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let hidden = !self.flex.key_visible;
        let mut key_field = theme::TextField::new(
            "flex-api-key",
            self.t("flex.api_key"),
            self.flex.api_key.clone(),
        )
        .placeholder(self.t("flex.api_key_placeholder"));
        if let Some(err) =
            self.flex.error.filter(|key| *key != "flex.need_provider")
        {
            key_field = key_field.invalid(self.t(err));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(self.t("flex.api_key")),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(key_field.render(&self.theme, cx)),
                    )
                    .child(
                        div().flex_none().child(
                            theme::IconButton::new(
                                "flex-toggle-key",
                                self.t(if hidden {
                                    "flex.show_key"
                                } else {
                                    "flex.hide_key"
                                }),
                                if hidden {
                                    theme::icons::eye_off().size(px(14.))
                                } else {
                                    theme::icons::eye().size(px(14.))
                                },
                            )
                            .framed()
                            .size(theme::ControlSize::Medium)
                            .render(
                                &self.theme,
                                cx.listener(|app, _event, _window, cx| {
                                    cx.stop_propagation();
                                    app.toggle_flex_key_visible(cx);
                                }),
                            ),
                        ),
                    ),
            )
    }

    pub(super) fn touch_flex_key(&mut self, cx: &mut Context<'_, Self>) {
        if self.active_dialog != super::state::ActiveDialog::Flex {
            return;
        }
        if self.flex.key_visible {
            self.flex.secret = self.flex.api_key.read(cx).value().to_string();
            self.flex.error = None;
            cx.notify();
            return;
        }
        let shown = self.flex.api_key.read(cx).value().to_string();
        let mask = "*".repeat(self.flex.secret.chars().count());
        if shown == mask {
            return;
        }
        self.flex.error = None;
        Self::apply_masked_edit(&mut self.flex.secret, &shown);
        let next = "*".repeat(self.flex.secret.chars().count());
        if shown != next {
            self.set_input_text(&self.flex.api_key, next, cx);
        }
        cx.notify();
    }

    fn apply_masked_edit(secret: &mut String, shown: &str) {
        let chars: Vec<char> = secret.chars().collect();
        let old_len = chars.len();
        let shown_chars: Vec<char> = shown.chars().collect();
        let new_len = shown_chars.len();

        if !shown_chars.contains(&'*') {
            shown.clone_into(secret);
            return;
        }
        if shown_chars.iter().all(|&ch| ch == '*') {
            if new_len <= old_len {
                *secret = chars.into_iter().take(new_len).collect();
            } else {
                let mut next: String = chars.into_iter().collect();
                for _ in old_len..new_len {
                    next.push('*');
                }
                *secret = next;
            }
            return;
        }

        let leading = shown_chars.iter().take_while(|&&ch| ch == '*').count();
        let trailing = shown_chars
            .iter()
            .rev()
            .take_while(|&&ch| ch == '*')
            .count();
        let prefix_len = leading.min(old_len);
        let suffix_len = trailing.min(old_len.saturating_sub(prefix_len));
        let middle_end = new_len.saturating_sub(suffix_len);
        let middle_start = prefix_len.min(middle_end);

        let mut next = String::with_capacity(
            prefix_len + (middle_end - middle_start) + suffix_len,
        );
        for &ch in &chars[..prefix_len] {
            next.push(ch);
        }
        for &ch in &shown_chars[middle_start..middle_end] {
            next.push(ch);
        }
        for &ch in &chars[old_len - suffix_len..] {
            next.push(ch);
        }
        *secret = next;
    }

    fn toggle_flex_key_visible(&mut self, cx: &mut Context<'_, Self>) {
        if self.flex.key_visible {
            self.flex.secret = self.flex.api_key.read(cx).value().to_string();
            let mask = "*".repeat(self.flex.secret.chars().count());
            self.set_input_text(&self.flex.api_key, mask, cx);
            self.flex.key_visible = false;
        } else {
            let secret = self.flex.secret.clone();
            self.set_input_text(&self.flex.api_key, secret, cx);
            self.flex.key_visible = true;
        }
        cx.notify();
    }

    fn flex_cancel_button(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("flex-cancel", self.t("flex.cancel"))
            .variant(theme::ControlVariant::Secondary)
            .size(theme::ControlSize::Medium)
            .min_width(px(80.))
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.close_flex(cx);
                }),
            )
    }

    fn flex_connect_button(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("flex-connect", self.t("flex.connect"))
            .variant(theme::ControlVariant::Primary)
            .size(theme::ControlSize::Medium)
            .min_width(px(88.))
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.connect_flex(cx);
                }),
            )
    }

    fn connect_flex(&mut self, cx: &mut Context<'_, Self>) {
        let Some(provider) = self.flex.draft_provider else {
            self.flex.error = Some("flex.need_provider");
            cx.notify();
            return;
        };
        if self.flex.key_visible {
            self.flex.secret = self.flex.api_key.read(cx).value().to_string();
        }
        let api_key = self.flex.secret.trim().to_string();
        if api_key.is_empty() {
            self.flex.error = Some("flex.need_key");
            cx.notify();
            return;
        }
        let config = LlmConfig::from_flex(provider, api_key.clone());
        if let Err(key) = self.studio.read(cx).agent.apply_config(config) {
            self.flex.error = Some(key);
            cx.notify();
            return;
        }
        self.prefs.flex_provider = Some(provider);
        self.prefs.flex_api_key = api_key;
        self.prefs.model = Model::Flex;
        self.prefs.save(self.store.root());
        let plan = self.prefs.plan;
        let version = self.prefs.model_info_version.clone();
        self.studio.update(cx, |panel, cx| {
            panel.sync_model(Model::Flex, plan, version, cx);
            panel.refresh_env_status(cx);
        });
        self.notice = None;
        self.studio
            .update(cx, |panel, cx| panel.set_notice(None, cx));
        self.close_flex(cx);
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{
        FlowyApp, Screen,
        state::ActiveDialog,
        test_support::{assert_selector_centered, settle_frames, test_root},
    };
    use crate::prefs::FlexProvider;
    use crate::session::SessionStore;
    use flowy_ui::ModalSize;
    use gpui::TestAppContext;
    use gpui_kit::test::TestQueryExt as _;

    #[test]
    fn apply_masked_edit_preserves_tail_and_handles_mid_string_and_stars() {
        let mut secret = "abcdef".to_owned();
        FlowyApp::apply_masked_edit(&mut secret, "**XY****");
        assert_eq!(secret, "abXYcdef");

        let mut secret = "abcdef".to_owned();
        FlowyApp::apply_masked_edit(&mut secret, "**Z**");
        assert_eq!(secret, "abZef");

        let mut secret = "abcdef".to_owned();
        FlowyApp::apply_masked_edit(&mut secret, "**1*2****");
        assert_eq!(secret, "ab1*2cdef");

        // Extra `*` in a mid-string paste (`leading + trailing > old_len`) must
        // never silently truncate unrelated tail characters.
        let mut secret = "abc".to_owned();
        FlowyApp::apply_masked_edit(&mut secret, "**X**");
        assert_eq!(secret, "abX*c");

        let mut secret = "sk-1234".to_owned();
        FlowyApp::apply_masked_edit(&mut secret, "*******56");
        assert_eq!(secret, "sk-123456");

        FlowyApp::apply_masked_edit(&mut secret, "*****");
        assert_eq!(secret, "sk-12");

        FlowyApp::apply_masked_edit(&mut secret, "******");
        assert_eq!(secret, "sk-12*");

        FlowyApp::apply_masked_edit(&mut secret, "sk-fresh-key");
        assert_eq!(secret, "sk-fresh-key");

        FlowyApp::apply_masked_edit(&mut secret, "");
        assert_eq!(secret, "");

        let mut secret = "密钥甲乙".to_owned();
        FlowyApp::apply_masked_edit(&mut secret, "**丙**");
        assert_eq!(secret, "密钥丙甲乙");
    }

    #[gpui::test]
    fn flex_modal_centers_with_24px_inset_and_masks_secret_in_text_field(
        cx: &mut TestAppContext,
    ) {
        let root = test_root("flex-modal");
        let (app, vcx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        vcx.run_until_parked();

        let (show_label, hide_label) = vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                app.prefs.flex_api_key = "sk-secret-1234".into();
                app.open_flex(cx);
                assert_eq!(app.active_dialog, ActiveDialog::Flex);
                (app.t("flex.show_key"), app.t("flex.hide_key"))
            })
        });
        settle_frames(vcx);

        assert_selector_centered(
            vcx,
            "flex-dialog",
            ModalSize::Compact.max_width(),
        );

        // Toggle button exposes distinct show/hide accessible labels.
        vcx.update(|window, _| {
            assert!(
                window
                    .find_all_by_label(&show_label)
                    .iter()
                    .any(gpui_kit::test::ElementSnapshot::visible),
                "expected flex.show_key button label when masked"
            );
        });

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                assert_eq!(app.flex.api_key.read(cx).value(), "**************");
                app.toggle_flex_key_visible(cx);
            });
        });
        settle_frames(vcx);
        vcx.update(|window, cx| {
            assert!(
                window
                    .find_all_by_label(&hide_label)
                    .iter()
                    .any(gpui_kit::test::ElementSnapshot::visible),
                "expected flex.hide_key button label when visible"
            );
            app.update(cx, |app, cx| {
                assert_eq!(app.flex.api_key.read(cx).value(), "sk-secret-1234");
                // Validation errors stay inside the modal (`flex.error`), never behind scrim (`app.notice`).
                app.flex.draft_provider = None;
                app.connect_flex(cx);
                assert_eq!(app.flex.error, Some("flex.need_provider"));
                assert_eq!(app.notice, None);

                app.flex.draft_provider = Some(FlexProvider::OpenAi);
                app.flex.secret.clear();
                app.flex.key_visible = false;
                app.connect_flex(cx);
                assert_eq!(app.flex.error, Some("flex.need_key"));
                assert_eq!(app.notice, None);

                // Closing via OverlayHost clears secret, visibility, error, and input text.
                app.flex.secret = "sk-temp".into();
                app.flex.key_visible = true;
                app.close_overlay("flex", cx);
                assert_eq!(app.active_dialog, ActiveDialog::None);
                assert_eq!(app.flex.secret, "");
                assert!(!app.flex.key_visible);
                assert_eq!(app.flex.error, None);
            });
        });
        settle_frames(vcx);
        vcx.update(|_window, cx| {
            assert_eq!(app.read(cx).flex.api_key.read(cx).value(), "");
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
