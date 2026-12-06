//! High-level controlled text inputs: [`TextField`], [`TextAreaField`],
//! and [`SearchField`].

use crate::prelude::*;
use crate::{ControlSize, ResolvedTheme, ui_font};
use gpui::{
    Action, AnyElement, App, ClickEvent, ElementId, Entity, Focusable,
    IntoElement, MouseButton, ParentElement, Pixels, Refineable as _,
    RenderOnce, Role, SharedString, StyleRefinement, Styled, Window, div,
    prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::base::input::{InputState, TextareaState};

use super::a11y_element::A11yElement;
use super::editors::{
    EDITOR_PADDING_X, EDITOR_PADDING_Y, InputFieldElement, InputMode,
    editor_paddings, text_area_with_padding, text_input,
};

type ClickCallback = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type FieldModifier = Box<dyn FnOnce(InputFieldElement) -> InputFieldElement>;

fn finalize_field(
    mut field: InputFieldElement,
    style: &StyleRefinement,
    debug_selector: Option<SharedString>,
    extra_children: Vec<AnyElement>,
    modifiers: Vec<FieldModifier>,
) -> InputFieldElement {
    field.style().refine(style);
    if let Some(key) = debug_selector {
        field = field.debug_selector(move || key.to_string());
    }
    if !extra_children.is_empty() {
        field = field.children(extra_children);
    }
    for modifier in modifiers {
        field = modifier(field);
    }
    field
}

#[derive(IntoElement)]
#[must_use]
pub struct TextField {
    id: ElementId,
    state: Entity<InputState>,
    label: SharedString,
    placeholder: SharedString,
    mode: InputMode,
    size: ControlSize,
    quiet: bool,
    error: Option<SharedString>,
    text_debug_selector: Option<SharedString>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
    extra_children: Vec<AnyElement>,
}
impl TextField {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        state: Entity<InputState>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state,
            placeholder: SharedString::default(),
            mode: InputMode::Editable,
            size: ControlSize::Medium,
            quiet: false,
            error: None,
            text_debug_selector: None,
            style: StyleRefinement::default(),
            theme_override: None,
            extra_children: Vec::new(),
        }
    }
    pub fn placeholder(mut self, value: impl Into<SharedString>) -> Self {
        self.placeholder = value.into();
        self
    }
    pub const fn mode(mut self, value: InputMode) -> Self {
        self.mode = value;
        self
    }
    pub const fn size(mut self, value: ControlSize) -> Self {
        self.size = value;
        self
    }
    /// A lighter field for forms on the page canvas.
    pub const fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }
    pub fn invalid(mut self, message: impl Into<SharedString>) -> Self {
        self.error = Some(message.into());
        self
    }
    /// Optional debug selector attached to the rendered value/placeholder text
    /// node for pixel-level layout tests (compiled as a no-op in release builds).
    pub fn text_debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.text_debug_selector = Some(key.into());
        self
    }
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
    fn build_element(
        self,
        theme: ResolvedTheme,
        cx: &App,
    ) -> InputFieldElement {
        let disabled = self.mode == InputMode::Disabled;
        let has_error = self.error.is_some();
        let border = if has_error {
            theme.danger()
        } else {
            theme.control_border()
        };
        let focus_border = if has_error {
            theme.danger()
        } else {
            theme.focus_ring()
        };
        let hover_border =
            (!disabled && !has_error).then(|| theme.control_border_hover());
        let height = theme.control_height(self.size);
        let mut shell = div()
            .id(self.id.clone())
            .aria_label(self.label.clone())
            .w_full()
            .h(height)
            .px(px(12.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .bg(if self.quiet {
                theme.canvas()
            } else {
                theme.soft()
            })
            .font(ui_font())
            .text_size(theme.body_size())
            .line_height(theme.control_line_height())
            .text_color(theme.ink())
            .flex()
            .items_center();
        let focus_handle = if self.mode == InputMode::Editable {
            // `InputState` fixes its placeholder at construction, so the hint
            // is rendered by the shell instead of the engine.
            let empty = self.state.read(cx).value().is_empty();
            let hint = if empty {
                self.placeholder.clone()
            } else {
                SharedString::default()
            };
            let focus_handle = self.state.focus_handle(cx);
            // Kit keeps the single-line and multi-line engines in separate
            // states; this control owns the single-line one, `TextAreaField`
            // the multi-line one.
            let input = text_input(self.id.clone(), &self.state, &theme);
            let mut hint_node = div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .font(ui_font())
                .text_size(theme.body_size())
                .line_height(theme.control_line_height())
                .text_color(theme.muted())
                .child(hint);
            if let Some(key) = self.text_debug_selector {
                hint_node = hint_node.debug_selector(move || key.to_string());
            }
            // The unstyled single-line editor fills a definite flex frame.
            // Keep the hint in the same padded, centered, overflow-clipped
            // content area: its zero-width slot paints beneath the editor
            // without moving it or spilling past narrow box bounds.
            shell = shell
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .h_full()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w_0()
                                .h_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .child(hint_node),
                        )
                        .child(input),
                )
                .child(A11yElement::new(div()).invalid(has_error));
            Some(focus_handle)
        } else {
            // Read-only and disabled share the non-interactive text
            // presentation: neither may host an editor, because the kit engine
            // exposes no per-render read-only flag and an edit would land in
            // the caller's state. Both reuse the exact fixed height and
            // vertical centering of Editable mode; only Disabled is dimmed.
            let mut value_node = div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .font(ui_font())
                .text_size(theme.body_size())
                .line_height(theme.control_line_height())
                .child(self.state.read(cx).value().to_string());
            if let Some(key) = self.text_debug_selector {
                value_node = value_node.debug_selector(move || key.to_string());
            }
            shell = shell
                .role(Role::TextInput)
                .when(disabled, |field| field.opacity(0.5))
                .child(value_node);
            None
        };
        finalize_field(
            InputFieldElement::new(
                shell.test_support(),
                focus_handle,
                focus_border,
                hover_border,
            ),
            &self.style,
            None,
            self.extra_children,
            Vec::new(),
        )
    }
}
impl Styled for TextField {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl ParentElement for TextField {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}
impl RenderOnce for TextField {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        self.build_element(theme, cx)
    }
}
impl std::fmt::Debug for TextField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextField")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("mode", &self.mode)
            .field("size", &self.size)
            .field("quiet", &self.quiet)
            .field("has_error", &self.error.is_some())
            .finish_non_exhaustive()
    }
}

/// A multi-line text field.
///
/// Kit keeps the multi-line engine in its own state type (`TextareaState`), so
/// [`TextField`] — which wraps the single-line `InputState` — cannot serve a
/// multi-line field. This is its parallel control: same shell, same builders,
/// fixed height with the editor scrolling inside it.
#[derive(IntoElement)]
#[must_use]
pub struct TextAreaField {
    id: ElementId,
    state: Entity<TextareaState>,
    label: SharedString,
    placeholder: SharedString,
    mode: InputMode,
    height: Pixels,
    quiet: bool,
    error: Option<SharedString>,
    placeholder_debug_selector: Option<SharedString>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
    extra_children: Vec<AnyElement>,
    modifiers: Vec<FieldModifier>,
}
impl TextAreaField {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        state: Entity<TextareaState>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state,
            placeholder: SharedString::default(),
            mode: InputMode::Editable,
            height: px(120.),
            quiet: false,
            error: None,
            placeholder_debug_selector: None,
            style: StyleRefinement::default(),
            theme_override: None,
            extra_children: Vec::new(),
            modifiers: Vec::new(),
        }
    }
    pub fn placeholder(mut self, value: impl Into<SharedString>) -> Self {
        self.placeholder = value.into();
        self
    }
    pub const fn mode(mut self, value: InputMode) -> Self {
        self.mode = value;
        self
    }
    /// The field's outer height. The editor fills it and scrolls its content.
    pub const fn height(mut self, value: Pixels) -> Self {
        self.height = value;
        self
    }
    /// A lighter field for forms on the page canvas.
    pub const fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }
    pub fn invalid(mut self, message: impl Into<SharedString>) -> Self {
        self.error = Some(message.into());
        self
    }
    /// Optional debug selector attached to the placeholder overlay for
    /// pixel-level alignment tests (no-op in release builds).
    pub fn placeholder_debug_selector(
        mut self,
        key: impl Into<SharedString>,
    ) -> Self {
        self.placeholder_debug_selector = Some(key.into());
        self
    }
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
    pub fn on_action<A: Action>(
        mut self,
        listener: impl Fn(&A, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.modifiers
            .push(Box::new(move |el| el.on_action(listener)));
        self
    }
    fn build_element(
        self,
        theme: ResolvedTheme,
        cx: &App,
    ) -> InputFieldElement {
        let input_id: ElementId = (self.id.clone(), "input").into();
        let disabled = self.mode == InputMode::Disabled;
        let has_error = self.error.is_some();
        let border = if has_error {
            theme.danger()
        } else {
            theme.control_border()
        };
        let focus_border = if has_error {
            theme.danger()
        } else {
            theme.focus_ring()
        };
        let hover_border =
            (!disabled && !has_error).then(|| theme.control_border_hover());
        let line_height = theme.multiline_line_height();
        // A definite height, not a minimum: the editor fills its frame and
        // needs one to resolve `h_full` against.
        let mut shell = div()
            .id(self.id.clone())
            .aria_label(self.label.clone())
            .w_full()
            .h(self.height)
            .rounded(theme.radius_card())
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .bg(if self.quiet {
                theme.canvas()
            } else {
                theme.soft()
            })
            .font(ui_font())
            .text_size(theme.body_size())
            .line_height(line_height)
            .text_color(theme.ink());
        let focus_handle = if self.mode == InputMode::Editable {
            // Same shell-side hint as `TextField`: the state's placeholder is
            // fixed at construction, and these fields are built without one.
            let empty = self.state.read(cx).value().is_empty();
            let focus_handle = self.state.focus_handle(cx);
            let area: AnyElement = text_area_with_padding(
                input_id,
                &self.state,
                &theme,
                editor_paddings(),
            )
            .into_any_element();
            let placeholder = if empty && !self.placeholder.is_empty() {
                let mut node = div()
                    .absolute()
                    .top(EDITOR_PADDING_Y)
                    .left(EDITOR_PADDING_X)
                    .right(EDITOR_PADDING_X)
                    .font(ui_font())
                    .text_size(theme.body_size())
                    .line_height(line_height)
                    .text_color(theme.muted())
                    .child(self.placeholder);
                if let Some(key) = self.placeholder_debug_selector {
                    node = node.debug_selector(move || key.to_string());
                }
                Some(node)
            } else {
                None
            };
            shell = shell
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h_full()
                        .overflow_hidden()
                        .child(area)
                        .children(placeholder),
                )
                .child(A11yElement::new(div()).invalid(has_error));
            Some(focus_handle)
        } else {
            // Same split as `TextField`: read-only and disabled only present
            // text, so an edit can never reach the caller's state.
            shell = shell
                .role(Role::MultilineTextInput)
                .when(disabled, |field| field.opacity(0.5))
                .pt(EDITOR_PADDING_Y)
                .pb(EDITOR_PADDING_Y)
                .pl(EDITOR_PADDING_X)
                .pr(EDITOR_PADDING_X)
                .child(
                    div()
                        .font(ui_font())
                        .text_size(theme.body_size())
                        .line_height(line_height)
                        .whitespace_normal()
                        .child(self.state.read(cx).value().to_string()),
                );
            None
        };
        finalize_field(
            InputFieldElement::new(
                shell.test_support(),
                focus_handle,
                focus_border,
                hover_border,
            ),
            &self.style,
            None,
            self.extra_children,
            self.modifiers,
        )
    }
}
impl Styled for TextAreaField {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl ParentElement for TextAreaField {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}
impl RenderOnce for TextAreaField {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        self.build_element(theme, cx)
    }
}
impl std::fmt::Debug for TextAreaField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextAreaField")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("mode", &self.mode)
            .field("height", &self.height)
            .field("quiet", &self.quiet)
            .field("has_error", &self.error.is_some())
            .finish_non_exhaustive()
    }
}

/// Unified single-line search input (`32px` height at Medium, `8px` radius,
/// `12px` horizontal inset, `14px` text) with leading search icon and optional
/// trailing clear button.
#[derive(IntoElement)]
#[must_use]
pub struct SearchField {
    id: ElementId,
    label: SharedString,
    state: Entity<InputState>,
    placeholder: SharedString,
    size: ControlSize,
    width: Option<Pixels>,
    quiet: bool,
    clear: Option<(SharedString, ClickCallback)>,
    placeholder_debug_selector: Option<SharedString>,
    debug_selector: Option<SharedString>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
    extra_children: Vec<AnyElement>,
    modifiers: Vec<FieldModifier>,
}

impl SearchField {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        state: Entity<InputState>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state,
            placeholder: SharedString::default(),
            size: ControlSize::Medium,
            width: None,
            quiet: false,
            clear: None,
            placeholder_debug_selector: None,
            debug_selector: None,
            style: StyleRefinement::default(),
            theme_override: None,
            extra_children: Vec::new(),
            modifiers: Vec::new(),
        }
    }

    pub fn placeholder(mut self, value: impl Into<SharedString>) -> Self {
        self.placeholder = value.into();
        self
    }

    pub const fn size(mut self, value: ControlSize) -> Self {
        self.size = value;
        self
    }

    pub const fn width(mut self, value: Pixels) -> Self {
        self.width = Some(value);
        self
    }

    /// Uses `theme.canvas()` instead of `theme.card()` when embedded on cards.
    pub const fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Adds a trailing clear `x` button shown whenever the search text is non-empty.
    pub fn clear_button(
        mut self,
        a11y_label: impl Into<SharedString>,
        on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.clear = Some((a11y_label.into(), Box::new(on_clear)));
        self
    }

    /// Optional debug selector attached to the placeholder node for
    /// pixel-level alignment and clipping tests (no-op in release builds).
    pub fn placeholder_debug_selector(
        mut self,
        key: impl Into<SharedString>,
    ) -> Self {
        self.placeholder_debug_selector = Some(key.into());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }

    pub fn on_action<A: Action>(
        mut self,
        listener: impl Fn(&A, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.modifiers
            .push(Box::new(move |el| el.on_action(listener)));
        self
    }

    fn build_element(
        self,
        theme: ResolvedTheme,
        cx: &App,
    ) -> InputFieldElement {
        let input_id: ElementId = (self.id.clone(), "input").into();
        let clear_id: ElementId = (self.id.clone(), "clear").into();
        let empty = self.state.read(cx).value().is_empty();
        let focus_handle = self.state.focus_handle(cx);
        let click_focus = focus_handle.clone();
        let hint = if empty {
            self.placeholder
        } else {
            SharedString::default()
        };
        let clear_button = if empty {
            None
        } else {
            self.clear.map(|(label, on_clear)| {
                crate::IconButton::new(
                    clear_id,
                    label,
                    crate::icons::x().size(px(12.)),
                )
                .extent(px(20.))
                .theme(theme)
                .on_click(move |event, window, cx| {
                    on_clear(event, window, cx);
                })
            })
        };
        let mut hint_node = div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .font(ui_font())
            .text_size(theme.body_size())
            .line_height(theme.control_line_height())
            .text_color(theme.muted())
            .child(hint);
        if let Some(key) = self.placeholder_debug_selector {
            hint_node = hint_node.debug_selector(move || key.to_string());
        }

        let shell = div()
            .id(self.id)
            .aria_label(self.label)
            .when_some(self.width, Styled::w)
            .when(self.width.is_none(), Styled::w_full)
            .h(theme.control_height(self.size))
            .px(px(12.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(theme.control_border())
            .overflow_hidden()
            .bg(if self.quiet {
                theme.canvas()
            } else {
                theme.card()
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                click_focus.focus(window, cx);
            })
            .font(ui_font())
            .text_size(theme.body_size())
            .line_height(theme.control_line_height())
            .text_color(theme.ink())
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                crate::icons::search()
                    .size(px(14.))
                    .flex_none()
                    .text_color(theme.toolbar_icon()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .w_0()
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .child(hint_node),
                    )
                    .child(text_input(input_id, &self.state, &theme)),
            )
            .children(clear_button)
            .test_support();

        finalize_field(
            InputFieldElement::new(
                shell,
                Some(focus_handle),
                theme.focus_ring(),
                Some(theme.control_border_hover()),
            ),
            &self.style,
            self.debug_selector,
            self.extra_children,
            self.modifiers,
        )
    }
}

impl Styled for SearchField {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for SearchField {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}

impl RenderOnce for SearchField {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        self.build_element(theme, cx)
    }
}

impl std::fmt::Debug for SearchField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchField")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("width", &self.width)
            .field("quiet", &self.quiet)
            .field("has_clear", &self.clear.is_some())
            .finish_non_exhaustive()
    }
}
