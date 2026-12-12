//! Single-line and multi-line field geometry, padding, typography, and alignment tests.
use flowy_ui::{
    ControlSize, Density, EDITOR_PADDING_X, EDITOR_PADDING_Y, InputMode,
    ResolvedTheme, SearchField, SelectField, TextAreaField, TextField,
    ThemeOptions, prelude::*,
};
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
            .child(div().h(px(80.)).child(flowy_ui::text_area_with_padding(
                "area",
                &self.area,
                &self.theme,
                flowy_ui::editor_paddings(),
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
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .text_size(self.theme.body_size())
            .child(
                TextField::new("field", "Search", self.input.clone())
                    .placeholder("搜索")
                    .theme(self.theme)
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

struct AllModesFieldHarness {
    editable: Entity<InputState>,
    readonly: Entity<InputState>,
    disabled: Entity<InputState>,
    search: Entity<InputState>,
    theme: ResolvedTheme,
}

impl Render for AllModesFieldHarness {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        // Deliberately assign an oversized parent text_size (28px) and
        // line_height (40px) to prove every field locks its own `body_size()`
        // and `control_line_height()` explicitly.
        div()
            .size_full()
            .p_4()
            .text_size(px(28.))
            .line_height(px(40.))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                TextField::new(
                    "editable-field",
                    "Editable field",
                    self.editable.clone(),
                )
                .placeholder("Type here")
                .theme(self.theme)
                .w(px(240.)),
            )
            .child(
                TextField::new(
                    "readonly-field",
                    "Readonly field",
                    self.readonly.clone(),
                )
                .mode(InputMode::ReadOnly)
                .text_debug_selector("readonly-text")
                .theme(self.theme)
                .w(px(240.)),
            )
            .child(
                TextField::new(
                    "disabled-field",
                    "Disabled field",
                    self.disabled.clone(),
                )
                .mode(InputMode::Disabled)
                .text_debug_selector("disabled-text")
                .theme(self.theme)
                .w(px(240.)),
            )
            .child(
                SearchField::new(
                    "search-field",
                    "Search field",
                    self.search.clone(),
                )
                .placeholder("Search")
                .width(px(240.))
                .theme(self.theme),
            )
            .child(
                SelectField::new("select-field", "Select field", "English")
                    .width(px(220.))
                    .theme(self.theme)
                    .on_click(|_, _, _| {}),
            )
    }
}

#[gpui::test]
fn text_field_modes_search_and_select_share_height_inset_font_and_centering(
    cx: &mut TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|window, cx| AllModesFieldHarness {
        editable: cx.new(|cx| InputState::new(window, cx)),
        readonly: cx.new(|cx| InputState::new(window, cx)),
        disabled: cx.new(|cx| InputState::new(window, cx)),
        search: cx.new(|cx| InputState::new(window, cx)),
        theme: ResolvedTheme::default(),
    });

    cx.update(|window, cx| {
        let view = view.read(cx);
        let editable = view.editable.clone();
        let readonly = view.readonly.clone();
        let disabled = view.disabled.clone();
        editable.update(cx, |s, cx| s.set_value("Flowy", window, cx));
        readonly.update(cx, |s, cx| s.set_value("ReadOnly", window, cx));
        disabled.update(cx, |s, cx| s.set_value("Disabled", window, cx));
    });

    for dark in [false, true] {
        for density in
            [Density::Compact, Density::Regular, Density::Comfortable]
        {
            for font_size in [12, 14, 16] {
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
                cx.update(|window, cx| window.draw(cx).clear(cx));

                let readonly_text = cx
                    .debug_bounds("readonly-text")
                    .expect("readonly text bounds");
                let disabled_text = cx
                    .debug_bounds("disabled-text")
                    .expect("disabled text bounds");

                cx.update(|window, cx| {
                    let expected_h = view
                        .read(cx)
                        .theme
                        .control_height(ControlSize::Medium);
                    let bounds_of = |label: &str| {
                        window
                            .find_all_by_label(label)
                            .into_iter()
                            .find(gpui_kit::test::ElementSnapshot::visible)
                            .unwrap_or_else(|| {
                                panic!("missing visible control {label:?}")
                            })
                            .bounds()
                    };

                    let editable_shell = bounds_of("Editable field");
                    let readonly_shell = bounds_of("Readonly field");
                    let disabled_shell = bounds_of("Disabled field");
                    let search_shell = bounds_of("Search field");
                    let select_shell = bounds_of("Select field");

                    for (name, shell) in [
                        ("Editable", editable_shell),
                        ("ReadOnly", readonly_shell),
                        ("Disabled", disabled_shell),
                        ("Search", search_shell),
                        ("Select", select_shell),
                    ] {
                        assert_eq!(
                            shell.size.height, expected_h,
                            "{name} height must match control_height(Medium)"
                        );
                    }
                    assert_eq!(select_shell.size.width, px(220.));

                    // Editable insets, centering, and explicit body_size/line_height (not parent 28px/40px).
                    let expected_lh = view.read(cx).theme.control_line_height();
                    let editable_state = view.read(cx).editable.read(cx);
                    let editor = editable_state.input_bounds();
                    let editable_text =
                        editable_state.text_bounds().expect("editable text");
                    let editable_lh = editable_state
                        .line_height()
                        .expect("editable line_height");
                    assert!(editor.left() >= editable_shell.left() + px(12.));
                    assert!(editor.right() <= editable_shell.right() - px(12.));
                    assert!(
                        (editable_text.center().y - editable_shell.center().y)
                            .abs()
                            <= px(1.),
                        "editable text must center vertically: {editable_text:?} vs {editable_shell:?}"
                    );
                    assert!(
                        (editable_lh - expected_lh).abs() <= px(0.5),
                        "editable text must lock control_line_height {expected_lh:?}, got {editable_lh:?}"
                    );

                    // ReadOnly & Disabled insets, centering, and explicit body_size/line_height.
                    for (mode, shell, text) in [
                        ("ReadOnly", readonly_shell, readonly_text),
                        ("Disabled", disabled_shell, disabled_text),
                    ] {
                        assert!(
                            text.left() >= shell.left() + px(12.),
                            "{mode} left inset < 12px: {text:?} vs {shell:?}"
                        );
                        assert!(
                            text.right() <= shell.right() - px(12.),
                            "{mode} right inset < 12px: {text:?} vs {shell:?}"
                        );
                        assert!(
                            (text.center().y - shell.center().y).abs()
                                <= px(1.),
                            "{mode} text must center vertically: {text:?} vs {shell:?}"
                        );
                        assert!(
                            (text.size.height - expected_lh).abs() <= px(1.),
                            "{mode} text height {text:?} must lock control_line_height {expected_lh:?}"
                        );
                    }
                });
            }
        }
    }
}

struct TextAreaHarness {
    area: Entity<TextareaState>,
    theme: ResolvedTheme,
}

impl Render for TextAreaHarness {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        // Deliberately supply mismatched parent font size & line height to
        // verify TextAreaField locks `body_size()` and `multiline_line_height()`.
        div()
            .size_full()
            .p_4()
            .text_size(px(28.))
            .line_height(px(40.))
            .child(
                TextAreaField::new("notes", "Notes", self.area.clone())
                    .placeholder("Write a note")
                    .height(px(140.))
                    .placeholder_debug_selector("notes-placeholder")
                    .theme(self.theme)
                    .w(px(320.)),
            )
    }
}

#[gpui::test]
fn text_area_field_applies_paddings_line_height_and_placeholder_alignment(
    cx: &mut TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|window, cx| TextAreaHarness {
        area: cx.new(|cx| TextareaState::new(window, cx)),
        theme: ResolvedTheme::default(),
    });

    for dark in [false, true] {
        for density in
            [Density::Compact, Density::Regular, Density::Comfortable]
        {
            for font_size in [12, 14, 16] {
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

                // 1) Empty state: verify placeholder aligns with text origin and line_height is 1.5x.
                cx.update(|window, cx| {
                    let area = view.read(cx).area.clone();
                    area.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                    });
                    window.draw(cx).clear(cx);
                });
                let placeholder = cx
                    .debug_bounds("notes-placeholder")
                    .expect("empty TextAreaField must render placeholder");
                let empty_origin = cx.update(|window, cx| {
                    let shell = window
                        .find_all_by_label("Notes")
                        .into_iter()
                        .find(gpui_kit::test::ElementSnapshot::visible)
                        .expect("Notes textarea shell")
                        .bounds();
                    let theme = view.read(cx).theme;
                    let expected_lh = theme.multiline_line_height();
                    let state = view.read(cx).area.read(cx);
                    let actual_lh =
                        state.line_height().expect("textarea line_height");
                    assert!(
                        (actual_lh - expected_lh).abs() <= px(0.5),
                        "expected 1.5x line_height {expected_lh:?}, got {actual_lh:?}"
                    );
                    let text =
                        state.text_bounds().expect("textarea text_bounds");
                    // Shell has 1px border + EDITOR_PADDING_{X,Y}.
                    assert!(
                        text.left() >= shell.left() + EDITOR_PADDING_X,
                        "textarea left inset < 12px: {text:?} vs {shell:?}"
                    );
                    assert!(
                        text.top() >= shell.top() + EDITOR_PADDING_Y,
                        "textarea top inset < 10px: {text:?} vs {shell:?}"
                    );
                    assert!(
                        (text.left() - (shell.left() + px(1.) + EDITOR_PADDING_X))
                            .abs()
                            <= px(1.),
                        "textarea text origin.x drift: {text:?} vs {shell:?}"
                    );
                    assert!(
                        (text.top() - (shell.top() + px(1.) + EDITOR_PADDING_Y))
                            .abs()
                            <= px(1.),
                        "textarea text origin.y drift: {text:?} vs {shell:?}"
                    );
                    assert!(
                        (placeholder.left() - text.left()).abs() <= px(1.),
                        "placeholder.left {placeholder:?} must match text.left {text:?}"
                    );
                    assert!(
                        (placeholder.top() - text.top()).abs() <= px(1.),
                        "placeholder.top {placeholder:?} must match text.top {text:?}"
                    );
                    assert!(
                        (placeholder.size.height - expected_lh).abs() <= px(1.),
                        "placeholder height {placeholder:?} must match multiline_line_height {expected_lh:?}"
                    );
                    text.origin
                });

                // 2) Non-empty multiline state: placeholder hides, text origin & 1.5x line_height stay identical.
                cx.update(|window, cx| {
                    let area = view.read(cx).area.clone();
                    area.update(cx, |state, cx| {
                        state.set_value("Line one\nLine two", window, cx);
                    });
                    window.draw(cx).clear(cx);
                });
                assert!(
                    cx.debug_bounds("notes-placeholder").is_none(),
                    "placeholder must hide when TextAreaField has text"
                );
                cx.update(|_, cx| {
                    let theme = view.read(cx).theme;
                    let state = view.read(cx).area.read(cx);
                    let actual_lh =
                        state.line_height().expect("filled line_height");
                    assert!(
                        (actual_lh - theme.multiline_line_height()).abs()
                            <= px(0.5)
                    );
                    let text =
                        state.text_bounds().expect("filled text_bounds");
                    assert!(
                        (text.origin.x - empty_origin.x).abs() <= px(1.)
                            && (text.origin.y - empty_origin.y).abs() <= px(1.),
                        "filled text origin {:?} drifted from empty origin {:?}",
                        text.origin,
                        empty_origin
                    );
                });
            }
        }
    }
}

struct ClipAndFocusHarness {
    text: Entity<InputState>,
    area: Entity<TextareaState>,
    search: Entity<InputState>,
    theme: ResolvedTheme,
    with_clip_probe: bool,
}

impl Render for ClipAndFocusHarness {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        const LONG_HINT: &str = "Very long localized placeholder text that must clip cleanly inside narrow input bounds";
        let probe_color = self.theme.accent();
        let attach_probe = |enabled: bool| {
            enabled.then(|| {
                div()
                    .absolute()
                    .top(px(4.))
                    .left(px(4.))
                    .w(px(2.))
                    .h(px(2.))
                    .bg(probe_color)
            })
        };
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                TextField::new("narrow-text", "Narrow text", self.text.clone())
                    .placeholder(LONG_HINT)
                    .size(ControlSize::Small)
                    .text_debug_selector("narrow-text-hint")
                    .theme(self.theme)
                    .w(px(60.))
                    .children(attach_probe(self.with_clip_probe)),
            )
            .child(
                TextAreaField::new(
                    "narrow-area",
                    "Narrow area",
                    self.area.clone(),
                )
                .placeholder(LONG_HINT)
                .height(px(48.))
                .placeholder_debug_selector("narrow-area-hint")
                .theme(self.theme)
                .w(px(88.))
                .children(attach_probe(self.with_clip_probe)),
            )
            .child(
                SearchField::new(
                    "narrow-search",
                    "Narrow search",
                    self.search.clone(),
                )
                .placeholder(LONG_HINT)
                .width(px(96.))
                .placeholder_debug_selector("narrow-search-hint")
                .theme(self.theme)
                .children(attach_probe(self.with_clip_probe)),
            )
    }
}

fn hsla_approx_eq(a: gpui::Hsla, b: gpui::Hsla) -> bool {
    (a.h - b.h).abs() < 0.01
        && (a.s - b.s).abs() < 0.01
        && (a.l - b.l).abs() < 0.01
        && (a.a - b.a).abs() < 0.01
}

#[expect(clippy::panic, reason = "integration test assertion helper")]
fn shell_quad_border(
    window: &Window,
    shell: gpui::Bounds<gpui::Pixels>,
) -> gpui::Hsla {
    let scale = window.scale_factor();
    let expected_left = f32::from(shell.left()) * scale;
    let expected_top = f32::from(shell.top()) * scale;
    let expected_w = f32::from(shell.size.width) * scale;
    let expected_h = f32::from(shell.size.height) * scale;
    window
        .painted_quads()
        .into_iter()
        .find(|quad| {
            (quad.bounds.left().as_f32() - expected_left).abs() <= 1.0
                && (quad.bounds.top().as_f32() - expected_top).abs() <= 1.0
                && (quad.bounds.size.width.as_f32() - expected_w).abs() <= 1.0
                && (quad.bounds.size.height.as_f32() - expected_h).abs() <= 1.0
                && quad.border_widths.top.as_f32() >= 0.5
        })
        .unwrap_or_else(|| panic!("missing bordered quad for shell {shell:?}"))
        .border_color
}

fn assert_inner_quad_clipped_to_shell(
    window: &Window,
    name: &str,
    shell: gpui::Bounds<gpui::Pixels>,
    max_right_inset_px: f32,
) {
    let scale = window.scale_factor();
    let shell_left = f32::from(shell.left()) * scale;
    let shell_right = f32::from(shell.right()) * scale;
    let shell_top = f32::from(shell.top()) * scale;
    let shell_bottom = f32::from(shell.bottom()) * scale;
    let max_clip_right = max_right_inset_px.mul_add(-scale, shell_right) + 1.0;

    let inner_quads: Vec<_> = window
        .painted_quads()
        .into_iter()
        .filter(|quad| {
            let left = quad.bounds.left().as_f32();
            let top = quad.bounds.top().as_f32();
            let w = quad.bounds.size.width.as_f32();
            let h = quad.bounds.size.height.as_f32();
            let is_shell = (left - shell_left).abs() <= 1.0
                && (top - shell_top).abs() <= 1.0
                && (w - (shell_right - shell_left)).abs() <= 1.0
                && (h - (shell_bottom - shell_top)).abs() <= 1.0;
            !is_shell
                && left >= shell_left - 0.5
                && left <= shell_right + 0.5
                && top >= shell_top - 0.5
                && top <= shell_bottom + 0.5
        })
        .collect();

    assert!(
        !inner_quads.is_empty(),
        "{name} expected at least one painted inner editor quad inside shell {shell:?}"
    );
    for quad in inner_quads {
        let clip = quad.content_mask.bounds;
        assert!(
            clip.left().as_f32() >= shell_left - 0.5,
            "{name} content_mask left {} spilled outside shell left {shell_left}",
            clip.left().as_f32()
        );
        assert!(
            clip.right().as_f32() <= max_clip_right,
            "{name} content_mask right {} exceeded expected clip right {max_clip_right} (shell right {shell_right})",
            clip.right().as_f32()
        );
        assert!(
            clip.top().as_f32() >= shell_top - 0.5,
            "{name} content_mask top {} spilled outside shell top {shell_top}",
            clip.top().as_f32()
        );
        assert!(
            clip.bottom().as_f32() <= shell_bottom + 0.5,
            "{name} content_mask bottom {} exceeded shell bottom {shell_bottom}",
            clip.bottom().as_f32()
        );
    }
}

#[gpui::test]
fn narrow_editable_fields_clip_long_placeholders_within_shell_bounds(
    cx: &mut TestAppContext,
) {
    let (_view, cx) = cx.add_window_view(|window, cx| ClipAndFocusHarness {
        text: cx.new(|cx| InputState::new(window, cx)),
        area: cx.new(|cx| TextareaState::new(window, cx)),
        search: cx.new(|cx| InputState::new(window, cx)),
        theme: ResolvedTheme::default(),
        with_clip_probe: true,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Confirm the long placeholders genuinely exceed the narrow shells (so
    // clipping is actively exercised) and SearchField locks control_line_height.
    let text_hint = cx
        .debug_bounds("narrow-text-hint")
        .expect("narrow text placeholder bounds");
    let area_hint = cx
        .debug_bounds("narrow-area-hint")
        .expect("narrow area placeholder bounds");
    let search_hint = cx
        .debug_bounds("narrow-search-hint")
        .expect("narrow search placeholder bounds");
    let expected_lh = ResolvedTheme::default().control_line_height();
    assert!(
        text_hint.size.width > px(60.),
        "long text placeholder must exceed 60px box to exercise clipping: {text_hint:?}"
    );
    assert!(
        area_hint.size.height > px(48.),
        "long multiline placeholder must exceed 48px box height to exercise clipping: {area_hint:?}"
    );
    assert!(
        search_hint.size.width > px(96.),
        "long search placeholder must exceed 96px box to exercise clipping: {search_hint:?}"
    );
    assert!(
        (search_hint.size.height - expected_lh).abs() <= px(1.),
        "SearchField placeholder height {search_hint:?} must lock control_line_height {expected_lh:?}"
    );

    // Verify each narrow Editable shell installs an `.overflow_hidden()` clip
    // mask strictly bounded to the field shell (never the outer window width).
    cx.update(|window, _cx| {
        for label in ["Narrow text", "Narrow area", "Narrow search"] {
            let shell = window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing visible control {label:?}"))
                .bounds();
            assert_inner_quad_clipped_to_shell(window, label, shell, 0.0);
        }
    });
}

#[gpui::test]
fn focusing_input_fields_activates_focus_ring_border_in_both_themes(
    cx: &mut TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|window, cx| ClipAndFocusHarness {
        text: cx.new(|cx| InputState::new(window, cx)),
        area: cx.new(|cx| TextareaState::new(window, cx)),
        search: cx.new(|cx| InputState::new(window, cx)),
        theme: ResolvedTheme::default(),
        with_clip_probe: false,
    });

    for dark in [false, true] {
        let theme = ResolvedTheme::resolve(ThemeOptions::default(), dark);
        view.update(cx, |view, cx| {
            view.theme = theme;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.blur(cx);
            window.draw(cx).clear(cx);
        });

        let expected_idle: gpui::Hsla = theme.control_border().into();
        let expected_focus: gpui::Hsla = theme.focus_ring().into();

        // Unfocused: all three shells paint `control_border()`.
        cx.update(|window, _cx| {
            for label in ["Narrow text", "Narrow area", "Narrow search"] {
                let shell = window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .expect("shell")
                    .bounds();
                let border = shell_quad_border(window, shell);
                assert!(
                    hsla_approx_eq(border, expected_idle),
                    "unfocused {label} dark={dark}: expected {expected_idle:?}, got {border:?}"
                );
            }
        });

        // Focusing each control switches only its shell border to `focus_ring()`.
        let handles = cx.read_entity(&view, |view, cx| {
            [
                ("Narrow text", view.text.focus_handle(cx)),
                ("Narrow area", view.area.focus_handle(cx)),
                ("Narrow search", view.search.focus_handle(cx)),
            ]
        });
        for (focused_label, handle) in &handles {
            cx.update(|window, cx| {
                window.focus(handle, cx);
                window.draw(cx).clear(cx);
                for (label, _) in &handles {
                    let shell = window
                        .find_all_by_label(label)
                        .into_iter()
                        .find(gpui_kit::test::ElementSnapshot::visible)
                        .expect("shell")
                        .bounds();
                    let border = shell_quad_border(window, shell);
                    let expected = if label == focused_label {
                        expected_focus
                    } else {
                        expected_idle
                    };
                    assert!(
                        hsla_approx_eq(border, expected),
                        "when {focused_label} focused (dark={dark}), {label} expected {expected:?}, got {border:?}"
                    );
                }
            });
        }

        // Blurring restores `control_border()` on every shell.
        cx.update(|window, cx| {
            window.blur(cx);
            window.draw(cx).clear(cx);
            for (label, _) in &handles {
                let shell = window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .expect("shell")
                    .bounds();
                let border = shell_quad_border(window, shell);
                assert!(
                    hsla_approx_eq(border, expected_idle),
                    "blurred {label} dark={dark}: expected {expected_idle:?}, got {border:?}"
                );
            }
        });
    }
}

#[gpui::test]
fn clicking_search_field_outer_shell_focuses_the_input(
    cx: &mut TestAppContext,
) {
    struct SearchClickHarness {
        search: Entity<InputState>,
        theme: ResolvedTheme,
    }
    impl Render for SearchClickHarness {
        fn render(
            &mut self,
            _: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div().size_full().p_4().child(
                SearchField::new(
                    "click-search",
                    "Click search",
                    self.search.clone(),
                )
                .placeholder("Filter items")
                .width(px(240.))
                .theme(self.theme),
            )
        }
    }

    let (view, cx) = cx.add_window_view(|window, cx| SearchClickHarness {
        search: cx.new(|cx| InputState::new(window, cx)),
        theme: ResolvedTheme::default(),
    });
    let click_point = cx.update(|window, cx| {
        window.blur(cx);
        window.draw(cx).clear(cx);
        let shell = window
            .find_all_by_label("Click search")
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("Click search shell")
            .bounds();
        let editor = view.read(cx).search.read(cx).input_bounds();
        // Click strictly inside the leading icon / left padding zone (outside the text input).
        let target = gpui::point(shell.left() + px(14.), shell.center().y);
        assert!(
            target.x < editor.left(),
            "click point {target:?} must lie in outer icon/padding area left of editor {editor:?}"
        );
        assert!(!view.read(cx).search.focus_handle(cx).is_focused(window));
        target
    });

    cx.simulate_click(click_point, gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).search.focus_handle(cx).is_focused(window),
            "clicking SearchField outer icon/padding area must focus the search input"
        );
    });
}
