//! Stateless `RenderOnce` login canvas (`LoginView`) and legal document modal
//! (`LegalModalView`).

use std::rc::Rc;

use flowy_auth::{EMAIL_OTP_LENGTH, valid_email};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext, text_input};
use gpui::{
    AnyElement, App, Div, Entity, FontWeight, IntoElement, Window, div,
    prelude::*, px,
};
use gpui_kit::base::input::InputState;

use super::controller::AuthController;
use crate::app::state::{LegalDoc, LoginPhase, LoginStep};
use crate::app::{SignIn, product_mark};
use crate::i18n::I18n;

/// User action emitted by [`LoginView`] and [`LegalModalView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum LoginViewAction {
    Submit,
    Resend,
    Diagnose,
    ChangeEmail,
    OpenLegal(LegalDoc),
    CloseLegal,
}

/// Callback invoked when the user interacts with login or legal views.
pub(in crate::app) type LoginViewActionHandler =
    Rc<dyn Fn(LoginViewAction, &mut Window, &mut App) + 'static>;

/// Stateless `RenderOnce` split-pane login screen.
#[derive(IntoElement)]
pub(in crate::app) struct LoginView {
    step: LoginStep,
    phase: LoginPhase,
    message: Option<&'static str>,
    cooldown_left: u64,
    email: Entity<InputState>,
    code: Entity<InputState>,
    allow_submit_shortcut: bool,
    i18n: I18n,
    ui: UiContext,
    on_action: LoginViewActionHandler,
}

impl LoginView {
    pub(in crate::app) fn from_controller(
        auth: &AuthController,
        allow_submit_shortcut: bool,
        i18n: I18n,
        ui: UiContext,
        on_action: LoginViewActionHandler,
    ) -> Self {
        Self {
            step: auth.step(),
            phase: auth.phase(),
            message: auth.message(),
            cooldown_left: auth.cooldown_left(),
            email: auth.email().clone(),
            code: auth.code().clone(),
            allow_submit_shortcut,
            i18n,
            ui,
            on_action,
        }
    }
    fn cta_button(&self, busy: bool, can_send: bool) -> Div {
        let btn = if self.step == LoginStep::Otp {
            let label = if self.cooldown_left > 0 {
                let secs = self.cooldown_left.to_string();
                self.i18n.tf("login.cooldown", &[("seconds", &secs)])
            } else {
                self.i18n.t("login.resend_code")
            };
            let on_resend = Rc::clone(&self.on_action);
            theme::Button::new("resend-code", label)
                .a11y_label(self.i18n.t("login.resend_code"))
                .secondary()
                .size(theme::ControlSize::Large)
                .full_width()
                .disabled(busy || self.cooldown_left > 0)
                .on_click(move |_, w, cx| {
                    on_resend(LoginViewAction::Resend, w, cx);
                })
        } else {
            let label = self.i18n.t(match self.phase {
                LoginPhase::Sending => "login.sending",
                LoginPhase::Verifying => "login.verifying",
                LoginPhase::Success => "login.success",
                LoginPhase::Idle => "login.send_code",
            });
            let loading = matches!(
                self.phase,
                LoginPhase::Sending | LoginPhase::Verifying
            );
            let on_submit = Rc::clone(&self.on_action);
            theme::Button::new("sign-in", label)
                .primary()
                .size(theme::ControlSize::Large)
                .full_width()
                .disabled(!can_send && !loading)
                .loading(loading)
                .on_click(move |_, w, cx| {
                    on_submit(LoginViewAction::Submit, w, cx);
                })
        };
        div().mt(px(20.)).flex().child(btn)
    }

    fn message_text(&self) -> Option<String> {
        self.message.map(|key| {
            if key == "login.cooldown" {
                let secs = self.cooldown_left.to_string();
                self.i18n.tf(key, &[("seconds", &secs)])
            } else {
                self.i18n.t(key)
            }
        })
    }
}

impl RenderOnce for LoginView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.ui.snapshot(cx);
        let busy = matches!(
            self.phase,
            LoginPhase::Sending | LoginPhase::Verifying | LoginPhase::Success
        );
        let on_otp = self.step == LoginStep::Otp;
        let email = self.email.read(cx).value().to_string();
        let code = self.code.read(cx).value().to_string();
        let can_send =
            !busy && !on_otp && valid_email(&email) && self.cooldown_left == 0;
        let cta = self.cta_button(busy, can_send);
        let heading_key = if on_otp {
            "login.step_otp"
        } else {
            "login.welcome_title"
        };
        let description = if on_otp {
            self.i18n.tf("login.otp_sent_to", &[("email", &email)])
        } else {
            self.i18n.t("login.welcome_desc")
        };
        let errorish = self.message.is_some_and(|key| {
            key.starts_with("auth.") || key == "login.send_first"
        });
        let (pad_x, pad_y) = (theme.space(32.), theme.space(24.));
        let hero = theme.title_metrics(theme::TitleLevel::Hero, px(0.));
        let form_body: AnyElement = if on_otp {
            let (i18n, on_action) = (&self.i18n, &self.on_action);
            otp_form(&self.code, busy, &code, i18n, theme, on_action)
                .into_any_element()
        } else {
            email_form(&self.email, busy, &self.i18n, theme).into_any_element()
        };
        let msg_color = if errorish {
            theme.danger()
        } else {
            theme.muted()
        };
        let hero_el = div().font(theme::ui_font()).text_size(hero.size);
        let hero_el = hero_el
            .line_height(hero.line_height)
            .font_weight(hero.weight);
        let heading = self.i18n.t(heading_key);
        let hero_el = hero_el.text_color(theme.ink()).child(heading);
        let desc = div().mt_2().mb_8().text_size(theme.body_size());
        let desc = desc.text_color(theme.muted()).child(description);
        let msg_el = self.message_text().map(|t| {
            let el = div().mt_3().text_size(theme.caption_size());
            el.text_color(msg_color).child(t)
        });
        let form_col = v_flex()
            .w_full()
            .flex_1()
            .child(login_progress(&self.i18n, theme, on_otp))
            .child(hero_el)
            .child(desc)
            .child(form_body)
            .children(msg_el)
            .child(cta)
            .when(!on_otp, |el| {
                let on_diag = Rc::clone(&self.on_action);
                let btn = theme::Button::new(
                    "network-diagnose",
                    self.i18n.t("login.diagnose"),
                )
                .ghost()
                .size(theme::ControlSize::Small)
                .disabled(busy)
                .on_click(move |_, w, cx| {
                    on_diag(LoginViewAction::Diagnose, w, cx);
                });
                el.child(div().mt(px(24.)).flex().child(btn))
            });
        let panel = theme::scroll_area("login-panel", &theme)
            .a11y_label(self.i18n.t("a11y.scroll_login_panel"));
        let panel = panel.flex_1().h_full().min_w(px(360.));
        let panel = panel
            .scrollbar_inset(px(8.))
            .bg(theme.card())
            .viewport_style(move |s| s.px(pad_x).py(pad_y).v_flex())
            .child(form_col);
        let shell = div().id("login-shell").w_full().max_w(px(1040.)).h_full();
        let shell = shell.max_h(px(600.)).flex().flex_row().overflow_hidden();
        let shell = shell.rounded(theme.modal_radius()).border_1().shadow_lg();
        let shell = shell
            .border_color(theme.modal_border())
            .bg(theme.card())
            .child(brand_pane(&self.i18n, theme, &self.on_action))
            .child(panel);
        let allow_shortcut = self.allow_submit_shortcut;
        let on_shortcut = Rc::clone(&self.on_action);
        let root = h_flex().id("login").key_context("Login").size_full();
        root.justify_center()
            .bg(theme.canvas())
            .p_6()
            .on_action(move |_: &SignIn, w, cx| {
                if allow_shortcut {
                    on_shortcut(LoginViewAction::Submit, w, cx);
                }
            })
            .child(shell)
    }
}

/// Stateless `RenderOnce` Privacy Policy / Terms of Service modal.
#[derive(IntoElement)]
pub(in crate::app) struct LegalModalView {
    doc: LegalDoc,
    i18n: I18n,
    ui: UiContext,
    on_action: LoginViewActionHandler,
}

impl LegalModalView {
    pub(in crate::app) const fn new(
        doc: LegalDoc,
        i18n: I18n,
        ui: UiContext,
        on_action: LoginViewActionHandler,
    ) -> Self {
        Self {
            doc,
            i18n,
            ui,
            on_action,
        }
    }
}

impl RenderOnce for LegalModalView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.ui.snapshot(cx);
        let title = self.i18n.t(self.doc.title_key());
        let body = div().w_full().rounded(theme.radius_card()).border_1().p_4();
        let body = body.border_color(theme.hairline()).bg(theme.soft());
        let body = body.font(theme::ui_font()).text_size(theme.body_size());
        let body = body.line_height(theme.multiline_line_height());
        let body = body
            .text_color(theme.ink())
            .whitespace_normal()
            .child(self.doc.body().to_string());
        let on_close = Rc::clone(&self.on_action);
        let on_confirm = self.on_action;
        let footer =
            theme::Button::new("legal-confirm", self.i18n.t("model.got_it"))
                .primary()
                .size(theme::ControlSize::Medium)
                .min_width(px(88.))
                .on_click(move |_e, w, cx| {
                    cx.stop_propagation();
                    on_confirm(LoginViewAction::CloseLegal, w, cx);
                });
        theme::ModalShell::new("legal-dialog", title.clone())
            .layer_id("legal-layer")
            .size(theme::ModalSize::Medium)
            .debug_selector("legal-dialog")
            .title(title)
            .close_button(self.i18n.t("ui.close"), move |_e, w, cx| {
                cx.stop_propagation();
                on_close(LoginViewAction::CloseLegal, w, cx);
            })
            .scroll_a11y_label(self.i18n.t("a11y.scroll_legal_document"))
            .body_max_height(px(420.))
            .body(body)
            .footer(footer)
            .render(&theme, &self.ui, cx)
    }
}

fn muted_caption(theme: ResolvedTheme, text: String) -> Div {
    div()
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .child(text)
}

fn field_label(theme: ResolvedTheme, text: String) -> Div {
    let el = div().text_size(theme.body_size()).text_color(theme.ink());
    el.font_weight(FontWeight::SEMIBOLD).child(text)
}

fn brand_pane(
    i18n: &I18n,
    theme: ResolvedTheme,
    on_action: &LoginViewActionHandler,
) -> impl IntoElement {
    let logo = h_flex()
        .size(px(48.))
        .rounded(theme.radius_tile())
        .border_1();
    let logo = logo.border_color(theme.hairline()).bg(theme.card());
    let logo = logo.justify_center().child(product_mark(30.));
    let name = div()
        .text_size(theme.heading_size())
        .text_color(theme.ink());
    let name = name
        .font_weight(FontWeight::SEMIBOLD)
        .child(crate::brand::product().to_string());
    let header = h_flex()
        .absolute()
        .top(px(28.))
        .left(px(32.))
        .right(px(32.));
    let header = header.gap_3().child(logo).child(name);
    let link = |id: &'static str, key: &str, doc: LegalDoc| {
        legal_link(id, i18n.t(key), doc, theme, on_action)
    };
    let privacy = link(
        "login-legal-privacy",
        "login.legal_privacy",
        LegalDoc::Privacy,
    );
    let terms = link("login-legal-terms", "login.legal_terms", LegalDoc::Terms);
    let legal_row = h_flex().mt_1().gap_1().text_size(theme.caption_size());
    let legal_row = legal_row
        .text_color(theme.muted())
        .child(privacy)
        .child(div().child(i18n.t("login.legal_and")))
        .child(terms);
    let tagline = div().text_size(theme.body_size()).text_color(theme.ink());
    let tagline = tagline.opacity(0.78).child(i18n.t("login.brand_tagline"));
    let flow = muted_caption(theme, i18n.t("login.brand_flow"))
        .font_family(theme::mono_font().family);
    let foot = v_flex()
        .absolute()
        .bottom(px(32.))
        .left(px(32.))
        .right(px(32.));
    let foot = foot
        .gap_3()
        .child(tagline)
        .child(flow)
        .child(muted_caption(theme, i18n.t("login.brand_meta")))
        .child(legal_row);
    let pane = div().id("login-brand").flex_1().min_w_0().max_w(px(540.));
    let pane = pane.h_full().relative().overflow_hidden();
    pane.bg(theme.auth_brand_canvas())
        .child(blueprint_scene(theme))
        .child(header)
        .child(foot)
}

fn legal_link(
    id: &'static str,
    label: String,
    doc: LegalDoc,
    theme: ResolvedTheme,
    on_action: &LoginViewActionHandler,
) -> impl IntoElement {
    let on_open = Rc::clone(on_action);
    let link = theme::interactive(id, label.clone(), &theme).underline();
    let link = link.text_color(theme.ink()).opacity(0.72).cursor_pointer();
    link.hover(move |s| s.text_color(theme.auth_accent()).opacity(1.))
        .child(label)
        .on_click(move |_e, w, cx| {
            cx.stop_propagation();
            on_open(LoginViewAction::OpenLegal(doc), w, cx);
        })
}

fn login_progress(
    i18n: &I18n,
    theme: ResolvedTheme,
    on_otp: bool,
) -> impl IntoElement {
    let s1 =
        progress_step(theme, on_otp, "1", i18n.t("login.step_email"), true);
    let s2 = progress_step(theme, false, "2", i18n.t("login.step_otp"), on_otp);
    let rule = div().flex_1().min_w(px(20.)).child(theme::h_divider());
    h_flex().mb(px(44.)).gap_2().child(s1).child(rule).child(s2)
}

fn progress_step(
    theme: ResolvedTheme,
    done: bool,
    number: &'static str,
    label: String,
    active: bool,
) -> impl IntoElement {
    let fg = if active {
        theme.auth_on_accent()
    } else {
        theme.muted()
    };
    let border = if active {
        theme.auth_accent()
    } else {
        theme.control_border()
    };
    let bg = if active {
        theme.auth_accent()
    } else {
        theme.card()
    };
    let badge = h_flex().size(px(26.)).rounded_full().border_1().bg(bg);
    let badge = badge.justify_center().border_color(border).text_color(fg);
    let badge: AnyElement = if done {
        badge
            .child(theme::icons::check().size(px(14.)).text_color(fg))
            .into_any_element()
    } else {
        badge
            .text_size(theme.caption_size())
            .font_family(theme::mono_font().family)
            .child(number.to_string())
            .into_any_element()
    };
    let weight = if active {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::NORMAL
    };
    let color = if active {
        theme.selected_ink()
    } else {
        theme.muted()
    };
    let text = div().text_size(theme.caption_size()).font_weight(weight);
    h_flex()
        .gap_2()
        .child(badge)
        .child(text.text_color(color).child(label))
}

fn email_form(
    email: &Entity<InputState>,
    busy: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let mode = if busy {
        theme::InputMode::ReadOnly
    } else {
        theme::InputMode::Editable
    };
    let field =
        theme::TextField::new("email", i18n.t("login.email"), email.clone())
            .placeholder(i18n.t("login.email_placeholder"))
            .size(theme::ControlSize::Large)
            .mode(mode)
            .when(busy, |f| f.opacity(0.7));
    v_flex()
        .gap_2()
        .child(field_label(theme, i18n.t("login.email")))
        .child(field)
        .child(muted_caption(theme, i18n.t("login.auto_register")))
}

fn otp_form(
    code_entity: &Entity<InputState>,
    busy: bool,
    code: &str,
    i18n: &I18n,
    theme: ResolvedTheme,
    on_action: &LoginViewActionHandler,
) -> impl IntoElement {
    let on_change = Rc::clone(on_action);
    let change_btn =
        theme::Button::new("change-email", i18n.t("login.change_email"))
            .ghost()
            .size(theme::ControlSize::Small)
            .disabled(busy)
            .on_click(move |_, w, cx| {
                on_change(LoginViewAction::ChangeEmail, w, cx);
            });
    let label = field_label(theme, i18n.t("login.otp"));
    let overlay = div().absolute().top_0().left_0().right_0().bottom_0();
    let overlay =
        overlay
            .opacity(0.02)
            .child(code_field(code_entity, busy, theme));
    v_flex()
        .gap_2()
        .child(h_flex().justify_between().child(label).child(change_btn))
        .child(
            div()
                .relative()
                .child(otp_cells(theme, code))
                .child(overlay),
        )
        .child(muted_caption(theme, i18n.t("login.otp_hint")))
}

fn code_field(
    code: &Entity<InputState>,
    locked: bool,
    theme: ResolvedTheme,
) -> AnyElement {
    // Invisible editor over the OTP cells so tapping anywhere focuses it;
    // omitted while sending/verifying so keystrokes cannot mutate OTP state.
    let f = h_flex()
        .relative()
        .w_full()
        .h_full()
        .whitespace_nowrap()
        .px_3();
    let f = f
        .rounded(theme.radius_control())
        .border_1()
        .bg(theme.soft());
    let f = f
        .border_color(theme.control_border())
        .font(theme::ui_font());
    let f = f
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .text_color(theme.ink());
    if locked {
        let locked_div = f.id("otp-locked").opacity(0.7);
        #[cfg(test)]
        let locked_div = locked_div.debug_selector(|| "otp-locked".to_owned());
        locked_div.into_any_element()
    } else {
        let editable = f.child(text_input("otp", code, &theme));
        #[cfg(test)]
        let editable = editable.debug_selector(|| "otp-editable".to_owned());
        editable.into_any_element()
    }
}

fn otp_cells(theme: ResolvedTheme, code: &str) -> impl IntoElement {
    let mut row = div().flex().gap_2().w_full();
    for index in 0..EMAIL_OTP_LENGTH {
        let ch = code.chars().nth(index).unwrap_or(' ');
        let filled = !ch.is_whitespace();
        let border = if filled {
            theme.auth_accent()
        } else {
            theme.control_border()
        };
        let text = if filled {
            ch.to_string()
        } else {
            String::new()
        };
        let cell = h_flex().id(("otp-cell", index as u64)).flex_1().h(px(52.));
        let cell = cell
            .rounded(theme.radius_control())
            .border_1()
            .bg(theme.soft());
        let cell = cell
            .border_color(border)
            .justify_center()
            .text_color(theme.ink());
        let cell = cell
            .text_size(theme.heading_size())
            .font_weight(FontWeight::SEMIBOLD)
            .font_family(theme::mono_font().family)
            .child(text);
        row = row.child(cell);
    }
    row
}

fn blueprint_scene(theme: ResolvedTheme) -> impl IntoElement {
    const CARDS: &[(f32, f32, f32, f32)] = &[
        (120., 90., 150., 96.),
        (300., 70., 130., 88.),
        (200., 210., 170., 110.),
        (390., 240., 120., 84.),
        (140., 360., 140., 90.),
        (330., 380., 160., 100.),
    ];
    const DOTS: &[(f32, f32)] = &[(270., 160.), (310., 250.), (250., 340.)];
    const LINES: &[(f32, f32, f32, f32)] = &[
        (195., 140., 100., 1.),
        (270., 160., 1., 90.),
        (250., 265., 140., 1.),
        (250., 340., 1., 40.),
    ];
    let mut scene = div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .opacity(0.55);
    for &(x, y, w, h) in CARDS {
        let bar = |mt_lg: bool, bh: f32, frac: f32, strong: bool| {
            let b = div().mx_3().h(px(bh)).w(px(w * frac));
            let b = if mt_lg { b.mt_3() } else { b.mt_2() };
            let bg = if strong {
                theme.control_border()
            } else {
                theme.soft()
            };
            b.rounded(theme.radius_pill()).bg(bg)
        };
        let card = div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h));
        let card = card
            .rounded(theme.radius_control())
            .border_1()
            .bg(theme.card());
        scene = scene.child(
            card.border_color(theme.hairline())
                .child(bar(true, 8., 0.45, true))
                .child(bar(false, 6., 0.7, false))
                .child(bar(false, 6., 0.55, false)),
        );
    }
    for &(x, y) in DOTS {
        let dot = div().absolute().left(px(x)).top(px(y)).size(px(8.));
        let dot = dot.rounded_full().border_1().bg(theme.card());
        scene = scene.child(dot.border_color(theme.control_border()));
    }
    for &(x, y, w, h) in LINES {
        let line = div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h));
        scene = scene.child(line.bg(theme.hairline()));
    }
    scene
}
