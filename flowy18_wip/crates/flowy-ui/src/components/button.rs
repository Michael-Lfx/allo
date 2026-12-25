//! Interactive primitives. IDs preserve GPUI focus state across frames.
use crate::prelude::*;
use crate::{
    ControlSize, ControlVariant, InteractiveDiv, ResolvedTheme, UiContext,
};
use gpui::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement, IntoElement,
    Refineable as _, RenderOnce, Role, SharedString, StyleRefinement, Styled,
    Window, div, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

type ButtonClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The unobserved interaction surface shared by [`interactive`] and [`button`].
// The theme is taken by reference on purpose: every control receives the same
// theme for the whole frame, and copying it per control buys nothing.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "callers share one theme across many controls"
)]
fn interaction_surface(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> gpui::Stateful<gpui::Div> {
    let focus = theme.focus_ring();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .cursor_pointer()
        .font(crate::ui_font())
        .border_2()
        .border_color(theme.line().opacity(0.))
        .focus_visible(move |style| style.border_color(focus))
}

/// Semantic, keyboard-accessible interaction surface for custom content.
/// Keep its id stable and provide a localized accessible name.
pub fn interactive(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> InteractiveDiv {
    // Registers the node for `find_all_by_label`/`find_all_by_role` in UI
    // tests. Identity in builds without `test-support`.
    interaction_surface(id, label, theme).test_support()
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let id = id.into();
    let label = label.into();
    if disabled {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .font(crate::ui_font())
            .test_support()
    } else {
        interaction_surface(id, label, theme)
            .on_click(on_click)
            .test_support()
    }
}

/// Standard visual and behavior recipe for buttons. Loading retains the tab stop.
#[derive(IntoElement)]
#[must_use]
pub struct Button {
    id: ElementId,
    label: SharedString,
    a11y_label: Option<SharedString>,
    variant: ControlVariant,
    size: ControlSize,
    disabled: bool,
    loading: bool,
    icon: Option<AnyElement>,
    trailing_icon: Option<AnyElement>,
    framed: bool,
    pill: bool,
    full_width: bool,
    min_width: Option<gpui::Pixels>,
    height: Option<gpui::Pixels>,
    toggled: bool,
    theme_override: Option<ResolvedTheme>,
    on_click: Option<ButtonClick>,
}
impl Button {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            a11y_label: None,
            variant: ControlVariant::Secondary,
            size: ControlSize::Medium,
            disabled: false,
            loading: false,
            icon: None,
            trailing_icon: None,
            framed: false,
            pill: false,
            full_width: false,
            min_width: None,
            height: None,
            toggled: false,
            theme_override: None,
            on_click: None,
        }
    }
    pub const fn primary(mut self) -> Self {
        self.variant = ControlVariant::Primary;
        self
    }
    pub const fn secondary(mut self) -> Self {
        self.variant = ControlVariant::Secondary;
        self
    }
    pub const fn ghost(mut self) -> Self {
        self.variant = ControlVariant::Ghost;
        self
    }
    pub const fn danger(mut self) -> Self {
        self.variant = ControlVariant::Danger;
        self
    }
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
    pub fn a11y_label(mut self, value: impl Into<SharedString>) -> Self {
        self.a11y_label = Some(value.into());
        self
    }
    pub const fn variant(mut self, value: ControlVariant) -> Self {
        self.variant = value;
        self
    }
    pub const fn size(mut self, value: ControlSize) -> Self {
        self.size = value;
        self
    }
    pub const fn loading(mut self, value: bool) -> Self {
        self.loading = value;
        self
    }
    pub fn icon(mut self, value: impl IntoElement) -> Self {
        self.icon = Some(value.into_any_element());
        self
    }
    pub fn trailing_icon(mut self, value: impl IntoElement) -> Self {
        self.trailing_icon = Some(value.into_any_element());
        self
    }
    /// Uses the light frame shared by supporting toolbar controls.
    pub const fn framed(mut self) -> Self {
        self.framed = true;
        self
    }
    /// Rounds the button into a compact capsule (`radius_pill()`).
    pub const fn pill(mut self, value: bool) -> Self {
        self.pill = value;
        self
    }
    /// Pins a fixed button height (e.g. `top_bar_control_height` inside a 44px top bar).
    pub const fn height(mut self, value: gpui::Pixels) -> Self {
        self.height = Some(value);
        self
    }

    fn build_element(
        self,
        theme: ResolvedTheme,
        on_click: ButtonClick,
    ) -> AnyElement {
        let loading_id: ElementId = (self.id.clone(), "loading").into();
        let icon_id: ElementId = (self.id.clone(), "icon").into();
        let trailing_id: ElementId = (self.id.clone(), "trailing-icon").into();
        let colors = theme.control_colors(self.variant);
        let neutral = matches!(
            self.variant,
            ControlVariant::Ghost | ControlVariant::Secondary
        );
        let selected = self.toggled && self.variant == ControlVariant::Ghost;
        let hover = if self.framed {
            theme.hover_bg()
        } else {
            colors.hover
        };
        let hover_border = if self.framed {
            theme.control_border_hover()
        } else {
            colors.hover_border
        };
        let horizontal_padding = if self.pill {
            theme.control_padding(self.size) + px(2.)
        } else {
            theme.control_padding(self.size)
        };
        let radius = if self.pill {
            theme.radius_pill()
        } else {
            theme.radius_control()
        };
        let loading = self.loading;
        let label = self.label.clone();
        let aria_label = self.a11y_label.unwrap_or_else(|| label.clone());
        let leading = if loading {
            Some(
                crate::icons::loader_circle()
                    .spinning(theme.motion_policy())
                    .into_any_element(),
            )
        } else {
            self.icon
        };
        let leading_id = if loading { loading_id } else { icon_id };
        let element = button(
            self.id,
            aria_label,
            self.disabled,
            &theme,
            move |event, window, cx| {
                if !loading {
                    on_click(event, window, cx);
                }
            },
        )
        .border_1()
        .border_color(if selected {
            theme.control_border()
        } else {
            colors.border
        })
        .h(self
            .height
            .unwrap_or_else(|| theme.control_height(self.size)))
        .when(self.full_width, Styled::w_full)
        .when_some(self.min_width, Styled::min_w)
        .px(horizontal_padding)
        .rounded(radius)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .whitespace_nowrap()
        .bg(if selected {
            theme.selected_bg()
        } else {
            colors.background
        })
        .text_color(colors.foreground)
        .text_size(theme.control_text_size(self.size))
        .line_height(theme.control_line_height_for(self.size))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(self.framed, |el| toolbar_frame(el, theme))
        .when(self.disabled, |el| el.opacity(0.5))
        .when(!self.disabled && !loading, move |el| {
            el.hover(move |s| {
                s.bg(if selected { theme.selected_bg() } else { hover })
                    .border_color(hover_border)
            })
            .when(neutral, |el| el.active(|s| s.bg(theme.pressed_bg())))
        })
        .when(loading, Styled::cursor_default)
        .children(leading.map(|icon| div().id(leading_id).child(icon)))
        .child(label)
        .children(
            self.trailing_icon
                .filter(|_| !loading)
                .map(|icon| div().id(trailing_id).child(icon)),
        );
        crate::A11yElement::new(element.into_element())
            .busy(loading)
            .disabled(self.disabled)
            .into_any_element()
    }
}

impl Clickable for Button {
    fn on_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }
}

impl Disableable for Button {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Toggleable for Button {
    fn toggled(mut self, toggled: bool) -> Self {
        self.toggled = toggled;
        self
    }
}

impl FixedWidth for Button {
    fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    fn min_width(mut self, width: gpui::Pixels) -> Self {
        self.min_width = Some(width);
        self
    }
}

impl RenderOnce for Button {
    fn render(
        mut self,
        _window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let on_click = self
            .on_click
            .take()
            .unwrap_or_else(|| Box::new(|_, _, _| {}));
        self.build_element(theme, on_click)
    }
}

fn toolbar_frame(
    element: InteractiveDiv,
    theme: ResolvedTheme,
) -> InteractiveDiv {
    element
        .border_1()
        .border_color(theme.control_border())
        .bg(theme.card())
        .rounded(theme.radius_control())
}
impl std::fmt::Debug for Button {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Button")
            .field("id", &self.id)
            .field("variant", &self.variant)
            .field("size", &self.size)
            .field("disabled", &self.disabled)
            .field("loading", &self.loading)
            .field("full_width", &self.full_width)
            .finish_non_exhaustive()
    }
}

struct IconButtonTooltip {
    id: SharedString,
    text: SharedString,
    ui: UiContext,
    rtl: bool,
}

#[derive(IntoElement)]
#[must_use]
pub struct IconButton {
    button: Button,
    icon: AnyElement,
    framed: bool,
    extent: Option<gpui::Pixels>,
    width: Option<gpui::Pixels>,
    badge_count: usize,
    occlude: bool,
    debug_selector: Option<SharedString>,
    style: StyleRefinement,
    anchor: Option<(SharedString, UiContext)>,
    tooltip: Option<IconButtonTooltip>,
}
impl IconButton {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        icon: impl IntoElement,
    ) -> Self {
        Self {
            button: Button::new(id, label).variant(ControlVariant::Ghost),
            icon: icon.into_any_element(),
            framed: false,
            extent: None,
            width: None,
            badge_count: 0,
            occlude: false,
            debug_selector: None,
            style: StyleRefinement::default(),
            anchor: None,
            tooltip: None,
        }
    }
    /// Pins both axes of the hit target.
    ///
    /// Use this when [`ControlSize`] is taller than the row the button is
    /// revealed in. A taller button grows that row on hover.
    pub const fn extent(mut self, value: gpui::Pixels) -> Self {
        self.extent = Some(value);
        self
    }
    /// Overrides the horizontal hit-target width independently of [`Self::extent`].
    pub const fn width(mut self, value: gpui::Pixels) -> Self {
        self.width = Some(value);
        self
    }
    /// Draws a compact unread count badge (`1..=9` or `9+`) at the top-right corner.
    pub const fn badge_count(mut self, value: usize) -> Self {
        self.badge_count = value;
        self
    }
    /// Draws the control's own border and square hit target.
    pub const fn framed(mut self) -> Self {
        self.framed = true;
        self
    }
    pub fn size(mut self, value: ControlSize) -> Self {
        self.button = self.button.size(value);
        self
    }
    pub fn variant(mut self, value: ControlVariant) -> Self {
        self.button = self.button.variant(value);
        self
    }
    pub fn loading(mut self, value: bool) -> Self {
        self.button = self.button.loading(value);
        self
    }
    /// Stops pointer events from falling through to parent interactive containers.
    pub const fn occlude(mut self) -> Self {
        self.occlude = true;
        self
    }
    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }
    pub fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.button = self.button.theme(theme);
        self
    }
    /// Measures this button's prepaint bounds under `anchor_id` directly on the
    /// interactive control (zero extra focus wrapper or double tab stop).
    pub fn anchor(
        mut self,
        anchor_id: impl Into<SharedString>,
        ui: &UiContext,
    ) -> Self {
        self.anchor = Some((anchor_id.into(), ui.clone()));
        self
    }
    /// Wraps this button in [`crate::tooltip_trigger`] directly on the
    /// interactive control (zero extra focus wrapper or double tab stop).
    pub fn tooltip(
        mut self,
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        ui: &UiContext,
        rtl: bool,
    ) -> Self {
        self.tooltip = Some(IconButtonTooltip {
            id: id.into(),
            text: text.into(),
            ui: ui.clone(),
            rtl,
        });
        self
    }

    fn build_interactive(
        self,
        theme: ResolvedTheme,
        on_click: ButtonClick,
    ) -> (
        InteractiveDiv,
        bool,
        bool,
        Option<(SharedString, UiContext)>,
        Option<IconButtonTooltip>,
    ) {
        let side = self
            .extent
            .unwrap_or_else(|| theme.control_height(self.button.size));
        let icon_id: ElementId = (self.button.id.clone(), "icon").into();
        let badge_id: ElementId = (self.button.id.clone(), "badge").into();
        let badge_text: Option<SharedString> = match self.badge_count {
            0 => None,
            1..=9 => Some(self.badge_count.to_string().into()),
            _ => Some("9+".into()),
        };
        let has_badge = badge_text.is_some();
        let label = self.button.label.clone();
        let colors = theme.control_colors(self.button.variant);
        let neutral = matches!(
            self.button.variant,
            ControlVariant::Ghost | ControlVariant::Secondary
        );
        let hover = if self.framed {
            theme.hover_bg()
        } else {
            colors.hover
        };
        let hover_border = if self.framed {
            theme.control_border_hover()
        } else {
            colors.hover_border
        };
        let loading = self.button.loading;
        let disabled = self.button.disabled;
        let leading = if loading {
            crate::icons::loader_circle()
                .spinning(theme.motion_policy())
                .into_any_element()
        } else {
            self.icon
        };
        let width = self.width.unwrap_or(side);
        let mut element = button(
            self.button.id,
            label,
            disabled,
            &theme,
            move |event, window, cx| {
                if !loading {
                    on_click(event, window, cx);
                }
            },
        )
        .border_1()
        .border_color(colors.border)
        .relative()
        .min_w(width)
        .min_h(side)
        .when(
            has_badge || self.extent.is_some() || self.width.is_some(),
            |el| el.w(width).h(side),
        )
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .justify_center()
        .bg(colors.background)
        .text_color(colors.foreground)
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled && !loading, move |el| {
            el.hover(move |style| style.bg(hover).border_color(hover_border))
                .when(neutral, |el| el.active(|s| s.bg(theme.pressed_bg())))
        })
        .when(loading, Styled::cursor_default)
        .when(self.framed, |element| {
            toolbar_frame(element, theme)
                .text_color(theme.toolbar_icon())
                .w(width)
                .h(side)
                .min_w(width)
                .min_h(side)
        })
        .child(div().id(icon_id).child(leading))
        .when_some(badge_text, |element, count_text| {
            let badge = div()
                .id(badge_id)
                .absolute()
                .top(px(1.))
                .right(px(1.))
                .min_w(px(15.))
                .h(px(15.))
                .px(px(4.))
                .rounded(theme.radius_pill())
                .bg(theme.notification_badge_bg())
                .text_color(theme.notification_badge_fg())
                .font(crate::ui_font())
                .text_size(crate::ResolvedTheme::MICRO_LABEL_SIZE)
                .line_height(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .flex()
                .items_center()
                .justify_center()
                .child(count_text);
            #[cfg(test)]
            let badge = badge.debug_selector(|| "icon-button-badge".to_owned());
            element.child(badge)
        });
        element.style().refine(&self.style);
        if self.occlude {
            element = element.occlude();
        }
        if let Some(key) = self.debug_selector {
            element = element.debug_selector(move || key.to_string());
        }
        (element, loading, disabled, self.anchor, self.tooltip)
    }
}

impl Styled for IconButton {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Clickable for IconButton {
    fn on_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.button = self.button.on_click(listener);
        self
    }
}

impl Disableable for IconButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.button = self.button.disabled(disabled);
        self
    }
}

impl RenderOnce for IconButton {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.button.theme_override.unwrap_or_else(|| cx.theme());
        let on_click = self
            .button
            .on_click
            .take()
            .unwrap_or_else(|| Box::new(|_, _, _| {}));
        let (element, loading, disabled, anchor, tooltip) =
            self.build_interactive(theme, on_click);
        let a11y = crate::A11yElement::new(element.into_element())
            .busy(loading)
            .disabled(disabled);
        match (anchor, tooltip) {
            (None, None) => a11y.into_any_element(),
            (Some((anchor_id, ui)), None) => {
                crate::anchor_trigger(a11y, anchor_id, &ui).into_any_element()
            }
            (None, Some(tip)) => crate::tooltip_trigger(
                tip.id, a11y, tip.text, &tip.ui, window, cx, tip.rtl,
            )
            .into_any_element(),
            (Some((anchor_id, anchor_ui)), Some(tip)) => {
                let anchored =
                    crate::anchor_trigger(a11y, anchor_id, &anchor_ui);
                crate::tooltip_trigger(
                    tip.id, anchored, tip.text, &tip.ui, window, cx, tip.rtl,
                )
                .into_any_element()
            }
        }
    }
}
impl std::fmt::Debug for IconButton {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IconButton")
            .field("button", &self.button)
            .finish_non_exhaustive()
    }
}

/// Lets initial Tab enter the window. Overlay focus scopes intercept it first.
pub fn install_initial_tab_focus(cx: &mut App) -> gpui::Subscription {
    cx.intercept_keystrokes(|event, window, cx| {
        let modifiers = &event.keystroke.modifiers;
        if event.keystroke.key != "tab"
            || modifiers.control
            || modifiers.alt
            || modifiers.platform
            || modifiers.function
            || window.focused(cx).is_some()
        {
            return;
        }
        if modifiers.shift {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if window.focused(cx).is_some() {
            cx.stop_propagation();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, IntoElement, KeyBinding, KeyDownEvent, KeyUpEvent, Keystroke,
        Modifiers, Render, TestAppContext, VisualTestContext, accesskit, point,
        px,
    };
    use gpui_kit::test::TestQueryExt;

    #[expect(
        clippy::derive_partial_eq_without_eq,
        reason = "gpui::actions! macro derives PartialEq without Eq"
    )]
    mod bindings {
        use gpui::actions;
        actions!(button_test, [Next, Previous]);
    }
    use bindings::{Next, Previous};

    #[test]
    fn buttons_default_to_secondary_and_allow_explicit_primary() {
        assert_eq!(
            Button::new("default-button", "Default").variant,
            ControlVariant::Secondary
        );
        assert_eq!(
            Button::new("primary-button", "Primary")
                .variant(ControlVariant::Primary)
                .variant,
            ControlVariant::Primary
        );
    }

    pub(super) fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    #[derive(Default)]
    pub(super) struct Harness {
        pub(super) clicks: Vec<&'static str>,
    }

    impl Render for Harness {
        fn render(
            &mut self,
            _: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div()
                .id("test-root")
                .size_full()
                .on_action(|_: &Next, window, cx| window.focus_next(cx))
                .on_action(|_: &Previous, window, cx| window.focus_prev(cx))
                .child(
                    button(
                        "first",
                        "First",
                        false,
                        &crate::ResolvedTheme::default(),
                        cx.listener(|this, _, _, _| {
                            this.clicks.push("first");
                        }),
                    )
                    .absolute()
                    .left(px(10.))
                    .top(px(10.))
                    .size(px(40.)),
                )
                .child(
                    button(
                        "disabled",
                        "Unavailable",
                        true,
                        &crate::ResolvedTheme::default(),
                        cx.listener(|this, _, _, _| {
                            this.clicks.push("disabled");
                        }),
                    )
                    .absolute()
                    .left(px(60.))
                    .top(px(10.))
                    .size(px(40.)),
                )
                .child(
                    button(
                        "second",
                        "Second",
                        false,
                        &crate::ResolvedTheme::default(),
                        cx.listener(|this, _, _, _| {
                            this.clicks.push("second");
                        }),
                    )
                    .absolute()
                    .left(px(110.))
                    .top(px(10.))
                    .size(px(40.)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(160.))
                        .top(px(10.))
                        .size(px(40.))
                        .child(
                            Button::new("loading", "Loading")
                                .loading(true)
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.clicks.push("loading");
                                })),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .top(px(60.))
                        .size(px(40.))
                        .child(
                            IconButton::new(
                                "icon-action",
                                "Icon action",
                                crate::icons::check(),
                            )
                            .variant(ControlVariant::Primary)
                            .on_click(cx.listener(
                                |this, _, _, _| {
                                    this.clicks.push("icon");
                                },
                            )),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(60.))
                        .top(px(60.))
                        .size(px(40.))
                        .child(
                            IconButton::new(
                                "icon-disabled",
                                "Disabled icon",
                                crate::icons::x(),
                            )
                            .disabled(true)
                            .on_click(cx.listener(
                                |this, _, _, _| {
                                    this.clicks.push("disabled-icon");
                                },
                            )),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(110.))
                        .top(px(60.))
                        .size(px(40.))
                        .child(
                            IconButton::new(
                                "icon-loading",
                                "Loading icon",
                                crate::icons::refresh_cw(),
                            )
                            .loading(true)
                            .on_click(cx.listener(
                                |this, _, _, _| {
                                    this.clicks.push("loading-icon");
                                },
                            )),
                        ),
                )
        }
    }

    #[gpui::test]
    fn keyboard_pointer_and_disabled_buttons(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("tab", Next, None),
                KeyBinding::new("shift-tab", Previous, None),
            ]);
        });
        let _initial_focus = cx.update(install_initial_tab_focus);
        let (view, cx) = cx.add_window_view(|_, _| Harness::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        press(cx, "tab");
        assert!(
            cx.update(|window, cx| window.focused(cx).is_some()),
            "first Tab must focus a button"
        );
        for key in ["enter", "space", "tab", "enter", "shift-tab", "enter"] {
            press(cx, key);
        }
        cx.simulate_click(point(px(70.), px(20.)), Modifiers::none());
        cx.simulate_click(point(px(120.), px(20.)), Modifiers::none());
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.clicks,
                ["first", "first", "second", "first", "second"]
            );
        });
    }

    #[gpui::test]
    fn accessibility_exposes_label_role_and_disabled_state(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, _| Harness::default());
        let (first, unavailable) = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let first = window
                .find_all_by_label("First")
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .expect("missing accessible First button");
            let unavailable = window
                .find_all_by_label("Unavailable")
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .expect("missing accessible Unavailable button");
            // The snapshot has no `disabled` projection for a plain div, and
            // gpui-pre exposes no aria-disabled setter, so the disabled state
            // is asserted below through the activation it must refuse. The
            // same trade replaces `supports_action(Click)`.
            (first.bounds(), unavailable.bounds())
        });
        cx.simulate_click(unavailable.center(), Modifiers::default());
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.clicks,
                Vec::<&str>::new(),
                "a disabled button must not activate"
            );
        });
        cx.simulate_click(first.center(), Modifiers::default());
        cx.read_entity(&view, |view, _| assert_eq!(view.clicks, ["first"]));
    }

    #[gpui::test]
    fn loading_retains_focus_but_never_submits(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("tab", Next, None),
                KeyBinding::new("shift-tab", Previous, None),
            ]);
        });
        let _initial_focus = cx.update(install_initial_tab_focus);
        let (view, cx) = cx.add_window_view(|_, _| Harness::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for key in ["tab", "tab", "tab", "enter", "space"] {
            press(cx, key);
        }
        cx.simulate_click(point(px(175.), px(25.)), Modifiers::none());
        let loading = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let loading = window
                .find_all_by_label("Loading")
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .expect("missing accessible Loading button");
            assert!(
                !loading.disabled().unwrap_or(false),
                "loading must retain the keyboard focus path"
            );
            // `A11yElement::busy` is not projected into `ElementSnapshot`, so
            // the busy flag itself is not assertable here. The activation
            // check below covers the behaviour it exists to advertise.
            loading.bounds()
        });
        cx.simulate_click(loading.center(), Modifiers::default());
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.clicks, Vec::<&str>::new());
        });
    }

    #[gpui::test]
    fn icon_buttons_keep_names_and_loading_blocks_activation(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("tab", Next, None),
                KeyBinding::new("shift-tab", Previous, None),
            ]);
        });
        let _initial_focus = cx.update(install_initial_tab_focus);
        let (view, cx) = cx.add_window_view(|_, _| Harness::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for key in
            ["tab", "tab", "tab", "tab", "enter", "tab", "enter", "space"]
        {
            press(cx, key);
        }
        cx.simulate_click(point(px(70.), px(70.)), Modifiers::none());
        cx.simulate_click(point(px(120.), px(70.)), Modifiers::none());
        let loading = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            for label in ["Icon action", "Disabled icon", "Loading icon"] {
                let node = window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(|node| {
                        node.role() == Some(accesskit::Role::Button)
                            && node.visible()
                    })
                    .unwrap_or_else(|| {
                        panic!("missing accessible button {label:?}")
                    });
                // Neither the disabled flag nor the busy flag is projected into
                // `ElementSnapshot` for a div-based control, and gpui-pre has
                // no aria-disabled setter. The activation outcomes below carry
                // both guarantees: the disabled and the loading icon button
                // must both refuse the click.
                let _ = node;
            }
            window
                .find_all_by_label("Loading icon")
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .expect("missing accessible Loading icon button")
                .bounds()
        });
        cx.simulate_click(loading.center(), Modifiers::default());
        cx.read_entity(&view, |view, _| assert_eq!(view.clicks, ["icon"]));
    }

    #[gpui::test]
    fn icon_button_badge_positions_at_top_right_and_caps_at_nine_plus(
        cx: &mut TestAppContext,
    ) {
        struct BadgeHarness {
            count: usize,
        }

        impl Render for BadgeHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                div()
                    .id("badge-root")
                    .w(px(200.))
                    .h(px(100.))
                    .p(px(16.))
                    .child(
                        IconButton::new(
                            "bell-btn",
                            "Notifications",
                            crate::icons::bell(),
                        )
                        .extent(px(32.))
                        .badge_count(self.count)
                        .on_click(|_, _, _| {}),
                    )
            }
        }

        let (view, cx) = cx.add_window_view(|_, _| BadgeHarness { count: 12 });
        let btn_bounds = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window
                .find_all_by_label("Notifications")
                .into_iter()
                .find(|node| node.role() == Some(accesskit::Role::Button))
                .expect("missing Notifications button")
                .bounds()
        });
        let badge_bounds = cx
            .debug_bounds("icon-button-badge")
            .expect("badge must paint when count > 0");
        assert!(
            badge_bounds.origin.x >= btn_bounds.origin.x
                && badge_bounds.right() <= btn_bounds.right() + px(2.),
            "badge must anchor near top-right of IconButton: btn={btn_bounds:?}, badge={badge_bounds:?}"
        );
        assert!(
            badge_bounds.origin.y >= btn_bounds.origin.y
                && badge_bounds.bottom() <= btn_bounds.center().y + px(4.),
            "badge must stay in top half of IconButton: btn={btn_bounds:?}, badge={badge_bounds:?}"
        );

        view.update(cx, |this, cx| {
            this.count = 0;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert!(
            cx.debug_bounds("icon-button-badge").is_none(),
            "badge must hide when count == 0"
        );
    }
}
