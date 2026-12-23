//! Unified visual thin scrollbar and AccessKit `ScrollView` + `ScrollBar` host.
//!
//! `gpui-pre` reserves `.scrollbar_width(...)` space and handles wheel input on
//! overflow containers, but paints no scrollbar chrome and emits no AccessKit
//! scroll metadata or action handlers. This module pairs
//! `gpui_kit::base::Scrollbar` (explicitly themed from [`ResolvedTheme`]) with
//! an [`Element`] host that keeps the accessibility tree and Windows UIA
//! `IScrollProvider` properties synchronized on the exact same prepaint frame.

mod a11y_host;
mod scrollbar_chrome;

use std::fmt;
use std::time::Duration;

use gpui::{
    AnyElement, App, Element, ElementId, InteractiveElement, IntoElement,
    IsZero, ParentElement, Pixels, Point, ScrollEvent, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, StyleRefinement,
    Styled, Window, div, prelude::*, px,
};
#[cfg(test)]
use gpui::{Bounds, Size, accesskit, point};
use gpui_kit::base::{ScrollbarMotion, ScrollbarTheme, Theme as BaseTheme};

pub use a11y_host::{
    A11Y_SCROLL_ITEM_PX, A11Y_SCROLL_PAGE_RATIO, accesskit_offset_to_gpui,
    gpui_offset_to_accesskit, gpui_offset_to_percent, percent_to_gpui_offset,
    step_scroll_offset,
};
pub use gpui_kit::base::{ScrollbarAxis, ScrollbarHandle, ScrollbarMode};

use a11y_host::{
    MIN_SCROLL_OVERFLOW_PX, ScrollA11yHost, attach_parent_scroll_actions,
};
#[cfg(test)]
use scrollbar_chrome::InsetScrollbarHandle;
use scrollbar_chrome::flowy_scrollbar;

use crate::{MotionPolicy, ResolvedTheme};

/// Configures global `gpui_kit::base` scrollbar transition timings.
///
/// Visibility fades and thumb width expansion (`4px -> 6px`) animate smoothly
/// under [`MotionPolicy::Full`] and snap to `Duration::ZERO` under
/// [`MotionPolicy::Reduced`].
pub fn install_scrollbar_motion(cx: &mut App, policy: MotionPolicy) {
    let motion = match policy {
        MotionPolicy::Full => ScrollbarMotion::default()
            .with_enter(crate::motion::FAST)
            .with_exit(crate::motion::FAST)
            .with_expand(crate::motion::FAST),
        MotionPolicy::Reduced => ScrollbarMotion::default()
            .with_enter(Duration::ZERO)
            .with_exit(Duration::ZERO)
            .with_expand(Duration::ZERO),
    };
    let base = BaseTheme::global_mut(cx);
    base.scrollbar = ScrollbarTheme::new()
        .with_mode(ScrollbarMode::Scrolling)
        .with_motion(motion);
}

type ViewportModifier = Box<dyn FnOnce(gpui::Div) -> gpui::Div>;
type ScrollListener =
    Box<dyn Fn(&ScrollEvent, &mut Window, &mut App) + 'static>;
type ScrollSelector = Box<dyn FnOnce() -> String + 'static>;

/// Fluent scrollable pane wrapper combining overflow layout, themed thin
/// scrollbar thumb overlay, and AccessKit/UIA scroll semantics.
#[must_use]
#[derive(IntoElement)]
pub struct ScrollArea {
    id: ElementId,
    theme: ResolvedTheme,
    axis: ScrollbarAxis,
    mode: ScrollbarMode,
    handle: Option<ScrollHandle>,
    a11y_label: Option<SharedString>,
    max_h: Option<Pixels>,
    inset_y: Pixels,
    contain_scroll: bool,
    shell_style: StyleRefinement,
    viewport_modifier: Option<ViewportModifier>,
    on_scroll: Option<ScrollListener>,
    debug_selector: Option<ScrollSelector>,
    children: Vec<AnyElement>,
}

impl fmt::Debug for ScrollArea {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrollArea")
            .field("id", &self.id)
            .field("axis", &self.axis)
            .field("mode", &self.mode)
            .field("a11y_label", &self.a11y_label)
            .field("max_h", &self.max_h)
            .field("inset_y", &self.inset_y)
            .field("contain_scroll", &self.contain_scroll)
            .finish_non_exhaustive()
    }
}

/// Builds a vertically scrollable [`ScrollArea`] styled by `theme`.
pub fn scroll_area(
    id: impl Into<ElementId>,
    theme: &ResolvedTheme,
) -> ScrollArea {
    ScrollArea {
        id: id.into(),
        theme: *theme,
        axis: ScrollbarAxis::Vertical,
        mode: ScrollbarMode::Hover,
        handle: None,
        a11y_label: None,
        max_h: None,
        inset_y: px(0.),
        contain_scroll: false,
        shell_style: StyleRefinement::default(),
        viewport_modifier: None,
        on_scroll: None,
        debug_selector: None,
        children: Vec::new(),
    }
}

impl ScrollArea {
    /// Configures scroll axes (default: vertical only).
    pub fn axis(mut self, axis: impl Into<ScrollbarAxis>) -> Self {
        self.axis = axis.into();
        self
    }

    /// Restricts scrolling to the horizontal axis.
    pub const fn horizontal(mut self) -> Self {
        self.axis = ScrollbarAxis::Horizontal;
        self
    }

    /// Enables both horizontal and vertical scrolling and scrollbars.
    pub const fn both_axes(mut self) -> Self {
        self.axis = ScrollbarAxis::Both;
        self
    }

    /// Attaches an external [`ScrollHandle`] instead of an auto-keyed handle.
    pub fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.handle = Some(handle.clone());
        self
    }

    /// Sets the localized AccessKit / Windows UIA name for the scroll view.
    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Overrides the scrollbar visibility mode (default: [`ScrollbarMode::Hover`],
    /// which reveals the overlay thumb on viewport hover, wheel scroll, or drag).
    pub const fn scrollbar_mode(mut self, mode: ScrollbarMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets vertical top/bottom inset for the scrollbar overlay, keeping the
    /// thumb clear of rounded container corners such as `modal_radius()`.
    pub const fn scrollbar_inset(mut self, inset_y: Pixels) -> Self {
        self.inset_y = inset_y;
        self
    }

    /// Prevents wheel events from bubbling to outer scroll containers whenever
    /// this pane overflows along the incoming scroll axis (`overscroll-behavior: contain`).
    ///
    /// When the pane fits without overflow, wheel events pass through normally.
    pub const fn contain_scroll(mut self) -> Self {
        self.contain_scroll = true;
        self
    }

    /// Configures a content-sized container capped at `max_h` instead of a
    /// flex-grow viewport (used for dropdowns/quick search where rows shrink-wrap).
    /// Combine with `.both_axes()` (never `.horizontal()`) when horizontal
    /// overflow also needs to scroll inside a height cap.
    pub const fn max_h_viewport(mut self, max_h: Pixels) -> Self {
        self.max_h = Some(max_h);
        self
    }

    /// Customizes styles applied directly on the inner scrolled viewport `div`
    /// (for example `.flex().flex_col().gap(px(2.))` when direct child indices
    /// are used with `ScrollHandle::scroll_to_item`).
    pub fn viewport_style(
        mut self,
        modify: impl FnOnce(gpui::Div) -> gpui::Div + 'static,
    ) -> Self {
        self.viewport_modifier = Some(Box::new(modify));
        self
    }

    /// Attaches a scroll-event listener directly to the inner scrollable viewport.
    pub fn on_scroll(
        mut self,
        listener: impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_scroll = Some(Box::new(listener));
        self
    }

    /// Sets a test selector key forwarded to the scrollable viewport in
    /// `test-support` builds (no-op in release builds).
    pub fn debug_selector(
        mut self,
        selector: impl FnOnce() -> String + 'static,
    ) -> Self {
        self.debug_selector = Some(Box::new(selector));
        self
    }
}

impl Styled for ScrollArea {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.shell_style
    }
}

impl ParentElement for ScrollArea {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = match self.handle {
            Some(existing) => existing,
            None => window
                .use_keyed_state(
                    (self.id.clone(), "scroll-handle"),
                    cx,
                    |_, _| ScrollHandle::new(),
                )
                .read(cx)
                .clone(),
        };

        let mut viewport_inner = div().w_full().min_w_0().min_h_0();
        if let Some(modify) = self.viewport_modifier {
            viewport_inner = modify(viewport_inner);
        }

        #[expect(
            clippy::disallowed_methods,
            reason = "ScrollArea owns raw GPUI scrollbar_width and overflow_*_scroll wiring"
        )]
        let mut viewport = viewport_inner
            .id(self.id.clone())
            .track_scroll(&handle)
            .scrollbar_width(px(6.))
            .children(self.children);
        if let Some(selector) = self.debug_selector {
            viewport = viewport.debug_selector(selector);
        }

        #[expect(
            clippy::disallowed_methods,
            reason = "ScrollArea owns raw GPUI scrollbar_width and overflow_*_scroll wiring"
        )]
        {
            viewport = match self.axis {
                ScrollbarAxis::Vertical => viewport.overflow_y_scroll(),
                ScrollbarAxis::Horizontal => viewport.overflow_x_scroll(),
                ScrollbarAxis::Both => viewport.overflow_scroll(),
            };
        }

        let mut shell = div().id((self.id.clone(), "shell"));
        *shell.style() = self.shell_style;
        shell = shell.relative().flex().flex_col().min_h_0().min_w_0();
        debug_assert!(
            !(matches!(self.axis, ScrollbarAxis::Horizontal)
                && self.max_h.is_some()),
            "ScrollArea::horizontal() cannot combine with max_h_viewport(); use both_axes()"
        );
        if let Some(max_h) = self.max_h {
            if shell.style().size.width.is_none() {
                shell = shell.w_full();
            }
            shell = shell.max_h(max_h);
            viewport = viewport.flex_shrink(1.0).max_h(max_h);
        } else if !matches!(self.axis, ScrollbarAxis::Horizontal) {
            viewport = viewport.flex_1();
        }

        if self.contain_scroll || self.on_scroll.is_some() {
            let contain = self.contain_scroll;
            let contain_handle = handle.clone();
            let contain_axis = self.axis;
            let user_listener = self.on_scroll;
            viewport = viewport.on_scroll(move |event, window, cx| {
                if contain
                    && should_contain_scroll_event(
                        contain_handle.max_offset(),
                        contain_axis,
                        event.delta.pixel_delta(window.line_height()),
                    )
                {
                    cx.stop_propagation();
                }
                if let Some(listener) = &user_listener {
                    listener(event, window, cx);
                }
            });
        }

        let viewport = attach_parent_scroll_actions(
            viewport,
            handle.clone(),
            self.axis,
            window.current_view(),
        );

        let (shell, effective_mode) =
            bind_hover_scrollbar_mode(shell, &self.id, self.mode, window, cx);

        let a11y_host = ScrollA11yHost::new(
            self.id.clone(),
            handle.clone(),
            self.axis,
            self.a11y_label,
            viewport,
        );
        let scrollbar = flowy_scrollbar(
            (self.id, "scrollbar").into(),
            &handle,
            self.axis,
            self.theme,
            effective_mode,
            self.inset_y,
        );

        if self.max_h.is_none()
            && !matches!(self.axis, ScrollbarAxis::Horizontal)
        {
            shell
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .h_full()
                        .w_full()
                        .min_h_0()
                        .min_w_0()
                        .overflow_hidden()
                        .child(a11y_host),
                )
                .child(scrollbar)
        } else {
            shell.child(a11y_host).child(scrollbar)
        }
    }
}

fn should_contain_scroll_event(
    max_offset: Point<Pixels>,
    axis: ScrollbarAxis,
    delta: Point<Pixels>,
) -> bool {
    let can_y = max_offset.y > px(MIN_SCROLL_OVERFLOW_PX);
    let can_x = max_offset.x > px(MIN_SCROLL_OVERFLOW_PX);
    let has_y = !delta.y.is_zero();
    let has_x = !delta.x.is_zero();
    match axis {
        ScrollbarAxis::Vertical => can_y && has_y,
        ScrollbarAxis::Horizontal => can_x && (has_x || has_y),
        ScrollbarAxis::Both => (can_y && has_y) || (can_x && has_x),
    }
}

/// Projects [`ScrollbarMode::Hover`] onto the whole viewport container so the
/// scrollbar reveals whenever the pointer hovers anywhere over the scrollable
/// pane, then plays `gpui_kit`'s `150ms` exit transition on pointer leave.
fn bind_hover_scrollbar_mode(
    shell: Stateful<gpui::Div>,
    id: &ElementId,
    mode: ScrollbarMode,
    window: &mut Window,
    cx: &mut App,
) -> (Stateful<gpui::Div>, ScrollbarMode) {
    if mode != ScrollbarMode::Hover {
        return (shell, mode);
    }
    let hover_state =
        window
            .use_keyed_state((id.clone(), "viewport-hover"), cx, |_, _| false);
    let hovered = window.is_window_active() && *hover_state.read(cx);
    let view_id = window.current_view();
    let shell = shell.on_hover(move |is_hovered, window, cx| {
        let mut changed = false;
        hover_state.update(cx, |slot, cx| {
            if *slot != *is_hovered {
                *slot = *is_hovered;
                changed = true;
                cx.notify();
            }
        });
        if changed {
            cx.notify(view_id);
            window.refresh();
        }
    });
    let effective = if hovered {
        ScrollbarMode::Always
    } else {
        ScrollbarMode::Scrolling
    };
    (shell, effective)
}

/// Element returned by [`scroll_list_host`] combining a `gpui::list` host,
/// themed vertical scrollbar overlay, and AccessKit scroll exposure.
#[must_use]
#[derive(IntoElement)]
pub struct ScrollListHost<E: Element + 'static> {
    id: ElementId,
    list_state: gpui::ListState,
    theme: ResolvedTheme,
    mode: ScrollbarMode,
    a11y_label: SharedString,
    list_element: E,
}

impl<E: Element + 'static> fmt::Debug for ScrollListHost<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrollListHost")
            .field("id", &self.id)
            .field("mode", &self.mode)
            .field("a11y_label", &self.a11y_label)
            .finish_non_exhaustive()
    }
}

impl<E: Element + 'static> RenderOnce for ScrollListHost<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shell = div()
            .id((self.id.clone(), "shell"))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .size_full();
        let (shell, effective_mode) =
            bind_hover_scrollbar_mode(shell, &self.id, self.mode, window, cx);
        let container = attach_parent_scroll_actions(
            div()
                .id(self.id.clone())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(self.list_element),
            self.list_state.clone(),
            ScrollbarAxis::Vertical,
            window.current_view(),
        );
        let host = ScrollA11yHost::new(
            (self.id.clone(), "a11y-host").into(),
            self.list_state.clone(),
            ScrollbarAxis::Vertical,
            Some(self.a11y_label),
            container,
        );
        let scrollbar = flowy_scrollbar(
            (self.id, "scrollbar").into(),
            &self.list_state,
            ScrollbarAxis::Vertical,
            self.theme,
            effective_mode,
            px(0.),
        );
        shell.child(host).child(scrollbar)
    }
}

/// Wraps a `gpui::list(ListState, ...)` with a themed visual vertical scrollbar
/// and AccessKit `Role::ScrollView` / synthetic `Role::ScrollBar` exposure.
pub fn scroll_list_host<E: Element + 'static>(
    id: impl Into<ElementId>,
    list_state: &gpui::ListState,
    theme: &ResolvedTheme,
    a11y_label: impl Into<SharedString>,
    list_element: E,
) -> ScrollListHost<E> {
    ScrollListHost {
        id: id.into(),
        list_state: list_state.clone(),
        theme: *theme,
        mode: ScrollbarMode::Hover,
        a11y_label: a11y_label.into(),
        list_element,
    }
}

#[cfg(test)]
#[path = "scroll_tests.rs"]
mod tests;
