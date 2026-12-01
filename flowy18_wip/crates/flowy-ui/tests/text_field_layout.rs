//! Single-line fields share a padded, vertically centered editing area.
use flowy_ui::{ControlSize, Density, ResolvedTheme, TextField, ThemeOptions};
use gpui::{
    AppContext, Context, Entity, Focusable, IntoElement, ParentElement, Render,
    Styled, TestAppContext, Window, div, px,
};
use gpui_kit::base::input::{InputState, TextareaState};
use gpui_kit::test::TestQueryExt;

struct FieldHarness {
    input: Entity<InputState>,
    theme: ResolvedTheme,
}

struct RawEditorsHarness {
    input: Entity<InputState>,
    area: Entity<TextareaState>,
    theme: ResolvedTheme,
}

impl Render for RawEditorsHarness {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().h(px(32.)).child(flowy_ui::text_input(
                "input",
                &self.input,
                &self.theme,
            )))
            .child(div().h(px(80.)).child(flowy_ui::text_area(
                "area",
                &self.area,
                &self.theme,
            )))
    }
}

#[gpui::test]
fn raw_single_and_multiline_editors_preserve_selection_on_theme_refresh(
    cx: &mut TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|window, cx| RawEditorsHarness {
        input: cx.new(|cx| InputState::new(window, cx)),
        area: cx.new(|cx| TextareaState::new(window, cx)),
        theme: ResolvedTheme::default(),
    });
    cx.update(|window, cx| {
        let input = view.read(cx).input.clone();
        let area = view.read(cx).area.clone();
        input.update(cx, |state, cx| {
            state.set_value("12", window, cx);
            state.select_all(window, cx);
        });
        area.update(cx, |state, cx| {
            state.set_value("hello", window, cx);
            state.select_all(window, cx);
        });
    });
    for dark in [true, false] {
        view.update(cx, |view, cx| {
            view.theme = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(view.input.read(cx).selected_range(), 0..2);
            assert_eq!(view.area.read(cx).selected_range(), 0..5);
        });
    }
}

#[gpui::test]
fn field_selection_survives_theme_changes_and_replaces_selected_text(
    cx: &mut TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|window, cx| FieldHarness {
        input: cx.new(|cx| InputState::new(window, cx)),
        theme: ResolvedTheme::default(),
    });
    cx.update(|window, cx| {
        let input = view.read(cx).input.clone();
        input.update(cx, |state, cx| {
            state.set_value("12", window, cx);
            state.select_all(window, cx);
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        window.draw(cx).clear(cx);
    });
    for dark in [true, false] {
        view.update(cx, |view, cx| {
            view.theme = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).input.read(cx).selected_range(), 0..2);
        });
    }
    cx.simulate_input("16");
    cx.read_entity(&view, |view, cx| {
        assert_eq!(view.input.read(cx).value().as_str(), "16");
    });
}

impl Render for FieldHarness {
    fn render(
        &mut self,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .text_size(self.theme.body_size())
            .child(
                TextField::new("field", "Search", self.input.clone())
                    .placeholder("搜索")
                    .render(&self.theme, cx)
                    .w(px(236.)),
            )
    }
}

#[gpui::test]
fn text_field_insets_and_centers_the_editor(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| FieldHarness {
        input: cx.new(|cx| InputState::new(window, cx)),
        theme: ResolvedTheme::default(),
    });
    for dark in [false, true] {
        for density in
            [Density::Compact, Density::Regular, Density::Comfortable]
        {
            for font_size in [12, 14, 16] {
                for value in ["", "14", "搜索"] {
                    view.update(cx, |view, cx| {
                        view.theme = ResolvedTheme::resolve(
                            ThemeOptions {
                                density,
                                font_size,
                                ..ThemeOptions::default()
                            },
                            dark,
                        );
                        cx.notify();
                    });
                    cx.update(|window, cx| {
                        let input = view.read(cx).input.clone();
                        input.update(cx, |input, cx| {
                            input.set_value(value, window, cx);
                        });
                        window.draw(cx).clear(cx);
                    });
                    cx.update(|window, cx| {
                        let shell = window.find_all_by_label("Search").into_iter().find(gpui_kit::test::ElementSnapshot::visible).expect("field shell").bounds();
                        let view = view.read(cx);
                        let editor = view.input.read(cx).input_bounds();
                        assert!(editor.left() >= shell.left() + px(12.), "editor needs a left inset: {editor:?}, shell: {shell:?}");
                        assert!(editor.right() <= shell.right() - px(12.), "editor needs a right inset");
                        assert_eq!(shell.size.height, view.theme.control_height(ControlSize::Medium));
                        let text = view.input.read(cx).text_bounds().expect("text layout");
                        assert!((text.center().y - shell.center().y).abs() <= px(1.), "text must be vertically centered: {text:?}, shell: {shell:?}");
                    });
                }
            }
        }
    }
}
