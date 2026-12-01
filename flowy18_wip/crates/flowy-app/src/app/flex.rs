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
            .child(self.flex_key_block(cx));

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
        .w(px(360.))
        .rounded(self.theme.radius_control())
        .border_color(self.theme.modal_border())
        .gap(px(2.))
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
                        div().flex_1().min_w_0().child(
                            theme::TextField::new(
                                "flex-api-key",
                                self.t("flex.api_key"),
                                self.flex.api_key.clone(),
                            )
                            .placeholder(self.t("flex.api_key_placeholder"))
                            .render(&self.theme, cx),
                        ),
                    )
                    .child(
                        div().flex_none().child(
                            theme::IconButton::new(
                                "flex-toggle-key",
                                self.t("flex.api_key"),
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
        if self.flex.key_visible {
            self.flex.secret = self.flex.api_key.read(cx).value().to_string();
            cx.notify();
            return;
        }
        let shown = self.flex.api_key.read(cx).value().to_string();
        let mask = "*".repeat(self.flex.secret.chars().count());
        if shown == mask {
            return;
        }
        Self::apply_masked_edit(&mut self.flex.secret, &shown);
        let next = "*".repeat(self.flex.secret.chars().count());
        if shown != next {
            self.set_input_text(&self.flex.api_key, next, cx);
        }
        cx.notify();
    }

    fn apply_masked_edit(secret: &mut String, shown: &str) {
        let old_len = secret.chars().count();
        let new_len = shown.chars().count();
        let plain: String = shown.chars().filter(|&ch| ch != '*').collect();
        if plain.is_empty() {
            *secret = secret.chars().take(new_len).collect();
            return;
        }
        if !shown.contains('*') {
            *secret = plain;
            return;
        }
        let leading = shown.chars().take_while(|&ch| ch == '*').count();
        let trailing = shown.chars().rev().take_while(|&ch| ch == '*').count();
        let prefix: String = secret.chars().take(leading).collect();
        let suffix = if trailing == 0 || leading + trailing > old_len {
            String::new()
        } else {
            secret
                .chars()
                .skip(old_len.saturating_sub(trailing))
                .collect()
        };
        *secret = prefix + &plain + &suffix;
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
            self.note("flex.need_provider", cx);
            return;
        };
        if self.flex.key_visible {
            self.flex.secret = self.flex.api_key.read(cx).value().to_string();
        }
        let api_key = self.flex.secret.trim().to_string();
        if api_key.is_empty() {
            self.note("flex.need_key", cx);
            return;
        }
        let config = LlmConfig::from_flex(provider, api_key.clone());
        if let Err(key) = self.studio.read(cx).agent.apply_config(config) {
            self.note(key, cx);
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
    use crate::app::{FlowyApp, Screen, state::ActiveDialog};
    use crate::session::SessionStore;
    use gpui::{TestAppContext, VisualTestContext, Window, px};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_root() -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("flowy-flex-modal-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create test root");
        path
    }

    fn settle_frames(cx: &mut VisualTestContext) {
        for _ in 0..60 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let callbacks = cx.update(Window::simulate_next_frame);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if callbacks == 0 {
                break;
            }
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn flex_modal_centers_with_24px_inset_and_masks_secret_in_text_field(
        cx: &mut TestAppContext,
    ) {
        let root = test_root();
        let (app, vcx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                app.prefs.flex_api_key = "sk-secret-1234".into();
                app.open_flex(cx);
                assert_eq!(app.active_dialog, ActiveDialog::Flex);
            });
        });
        settle_frames(vcx);

        let vp = vcx.update(|window, _| window.viewport_size());
        let panel = vcx
            .debug_bounds("flex-dialog")
            .expect("flex-dialog bounds must be painted");
        let inset = flowy_ui::MODAL_VIEWPORT_INSET;
        assert!(panel.left() >= inset - px(0.5));
        assert!(panel.right() <= vp.width - inset + px(0.5));
        assert!(panel.top() >= inset - px(0.5));
        assert!(panel.bottom() <= vp.height - inset + px(0.5));
        assert!(panel.size.width <= px(460.5));
        assert!((panel.center().x - vp.width / 2.).abs() <= px(1.));
        assert!((panel.center().y - vp.height / 2.).abs() <= px(1.));

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                assert_eq!(app.flex.api_key.read(cx).value(), "**************");
                app.close_flex(cx);
                assert_eq!(app.active_dialog, ActiveDialog::None);
            });
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
