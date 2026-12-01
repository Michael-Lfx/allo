use super::FlowyApp;
use flowy_ui as ui;
use gpui::{Context, Entity, FontWeight, div, prelude::*, px};
use gpui_kit::base::input::{InputState, TextareaState};

pub(super) fn form(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    let helper_size = app.theme.helper_size();
    let identity = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(16.))
        .child(field(
            app,
            cx,
            "more-nickname",
            "more.nickname",
            "more.nickname_placeholder",
            &app.persona.nickname,
        ))
        .child(field(
            app,
            cx,
            "more-occupation",
            "more.occupation",
            "more.occupation_placeholder",
            &app.persona.occupation,
        ));

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(identity)
        .child(area(
            app,
            cx,
            "more-about",
            "more.about",
            "more.about_placeholder",
            &app.persona.about,
        ))
        .child(
            div()
                .font(ui::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(app.theme.muted())
                .whitespace_normal()
                .child(app.t("more.about_hint")),
        )
        .child(ui::h_divider(&app.theme))
        .child(div().pt(px(4.)).child(area(
            app,
            cx,
            "more-instructions",
            "more.instructions",
            "more.instructions_placeholder",
            &app.persona.instructions,
        )))
}

fn field(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
    id: &'static str,
    label_key: &'static str,
    placeholder_key: &'static str,
    state: &Entity<InputState>,
) -> impl IntoElement {
    let label = app.t(label_key);
    let input = ui::TextField::new(id, label.clone(), state.clone())
        .placeholder(app.t(placeholder_key))
        .quiet();

    div()
        .flex_1()
        .min_w(px(220.))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .font(ui::ui_font())
                .text_size(app.theme.body_size())
                .line_height(app.theme.control_line_height())
                .font_weight(FontWeight::MEDIUM)
                .text_color(app.theme.ink())
                .child(label),
        )
        .child(input.render(&app.theme, cx))
}

/// The multi-line twin of [`field`]: same shell, fixed editor height.
fn area(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
    id: &'static str,
    label_key: &'static str,
    placeholder_key: &'static str,
    state: &Entity<TextareaState>,
) -> impl IntoElement {
    let label = app.t(label_key);
    let input = ui::TextAreaField::new(id, label.clone(), state.clone())
        .placeholder(app.t(placeholder_key))
        .quiet()
        .height(px(146.))
        .render(&app.theme, cx)
        // Plain Enter is bound to the composer's submit action for every
        // `Input`-context editor; keep it a line break in this field.
        .on_action(cx.listener({
            let state = state.clone();
            move |app, _: &flowy_studio::SubmitComposer, window, cx| {
                app.insert_line_break(&state, window, cx);
            }
        }));

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .font(ui::ui_font())
                .text_size(app.theme.body_size())
                .line_height(app.theme.control_line_height())
                .font_weight(FontWeight::MEDIUM)
                .text_color(app.theme.ink())
                .child(label),
        )
        .child(input)
}
