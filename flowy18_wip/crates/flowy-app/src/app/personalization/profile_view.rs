//! Stateless Profile tab form body for Personalization.

use flowy_ui as ui;
use flowy_ui::ResolvedTheme;
use gpui::{App, Entity, FontWeight, div, prelude::*, px};
use gpui_kit::base::input::{InputState, TextareaState};

use super::controller::{PersonalizationController, insert_line_break};
use crate::i18n::I18n;

pub(super) fn render_profile_form(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> gpui::Div {
    let ctrl = controller.read(cx);
    let nickname = ctrl.nickname().clone();
    let occupation = ctrl.occupation().clone();
    let about = ctrl.about().clone();
    let instructions = ctrl.instructions().clone();

    let identity = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(16.))
        .child(single_line_field(
            i18n,
            theme,
            "more-nickname",
            "more.nickname",
            "more.nickname_placeholder",
            nickname,
        ))
        .child(single_line_field(
            i18n,
            theme,
            "more-occupation",
            "more.occupation",
            "more.occupation_placeholder",
            occupation,
        ));

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(identity)
        .child(multi_line_field(
            i18n,
            theme,
            "more-about",
            "more.about",
            "more.about_placeholder",
            about,
        ))
        .child(ui::h_divider())
        .child(div().pt(px(4.)).child(multi_line_field(
            i18n,
            theme,
            "more-instructions",
            "more.instructions",
            "more.instructions_placeholder",
            instructions,
        )))
}

pub(super) fn field_label(theme: ResolvedTheme, text: String) -> gpui::Div {
    div()
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .child(text)
}

fn single_line_field(
    i18n: &I18n,
    theme: ResolvedTheme,
    id: &'static str,
    label_key: &'static str,
    placeholder_key: &'static str,
    state: Entity<InputState>,
) -> gpui::Div {
    let label = i18n.t(label_key);
    let input = ui::TextField::new(id, label.clone(), state)
        .placeholder(i18n.t(placeholder_key))
        .quiet();

    div()
        .flex_1()
        .min_w(px(220.))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field_label(theme, label))
        .child(input)
}

/// The multi-line twin of [`single_line_field`]: same shell, fixed editor
/// height.
fn multi_line_field(
    i18n: &I18n,
    theme: ResolvedTheme,
    id: &'static str,
    label_key: &'static str,
    placeholder_key: &'static str,
    state: Entity<TextareaState>,
) -> gpui::Div {
    let label = i18n.t(label_key);
    let action_state = state.clone();
    let input = ui::TextAreaField::new(id, label.clone(), state)
        .placeholder(i18n.t(placeholder_key))
        .quiet()
        .height(px(146.))
        // Plain Enter is bound to the composer's submit action for every
        // `Input`-context editor; keep it a line break in this field.
        .on_action(move |_: &flowy_studio::SubmitComposer, window, cx| {
            insert_line_break(&action_state, window, cx);
        });

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field_label(theme, label))
        .child(input)
}
