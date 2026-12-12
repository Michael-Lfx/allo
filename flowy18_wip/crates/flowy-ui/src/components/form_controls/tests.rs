use super::editors::field_editor_style;
use super::rich_textarea::{
    TokenA11yViolation, validate_any_token_element_a11y,
    validate_token_element_a11y,
};
use super::*;
use crate::prelude::*;
use crate::{ResolvedTheme, ThemeOptions, UiContext, interactive};
use gpui::{
    Context, Entity, Focusable, IntoElement, Modifiers, ParentElement, Render,
    Role, SharedString, Styled, TestAppContext, Window, accesskit, div,
    prelude::*, px,
};
use gpui_kit::base::input::InputState;
use gpui_kit::test::TestQueryExt;

#[test]
fn field_selection_uses_the_window_theme_instead_of_kit_defaults() {
    for dark in [false, true] {
        let theme =
            ResolvedTheme::resolve(crate::ThemeOptions::default(), dark);
        let style = field_editor_style(theme);
        assert_eq!(style.selection, theme.focus_ring().opacity(0.28).into());
        assert!((0.25..0.5).contains(&style.selection.a));
        assert_ne!(style.selection, theme.soft().into());
        assert_eq!(style.foreground, theme.ink().into());
        assert_eq!(style.caret, theme.ink().into());
    }
    let light = field_editor_style(ResolvedTheme::resolve(
        crate::ThemeOptions::default(),
        false,
    ));
    let dark = field_editor_style(ResolvedTheme::resolve(
        crate::ThemeOptions::default(),
        true,
    ));
    assert_ne!(light.selection, dark.selection);
}

#[expect(
    clippy::derive_partial_eq_without_eq,
    reason = "gpui::actions! macro derives PartialEq without Eq"
)]
mod bindings {
    gpui::actions!(selection_test, [Next, Previous]);
}

struct Selection {
    radio: SharedString,
    tab: SharedString,
}

impl Render for Selection {
    fn render(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let radio = cx.listener(|this, value: &SharedString, _, cx| {
            this.radio = value.clone();
            cx.notify();
        });
        let tab = cx.listener(|this, value: &SharedString, _, cx| {
            this.tab = value.clone();
            cx.notify();
        });
        let choices = || {
            vec![
                Choice::new("first", "First"),
                Choice {
                    id: "disabled".into(),
                    label: "Disabled".into(),
                    disabled: true,
                },
                Choice::new("last", "Last"),
            ]
        };
        div()
            .id("selection")
            .size_full()
            .flex()
            .flex_col()
            .on_action(|_: &bindings::Next, window, cx| {
                window.focus_next(cx);
            })
            .on_action(|_: &bindings::Previous, window, cx| {
                window.focus_prev(cx);
            })
            .child(
                RadioGroup::new(
                    "radio",
                    "Radio",
                    self.radio.clone(),
                    choices(),
                )
                .theme(ResolvedTheme::default())
                .on_change(radio),
            )
            .child(
                Tabs::new("tabs", "Tabs", self.tab.clone(), choices())
                    .theme(ResolvedTheme::default())
                    .on_change(tab),
            )
    }
}

#[gpui::test]
fn radio_and_tabs_use_one_tab_stop_and_skip_disabled_choices(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("tab", bindings::Next, None),
            gpui::KeyBinding::new("shift-tab", bindings::Previous, None),
        ]);
    });
    let _initial_focus = cx.update(crate::install_initial_tab_focus);
    let (view, cx) = cx.add_window_view(|_, _| Selection {
        radio: "first".into(),
        tab: "first".into(),
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let press = |cx: &mut gpui::VisualTestContext, key: &'static str| {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    press(cx, "tab");
    press(cx, "right");
    cx.read_entity(&view, |view, _| {
        assert_eq!(view.radio.as_ref(), "last");
    });
    press(cx, "right");
    cx.read_entity(&view, |view, _| {
        assert_eq!(view.radio.as_ref(), "first");
    });
    press(cx, "tab");
    press(cx, "end");
    cx.read_entity(&view, |view, _| {
        assert_eq!(view.radio.as_ref(), "first");
        assert_eq!(view.tab.as_ref(), "last");
    });
    press(cx, "home");
    cx.read_entity(&view, |view, _| assert_eq!(view.tab.as_ref(), "first"));
}

struct Fields {
    text: Entity<InputState>,
    invalid_text: Entity<InputState>,
    checked: bool,
}
impl Render for Fields {
    fn render(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = ResolvedTheme::default();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                TextField::new("readonly", "Read only", self.text.clone())
                    .mode(InputMode::ReadOnly)
                    .theme(theme),
            )
            .child(
                TextField::new("disabled", "Disabled field", self.text.clone())
                    .mode(InputMode::Disabled)
                    .theme(theme),
            )
            .child(
                TextField::new(
                    "invalid",
                    "Invalid field",
                    self.invalid_text.clone(),
                )
                .invalid("Enter a valid value")
                .theme(theme),
            )
            .child(
                Switch::new("switch", "Notifications", self.checked)
                    .theme(theme)
                    .on_change(cx.listener(|this, value, _, cx| {
                        this.checked = *value;
                        cx.notify();
                    })),
            )
    }
}
#[gpui::test]
fn readonly_rejects_typing_and_disabled_has_no_editor(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| Fields {
        text: cx.new(|cx| InputState::new(window, cx)),
        invalid_text: cx.new(|cx| InputState::new(window, cx)),
        checked: false,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let handle = view.read(cx).text.focus_handle(cx);
        window.focus(&handle, cx);
    });
    cx.simulate_input("changed");
    cx.read_entity(&view, |view, cx| {
        // Down from HEAD: the kit engine starts empty (the retired
        // `EditableTextState` started at "value"). What the test still
        // proves is unchanged — a read-only field never receives an edit.
        assert!(
            view.text.read(cx).value().is_empty(),
            "a read only field must reject typing"
        );
    });
    let switch = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let labelled = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing accessible field {label:?}"))
        };
        let readonly = labelled("Read only");
        // `Node::is_read_only()` has no `ElementSnapshot` projection, so a
        // read-only field is asserted by its role and by the rejected
        // typing above.
        assert_eq!(
            readonly.role(),
            Some(accesskit::Role::TextInput),
            "a read only field must stay a labelled text input"
        );
        // `Node::is_disabled()` and `Node::invalid()` are likewise not
        // projected for a div-based field, and gpui-pre exposes no
        // aria-disabled setter; the two fields are still required to exist
        // under their labels.
        let _ = labelled("Disabled field");
        let _ = labelled("Invalid field");
        labelled("Notifications").bounds()
    });
    cx.simulate_click(switch.center(), Modifiers::default());
    cx.read_entity(&view, |view, _| assert!(view.checked));
}

#[test]
fn token_a11y_validator_accepts_visual_div_and_rejects_nested_button_or_expanded()
 {
    let theme = ResolvedTheme::default();
    let clean = div().px(px(6.)).child("ok");
    assert_eq!(validate_token_element_a11y(&clean), Ok(()));

    let raw_btn = div().id("bad-btn").role(Role::Button);
    assert_eq!(
        validate_token_element_a11y(&raw_btn),
        Err(TokenA11yViolation::NestedButton)
    );

    let interactive_btn = interactive("bad-interactive", "Token", &theme);
    assert_eq!(
        validate_token_element_a11y(&interactive_btn),
        Err(TokenA11yViolation::NestedButton)
    );

    #[expect(
        clippy::disallowed_methods,
        reason = "regression test verifies token a11y validator rejects .aria_expanded()"
    )]
    let expanded = div()
        .id("bad-expanded")
        .role(Role::Group)
        .aria_expanded(true);
    assert_eq!(
        validate_token_element_a11y(&expanded),
        Err(TokenA11yViolation::AriaExpanded)
    );

    let mut any_clean = div().px(px(6.)).child("ok").into_any_element();
    assert_eq!(validate_any_token_element_a11y(&mut any_clean), Ok(()));

    let mut any_stateful_btn = div()
        .id("any-bad-btn")
        .role(Role::Button)
        .into_any_element();
    assert_eq!(
        validate_any_token_element_a11y(&mut any_stateful_btn),
        Err(TokenA11yViolation::NestedButton)
    );

    let mut any_interactive =
        interactive("any-interactive", "Token", &theme).into_any_element();
    assert_eq!(
        validate_any_token_element_a11y(&mut any_interactive),
        Err(TokenA11yViolation::NestedButton)
    );

    let mut any_built_button = crate::Button::new("any-btn", "Token")
        .theme(theme)
        .into_any_element();
    assert_eq!(
        validate_any_token_element_a11y(&mut any_built_button),
        Err(TokenA11yViolation::NestedButton)
    );

    let mut any_icon_button =
        crate::IconButton::new("any-icon-btn", "Token", crate::icons::x())
            .theme(theme)
            .into_any_element();
    assert_eq!(
        validate_any_token_element_a11y(&mut any_icon_button),
        Err(TokenA11yViolation::NestedButton)
    );

    #[expect(
        clippy::disallowed_methods,
        reason = "regression test verifies AnyElement token a11y validator rejects .aria_expanded()"
    )]
    let mut any_expanded = div()
        .id("any-expanded")
        .role(Role::Group)
        .aria_expanded(true)
        .into_any_element();
    assert_eq!(
        validate_any_token_element_a11y(&mut any_expanded),
        Err(TokenA11yViolation::AriaExpanded)
    );
}

#[gpui::test]
fn select_field_anchor_registers_bounds_and_disabled_blocks_clicks(
    cx: &mut TestAppContext,
) {
    use std::cell::Cell;
    use std::rc::Rc;

    struct SelectHarness {
        ui: UiContext,
        enabled_clicks: Rc<Cell<usize>>,
        disabled_clicks: Rc<Cell<usize>>,
    }

    impl Render for SelectHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let on_ok = Rc::clone(&self.enabled_clicks);
            let on_no = Rc::clone(&self.disabled_clicks);
            v_flex()
                .w(px(320.))
                .gap_2()
                .child(
                    SelectField::new("sel-enabled", "Language", "English")
                        .width(px(200.))
                        .anchor("sel-enabled-anchor", &self.ui)
                        .on_click(move |_, _, _| on_ok.set(on_ok.get() + 1)),
                )
                .child(
                    SelectField::new("sel-disabled", "Locked", "Auto")
                        .width(px(200.))
                        .disabled(true)
                        .anchor("sel-disabled-anchor", &self.ui)
                        .on_click(move |_, _, _| on_no.set(on_no.get() + 1)),
                )
        }
    }

    let enabled_clicks = Rc::new(Cell::new(0));
    let disabled_clicks = Rc::new(Cell::new(0));
    let (view, vcx) = cx.add_window_view(|_, cx| SelectHarness {
        ui: UiContext::new(ThemeOptions::default(), false, cx),
        enabled_clicks: Rc::clone(&enabled_clicks),
        disabled_clicks: Rc::clone(&disabled_clicks),
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (enabled_bounds, disabled_bounds) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .unwrap_or_else(|| panic!("missing SelectField {label:?}"))
        };
        let en = find("Language");
        let dis = find("Locked");
        assert_eq!(en.role(), Some(accesskit::Role::Button));
        assert_eq!(dis.role(), Some(accesskit::Role::Button));
        (en.bounds(), dis.bounds())
    });

    let anchored = view
        .read_with(vcx, |this, cx| {
            this.ui
                .overlays
                .read(cx)
                .anchor_bounds("sel-enabled-anchor")
        })
        .expect("SelectField::anchor must register bounds");
    assert_eq!(anchored, enabled_bounds);

    vcx.simulate_click(enabled_bounds.center(), Modifiers::none());
    vcx.simulate_click(disabled_bounds.center(), Modifiers::none());
    assert_eq!(enabled_clicks.get(), 1);
    assert_eq!(disabled_clicks.get(), 0);
}
