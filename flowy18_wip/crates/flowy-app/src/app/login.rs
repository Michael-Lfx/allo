use super::state::{LegalDoc, LoginPhase, LoginStep};
use super::{FlowyApp, Screen, SignIn};
use flowy_auth::{EMAIL_OTP_LENGTH, valid_email};
use flowy_ui as theme;
use flowy_ui::text_input;
use gpui::{Context, FontWeight, Window, div, prelude::*, px, rgb};

impl FlowyApp {
    pub(super) fn login_canvas(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let busy = matches!(
            self.auth.phase,
            LoginPhase::Sending | LoginPhase::Verifying | LoginPhase::Success
        );
        let on_otp = self.auth.step == LoginStep::Otp;
        let email = self.auth.email.read(cx).value().to_string();
        let code = self.auth.code.read(cx).value().to_string();
        let email_ok = valid_email(&email);
        let can_send =
            !busy && !on_otp && email_ok && self.auth.cooldown_left == 0;
        let primary = match (self.auth.step, self.auth.phase) {
            (_, LoginPhase::Sending) => self.t("login.sending"),
            (_, LoginPhase::Verifying) => self.t("login.verifying"),
            (_, LoginPhase::Success) => self.t("login.success"),
            (LoginStep::Otp, _) => self.t("login.verify_button"),
            (LoginStep::Email, _) => self.t("login.send_code"),
        };
        let heading = if on_otp {
            self.t("login.step_otp")
        } else {
            self.t("login.welcome_title")
        };
        let description = if on_otp {
            self.tf("login.otp_sent_to", &[("email", &email)])
        } else {
            self.t("login.welcome_desc")
        };
        let message = self.auth.message.map(|key| {
            if key == "login.cooldown" {
                let secs = self.auth.cooldown_left.to_string();
                self.tf(key, &[("seconds", &secs)])
            } else {
                self.t(key)
            }
        });
        let errorish = self.auth.message.is_some_and(|key| {
            key.starts_with("auth.") || key == "login.send_first"
        });

        div()
            .id("login")
            .key_context("Login")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(self.theme.canvas())
            .p_6()
            .on_action(cx.listener(|app, _: &SignIn, _window, cx| {
                if app.screen == Screen::Login
                    && app.active_dialog == super::state::ActiveDialog::None
                {
                    app.submit_login(cx);
                }
            }))
            .child(
                div()
                    .id("login-shell")
                    .w_full()
                    .max_w(px(1040.))
                    .h_full()
                    .max_h(px(600.))
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .rounded(self.theme.modal_radius())
                    .border_1()
                    .border_color(self.theme.modal_border())
                    .bg(self.theme.card())
                    .shadow_lg()
                    .child(self.login_brand_pane(cx))
                    .child({
                        let pad_x = self.theme.space(32.);
                        let pad_y = self.theme.space(24.);
                        theme::scroll_area("login-panel", &self.theme)
                            .a11y_label(self.t("a11y.scroll_login_panel"))
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .scrollbar_inset(px(8.))
                            .bg(self.theme.card())
                            .viewport_style(move |s| {
                                s.px(pad_x).py(pad_y).flex().flex_col()
                            })
                            .child(
                                div()
                                    .w_full()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(self.login_progress(on_otp))
                                    .child(
                                        div()
                                            .text_3xl()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(self.theme.ink())
                                            .child(heading),
                                    )
                                    .child(
                                        div()
                                            .mt_2()
                                            .mb_8()
                                            .text_size(self.theme.body_size())
                                            .text_color(self.theme.muted())
                                            .child(description),
                                    )
                                    .child(if on_otp {
                                        self.login_otp_form(busy, &code, cx)
                                            .into_any_element()
                                    } else {
                                        self.login_email_form(busy, cx)
                                            .into_any_element()
                                    })
                                    .children(message.map(|text| {
                                        div()
                                            .mt_3()
                                            .text_size(
                                                self.theme.caption_size(),
                                            )
                                            .text_color(if errorish {
                                                self.theme.danger()
                                            } else {
                                                self.theme.muted()
                                            })
                                            .child(text)
                                    }))
                                    .child(if on_otp {
                                        self.login_resend(busy, cx)
                                            .into_any_element()
                                    } else {
                                        self.login_primary(
                                            &primary, can_send, cx,
                                        )
                                        .into_any_element()
                                    })
                                    .when(!on_otp, |el| {
                                        el.child(self.login_diagnose(busy, cx))
                                    }),
                            )
                    }),
            )
    }

    fn login_brand_pane(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        div()
            .id("login-brand")
            .w(px(560.))
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(self.theme.auth_brand_canvas())
            .child(blueprint_scene(&self.theme))
            .child(
                div()
                    .absolute()
                    .top(px(28.))
                    .left(px(32.))
                    .right(px(32.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(48.))
                            .rounded(self.theme.radius_tile())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.card())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(super::product_mark(30.)),
                    )
                    .child(
                        div()
                            .text_size(self.theme.heading_size())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::brand::product().to_string()),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(32.))
                    .left(px(32.))
                    .w(px(340.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(self.theme.body_size())
                            .text_color(self.theme.ink())
                            .opacity(0.78)
                            .child(self.t("login.brand_tagline")),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .font_family("Menlo")
                            .child(self.t("login.brand_flow")),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(self.t("login.brand_meta")),
                    )
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(self.legal_link(
                                "login-legal-privacy",
                                &self.t("login.legal_privacy"),
                                LegalDoc::Privacy,
                                cx,
                            ))
                            .child(div().child(self.t("login.legal_and")))
                            .child(self.legal_link(
                                "login-legal-terms",
                                &self.t("login.legal_terms"),
                                LegalDoc::Terms,
                                cx,
                            )),
                    ),
            )
    }

    pub(super) fn legal_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let super::state::ActiveDialog::Legal(doc) = self.active_dialog else {
            return div().id("legal-layer-empty").into_any_element();
        };
        let title = self.t(doc.title_key());
        let body = div()
            .w_full()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.soft())
            .p_4()
            .font(theme::ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.multiline_line_height())
            .text_color(self.theme.ink())
            .whitespace_normal()
            .child(doc.body().to_string());

        theme::ModalShell::new("legal-dialog", title.clone())
            .layer_id("legal-layer")
            .size(theme::ModalSize::Medium)
            .debug_selector("legal-dialog")
            .title(title)
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.close_legal(cx);
                }),
            )
            .scroll_a11y_label(self.t("a11y.scroll_legal_document"))
            .body_max_height(px(420.))
            .body(body)
            .footer(
                theme::Button::new("legal-confirm", self.t("model.got_it"))
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Medium)
                    .min_width(px(88.))
                    .render(
                        &self.theme,
                        cx.listener(|app, _event, _window, cx| {
                            cx.stop_propagation();
                            app.close_legal(cx);
                        }),
                    ),
            )
            .render(&self.theme, &self.ui, cx)
    }

    fn legal_link(
        &self,
        id: &'static str,
        label: &str,
        doc: LegalDoc,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let label = label.to_string();
        theme::interactive(id, label.clone(), &self.theme)
            .underline()
            .text_color(self.theme.ink())
            .opacity(0.72)
            .cursor_pointer()
            .hover(|style| {
                style.text_color(self.theme.auth_accent()).opacity(1.)
            })
            .child(label)
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                app.open_legal(doc, cx);
            }))
    }

    fn login_progress(&self, on_otp: bool) -> impl IntoElement {
        div()
            .mb(px(44.))
            .flex()
            .items_center()
            .gap_2()
            .child(progress_step(
                &self.theme,
                if on_otp {
                    StepMark::Done
                } else {
                    StepMark::Number("1")
                },
                &self.t("login.step_email"),
                true,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(20.))
                    .child(theme::h_divider(&self.theme)),
            )
            .child(progress_step(
                &self.theme,
                StepMark::Number("2"),
                &self.t("login.step_otp"),
                on_otp,
            ))
    }

    fn login_email_form(
        &self,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(self.theme.body_size())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(self.t("login.email")),
            )
            .child(self.email_field(busy, cx))
            .child(
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(self.t("login.auto_register")),
            )
    }

    fn login_otp_form(
        &self,
        busy: bool,
        code: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(self.theme.body_size())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(self.t("login.otp")),
                    )
                    .child(self.change_email_link(busy, cx)),
            )
            .child(
                div().relative().child(otp_cells(&self.theme, code)).child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .opacity(0.02)
                        .child(self.code_field(busy)),
                ),
            )
            .child(
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(self.t("login.otp_hint")),
            )
    }

    fn login_primary(
        &self,
        label: &str,
        enabled: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let loading = matches!(
            self.auth.phase,
            LoginPhase::Sending | LoginPhase::Verifying
        );
        // `Button` renders to an opaque element, so the CTA spacing and its
        // taller-than-`Large` hit target live on this shell.
        div().mt(px(20.)).min_h(px(48.)).flex().child(
            theme::Button::new("sign-in", label)
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Large)
                .full_width()
                .disabled(!enabled && !loading)
                .loading(loading)
                .render(
                    &self.theme,
                    cx.listener(|app, _, _, cx| app.submit_login(cx)),
                ),
        )
    }

    fn login_resend(
        &self,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let can_resend = !busy && self.auth.cooldown_left == 0;
        let label = if self.auth.cooldown_left > 0 {
            self.tf(
                "login.cooldown",
                &[("seconds", &self.auth.cooldown_left.to_string())],
            )
        } else {
            self.t("login.resend_code")
        };
        theme::button(
            "resend-code",
            self.t("login.resend_code"),
            !can_resend,
            &self.theme,
            cx.listener(|app, _, _, cx| app.send_login_code(cx)),
        )
        .mt(px(20.))
        .h(px(48.))
        .w_full()
        .rounded(self.theme.radius_control())
        .border_1()
        .border_color(self.theme.control_border())
        .bg(self.theme.card())
        .text_color(if can_resend {
            self.theme.ink()
        } else {
            self.theme.muted()
        })
        .flex()
        .items_center()
        .justify_between()
        .px_4()
        .cursor_pointer()
        .child(div().child(self.t("login.resend_code")))
        .child(
            div()
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .child(label),
        )
    }

    fn login_diagnose(
        &self,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        div().mt(px(24.)).flex().child(
            theme::Button::new("network-diagnose", self.t("login.diagnose"))
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .disabled(busy)
                .render(
                    &self.theme,
                    cx.listener(|app, _, _, cx| app.run_login_diagnose(cx)),
                ),
        )
    }

    fn change_email_link(
        &self,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        theme::Button::new("change-email", self.t("login.change_email"))
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .disabled(busy)
            .render(
                &self.theme,
                cx.listener(|app, _, _, cx| app.reset_login_to_email(cx)),
            )
    }

    fn email_field(
        &self,
        locked: bool,
        cx: &Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        theme::TextField::new(
            "email",
            self.t("login.email"),
            self.auth.email.clone(),
        )
        .placeholder(self.t("login.email_placeholder"))
        .size(theme::ControlSize::Large)
        .mode(if locked {
            theme::InputMode::ReadOnly
        } else {
            theme::InputMode::Editable
        })
        .render(&self.theme, cx)
        .when(locked, |field| field.opacity(0.7))
    }

    fn code_field(&self, locked: bool) -> impl gpui::IntoElement {
        // The real editor stays almost invisible on top of the drawn OTP cells;
        // `flex` stretches it over the whole strip so a tap anywhere focuses it.
        let field = div()
            .relative()
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .whitespace_nowrap()
            .px_3()
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.control_border())
            .bg(self.theme.soft())
            .font(theme::ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.control_line_height())
            .text_color(self.theme.ink())
            .child(text_input("otp", &self.auth.code, &self.theme));
        if locked { field.opacity(0.7) } else { field }
    }
}

enum StepMark {
    Number(&'static str),
    Done,
}

fn progress_step(
    theme: &flowy_ui::ResolvedTheme,
    mark: StepMark,
    label: &str,
    active: bool,
) -> impl IntoElement {
    let fg = if active {
        theme.auth_on_accent()
    } else {
        theme.muted()
    };
    let badge = div()
        .size(px(26.))
        .rounded_full()
        .border_1()
        .border_color(if active {
            theme.auth_accent()
        } else {
            theme.control_border()
        })
        .bg(if active {
            theme.auth_accent()
        } else {
            theme.card()
        })
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center();
    let badge = match mark {
        StepMark::Number(number) => badge
            .text_size(theme.caption_size())
            .font_family("Menlo")
            .child(number.to_string())
            .into_any_element(),
        StepMark::Done => badge
            .child(theme::icons::check().size(px(14.)).text_color(fg))
            .into_any_element(),
    };
    div().flex().items_center().gap_2().child(badge).child(
        div()
            .text_size(theme.caption_size())
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active { theme.ink() } else { theme.muted() })
            .child(label.to_string()),
    )
}

fn otp_cells(theme: &flowy_ui::ResolvedTheme, code: &str) -> impl IntoElement {
    let mut row = div().flex().gap_2().w_full();
    for index in 0..EMAIL_OTP_LENGTH {
        let ch = code.chars().nth(index).unwrap_or(' ');
        let filled = !ch.is_whitespace();
        row = row.child(
            div()
                .id(("otp-cell", index as u64))
                .flex_1()
                .h(px(52.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(if filled {
                    theme.auth_accent()
                } else {
                    theme.control_border()
                })
                .bg(theme.soft())
                .flex()
                .items_center()
                .justify_center()
                .text_size(theme.heading_size())
                .font_weight(FontWeight::SEMIBOLD)
                .font_family("Menlo")
                .text_color(theme.ink())
                .child(if filled {
                    ch.to_string()
                } else {
                    String::new()
                }),
        );
    }
    row
}

fn blueprint_scene(theme: &flowy_ui::ResolvedTheme) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .opacity(0.55)
        .child(wire_card(120., 90., 150., 96.))
        .child(wire_card(300., 70., 130., 88.))
        .child(wire_card(200., 210., 170., 110.))
        .child(wire_card(390., 240., 120., 84.))
        .child(wire_card(140., 360., 140., 90.))
        .child(wire_card(330., 380., 160., 100.))
        .child(wire_dot(theme, 270., 160.))
        .child(wire_dot(theme, 310., 250.))
        .child(wire_dot(theme, 250., 340.))
        .child(wire_line(195., 140., 100., 1.))
        .child(wire_line(270., 160., 1., 90.))
        .child(wire_line(250., 265., 140., 1.))
        .child(wire_line(250., 340., 1., 40.))
}

fn wire_card(x: f32, y: f32, w: f32, h: f32) -> impl IntoElement {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .rounded_md()
        .border_1()
        .border_color(rgb(0x00c4_c0b8))
        .bg(rgb(0x00f7_f6f3))
        .child(
            div()
                .mt_3()
                .mx_3()
                .h(px(8.))
                .w(px(w * 0.45))
                .rounded_sm()
                .bg(rgb(0x00d8_d4cc)),
        )
        .child(
            div()
                .mt_2()
                .mx_3()
                .h(px(6.))
                .w(px(w * 0.7))
                .rounded_sm()
                .bg(rgb(0x00e4_e0d8)),
        )
        .child(
            div()
                .mt_2()
                .mx_3()
                .h(px(6.))
                .w(px(w * 0.55))
                .rounded_sm()
                .bg(rgb(0x00e4_e0d8)),
        )
}

fn wire_dot(
    theme: &flowy_ui::ResolvedTheme,
    x: f32,
    y: f32,
) -> impl IntoElement {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .size(px(8.))
        .rounded_full()
        .border_1()
        .border_color(rgb(0x00a8_a49c))
        .bg(theme.card())
}

fn wire_line(x: f32, y: f32, w: f32, h: f32) -> impl IntoElement {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .bg(rgb(0x00c4_c0b8))
}

#[cfg(test)]
mod tests {
    use crate::app::{
        FlowyApp, Screen,
        state::{ActiveDialog, LegalDoc},
    };
    use crate::session::SessionStore;
    use gpui::{TestAppContext, Window, px};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[gpui::test]
    fn login_legal_modal_centers_with_24px_inset_and_closes_cleanly(
        cx: &mut TestAppContext,
    ) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "flowy-login-modal-test-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");

        let (app, vcx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                assert_eq!(app.screen, Screen::Login);
                app.active_dialog = ActiveDialog::Legal(LegalDoc::Terms);
                cx.notify();
            });
        });
        for _ in 0..60 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let callbacks = vcx.update(Window::simulate_next_frame);
            vcx.run_until_parked();
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            if callbacks == 0 {
                break;
            }
        }
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let vp = vcx.update(|window, _| window.viewport_size());
        let panel = vcx
            .debug_bounds("legal-dialog")
            .expect("legal-dialog bounds must be painted");
        let inset = flowy_ui::MODAL_VIEWPORT_INSET;
        assert!(panel.left() >= inset - px(0.5));
        assert!(panel.right() <= vp.width - inset + px(0.5));
        assert!(panel.top() >= inset - px(0.5));
        assert!(panel.bottom() <= vp.height - inset + px(0.5));
        assert!(panel.size.width <= px(640.5));
        assert!((panel.center().x - vp.width / 2.).abs() <= px(1.));
        assert!((panel.center().y - vp.height / 2.).abs() <= px(1.));

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.close_legal(cx);
                assert_eq!(app.active_dialog, ActiveDialog::None);
            });
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
