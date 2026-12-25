//! Measured-anchor popovers, context menus, tooltips, and `PrepaintBounds`.

use gpui::{
    Anchor, AnyElement, App, Bounds, Div, ElementId, IntoElement, KeyDownEvent,
    ParentElement, Pixels, Role, SharedString, Stateful, Window, accesskit,
    anchored, deferred, div, point, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use super::host::cycle_within;
use super::{CloseReason, OverlayEvent, popover_shadow};
use crate::{InteractiveDiv, ResolvedTheme, UiContext};

/// Replacement for the retired `InteractiveElement::on_prepaint` hook.
///
/// `gpui-pre` gives interactive elements no prepaint callback, but popover
/// placement needs the trigger's laid-out bounds. This wrapper forwards every
/// interactive trait to the element it wraps and reports the same `bounds`
/// that `Element::prepaint` receives, which is exactly what the old hook
/// delivered. Delegation keeps the wrapped element's styles, focus tracking,
/// hitboxes and accessibility node unchanged.
/// Callback run after the wrapped element prepaints, receiving its real bounds.
type PrepaintListener = Box<dyn Fn(Bounds<Pixels>, &mut App) + 'static>;

#[must_use]
pub struct PrepaintBounds<E> {
    element: E,
    listener: PrepaintListener,
}

impl<E> PrepaintBounds<E> {
    pub fn new(
        element: E,
        listener: impl Fn(Bounds<Pixels>, &mut App) + 'static,
    ) -> Self {
        Self {
            element,
            listener: Box::new(listener),
        }
    }
}

impl<E> std::fmt::Debug for PrepaintBounds<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepaintBounds").finish_non_exhaustive()
    }
}

impl<E: Styled> Styled for PrepaintBounds<E> {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.element.style()
    }
}

impl<E: gpui::InteractiveElement> gpui::InteractiveElement
    for PrepaintBounds<E>
{
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.element.interactivity()
    }
}

impl<E: gpui::InteractiveElement> gpui::StatefulInteractiveElement
    for PrepaintBounds<E>
{
}

impl<E: ParentElement> ParentElement for PrepaintBounds<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.element.extend(elements);
    }
}

impl<E: gpui::Element> gpui::Element for PrepaintBounds<E> {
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

    fn a11y_role(&self) -> Option<Role> {
        self.element.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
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
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let prepaint = self
            .element
            .prepaint(id, inspector, bounds, state, window, cx);
        // Run after the wrapped element prepainted, like the old hook, so it
        // observes the same frame's bounds and hitbox work.
        (self.listener)(bounds, cx);
        prepaint
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

/// Records the trigger's actual bounds after layout, including scrolling.
/// An animation may wrap the interactive trigger, so only its layout is required.
pub fn anchor_trigger<E>(
    element: E,
    anchor_id: impl Into<SharedString>,
    ui: &UiContext,
) -> PrepaintBounds<E>
where
    E: gpui::Element,
{
    let id = anchor_id.into();
    let host = ui.overlays.downgrade();
    PrepaintBounds::new(element, move |bounds, cx| {
        let _ = host.update(cx, |host, cx| {
            host.measure_anchor(id.clone(), bounds, cx);
        });
    })
}

/// Draws in the deferred overlay layer, anchored to a measured trigger.
/// Focus-taking callers synchronize `set_popup`; hover cards do not.
pub fn popover(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: false },
        true,
        None,
    )
}

/// Let a measured sibling trigger switch panels in one click. Its action
/// must dismiss this popover. Other outside clicks remain consumed.
pub fn popover_with_peer(
    id: impl Into<SharedString>,
    (anchor, peer): (&str, &str),
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        SharedString::from(anchor.to_owned()),
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: false },
        true,
        Some(peer),
    )
}

/// Positions a hover card without taking the pointer. A tooltip must not
/// occlude its trigger, or the click that the card is describing never lands.
pub fn information_popover(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: false },
        false,
        None,
    )
}

pub fn popover_above(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: true },
        true,
        None,
    )
}

/// Draws in the deferred overlay layer beside a measured trigger.
///
/// Opens to the right in LTR (left in RTL) by `gap` and bottom-aligns with the
/// trigger's bottom edge, capping outer height to the viewport without
/// attaching a redundant outer scroll container (so inner [`crate::scroll_area`]
/// owns scrolling and UIA `ScrollPattern`).
#[expect(
    clippy::too_many_arguments,
    reason = "matches popover/popover_above signature plus explicit horizontal gap"
)]
pub fn popover_beside(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    gap: Pixels,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Beside { rtl, gap },
        true,
        None,
    )
}

enum PopoverPlacement {
    Vertical { rtl: bool, above: bool },
    Beside { rtl: bool, gap: Pixels },
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared popover overlay shell across vertical and beside placements"
)]
fn popover_with_placement(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    placement: PopoverPlacement,
    capture_pointer: bool,
    peer: Option<&str>,
) -> AnyElement {
    let id = id.into();
    let anchor_id = anchor_id.into();
    let host = ui.overlays.read(cx);
    let Some(bounds) = host.anchor_bounds(anchor_id.as_ref()) else {
        // The trigger was never measured, or it stopped being prepainted: keep
        // the empty shell and let this frame's prepaint confirm the anchor is
        // gone instead of leaving the overlay scope open forever.
        let host = ui.overlays.downgrade();
        let scope = id.clone();
        return PrepaintBounds::new(div().id(id), move |_, cx| {
            let _ = host.update(cx, |host, cx| {
                host.validate_anchor(scope.clone(), anchor_id.as_ref(), cx);
            });
        })
        .into_any_element();
    };
    let focus = host
        .popup
        .as_ref()
        .filter(|scope| scope.id == id)
        .map(|scope| scope.root.clone());
    let viewport_h: f32 = window.viewport_size().height.into();
    let (position, anchor, offset, max_h, outer_scroll, spring_xy) =
        match placement {
            PopoverPlacement::Vertical { rtl, above } => {
                let bounds_top: f32 = bounds.top().into();
                let bounds_bottom: f32 = bounds.bottom().into();
                let (effective_above, avail_h) = resolve_popover_vertical(
                    bounds_top,
                    bounds_bottom,
                    viewport_h,
                    above,
                );
                let position = if effective_above {
                    if rtl {
                        point(bounds.right(), bounds.top())
                    } else {
                        point(bounds.left(), bounds.top())
                    }
                } else if rtl {
                    point(bounds.right(), bounds.bottom())
                } else {
                    point(bounds.left(), bounds.bottom())
                };
                let anchor = if effective_above && rtl {
                    Anchor::BottomRight
                } else if effective_above {
                    Anchor::BottomLeft
                } else if rtl {
                    Anchor::TopRight
                } else {
                    Anchor::TopLeft
                };
                let offset = point(
                    px(0.),
                    if effective_above { px(-8.) } else { px(4.) },
                );
                let offset_y = if effective_above { 8.0_f32 } else { -8.0_f32 };
                (position, anchor, offset, avail_h, true, (0.0_f32, offset_y))
            }
            PopoverPlacement::Beside { rtl, gap } => {
                let position = if rtl {
                    point(bounds.left(), bounds.bottom())
                } else {
                    point(bounds.right(), bounds.bottom())
                };
                let anchor = if rtl {
                    Anchor::BottomRight
                } else {
                    Anchor::BottomLeft
                };
                let offset = point(if rtl { -gap } else { gap }, px(0.));
                let max_h = (viewport_h - 16.0).max(200.0);
                let offset_x = if rtl { 6.0_f32 } else { -6.0_f32 };
                (position, anchor, offset, max_h, false, (offset_x, 0.0_f32))
            }
        };
    let weak = ui.overlays.downgrade();
    let outside_scope = capture_pointer.then(|| id.clone());
    let validate_scope = id.clone();
    let spring_id = SharedString::from(format!("{id}-spring"));
    let mut panel = div()
        .id(id)
        .key_context("FlowyPopover")
        .when_some(focus, |panel, focus| {
            panel.track_focus(&focus).tab_stop(true)
        });
    if let Some(outside_scope) = outside_scope {
        let outside_host = ui.overlays.downgrade();
        panel = panel.occlude().max_h(px(max_h));
        if outer_scroll {
            #[expect(
                clippy::disallowed_methods,
                reason = "Popover overlay shell owns outer_scroll overflow_y_scroll fallback"
            )]
            {
                panel = panel.overflow_y_scroll();
            }
        }
        let peer_bounds = peer.and_then(|key| host.anchor_bounds(key));
        panel = panel.on_mouse_down_out(move |event, _, cx| {
            // Let the trigger perform its normal toggle rather than closing
            // on mouse-down and reopening on its following click.
            if bounds.contains(&event.position)
                || peer_bounds.is_some_and(|r| r.contains(&event.position))
            {
                return;
            }
            let _ = outside_host.update(cx, |_, cx| {
                cx.emit(OverlayEvent::CloseRequested {
                    scope: outside_scope.clone(),
                    reason: CloseReason::Outside,
                });
            });
            cx.stop_propagation();
        });
    }
    let panel = panel.child(content);
    let panel = PrepaintBounds::new(panel, move |_, cx| {
        let _ = weak.update(cx, |host, cx| {
            host.validate_anchor(
                validate_scope.clone(),
                anchor_id.as_ref(),
                cx,
            );
        });
    });
    let panel =
        if crate::motion::travel_scale(ui.snapshot(cx).motion_policy()) > 0.0 {
            if capture_pointer {
                let (offset_x, offset_y) = spring_xy;
                gpui::AnimationExt::with_spring(
                    panel,
                    spring_id,
                    gpui::SpringAnimation::new(crate::motion::spring_snappy())
                        .to(1.0_f32)
                        .from(0.0_f32),
                    move |el, phase| {
                        let el = el.opacity(phase.clamp(0.0, 1.0)).relative();
                        let remain = 1.0 - phase;
                        if offset_x == 0.0 {
                            el.top(px(offset_y * remain))
                        } else {
                            el.left(px(offset_x * remain))
                        }
                    },
                )
                .into_any_element()
            } else {
                // Hover tooltips / information popovers stay crisp and
                // immediate: subtle opacity fade with zero spatial bounce.
                gpui::AnimationExt::with_animation(
                    panel,
                    spring_id,
                    gpui::Animation::new(crate::motion::FAST_FADE)
                        .with_easing(crate::motion::entrance()),
                    |el, delta| el.opacity(delta.clamp(0.0, 1.0)),
                )
                .into_any_element()
            }
        } else {
            panel.into_any_element()
        };
    deferred(
        anchored()
            .anchor(anchor)
            .position(position)
            .offset(offset)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .into_any_element()
}

/// Choose the vertical side for an anchored popover and clamp its max height
/// to the available space on that side so `snap_to_window_with_margin` never
/// pushes a tall popover back on top of its trigger button.
pub(super) fn resolve_popover_vertical(
    bounds_top: f32,
    bounds_bottom: f32,
    viewport_h: f32,
    prefer_above: bool,
) -> (bool, f32) {
    const MARGIN: f32 = 8.0;
    const GAP_ABOVE: f32 = 8.0;
    const GAP_BELOW: f32 = 4.0;
    let space_above = (bounds_top - MARGIN - GAP_ABOVE).max(0.0);
    let space_below =
        (viewport_h - bounds_bottom - MARGIN - GAP_BELOW).max(0.0);
    let effective_above = if prefer_above {
        !(space_above < 420.0 && space_below > space_above)
    } else {
        space_below < 320.0 && space_above > space_below
    };
    let avail = if effective_above {
        space_above
    } else {
        space_below
    };
    let max_h = avail.min((viewport_h - 32.0).max(48.0)).max(48.0);
    (effective_above, max_h)
}

pub fn menu(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> Stateful<Div> {
    let root = ui.overlays.read(cx).popup_focus();
    div()
        .id(id)
        .role(Role::Menu)
        .aria_label(label)
        .bg(theme.card())
        .text_color(theme.ink())
        .font(crate::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .border_1()
        .border_color(theme.modal_border())
        .rounded(theme.radius_card())
        .shadow(popover_shadow(*theme))
        .p_1()
        .gap(px(2.))
        .flex()
        .flex_col()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let Some(root) = root.as_ref() else {
                return;
            };
            match event.keystroke.key.as_str() {
                "down" | "up" => {
                    cycle_within(root, event.keystroke.key == "up", window, cx);
                    cx.stop_propagation();
                }
                "home" | "end" => {
                    root.focus(window, cx);
                    cycle_within(
                        root,
                        event.keystroke.key == "end",
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }
                _ => {}
            }
        })
}

pub fn menu_item(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let label = label.into();
    // `button` only stores the label as the accessible name; menu rows must
    // also render it, otherwise a popover shows blank rows with just hover and
    // selection affordances. Colors come from the resolved theme so the row
    // stays readable in both light and dark mode.
    crate::button(id, label.clone(), disabled, theme, on_click)
        .role(Role::MenuItem)
        .text_color(if disabled { theme.muted() } else { theme.ink() })
        .child(label)
        .test_support()
}

pub fn menu_item_with_icon(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    icon: impl IntoElement,
    disabled: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let id = id.into();
    let icon_id: ElementId = (id.clone(), "icon").into();
    let label = label.into();
    crate::button(id, label.clone(), disabled, theme, on_click)
        .role(Role::MenuItem)
        .text_color(if disabled { theme.muted() } else { theme.ink() })
        .child(div().id(icon_id).child(icon))
        .child(label)
        .test_support()
}

pub fn tooltip(
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> InteractiveDiv {
    div()
        .id(id)
        .role(Role::Tooltip)
        .bg(theme.card())
        .text_color(theme.ink())
        .font(crate::ui_font())
        .text_size(theme.caption_size())
        .line_height(theme.caption_size() * 1.5)
        .border_1()
        .border_color(theme.modal_border())
        .rounded(theme.radius_control())
        .shadow(popover_shadow(*theme))
        .px_2()
        .py_1()
        .child(text.into())
        // The only `Role::Tooltip` element in the tree; UI tests find it with
        // `find_all_by_role` instead of the removed accessibility tree.
        .test_support()
}
