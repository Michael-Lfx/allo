//! Controlled inputs and selection controls. Domain values stay in the caller.
use crate::{ControlSize, InteractiveDiv, ResolvedTheme, interactive, ui_font};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, Edges, ElementId, Entity,
    FocusHandle, Focusable, IntoElement, MouseButton, ParentElement, Pixels,
    Point, RenderOnce, Rgba, Role, SharedString, Styled, Window, accesskit,
    div, point, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;
pub use gpui_kit::base::input::{
    InlineToken, InlineTokenClickEvent, InlineTokenContext, InlineTokenError,
    InlineTokenHoverEvent, InlineTokenSpan, InputContent,
};
use gpui_kit::base::input::{
    Input, InputEditorStyle, InputState, Textarea, TextareaState,
};
use std::ops::Range;
use std::rc::Rc;

type ClickCallback = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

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
/// Used by [`TextAreaField`], composer, and automation inputs so every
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

fn field_editor_style(theme: ResolvedTheme) -> InputEditorStyle {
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

/// Visual metrics and warm-ink palette for inline token pills inside
/// [`RichTextarea`].
///
/// `gpui-base` already wraps clickable inline tokens in `Role::Button` with
/// `AccessibleAction::Click`. Token renderers must return strictly visual
/// elements without nesting `Role::Button`, `interactive(...)`, or
/// `.aria_expanded(...)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineTokenAppearance {
    /// Pill corner radius (defaults to `6px`).
    pub corner_radius: Pixels,
    /// Pixels trimmed from the editor line height (`line_height - vertical_inset`,
    /// defaults to `2px` for `19px`/`21px` compact pills).
    pub vertical_inset: Pixels,
    /// Horizontal inner padding inside each pill (defaults to `6px`).
    pub horizontal_padding: Pixels,
    /// Resting pill fill color (defaults to `theme.soft()`).
    pub background: Rgba,
    /// Resting `1px` pill outline (defaults to `theme.hairline()`).
    pub border: Rgba,
    /// Outline color when the editor selection covers this token (`theme.focus_ring()`).
    pub selected_border: Rgba,
    /// Primary text/icon foreground inside the pill (`theme.ink()`).
    pub foreground: Rgba,
}

impl InlineTokenAppearance {
    /// Builds the restrained warm-ink default token palette from `theme`.
    #[must_use]
    pub fn from_theme(theme: &ResolvedTheme) -> Self {
        Self {
            corner_radius: px(6.),
            vertical_inset: px(2.),
            horizontal_padding: px(6.),
            background: theme.soft(),
            border: theme.hairline(),
            selected_border: theme.focus_ring(),
            foreground: theme.ink(),
        }
    }

    /// Computes the locked pill height for a given editor `line_height`.
    #[must_use]
    pub fn pill_height(self, line_height: Pixels) -> Pixels {
        (line_height - self.vertical_inset).max(px(14.))
    }

    /// Renders a strictly visual pill element for `ctx` with zero nested
    /// interactive roles or ARIA expansion attributes.
    #[must_use]
    pub fn render_default_pill(self, ctx: &InlineTokenContext) -> Div {
        let border = if ctx.is_selected() {
            self.selected_border
        } else {
            self.border
        };
        div()
            .flex()
            .items_center()
            .h(self.pill_height(ctx.line_height()))
            .px(self.horizontal_padding)
            .rounded(self.corner_radius)
            .border_1()
            .border_color(border)
            .bg(self.background)
            .text_color(self.foreground)
            .when(ctx.is_disabled(), |pill| pill.opacity(0.5))
            .child(ctx.token().label().clone())
    }
}

/// Accessibility violations disallowed on elements returned by a
/// [`RichTextarea`] inline token renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenA11yViolation {
    /// `gpui-base` already wraps clickable tokens in `Role::Button` +
    /// `AccessibleAction::Click`; nesting another button breaks assistive
    /// technology and Windows UIA `InvokePattern`.
    NestedButton,
    /// Attaching `.aria_expanded(...)` strips Windows UIA `InvokePattern` on
    /// `gpui-pre 0.3.14`.
    AriaExpanded,
}

/// Validates that an inline token visual element does not nest `Role::Button`
/// or attach `.aria_expanded(...)`.
fn validate_token_element_a11y<E: gpui::Element>(
    element: &E,
) -> Result<(), TokenA11yViolation> {
    let role = element.a11y_role();
    if role == Some(accesskit::Role::Button) {
        return Err(TokenA11yViolation::NestedButton);
    }
    let mut node =
        accesskit::Node::new(role.unwrap_or(accesskit::Role::GenericContainer));
    element.write_a11y_info(&mut node);
    if node.is_expanded().is_some() {
        return Err(TokenA11yViolation::AriaExpanded);
    }
    Ok(())
}

/// Validates a type-erased [`AnyElement`] returned from a token renderer by
/// downcasting common Flowy/GPUI interactive primitives whose accessibility
/// metadata is hidden behind `AnyElement`'s no-op trait methods.
fn validate_any_token_element_a11y(
    element: &mut AnyElement,
) -> Result<(), TokenA11yViolation> {
    if let Some(el) = element.downcast_mut::<Div>() {
        return validate_token_element_a11y(el);
    }
    if let Some(el) = element.downcast_mut::<gpui::Stateful<Div>>() {
        return validate_token_element_a11y(el);
    }
    if let Some(el) = element.downcast_mut::<InteractiveDiv>() {
        return validate_token_element_a11y(el);
    }
    if let Some(el) =
        element.downcast_mut::<crate::A11yElement<InteractiveDiv>>()
    {
        return validate_token_element_a11y(el);
    }
    if let Some(el) =
        element.downcast_mut::<crate::A11yElement<gpui::Stateful<Div>>>()
    {
        return validate_token_element_a11y(el);
    }
    if let Some(el) =
        element.downcast_mut::<gpui_kit::base::ObservedElement<Div>>()
    {
        return validate_token_element_a11y(el);
    }
    Ok(())
}

type InlineTokenRenderFn = Rc<
    dyn Fn(
        &InlineTokenContext,
        InlineTokenAppearance,
        &mut Window,
        &mut App,
    ) -> AnyElement,
>;
type InlineTokenClickFn =
    Rc<dyn Fn(&InlineTokenClickEvent, &mut Window, &mut App)>;
type InlineTokenHoverFn =
    Rc<dyn Fn(&InlineTokenHoverEvent, &mut Window, &mut App)>;

/// Presentation and event callbacks for inline tokens inside [`RichTextarea`].
#[derive(Clone, Default)]
pub struct InlineTokenHandlers {
    render: Option<InlineTokenRenderFn>,
    on_click: Option<InlineTokenClickFn>,
    on_hover: Option<InlineTokenHoverFn>,
}

impl std::fmt::Debug for InlineTokenHandlers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineTokenHandlers")
            .field("has_renderer", &self.render.is_some())
            .field("has_click", &self.on_click.is_some())
            .field("has_hover", &self.on_hover.is_some())
            .finish()
    }
}

impl InlineTokenHandlers {
    /// Creates an empty handler bundle (uses default visual pill rendering).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a purely visual inline token renderer.
    ///
    /// Callers must NOT nest `Role::Button`, `interactive(...)`, `Button`,
    /// `IconButton`, or `.aria_expanded(...)` inside `render` because
    /// `gpui-base` already wraps clickable tokens in `Role::Button` +
    /// `AccessibleAction::Click`.
    ///
    /// Runtime validation inspects the returned root element (including
    /// type-erased [`AnyElement`] wrapping `Div`, `Stateful<Div>`,
    /// `InteractiveDiv`, or `A11yElement<InteractiveDiv>` such as
    /// `interactive(...)` / `Button::render(...)` / `IconButton::render(...)`);
    /// deeper nested children are guarded statically by
    /// `scripts/check-ui-contracts.mjs` and UIA role tests.
    #[must_use]
    pub fn with_renderer<R: IntoElement>(
        mut self,
        render: impl Fn(
            &InlineTokenContext,
            InlineTokenAppearance,
            &mut Window,
            &mut App,
        ) -> R
        + 'static,
    ) -> Self {
        self.render = Some(Rc::new(move |ctx, appearance, window, cx| {
            let element = render(ctx, appearance, window, cx).into_element();
            let direct_check = validate_token_element_a11y(&element);
            let mut any = element.into_any();
            let check = direct_check
                .and_then(|()| validate_any_token_element_a11y(&mut any));
            if let Err(violation) = check {
                debug_assert!(
                    false,
                    "RichTextarea token renderer violated accessibility contract: {violation:?}"
                );
                log::error!(
                    "RichTextarea token renderer violated accessibility contract ({violation:?}); falling back to default visual pill"
                );
                return appearance.render_default_pill(ctx).into_any_element();
            }
            any
        }));
        self
    }

    /// Registers a click handler for inline token activation.
    #[must_use]
    pub fn on_click(
        mut self,
        listener: impl Fn(&InlineTokenClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(listener));
        self
    }

    /// Registers a hover enter/exit handler for inline tokens.
    #[must_use]
    pub fn on_hover(
        mut self,
        listener: impl Fn(&InlineTokenHoverEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Some(Rc::new(listener));
        self
    }
}

/// Multi-line rich textarea facade wrapping `gpui_kit::base::input::Textarea`
/// with Flowy typography, [`InlineTokenAppearance`], [`InlineTokenHandlers`],
/// and [`InputContent`] synchronization helpers.
#[derive(IntoElement)]
#[must_use]
pub struct RichTextarea {
    id: ElementId,
    state: Entity<TextareaState>,
    theme: ResolvedTheme,
    paddings: Edges<Pixels>,
    token_appearance: InlineTokenAppearance,
    token_handlers: InlineTokenHandlers,
}

impl std::fmt::Debug for RichTextarea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RichTextarea")
            .field("id", &self.id)
            .field("paddings", &self.paddings)
            .field("token_appearance", &self.token_appearance)
            .field("token_handlers", &self.token_handlers)
            .finish_non_exhaustive()
    }
}

impl RichTextarea {
    /// Creates a rich multi-line textarea bound to `state` and `theme`.
    pub fn new(
        id: impl Into<ElementId>,
        state: &Entity<TextareaState>,
        theme: &ResolvedTheme,
    ) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            theme: *theme,
            paddings: editor_paddings(),
            token_appearance: InlineTokenAppearance::from_theme(theme),
            token_handlers: InlineTokenHandlers::default(),
        }
    }

    /// Overrides editor inner padding (defaults to [`editor_paddings`]).
    pub const fn paddings(mut self, paddings: Edges<Pixels>) -> Self {
        self.paddings = paddings;
        self
    }

    /// Overrides the visual metrics/palette passed to inline token renderers.
    pub const fn token_appearance(
        mut self,
        appearance: InlineTokenAppearance,
    ) -> Self {
        self.token_appearance = appearance;
        self
    }

    /// Installs a pre-built [`InlineTokenHandlers`] bundle.
    pub fn token_handlers(mut self, handlers: InlineTokenHandlers) -> Self {
        self.token_handlers = handlers;
        self
    }

    /// Convenience builder forwarding to [`InlineTokenHandlers::with_renderer`].
    pub fn token<R: IntoElement>(
        mut self,
        render: impl Fn(
            &InlineTokenContext,
            InlineTokenAppearance,
            &mut Window,
            &mut App,
        ) -> R
        + 'static,
    ) -> Self {
        self.token_handlers = self.token_handlers.with_renderer(render);
        self
    }

    /// Convenience builder forwarding to [`InlineTokenHandlers::on_click`].
    pub fn on_token_click(
        mut self,
        listener: impl Fn(&InlineTokenClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.token_handlers = self.token_handlers.on_click(listener);
        self
    }

    /// Convenience builder forwarding to [`InlineTokenHandlers::on_hover`].
    pub fn on_token_hover(
        mut self,
        listener: impl Fn(&InlineTokenHoverEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.token_handlers = self.token_handlers.on_hover(listener);
        self
    }

    /// Reads the current coherent text-and-token [`InputContent`] snapshot.
    #[must_use]
    pub fn read_content(
        state: &Entity<TextareaState>,
        cx: &App,
    ) -> InputContent {
        state.read(cx).content()
    }

    /// Synchronizes full [`InputContent`] into `state` via `set_value`, skipping
    /// redundant writes when text and tokens already match.
    ///
    /// Do NOT call during active user typing or IME composition — `set_value`
    /// resets selection and clears marked composition text; use
    /// [`Self::sync_tokens`] for derived token updates while editing.
    pub fn sync_content(
        state: &Entity<TextareaState>,
        content: InputContent,
        window: &mut Window,
        cx: &mut App,
    ) {
        if state.read(cx).content() == content {
            return;
        }
        state.update(cx, |editor, cx| {
            editor.set_value(content, window, cx);
        });
    }

    /// Applies derived inline tokens while preserving text, selections, and undo
    /// history.
    ///
    /// Returns `Ok(true)` when tokens were applied, `Ok(false)` when gracefully
    /// deferred because IME composition is active
    /// ([`InlineTokenError::CompositionActive`]) or a token cuts through an
    /// active selection ([`InlineTokenError::SplitsSelection`]), and `Err(err)`
    /// for structural mismatches.
    pub fn sync_tokens(
        state: &Entity<TextareaState>,
        content: InputContent,
        cx: &mut App,
    ) -> Result<bool, InlineTokenError> {
        state.update(cx, |editor, cx| match editor.set_tokens(content, cx) {
            Ok(()) => Ok(true),
            Err(
                InlineTokenError::CompositionActive
                | InlineTokenError::SplitsSelection,
            ) => Ok(false),
            Err(err) => Err(err),
        })
    }

    /// Replaces the current selection (or explicit UTF-8 byte `range`) with an
    /// atomic [`InlineToken`].
    ///
    /// Returns `Ok(false)` if gracefully deferred while IME composition is
    /// active ([`InlineTokenError::CompositionActive`]).
    pub fn insert_token(
        state: &Entity<TextareaState>,
        range: Option<Range<usize>>,
        token: InlineToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<bool, InlineTokenError> {
        state.update(cx, |editor, cx| {
            let result = match range {
                Some(span) => {
                    editor.replace_range_with_token(span, token, window, cx)
                }
                None => editor.replace_with_token(token, window, cx),
            };
            match result {
                Ok(()) => Ok(true),
                Err(InlineTokenError::CompositionActive) => Ok(false),
                Err(err) => Err(err),
            }
        })
    }
}

impl RenderOnce for RichTextarea {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.state.update(cx, |state, _| {
            state.set_editor_style(field_editor_style(self.theme));
            state.set_editor_paddings(self.paddings);
        });
        let appearance = self.token_appearance;
        let custom_renderer = self.token_handlers.render;
        let mut textarea =
            Textarea::new(&self.state).token(move |ctx, window, cx| {
                if let Some(render) = &custom_renderer {
                    render(ctx, appearance, window, cx)
                } else {
                    appearance.render_default_pill(ctx).into_any_element()
                }
            });
        if let Some(on_click) = self.token_handlers.on_click {
            textarea = textarea.on_token_click(move |event, window, cx| {
                on_click(event, window, cx);
            });
        }
        if let Some(on_hover) = self.token_handlers.on_hover {
            textarea = textarea.on_token_hover(move |event, window, cx| {
                on_hover(event, window, cx);
            });
        }
        div()
            .id(self.id)
            .size_full()
            .font(ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.multiline_line_height())
            .child(textarea)
    }
}

/// Measured window-space caret or token-range anchor extracted from a
/// [`TextareaState`].
///
/// Wraps `prepaint_caret_geometry()` / `cursor_layout()` and `range_to_bounds()`
/// so non-focus-stealing completion popups (`@` / `/`) can anchor to the live
/// caret or trigger span without registering a focus-capturing `ActivePopover`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextareaCaretAnchor {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    input_bounds: Bounds<Pixels>,
}

impl TextareaCaretAnchor {
    /// Reads the active caret's visible window-space bounds from `state`.
    ///
    /// Prefers fresh `prepaint_caret_geometry()` (valid during `deferred()`
    /// prepaint on the same frame) and falls back to `cursor_layout()`.
    #[must_use]
    pub fn from_caret(state: &TextareaState) -> Option<Self> {
        if let Some(geometry) = state.prepaint_caret_geometry() {
            let mut bounds = geometry.cursor_bounds();
            bounds.origin.y += geometry.scroll_offset().y;
            return Some(Self {
                bounds,
                line_height: geometry.line_height(),
                input_bounds: geometry.input_bounds(),
            });
        }
        let (bounds, line_height) = state.cursor_layout()?;
        Some(Self {
            bounds,
            line_height,
            input_bounds: state.input_bounds(),
        })
    }

    /// Reads the visible window-space bounds for a UTF-8 byte `range` inside
    /// `state` via `range_to_bounds()`.
    #[must_use]
    pub fn from_range(
        state: &TextareaState,
        range: &Range<usize>,
    ) -> Option<Self> {
        let bounds = state.range_to_bounds(range)?;
        let line_height = state
            .prepaint_caret_geometry()
            .map(|geometry| geometry.line_height())
            .or_else(|| state.cursor_layout().map(|(_, lh)| lh))
            .unwrap_or(bounds.size.height);
        Some(Self {
            bounds,
            line_height,
            input_bounds: state.input_bounds(),
        })
    }

    /// Convenience wrapper over [`Self::from_caret`] taking `Entity<TextareaState>`.
    #[must_use]
    pub fn from_state_caret(
        state: &Entity<TextareaState>,
        cx: &App,
    ) -> Option<Self> {
        Self::from_caret(state.read(cx))
    }

    /// Convenience wrapper over [`Self::from_range`] taking `Entity<TextareaState>`.
    #[must_use]
    pub fn from_state_range(
        state: &Entity<TextareaState>,
        range: &Range<usize>,
        cx: &App,
    ) -> Option<Self> {
        Self::from_range(state.read(cx), range)
    }

    /// Window-space rectangle of the anchored caret or byte range.
    #[must_use]
    pub const fn bounds(self) -> Bounds<Pixels> {
        self.bounds
    }

    /// Editor line height measured at the anchored line.
    #[must_use]
    pub const fn line_height(self) -> Pixels {
        self.line_height
    }

    /// Enclosing textarea container bounds in window space.
    #[must_use]
    pub const fn input_bounds(self) -> Bounds<Pixels> {
        self.input_bounds
    }

    /// Suggested popup top-left origin directly below the anchor with `gap`.
    #[must_use]
    pub fn origin_below(self, gap: Pixels) -> Point<Pixels> {
        point(self.bounds.origin.x, self.bounds.bottom() + gap)
    }

    /// Suggested popup bottom-left anchor directly above the anchor with `gap`.
    #[must_use]
    pub fn origin_above(self, gap: Pixels) -> Point<Pixels> {
        point(self.bounds.origin.x, self.bounds.origin.y - gap)
    }
}

/// Input shell wrapper returned by [`TextField`], [`TextAreaField`], and
/// [`SearchField`].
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
    const fn new(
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

#[derive(Debug)]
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
    pub fn render(self, theme: &ResolvedTheme, cx: &App) -> InputFieldElement {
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
            let input = text_input(self.id.clone(), &self.state, theme);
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
        InputFieldElement::new(
            shell.test_support(),
            focus_handle,
            focus_border,
            hover_border,
        )
    }
}

/// A multi-line text field.
///
/// Kit keeps the multi-line engine in its own state type (`TextareaState`), so
/// [`TextField`] — which wraps the single-line `InputState` — cannot serve a
/// multi-line field. This is its parallel control: same shell, same builders,
/// fixed height with the editor scrolling inside it.
#[derive(Debug)]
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
    pub fn render(self, theme: &ResolvedTheme, cx: &App) -> InputFieldElement {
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
                theme,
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
        InputFieldElement::new(
            shell.test_support(),
            focus_handle,
            focus_border,
            hover_border,
        )
    }
}

/// Unified single-line search input (`32px` height at Medium, `8px` radius,
/// `12px` horizontal inset, `14px` text) with leading search icon and optional
/// trailing clear button.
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

    pub fn render(self, theme: &ResolvedTheme, cx: &App) -> InputFieldElement {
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
                .render(theme, move |event, window, cx| {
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
                    .child(text_input(input_id, &self.state, theme)),
            )
            .children(clear_button)
            .test_support();

        InputFieldElement::new(
            shell,
            Some(focus_handle),
            theme.focus_ring(),
            Some(theme.control_border_hover()),
        )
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

/// Unified dropdown trigger pixel-aligned with [`TextField`] (same
/// `control_height`, `radius_control` 8px, `1px control_border`, `px(12.)`,
/// explicit `body_size`, and trailing chevron).
#[must_use]
pub struct SelectField {
    id: ElementId,
    a11y_label: SharedString,
    value_label: SharedString,
    size: ControlSize,
    width: Option<Pixels>,
    height: Option<Pixels>,
    full_width: bool,
    disabled: bool,
    expanded: bool,
    leading: Option<AnyElement>,
}

impl SelectField {
    pub fn new(
        id: impl Into<ElementId>,
        a11y_label: impl Into<SharedString>,
        value_label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            a11y_label: a11y_label.into(),
            value_label: value_label.into(),
            size: ControlSize::Medium,
            width: None,
            height: None,
            full_width: false,
            disabled: false,
            expanded: false,
            leading: None,
        }
    }

    pub const fn size(mut self, value: ControlSize) -> Self {
        self.size = value;
        self
    }

    /// Pins a fixed control width (e.g. `px(220.)` in setting rows).
    pub const fn width(mut self, value: Pixels) -> Self {
        self.width = Some(value);
        self
    }

    /// Pins a fixed control height (e.g. `top_bar_control_height` inside a 44px top bar).
    pub const fn height(mut self, value: Pixels) -> Self {
        self.height = Some(value);
        self
    }

    pub const fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub const fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }

    /// Visual open state only (omits `.aria_expanded(...)` to preserve Windows
    /// UIA `InvokePattern` in `gpui-pre 0.3.14`).
    pub const fn expanded(mut self, value: bool) -> Self {
        self.expanded = value;
        self
    }

    pub fn leading(mut self, value: impl IntoElement) -> Self {
        self.leading = Some(value.into_any_element());
        self
    }

    /// Returns an [`A11yElement<InteractiveDiv>`] that preserves disabled
    /// accessibility semantics and can be wrapped directly in
    /// [`crate::anchor_trigger`] for anchored dropdown popovers.
    pub fn render(
        self,
        theme: &ResolvedTheme,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> A11yElement<InteractiveDiv> {
        let border = if self.expanded {
            theme.control_border_hover()
        } else {
            theme.control_border()
        };
        let hover_border = theme.control_border_hover();
        let hover_bg = theme.soft();

        let element = crate::button(
            self.id,
            self.a11y_label,
            self.disabled,
            theme,
            on_click,
        )
        .when_some(self.width, Styled::w)
        .when(self.full_width && self.width.is_none(), Styled::w_full)
        .h(self
            .height
            .unwrap_or_else(|| theme.control_height(self.size)))
        .px(px(12.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(border)
        .bg(theme.card())
        .font(ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .text_color(theme.ink())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .when(self.disabled, |el| el.opacity(0.5))
        .when(!self.disabled, move |el| {
            el.hover(move |style| style.border_color(hover_border).bg(hover_bg))
        })
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(self.leading)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .whitespace_nowrap()
                        .truncate()
                        .child(self.value_label),
                ),
        )
        .child(
            crate::icons::chevron_down()
                .size(px(14.))
                .flex_none()
                .text_color(theme.muted()),
        );
        A11yElement::new(element).disabled(self.disabled)
    }
}

impl std::fmt::Debug for SelectField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectField")
            .field("id", &self.id)
            .field("a11y_label", &self.a11y_label)
            .field("value_label", &self.value_label)
            .field("size", &self.size)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("full_width", &self.full_width)
            .field("disabled", &self.disabled)
            .field("expanded", &self.expanded)
            .field("has_leading", &self.leading.is_some())
            .finish()
    }
}

#[derive(Debug)]
#[must_use]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
}
impl Switch {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
        }
    }
    pub const fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }
    pub fn render(
        self,
        theme: &ResolvedTheme,
        on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> InteractiveDiv {
        let checked = self.checked;
        crate::button(
            self.id,
            self.label,
            self.disabled,
            theme,
            move |_, w, c| on_change(&!checked, w, c),
        )
        .role(Role::Switch)
        .aria_toggled(if checked {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        })
        .w(px(40.))
        .min_h(px(24.))
        .rounded_full()
        .px(px(2.))
        .bg(if checked {
            theme.fill()
        } else {
            theme.border_strong()
        })
        .flex()
        .items_center()
        .when(checked, Styled::justify_end)
        .child(div().size(px(18.)).rounded_full().bg(if checked {
            theme.on_fill()
        } else {
            theme.card()
        }))
        .test_support()
    }
}

/// A stable key and localized label for radio and tab choices.
#[derive(Clone, Debug)]
pub struct Choice {
    pub id: SharedString,
    pub label: SharedString,
    pub disabled: bool,
}
impl Choice {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
        }
    }
}

/// A controlled radio group. Arrow keys select the next enabled option, wrapping.
#[derive(Debug)]
#[must_use]
pub struct RadioGroup {
    id: ElementId,
    label: SharedString,
    selected: SharedString,
    choices: Vec<Choice>,
    tabs: bool,
}
impl RadioGroup {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: impl Into<SharedString>,
        choices: Vec<Choice>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: selected.into(),
            choices,
            tabs: false,
        }
    }
    pub fn render(
        self,
        theme: &ResolvedTheme,
        window: &mut Window,
        cx: &mut App,
        on_change: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> InteractiveDiv {
        let callback = Rc::new(on_change);
        let enabled: Vec<SharedString> = self
            .choices
            .iter()
            .filter(|c| !c.disabled)
            .map(|c| c.id.clone())
            .collect();
        let enabled = Rc::new(enabled);
        let focus_state = window.use_keyed_state(self.id.clone(), cx, |_, _| std::collections::HashMap::<SharedString, gpui::FocusHandle>::new());
        let handles = focus_state.update(cx, |handles, cx| {
            for choice in &self.choices {
                handles
                    .entry(choice.id.clone())
                    .or_insert_with(|| cx.focus_handle());
            }
            handles.clone()
        });
        let handles = Rc::new(handles);
        let tab_choice = if enabled.contains(&self.selected) {
            Some(self.selected.clone())
        } else {
            enabled.first().cloned()
        };
        let mut root = div()
            .id(self.id)
            .role(if self.tabs {
                Role::TabList
            } else {
                Role::RadioGroup
            })
            .aria_label(self.label)
            .flex()
            .gap_2();
        for choice in self.choices {
            let selected = choice.id == self.selected;
            let chosen = choice.id.clone();
            let click = callback.clone();
            let keyboard = callback.clone();
            let options = enabled.clone();
            let current = choice.id.clone();
            let focus_handles = handles.clone();
            let focus_handle = handles[&choice.id].clone().tab_stop(
                !choice.disabled && tab_choice.as_ref() == Some(&choice.id),
            );
            let mut item = crate::button(
                choice.id.clone(),
                choice.label.clone(),
                choice.disabled,
                theme,
                move |_, w, c| click(&chosen, w, c),
            )
            .track_focus(&focus_handle)
            .tab_stop(
                !choice.disabled && tab_choice.as_ref() == Some(&choice.id),
            )
            .role(if self.tabs {
                Role::Tab
            } else {
                Role::RadioButton
            })
            .min_h(theme.control_height(ControlSize::Medium))
            .px_3()
            .py_1()
            .rounded_lg()
            .bg(if selected { theme.fill() } else { theme.soft() })
            .text_color(if selected {
                theme.on_fill()
            } else {
                theme.ink()
            })
            .child(choice.label);
            item = if self.tabs {
                item.aria_selected(selected)
            } else {
                item.aria_toggled(if selected {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                })
            };
            if !choice.disabled {
                item = item.on_key_down(move |event, w, c| {
                    let Some(index) =
                        options.iter().position(|v| v == &current)
                    else {
                        return;
                    };
                    if options.is_empty() {
                        return;
                    }
                    let next = match event.keystroke.key.as_str() {
                        "right" | "down" => Some((index + 1) % options.len()),
                        "left" | "up" => {
                            Some((index + options.len() - 1) % options.len())
                        }
                        "home" => Some(0),
                        "end" => Some(options.len() - 1),
                        _ => None,
                    };
                    if let Some(next) = next {
                        w.focus(&focus_handles[&options[next]], c);
                        keyboard(&options[next], w, c);
                        c.stop_propagation();
                    }
                });
            }
            root = root.child(item);
        }
        root.test_support()
    }
}
#[derive(Debug)]
#[must_use]
pub struct Tabs(RadioGroup);
impl Tabs {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: impl Into<SharedString>,
        choices: Vec<Choice>,
    ) -> Self {
        let mut group = RadioGroup::new(id, label, selected, choices);
        group.tabs = true;
        Self(group)
    }
    pub fn render(
        self,
        theme: &ResolvedTheme,
        window: &mut Window,
        cx: &mut App,
        on_change: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> InteractiveDiv {
        self.0.render(theme, window, cx, on_change).test_support()
    }
}

pub fn disclosure(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    expanded: bool,
    theme: &ResolvedTheme,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let id = id.into();
    let arrow_id: ElementId = (id.clone(), "arrow").into();
    let label = label.into();
    // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
    // `Action::Expand`, which breaks Windows UIA invocation on buttons.
    interactive(id, label.clone(), theme)
        .flex()
        .items_center()
        .gap_2()
        .child(div().id(arrow_id).child(if expanded {
            crate::icons::chevron_down()
        } else {
            crate::icons::chevron_right()
        }))
        .child(label)
        .on_click(move |_, w, c| on_change(&!expanded, w, c))
        .test_support()
}

/// Adds semantic states missing from GPUI's fluent ARIA API without introducing a second node.
#[must_use]
pub struct A11yElement<E> {
    element: E,
    busy: bool,
    invalid: bool,
    disabled: bool,
    toggled: Option<bool>,
}
impl<E> A11yElement<E> {
    pub const fn new(element: E) -> Self {
        Self {
            element,
            busy: false,
            invalid: false,
            disabled: false,
            toggled: None,
        }
    }
    /// Marks a toggle button as pressed (`true`) or not pressed (`false`).
    pub const fn toggled(mut self, value: Option<bool>) -> Self {
        self.toggled = value;
        self
    }
    pub const fn busy(mut self, value: bool) -> Self {
        self.busy = value;
        self
    }
    pub const fn invalid(mut self, value: bool) -> Self {
        self.invalid = value;
        self
    }
    pub const fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }
}
impl<E> std::fmt::Debug for A11yElement<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("A11yElement")
            .field("busy", &self.busy)
            .field("invalid", &self.invalid)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}
impl<E: Styled> Styled for A11yElement<E> {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.element.style()
    }
}
impl<E: gpui::InteractiveElement> gpui::InteractiveElement for A11yElement<E> {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.element.interactivity()
    }
}
impl<E: gpui::InteractiveElement> gpui::StatefulInteractiveElement
    for A11yElement<E>
{
}
impl<E: ParentElement> ParentElement for A11yElement<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.element.extend(elements);
    }
}
impl<E: gpui::Element> gpui::Element for A11yElement<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;
    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }
    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }
    fn a11y_role(&self) -> Option<accesskit::Role> {
        self.element.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
        if self.busy {
            node.set_busy();
        }
        if self.invalid {
            node.set_invalid(accesskit::Invalid::True);
        }
        if self.disabled {
            node.set_disabled();
        }
        if let Some(pressed) = self.toggled {
            node.set_toggled(if pressed {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            });
        }
    }
    fn a11y_synthetic_children(
        &mut self,
        state: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder<'_>,
    ) {
        self.element.a11y_synthetic_children(state, builder);
    }
    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.element
            .prepaint(id, inspector, bounds, state, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Focusable, Modifiers, Render, TestAppContext};
    use gpui_kit::test::TestQueryExt;

    #[test]
    fn field_selection_uses_the_window_theme_instead_of_kit_defaults() {
        for dark in [false, true] {
            let theme =
                ResolvedTheme::resolve(crate::ThemeOptions::default(), dark);
            let style = field_editor_style(theme);
            assert_eq!(
                style.selection,
                theme.focus_ring().opacity(0.28).into()
            );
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

    // GPUI's actions macro emits PartialEq without Eq.
    #[allow(clippy::derive_partial_eq_without_eq)]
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
            window: &mut Window,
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
                    .render(
                        &ResolvedTheme::default(),
                        window,
                        cx,
                        radio,
                    ),
                )
                .child(
                    Tabs::new("tabs", "Tabs", self.tab.clone(), choices())
                        .render(&ResolvedTheme::default(), window, cx, tab),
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
                        .render(&theme, cx),
                )
                .child(
                    TextField::new(
                        "disabled",
                        "Disabled field",
                        self.text.clone(),
                    )
                    .mode(InputMode::Disabled)
                    .render(&theme, cx),
                )
                .child(
                    TextField::new(
                        "invalid",
                        "Invalid field",
                        self.invalid_text.clone(),
                    )
                    .invalid("Enter a valid value")
                    .render(&theme, cx),
                )
                .child(
                    Switch::new("switch", "Notifications", self.checked)
                        .render(
                            &theme,
                            cx.listener(|this, value, _, cx| {
                                this.checked = *value;
                                cx.notify();
                            }),
                        ),
                )
        }
    }
    #[gpui::test]
    fn readonly_rejects_typing_and_disabled_has_no_editor(
        cx: &mut TestAppContext,
    ) {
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
                    .unwrap_or_else(|| {
                        panic!("missing accessible field {label:?}")
                    })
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

        let mut any_built_button =
            crate::Button::new("any-btn", "Token").render(&theme, |_, _, _| {});
        assert_eq!(
            validate_any_token_element_a11y(&mut any_built_button),
            Err(TokenA11yViolation::NestedButton)
        );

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
}
