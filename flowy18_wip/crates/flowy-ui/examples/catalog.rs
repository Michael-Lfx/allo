//! Isolated component catalogue. Run `cargo run -p flowy-ui --example catalog`.
//! All demonstration values live here, outside production application state.
use flowy_ui::{
    Accent, Button, Choice, Density, GlobalTheme, IconButton, InputMode,
    RadioGroup, ResolvedTheme, Switch, Tabs, TextField, ThemeMode,
    ThemeOptions, prelude::*,
};
use gpui::{
    Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use gpui_kit::base::input::InputState;

#[allow(clippy::derive_partial_eq_without_eq)]
mod bindings {
    gpui::actions!(catalogue, [Next, Previous]);
}
use bindings::{Next, Previous};

struct Catalogue {
    theme: ResolvedTheme,
    input: Entity<InputState>,
    readonly: Entity<InputState>,
    enabled: bool,
    selected: gpui::SharedString,
}
impl Render for Catalogue {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let select_radio =
            cx.listener(|this, value: &gpui::SharedString, _, cx| {
                this.selected = value.clone();
                cx.notify();
            });
        let select_tab =
            cx.listener(|this, value: &gpui::SharedString, _, cx| {
                this.selected = value.clone();
                cx.notify();
            });
        div()
            .id("catalogue")
            .font(flowy_ui::ui_font())
            .on_action(|_: &Next, window, cx| window.focus_next(cx))
            .on_action(|_: &Previous, window, cx| window.focus_prev(cx))
            .size_full()
            .bg(t.canvas())
            .text_color(t.ink())
            .p_6()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().text_2xl().child("Flowy UI / Component catalogue"))
            .child(Button::new("toggle-theme", "Light / Dark").on_click(
                cx.listener(|this, _, _, cx| {
                    this.theme = ResolvedTheme::resolve(
                        ThemeOptions {
                            mode: if this.theme.dark {
                                ThemeMode::Light
                            } else {
                                ThemeMode::Dark
                            },
                            ..this.theme.options
                        },
                        false,
                    );
                    GlobalTheme::set_static(this.theme, cx);
                    cx.notify();
                }),
            ))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("primary", "Primary")
                            .primary()
                            .icon(flowy_ui::icons::check()),
                    )
                    .child(Button::new("secondary", "Secondary"))
                    .child(Button::new("ghost", "Ghost").ghost())
                    .child(IconButton::new(
                        "close",
                        "Close",
                        flowy_ui::icons::x(),
                    ))
                    .child(Button::new("loading", "Loading").loading(true))
                    .child(Button::new("disabled", "Disabled").disabled(true))
                    .child(Button::new("danger", "Danger").danger()),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("cancel", "Cancel"))
                    .child(Button::new("confirm", "Confirm").primary()),
            )
            .child(
                TextField::new(
                    "editable",
                    "Editable field",
                    self.input.clone(),
                )
                .placeholder("Type or paste text")
                .render(&t, cx),
            )
            .child(
                TextField::new(
                    "readonly",
                    "Read-only field",
                    self.readonly.clone(),
                )
                .mode(InputMode::ReadOnly)
                .render(&t, cx),
            )
            .child(
                TextField::new(
                    "disabled-input",
                    "Disabled field",
                    self.readonly.clone(),
                )
                .mode(InputMode::Disabled)
                .render(&t, cx),
            )
            .child(
                Switch::new("switch", "Enable setting", self.enabled).render(
                    &t,
                    cx.listener(|this, value, _, cx| {
                        this.enabled = *value;
                        cx.notify();
                    }),
                ),
            )
            .child(
                RadioGroup::new(
                    "radios",
                    "Choice",
                    self.selected.clone(),
                    vec![
                        Choice::new("first", "First"),
                        Choice::new("second", "Second"),
                    ],
                )
                .render(&t, window, cx, select_radio),
            )
            .child(
                Tabs::new(
                    "tabs",
                    "Tab choice",
                    self.selected.clone(),
                    vec![
                        Choice::new("first", "First"),
                        Choice::new("second", "Second"),
                    ],
                )
                .render(&t, window, cx, select_tab),
            )
            .child(flowy_ui::notice(
                "catalogue-notice",
                "Component preview values are isolated from the application.",
                flowy_ui::NoticeKind::Info,
                &t,
            ))
    }
}
fn main() {
    gpui_platform::application().run(|cx| {
        // GPUI Kit owns the editing keymap for the `"Input"` context its
        // fields render with. Install it first so the demo's own bindings win
        // at the same context depth.
        gpui_kit::base::init(cx);
        flowy_ui::init_system_fonts(cx);
        cx.bind_keys([
            // Tab moves focus instead of inserting an indent in a field.
            gpui::KeyBinding::new("tab", Next, Some("Input")),
            gpui::KeyBinding::new("shift-tab", Previous, Some("Input")),
            gpui::KeyBinding::new("tab", Next, None),
            gpui::KeyBinding::new("shift-tab", Previous, None),
        ]);
        flowy_ui::install_initial_tab_focus(cx).detach();
        let bounds = Bounds::centered(None, size(px(960.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            },
            |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx));
                let readonly = cx.new(|cx| InputState::new(window, cx));
                readonly.update(cx, |state, cx| {
                    state.set_value("Read-only preview", window, cx);
                });
                let initial_theme = ResolvedTheme::resolve(
                    ThemeOptions {
                        mode: ThemeMode::Light,
                        accent: Accent::Default,
                        density: Density::Regular,
                        font_size: 14,
                    },
                    false,
                );
                GlobalTheme::set_static(initial_theme, cx);
                cx.new(|_| Catalogue {
                    theme: initial_theme,
                    input,
                    readonly,
                    enabled: true,
                    selected: "first".into(),
                })
            },
        )
        .expect("open component catalogue");
        cx.activate(true);
    });
}
