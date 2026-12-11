//! Rich multiline textarea with inline token pills, caret anchoring,
//! and accessibility guardrails.

use std::ops::Range;
use std::rc::Rc;

use crate::{InteractiveDiv, ResolvedTheme, ui_font};
use gpui::{
    AnyElement, App, Bounds, Div, Edges, ElementId, Entity, IntoElement,
    ParentElement, Pixels, Point, RenderOnce, Rgba, Styled, Window, accesskit,
    div, point, prelude::*, px,
};
use gpui_kit::base::input::{
    InlineToken, InlineTokenClickEvent, InlineTokenContext, InlineTokenError,
    InlineTokenHoverEvent, InputContent, Textarea, TextareaState,
};

use super::editors::{editor_paddings, field_editor_style};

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
pub(super) enum TokenA11yViolation {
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
pub(super) fn validate_token_element_a11y<E: gpui::Element>(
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
pub(super) fn validate_any_token_element_a11y(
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
    if element
        .downcast_mut::<<crate::Button as IntoElement>::Element>()
        .is_some()
        || element
            .downcast_mut::<<crate::IconButton as IntoElement>::Element>()
            .is_some()
    {
        return Err(TokenA11yViolation::NestedButton);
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
    /// `InteractiveDiv`, `A11yElement<InteractiveDiv>`, or `Button`/`IconButton`
    /// `RenderOnce` components); deeper nested children are guarded statically by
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
        #[expect(
            clippy::disallowed_methods,
            reason = "RichTextarea is a flowy_ui owner of gpui_base::input::Textarea construction"
        )]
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
