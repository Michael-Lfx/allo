//! Base themed single-line and multiline editor wrappers, shared paddings,
//! focus-aware [`InputFieldElement`] shell, and [`InputMode`].

use crate::{InteractiveDiv, ResolvedTheme, ui_font};
use gpui::{
    AnyElement, App, Edges, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Rgba, Styled, Window, div,
    px,
};
use gpui_kit::base::input::{
    Input, InputEditorStyle, InputState, Textarea, TextareaState,
};

/// Vertical inner padding shared by multiline editors (`TextAreaField`, composer, automation).
pub const EDITOR_PADDING_Y: Pixels = px(10.);
/// Horizontal inner padding shared by multiline editors (`TextAreaField`, composer, automation).
pub const EDITOR_PADDING_X: Pixels = px(12.);

/// Standard multiline editor paddings (`top/bottom: 10px`, `left/right: 12px`).
#[must_use]
pub const fn editor_paddings() -> Edges<Pixels> {
    Edges {
        top: EDITOR_PADDING_Y,
        right: EDITOR_PADDING_X,
        bottom: EDITOR_PADDING_Y,
        left: EDITOR_PADDING_X,
    }
}

/// Low-level single-line editor; callers must attach their localized aria label.
pub fn text_input(
    _id: impl Into<ElementId>,
    state: &Entity<InputState>,
    theme: &ResolvedTheme,
) -> impl IntoElement {
    ThemedTextInput {
        state: state.clone(),
        theme: *theme,
    }
}
/// Shared multiline editor with explicit [`Edges`] padding and `1.5x` line height.
///
/// Used by [`super::TextAreaField`], composer, and automation inputs so every
/// multiline surface shares identical inner inset, font size, and line height.
pub fn text_area_with_padding(
    _id: impl Into<ElementId>,
    state: &Entity<TextareaState>,
    theme: &ResolvedTheme,
    paddings: Edges<Pixels>,
) -> impl IntoElement {
    ThemedTextArea {
        state: state.clone(),
        theme: *theme,
        paddings,
    }
}

pub(super) fn field_editor_style(theme: ResolvedTheme) -> InputEditorStyle {
    InputEditorStyle {
        foreground: theme.ink().into(),
        muted_foreground: theme.muted().into(),
        caret: theme.ink().into(),
        selection: theme.focus_ring().opacity(0.28).into(),
        ..InputEditorStyle::default()
    }
}

#[derive(IntoElement)]
struct ThemedTextInput {
    state: Entity<InputState>,
    theme: ResolvedTheme,
}

impl RenderOnce for ThemedTextInput {
    #[expect(
        clippy::disallowed_methods,
        reason = "flowy_ui owns themed gpui_base::input::Input construction"
    )]
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        // The editor paints selection and caret itself; inherited text colors
        // on the shell do not reach them. Refresh for this window's theme.
        self.state.update(cx, |state, _| {
            state.set_editor_style(field_editor_style(self.theme));
        });
        Input::new(&self.state)
    }
}

#[derive(IntoElement)]
struct ThemedTextArea {
    state: Entity<TextareaState>,
    theme: ResolvedTheme,
    paddings: Edges<Pixels>,
}

impl RenderOnce for ThemedTextArea {
    #[expect(
        clippy::disallowed_methods,
        reason = "flowy_ui owns themed gpui_base::input::Textarea construction"
    )]
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.state.update(cx, |state, _| {
            state.set_editor_style(field_editor_style(self.theme));
            state.set_editor_paddings(self.paddings);
        });
        div()
            .size_full()
            .font(ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.multiline_line_height())
            .child(Textarea::new(&self.state))
    }
}

/// Input shell wrapper returned by [`super::TextField`], [`super::TextAreaField`], and
/// [`super::SearchField`].
///
/// Evaluates the inner editor's [`FocusHandle`] during `RenderOnce::render` so
/// focused inputs automatically display a `1px focus_ring()` border without
/// breaking caller signatures or fighting hover borders.
#[derive(IntoElement)]
#[must_use]
pub struct InputFieldElement {
    shell: InteractiveDiv,
    focus_handle: Option<FocusHandle>,
    focus_border: Rgba,
    hover_border: Option<Rgba>,
}

impl InputFieldElement {
    pub(super) const fn new(
        shell: InteractiveDiv,
        focus_handle: Option<FocusHandle>,
        focus_border: Rgba,
        hover_border: Option<Rgba>,
    ) -> Self {
        Self {
            shell,
            focus_handle,
            focus_border,
            hover_border,
        }
    }
}

impl std::fmt::Debug for InputFieldElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputFieldElement")
            .field("has_focus_handle", &self.focus_handle.is_some())
            .finish_non_exhaustive()
    }
}

impl Styled for InputFieldElement {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.shell.style()
    }
}

impl gpui::InteractiveElement for InputFieldElement {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.shell.interactivity()
    }
}

impl gpui::StatefulInteractiveElement for InputFieldElement {}

impl ParentElement for InputFieldElement {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.shell.extend(elements);
    }
}

impl RenderOnce for InputFieldElement {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let focused = self
            .focus_handle
            .as_ref()
            .is_some_and(|handle| handle.is_focused(window));
        if focused {
            self.shell.border_color(self.focus_border)
        } else if let Some(hover_border) = self.hover_border {
            self.shell
                .hover(move |style| style.border_color(hover_border))
        } else {
            self.shell
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputMode {
    #[default]
    Editable,
    ReadOnly,
    Disabled,
}
